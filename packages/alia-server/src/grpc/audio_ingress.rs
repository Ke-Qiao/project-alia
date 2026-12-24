use std::sync::Arc;
use std::time::Duration;

use alia_proto::audio::server_audio_ingress_server::ServerAudioIngress;
use alia_proto::audio::{
    AudioEncoding as ProtoAudioEncoding, AudioUploadResponse, CapturedAudioChunk,
    InterruptActiveTurnRequest, SensorDataRequest, SensorDataResponse, TurnInterruptResponse,
};
use futures::{Stream, StreamExt};
use tokio::time::{Instant, timeout_at};
use tonic::{Request, Response, Status};

use crate::channels::adapter::{AudioFormat, AudioPayload, ChannelEvent};
use crate::channels::registry::ChannelRegistry;
use crate::event::{EventBus, ServerEvent};

const CHANNEL_ID_METADATA: &str = "x-alia-channel-id";

// Normal embedded uploads use 3.2 KiB PCM frames. These bounds also allow a
// five-minute 48 kHz stereo recording, without unbounded buffering or waiting.
const CAPTURE_LIMITS: CaptureLimits = CaptureLimits {
    frame_bytes: 256 * 1024,
    total_bytes: 64 * 1024 * 1024,
    frame_count: 100_000,
    upload_duration: Duration::from_secs(10 * 60),
    idle_timeout: Duration::from_secs(15),
    pcm_duration: Duration::from_secs(5 * 60),
    reauthenticate_interval: Duration::from_secs(30),
};
const MAX_ID_BYTES: usize = 256;

#[derive(Clone, Copy)]
struct CaptureLimits {
    frame_bytes: usize,
    total_bytes: usize,
    frame_count: u64,
    upload_duration: Duration,
    idle_timeout: Duration,
    pcm_duration: Duration,
    reauthenticate_interval: Duration,
}

struct CapturedAudio {
    data: Vec<u8>,
    user_id: String,
    sample_rate: u32,
    channels: u16,
    encoding: ProtoAudioEncoding,
    frames: u64,
}

impl CapturedAudio {
    fn push(&mut self, frame: CapturedAudioChunk, limits: CaptureLimits) -> Result<(), Status> {
        if self.frames >= limits.frame_count {
            return Err(Status::resource_exhausted(
                "captured audio frame limit exceeded",
            ));
        }
        let chunk = frame
            .chunk
            .ok_or_else(|| Status::invalid_argument("captured audio chunk is required"))?;
        if chunk.opus_data.len() > limits.frame_bytes {
            return Err(Status::resource_exhausted(
                "captured audio frame byte limit exceeded",
            ));
        }
        if chunk.opus_data.is_empty() {
            return Err(Status::invalid_argument("captured audio chunk is empty"));
        }
        if chunk.sequence != self.frames {
            return Err(Status::invalid_argument(
                "captured audio sequence must start at zero and increase by one",
            ));
        }
        let encoding = ProtoAudioEncoding::try_from(chunk.encoding)
            .map_err(|_| Status::invalid_argument("unsupported captured audio encoding"))?;
        let sample_rate = if frame.sample_rate == 0 {
            self.sample_rate
        } else {
            frame.sample_rate
        };
        let channels = if frame.channels == 0 {
            u32::from(self.channels)
        } else {
            frame.channels
        };
        if !(8_000..=48_000).contains(&sample_rate) || !(1..=2).contains(&channels) {
            return Err(Status::invalid_argument(
                "captured audio requires 8–48 kHz and one or two channels",
            ));
        }
        let user_id = if frame.user_id.is_empty() {
            &self.user_id
        } else {
            &frame.user_id
        };
        if user_id.len() > MAX_ID_BYTES {
            return Err(Status::invalid_argument(
                "captured audio user_id is too long",
            ));
        }
        if self.frames != 0
            && (sample_rate != self.sample_rate
                || channels != u32::from(self.channels)
                || encoding != self.encoding
                || user_id != &self.user_id)
        {
            return Err(Status::invalid_argument(
                "captured audio metadata changed during the stream",
            ));
        }
        let total_bytes = self
            .data
            .len()
            .checked_add(chunk.opus_data.len())
            .filter(|total| *total <= limits.total_bytes)
            .ok_or_else(|| {
                Status::resource_exhausted("captured audio total byte limit exceeded")
            })?;
        if encoding == ProtoAudioEncoding::PcmS16le {
            let sample_bytes = channels as usize * 2;
            if chunk.opus_data.len() % sample_bytes != 0 {
                return Err(Status::invalid_argument(
                    "captured PCM chunk contains an incomplete sample frame",
                ));
            }
            let max_pcm_bytes =
                u64::from(sample_rate) * u64::from(channels) * 2 * limits.pcm_duration.as_secs();
            if total_bytes as u64 > max_pcm_bytes {
                return Err(Status::resource_exhausted(
                    "captured PCM duration limit exceeded",
                ));
            }
        }
        if self.frames == 0 {
            self.sample_rate = sample_rate;
            self.channels = channels as u16;
            self.encoding = encoding;
            if !frame.user_id.is_empty() {
                self.user_id = frame.user_id;
            }
        }
        if total_bytes > self.data.capacity() {
            let capacity = self
                .data
                .capacity()
                .saturating_mul(2)
                .max(total_bytes)
                .min(limits.total_bytes);
            self.data
                .try_reserve_exact(capacity - self.data.len())
                .map_err(|_| Status::resource_exhausted("captured audio allocation failed"))?;
        }
        self.data.extend_from_slice(&chunk.opus_data);
        self.frames += 1;
        Ok(())
    }
}

pub struct ServerAudioIngressService {
    event_bus: EventBus,
    channels: Arc<ChannelRegistry>,
    default_channel_id: String,
    default_user_id: String,
}

impl ServerAudioIngressService {
    pub fn new(
        event_bus: EventBus,
        channels: Arc<ChannelRegistry>,
        default_channel_id: impl Into<String>,
    ) -> Self {
        Self {
            event_bus,
            channels,
            default_channel_id: default_channel_id.into(),
            default_user_id: "embedded-user".to_string(),
        }
    }

    async fn resolve_channel_id(&self, requested: Option<String>) -> Result<String, Status> {
        let requested = requested
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(&self.default_channel_id);

        self.channels
            .resolve_id_or_type(requested)
            .await
            .map_err(|error| Status::failed_precondition(error.to_string()))?
            .ok_or_else(|| Status::invalid_argument(format!("channel '{requested}' not found")))
    }

    async fn authenticate_ingress<T>(
        &self,
        request: &Request<T>,
        requested_channel_id: Option<&str>,
    ) -> Result<String, Status> {
        let metadata_channel_id = request
            .metadata()
            .get(CHANNEL_ID_METADATA)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let token = bearer_token(request)?;
        self.authenticate_ingress_token(
            token,
            requested_channel_id.map(str::to_string),
            metadata_channel_id,
        )
        .await
    }

    async fn authenticate_ingress_token(
        &self,
        token: String,
        requested_channel_id: Option<String>,
        metadata_channel_id: Option<String>,
    ) -> Result<String, Status> {
        let requested = requested_channel_id.or(metadata_channel_id);
        let channel_id = self.resolve_channel_id(requested).await?;

        let channel =
            self.channels.get(&channel_id).await.ok_or_else(|| {
                Status::invalid_argument(format!("channel '{channel_id}' not found"))
            })?;
        if channel.channel_type() != "embedded" {
            return Err(Status::permission_denied(format!(
                "channel '{channel_id}' does not accept embedded ingress"
            )));
        }

        channel
            .execute_action(crate::channels::adapter::ChannelAction {
                name: "verify_audio_ingress_auth".to_string(),
                params: serde_json::json!({ "token": token }),
            })
            .await
            .map_err(|error| Status::unauthenticated(error.to_string()))?;

        Ok(channel_id)
    }

    async fn receive_captured_audio<S>(
        &self,
        request: Request<S>,
        limits: CaptureLimits,
    ) -> Result<Response<AudioUploadResponse>, Status>
    where
        S: Stream<Item = Result<CapturedAudioChunk, Status>> + Unpin,
    {
        let deadline = Instant::now() + limits.upload_duration;
        let metadata_channel_id = request
            .metadata()
            .get(CHANNEL_ID_METADATA)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let token = bearer_token(&request)?;
        let authenticated_channel_id = timeout_at(
            deadline,
            self.authenticate_ingress_token(token.clone(), None, metadata_channel_id),
        )
        .await
        .map_err(|_| Status::deadline_exceeded("captured audio upload duration exceeded"))??;
        let mut next_authentication = Instant::now() + limits.reauthenticate_interval;
        let mut stream = request.into_inner();
        let mut frame_channel_id: Option<String> = None;
        let mut audio = CapturedAudio {
            data: Vec::new(),
            user_id: self.default_user_id.clone(),
            sample_rate: 16_000,
            channels: 1,
            encoding: ProtoAudioEncoding::PcmS16le,
            frames: 0,
        };
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(Status::deadline_exceeded(
                    "captured audio upload duration exceeded",
                ));
            }
            let read_deadline = deadline.min(now + limits.idle_timeout);
            let frame = timeout_at(read_deadline, stream.next())
                .await
                .map_err(|_| {
                    Status::deadline_exceeded(if read_deadline == deadline {
                        "captured audio upload duration exceeded"
                    } else {
                        "captured audio stream idle timeout"
                    })
                })?;
            let Some(frame) = frame else { break };
            let frame = frame?;
            if frame.channel_id.len() > MAX_ID_BYTES {
                return Err(Status::invalid_argument(
                    "captured audio channel_id is too long",
                ));
            }
            if !frame.channel_id.is_empty() {
                if let Some(previous) = &frame_channel_id {
                    if previous != &frame.channel_id {
                        return Err(Status::permission_denied(
                            "captured audio channel_id changed during the stream",
                        ));
                    }
                } else {
                    let resolved = self
                        .resolve_channel_id(Some(frame.channel_id.clone()))
                        .await?;
                    if resolved != authenticated_channel_id {
                        return Err(Status::permission_denied(
                            "captured audio channel_id does not match authenticated channel",
                        ));
                    }
                    frame_channel_id = Some(frame.channel_id.clone());
                }
            }
            audio.push(frame, limits)?;
            if Instant::now() >= next_authentication {
                timeout_at(
                    deadline,
                    self.authenticate_ingress_token(
                        token.clone(),
                        Some(authenticated_channel_id.clone()),
                        None,
                    ),
                )
                .await
                .map_err(|_| {
                    Status::deadline_exceeded("captured audio upload duration exceeded")
                })??;
                next_authentication = Instant::now() + limits.reauthenticate_interval;
            }
        }
        if audio.data.is_empty() {
            return Err(Status::invalid_argument("captured audio stream was empty"));
        }
        // Channel verification is a local signature check, never a device RPC.
        // Recheck before publishing so a revoked binding cannot submit buffered audio.
        timeout_at(
            deadline,
            self.authenticate_ingress_token(token, Some(authenticated_channel_id.clone()), None),
        )
        .await
        .map_err(|_| Status::deadline_exceeded("captured audio upload duration exceeded"))??;
        let format = match audio.encoding {
            ProtoAudioEncoding::PcmS16le => AudioFormat::Pcm16,
            ProtoAudioEncoding::Opus => AudioFormat::Opus,
        };
        self.event_bus
            .publish(ServerEvent::ChannelInput(ChannelEvent::AudioInput {
                channel_id: authenticated_channel_id,
                user_id: audio.user_id,
                audio: AudioPayload {
                    data: audio.data,
                    sample_rate: audio.sample_rate,
                    channels: audio.channels,
                    format,
                },
            }));
        Ok(Response::new(AudioUploadResponse { accepted: true }))
    }
}

#[tonic::async_trait]
impl ServerAudioIngress for ServerAudioIngressService {
    async fn upload_captured_audio(
        &self,
        request: Request<tonic::Streaming<CapturedAudioChunk>>,
    ) -> Result<Response<AudioUploadResponse>, Status> {
        self.receive_captured_audio(request, CAPTURE_LIMITS).await
    }

    async fn interrupt_active_turn(
        &self,
        request: Request<InterruptActiveTurnRequest>,
    ) -> Result<Response<TurnInterruptResponse>, Status> {
        let channel_id = self
            .authenticate_ingress(&request, Some(&request.get_ref().channel_id))
            .await?;
        let req = request.into_inner();
        let user_id = if req.user_id.trim().is_empty() {
            self.default_user_id.clone()
        } else {
            req.user_id
        };
        let reason = if req.reason.trim().is_empty() {
            "embedded_interrupt".to_string()
        } else {
            req.reason
        };

        self.event_bus.publish(ServerEvent::ChannelInput(
            ChannelEvent::InterruptActiveTurn {
                channel_id,
                user_id,
                reason,
            },
        ));

        Ok(Response::new(TurnInterruptResponse {
            accepted: true,
            interrupted: true,
        }))
    }

    async fn report_sensor_data(
        &self,
        request: Request<SensorDataRequest>,
    ) -> Result<Response<SensorDataResponse>, Status> {
        let channel_id = self
            .authenticate_ingress(&request, Some(&request.get_ref().channel_id))
            .await?;
        let req = request.into_inner();
        let sensor_type = req.sensor_type.trim();
        if sensor_type.is_empty() {
            return Err(Status::invalid_argument("sensor_type is required"));
        }
        let payload = if req.value_json.trim().is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(&req.value_json)
                .map_err(|error| Status::invalid_argument(format!("invalid value_json: {error}")))?
        };
        let sensor_id = format!("{channel_id}:{sensor_type}");

        self.event_bus
            .publish(ServerEvent::ChannelInput(ChannelEvent::SensorData {
                channel_id,
                sensor_type: sensor_type.to_string(),
                payload,
            }));

        Ok(Response::new(SensorDataResponse {
            accepted: true,
            sensor_id,
        }))
    }
}

fn bearer_token<T>(request: &Request<T>) -> Result<String, Status> {
    let raw = request
        .metadata()
        .get("authorization")
        .ok_or_else(|| Status::unauthenticated("missing authorization metadata"))?;
    let raw = raw
        .to_str()
        .map_err(|_| Status::unauthenticated("invalid authorization metadata"))?;
    raw.strip_prefix("Bearer ")
        .map(str::to_string)
        .ok_or_else(|| Status::unauthenticated("expected Bearer token"))
}

#[cfg(test)]
mod tests;
