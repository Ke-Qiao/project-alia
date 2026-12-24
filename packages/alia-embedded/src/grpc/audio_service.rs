use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status};

use alia_proto::audio::audio_stream_server::AudioStream as AudioStreamTrait;
use alia_proto::audio::{
    AudioChunk, AudioEncoding, AudioFrame, AudioUploadResponse, PLAYBACK_REQUEST_ID_HEADER,
    PlayAudioRequest, PlayDirectResponseRequest, PlayDirectResponseResponse,
    PlaybackControlResponse, StopPlaybackRequest,
};

use super::auth::{extract_bearer_token, require_auth, require_auth_token};
use crate::binding::BindingManager;
use crate::module::audio_debug::AudioDebugRecorder;
use crate::module::context::EventBus;
use crate::module::context::ModuleEvent;
use crate::module::direct_response_playback::play_direct_response;
use crate::module::traits::{AudioPlaybackBackend, DirectResponseEngine};

const PLAYBACK_PRIME_LEASE: Duration = Duration::from_secs(10);

#[derive(Debug)]
struct PendingPlayback {
    request_id: String,
    source: String,
    encoding: i32,
    sample_rate: u32,
    primed_at: Instant,
    upload_started: AtomicBool,
    cancelled: CancellationToken,
}

pub struct AudioStreamService {
    playback: Arc<dyn AudioPlaybackBackend>,
    direct_response: Arc<dyn DirectResponseEngine>,
    binding: Arc<BindingManager>,
    event_bus: EventBus,
    audio_debug: AudioDebugRecorder,
    pending_playback: Arc<Mutex<Option<Arc<PendingPlayback>>>>,
}

impl AudioStreamService {
    pub fn new(
        playback: Arc<dyn AudioPlaybackBackend>,
        direct_response: Arc<dyn DirectResponseEngine>,
        binding: Arc<BindingManager>,
        event_bus: EventBus,
        audio_debug: AudioDebugRecorder,
    ) -> Self {
        Self {
            playback,
            direct_response,
            binding,
            event_bus,
            audio_debug,
            pending_playback: Arc::new(Mutex::new(None)),
        }
    }

    fn playback_chunk(&self, chunk: &AudioChunk, sample_rate: u32) -> Result<(), Status> {
        match AudioEncoding::try_from(chunk.encoding).unwrap_or(AudioEncoding::Opus) {
            AudioEncoding::PcmS16le => {
                let pcm = pcm16_from_le_bytes(&chunk.opus_data)?;
                self.playback
                    .play(&pcm, sample_rate)
                    .map_err(|error| Status::internal(error.to_string()))?;
                Ok(())
            }
            AudioEncoding::Opus => Err(Status::unimplemented(
                "opus playback not implemented on alia-embedded yet",
            )),
        }
    }

    async fn claim_playback(&self, request_id: &str) -> Result<Arc<PendingPlayback>, Status> {
        let mut slot = self.pending_playback.lock().await;
        Self::expire_unclaimed_playback(&mut slot);
        let pending = slot.as_ref().ok_or_else(|| {
            Status::failed_precondition("no primed playback session for this upload")
        })?;
        if pending.request_id != request_id {
            return Err(Status::failed_precondition(
                "upload request identity does not match the primed playback session",
            ));
        }
        if pending.upload_started.swap(true, Ordering::AcqRel) {
            return Err(Status::already_exists(
                "this playback session already claimed an upload",
            ));
        }
        self.event_bus.publish(ModuleEvent::PlaybackStarted {
            source: pending.source.clone(),
        });
        Ok(pending.clone())
    }

    fn expire_unclaimed_playback(slot: &mut Option<Arc<PendingPlayback>>) {
        if slot.as_ref().is_some_and(|pending| {
            !pending.upload_started.load(Ordering::Acquire)
                && pending.primed_at.elapsed() >= PLAYBACK_PRIME_LEASE
        }) {
            // No PCM was claimed, so expiry needs no backend Stop or Finished event.
            // Check under the same lock as claim/prime to preserve a newer session.
            if let Some(pending) = slot.take() {
                pending.cancelled.cancel();
            }
        }
    }
}

#[tonic::async_trait]
impl AudioStreamTrait for AudioStreamService {
    async fn upload_audio(
        &self,
        request: Request<tonic::Streaming<AudioChunk>>,
    ) -> Result<Response<AudioUploadResponse>, Status> {
        let token = extract_bearer_token(request.metadata())?;
        require_auth_token(&self.binding, &token).await?;
        let request_id = request
            .metadata()
            .get(PLAYBACK_REQUEST_ID_HEADER)
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Status::invalid_argument(
                    "UploadAudio requires x-alia-playback-request-id; upgrade alia-server first",
                )
            })?;
        let pending = self.claim_playback(request_id).await?;
        let result = self
            .receive_playback(request.into_inner(), &token, &pending)
            .await;
        let mut slot = self.pending_playback.lock().await;
        if !slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &pending))
        {
            return Err(playback_cancelled());
        }
        *slot = None;
        if result.is_err() {
            pending.cancelled.cancel();
            if let Err(error) = self.playback.stop_playback() {
                tracing::warn!(error = %error, "failed to stop unsuccessful playback upload");
            }
        }
        self.event_bus.publish(ModuleEvent::PlaybackFinished {
            source: pending.source.clone(),
        });
        result?;

        Ok(Response::new(AudioUploadResponse { accepted: true }))
    }

    type PlayAudioStream = tokio_stream::wrappers::ReceiverStream<Result<AudioChunk, Status>>;

    async fn play_audio(
        &self,
        request: Request<PlayAudioRequest>,
    ) -> Result<Response<Self::PlayAudioStream>, Status> {
        require_auth(&self.binding, &request).await?;
        let req = request.into_inner();
        if req.request_id.trim().is_empty() {
            return Err(Status::invalid_argument(
                "playback request_id must not be empty",
            ));
        }
        if req.sample_rate == 0 {
            return Err(Status::invalid_argument(
                "playback sample_rate must be positive",
            ));
        }
        if req.encoding != AudioEncoding::PcmS16le as i32 {
            return Err(Status::unimplemented(
                "only PCM S16LE playback is supported",
            ));
        }

        {
            let mut pending = self.pending_playback.lock().await;
            Self::expire_unclaimed_playback(&mut pending);
            if pending.is_some() && !req.interrupt_current {
                return Err(Status::failed_precondition("playback session is busy"));
            }
            if req.interrupt_current {
                self.stop_pending_playback(&mut pending)?;
            }
            *pending = Some(Arc::new(PendingPlayback {
                request_id: req.request_id.clone(),
                source: req.source.clone(),
                encoding: req.encoding,
                sample_rate: req.sample_rate,
                primed_at: Instant::now(),
                upload_started: AtomicBool::new(false),
                cancelled: CancellationToken::new(),
            }));
        }

        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let ack = AudioChunk {
            opus_data: Vec::new(),
            sequence: 0,
            timestamp_us: timestamp_us(),
            encoding: req.encoding,
        };
        let _ = tx.send(Ok(ack)).await;

        Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
            rx,
        )))
    }

    async fn stop_playback(
        &self,
        request: Request<StopPlaybackRequest>,
    ) -> Result<Response<PlaybackControlResponse>, Status> {
        require_auth(&self.binding, &request).await?;
        let req = request.into_inner();
        let reason = req.reason.clone();
        {
            let mut slot = self.pending_playback.lock().await;
            self.stop_pending_playback(&mut slot)?;
        }
        if is_continuous_dialogue_end_reason(&reason) {
            self.event_bus
                .publish(ModuleEvent::ContinuousDialogueEndRequested {
                    reason: reason
                        .split_once(':')
                        .map(|(_, detail)| detail.trim())
                        .filter(|detail| !detail.is_empty())
                        .unwrap_or("server requested continuous dialogue end")
                        .to_string(),
                });
        }
        tracing::debug!(
            request_id = %req.request_id,
            reason = %req.reason,
            "playback stopped by control RPC"
        );

        Ok(Response::new(PlaybackControlResponse { accepted: true }))
    }

    async fn play_direct_response(
        &self,
        request: Request<PlayDirectResponseRequest>,
    ) -> Result<Response<PlayDirectResponseResponse>, Status> {
        require_auth(&self.binding, &request).await?;
        let req = request.into_inner();
        let action = req.action.trim();
        if action.is_empty() {
            return Err(Status::invalid_argument(
                "direct response action must not be empty",
            ));
        }

        if req.interrupt_current {
            let mut slot = self.pending_playback.lock().await;
            self.stop_pending_playback(&mut slot)?;
        }

        let Some(response) = self.direct_response.match_action(action) else {
            tracing::warn!(
                request_id = %req.request_id,
                action,
                reason = %req.reason,
                "direct response action is not configured"
            );
            return Ok(Response::new(PlayDirectResponseResponse {
                accepted: true,
                played: false,
                message: format!("direct response action '{action}' is not configured"),
            }));
        };

        let played = play_direct_response(
            response,
            self.playback.clone(),
            self.event_bus.clone(),
            self.audio_debug.clone(),
        )
        .await;
        Ok(Response::new(PlayDirectResponseResponse {
            accepted: true,
            played,
            message: if played {
                "direct response played".to_string()
            } else {
                format!("direct response action '{action}' has no playable audio")
            },
        }))
    }

    type BiDirectionalAudioStream =
        tokio_stream::wrappers::ReceiverStream<Result<AudioFrame, Status>>;

    async fn bi_directional_audio(
        &self,
        request: Request<tonic::Streaming<AudioFrame>>,
    ) -> Result<Response<Self::BiDirectionalAudioStream>, Status> {
        let token = extract_bearer_token(request.metadata())?;
        require_auth_token(&self.binding, &token).await?;
        let mut stream = request.into_inner();
        let playback = Arc::clone(&self.playback);
        let event_bus = self.event_bus.clone();
        let binding = Arc::clone(&self.binding);
        let (tx, rx) = tokio::sync::mpsc::channel(4);

        tokio::spawn(async move {
            loop {
                let frame = match stream.message().await {
                    Ok(Some(frame)) => frame,
                    Ok(None) => break,
                    Err(status) => {
                        let _ = tx.send(Err(status)).await;
                        break;
                    }
                };
                if let Err(status) = revalidate_stream_token(&binding, &token).await {
                    if let Err(error) = playback.stop_playback() {
                        tracing::warn!(
                            error = %error,
                            "failed to stop bidi playback after stream auth expired"
                        );
                    }
                    event_bus.publish(ModuleEvent::PlaybackFinished {
                        source: "bidi".to_string(),
                    });
                    let _ = tx.send(Err(status)).await;
                    break;
                }
                if let Some(payload) = frame.payload {
                    match payload {
                        alia_proto::audio::audio_frame::Payload::Audio(chunk) => {
                            if let Ok(AudioEncoding::PcmS16le) =
                                AudioEncoding::try_from(chunk.encoding)
                            {
                                if let Ok(pcm) = pcm16_from_le_bytes(&chunk.opus_data) {
                                    let _ = playback.play(&pcm, 24_000);
                                }
                            }
                        }
                        alia_proto::audio::audio_frame::Payload::Control(control) => {
                            if control.r#type == 2 || control.r#type == 3 {
                                let _ = playback.stop_playback();
                                event_bus.publish(ModuleEvent::PlaybackFinished {
                                    source: "bidi".to_string(),
                                });
                            }
                        }
                    }
                }
            }
        });

        Ok(Response::new(tokio_stream::wrappers::ReceiverStream::new(
            rx,
        )))
    }
}

async fn revalidate_stream_token(binding: &BindingManager, token: &str) -> Result<(), Status> {
    require_auth_token(binding, token).await
}

fn is_continuous_dialogue_end_reason(reason: &str) -> bool {
    let reason = reason.trim();
    reason == "end_continuous_dialogue" || reason.starts_with("end_continuous_dialogue:")
}

impl AudioStreamService {
    /// Called only while holding the short session-state lock, never a network wait.
    fn stop_pending_playback(&self, slot: &mut Option<Arc<PendingPlayback>>) -> Result<(), Status> {
        if let Some(pending) = slot.take() {
            pending.cancelled.cancel();
            self.event_bus.publish(ModuleEvent::PlaybackFinished {
                source: pending.source.clone(),
            });
        }
        self.playback
            .stop_playback()
            .map_err(|error| Status::internal(error.to_string()))
    }

    async fn receive_playback(
        &self,
        mut stream: tonic::Streaming<AudioChunk>,
        token: &str,
        pending: &Arc<PendingPlayback>,
    ) -> Result<(), Status> {
        let playback_started_at = Instant::now();
        let mut uploaded_pcm_samples = 0usize;
        let mut debug_playback_pcm = self.audio_debug.record_playback_enabled().then(Vec::new);
        loop {
            let chunk = tokio::select! {
                biased;
                _ = pending.cancelled.cancelled() => return Err(playback_cancelled()),
                chunk = stream.message() => chunk?,
            };
            let Some(chunk) = chunk else { break };
            revalidate_stream_token(&self.binding, token).await?;
            if chunk.encoding != pending.encoding {
                return Err(Status::invalid_argument(
                    "audio chunk encoding differs from its playback session",
                ));
            }
            {
                // Serialize one backend enqueue with Stop/prime so no old chunk can
                // slip in after the stop command. Never hold this across a stream read.
                let slot = self.pending_playback.lock().await;
                if !slot
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, pending))
                {
                    return Err(playback_cancelled());
                }
                self.playback_chunk(&chunk, pending.sample_rate)?;
            }
            uploaded_pcm_samples = uploaded_pcm_samples.saturating_add(chunk.opus_data.len() / 2);
            if let Some(debug_pcm) = debug_playback_pcm.as_mut() {
                debug_pcm.extend(pcm16_from_le_bytes(&chunk.opus_data)?);
            }
        }
        if let Some(debug_pcm) = debug_playback_pcm {
            self.audio_debug
                .record_playback(&pending.source, &debug_pcm, pending.sample_rate, 1);
        }
        self.wait_for_estimated_playback_drain(
            pending,
            uploaded_pcm_samples,
            pending.sample_rate,
            playback_started_at,
        )
        .await
    }

    async fn wait_for_estimated_playback_drain(
        &self,
        pending: &PendingPlayback,
        pcm_samples: usize,
        sample_rate: u32,
        playback_started_at: Instant,
    ) -> Result<(), Status> {
        if pcm_samples == 0 || sample_rate == 0 {
            return Ok(());
        }

        let estimated = Duration::from_secs_f64(pcm_samples as f64 / sample_rate as f64);
        let elapsed = playback_started_at.elapsed();
        if estimated <= elapsed {
            return Ok(());
        }

        tokio::select! {
            biased;
            _ = pending.cancelled.cancelled() => Err(playback_cancelled()),
            _ = tokio::time::sleep(estimated - elapsed) => Ok(()),
        }
    }
}

fn playback_cancelled() -> Status {
    Status::cancelled("playback session was stopped or replaced")
}

fn pcm16_from_le_bytes(bytes: &[u8]) -> Result<Vec<i16>, Status> {
    if bytes.len() % 2 != 0 {
        return Err(Status::invalid_argument(
            "pcm payload length must be even for s16le",
        ));
    }

    Ok(bytes
        .chunks_exact(2)
        .map(|chunk| i16::from_le_bytes([chunk[0], chunk[1]]))
        .collect())
}

fn timestamp_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::noop::{NoopAudioPlayback, NoopDirectResponse};
    use crate::storage::EmbeddedStore;
    use tonic::Code;

    async fn playback_test_service() -> (tempfile::TempDir, AudioStreamService) {
        let dir = tempfile::tempdir().unwrap();
        let store = EmbeddedStore::open(dir.path().join("state.sqlite3"))
            .await
            .unwrap();
        let binding = Arc::new(BindingManager::new(store, 3, 60));
        binding
            .seed_dev_binding("dev", "Dev", "http://127.0.0.1:3000")
            .await
            .unwrap();
        let service = AudioStreamService::new(
            Arc::new(NoopAudioPlayback),
            Arc::new(NoopDirectResponse),
            binding,
            EventBus::new(16),
            AudioDebugRecorder::new(Default::default()),
        );
        (dir, service)
    }

    async fn prime(service: &AudioStreamService, id: &str) -> Result<(), Status> {
        let mut request = Request::new(PlayAudioRequest {
            request_id: id.to_string(),
            source: "tts".to_string(),
            encoding: AudioEncoding::PcmS16le as i32,
            sample_rate: 24_000,
            interrupt_current: false,
        });
        request
            .metadata_mut()
            .insert("authorization", "Bearer dev-token".parse().unwrap());
        service.play_audio(request).await.map(|_| ())
    }

    async fn age_prime_past_lease(service: &AudioStreamService) {
        let mut slot = service.pending_playback.lock().await;
        Arc::get_mut(slot.as_mut().unwrap()).unwrap().primed_at =
            Instant::now() - Duration::from_secs(11);
    }

    #[tokio::test]
    async fn abandoned_prime_lease_allows_a_new_request_without_stop() {
        let (_dir, service) = playback_test_service().await;
        prime(&service, "old").await.unwrap();
        age_prime_past_lease(&service).await;

        prime(&service, "new").await.unwrap();
        assert_eq!(
            service.claim_playback("old").await.unwrap_err().code(),
            Code::FailedPrecondition
        );
        assert_eq!(
            service.claim_playback("new").await.unwrap().request_id,
            "new"
        );
    }

    #[tokio::test]
    async fn expired_prime_lease_rejects_its_late_upload() {
        let (_dir, service) = playback_test_service().await;
        prime(&service, "old").await.unwrap();
        age_prime_past_lease(&service).await;

        assert_eq!(
            service.claim_playback("old").await.unwrap_err().code(),
            Code::FailedPrecondition
        );
        prime(&service, "new").await.unwrap();
        assert_eq!(
            service.claim_playback("new").await.unwrap().request_id,
            "new"
        );
    }

    #[tokio::test]
    async fn unexpired_prime_lease_stays_busy_and_accepts_its_upload() {
        let (_dir, service) = playback_test_service().await;
        prime(&service, "old").await.unwrap();
        assert_eq!(
            prime(&service, "new").await.unwrap_err().code(),
            Code::FailedPrecondition
        );
        assert_eq!(
            service.claim_playback("old").await.unwrap().request_id,
            "old"
        );
    }

    #[tokio::test]
    async fn claimed_upload_is_not_expired_by_the_prime_lease() {
        let (_dir, service) = playback_test_service().await;
        prime(&service, "active").await.unwrap();
        drop(service.claim_playback("active").await.unwrap());
        age_prime_past_lease(&service).await;

        assert_eq!(
            prime(&service, "new").await.unwrap_err().code(),
            Code::FailedPrecondition
        );
        assert_eq!(
            service.claim_playback("active").await.unwrap_err().code(),
            Code::AlreadyExists
        );
        let slot = service.pending_playback.lock().await;
        assert!(!slot.as_ref().unwrap().cancelled.is_cancelled());
    }

    #[tokio::test]
    async fn stream_revalidation_preserves_dev_bypass_and_detects_unbind() {
        let dir = tempfile::tempdir().unwrap();
        let store = EmbeddedStore::open(dir.path().join("state.sqlite3"))
            .await
            .unwrap();
        let binding = BindingManager::new(store, 3, 60);
        binding
            .seed_dev_binding("dev", "Dev", "http://127.0.0.1:3000")
            .await
            .unwrap();

        revalidate_stream_token(&binding, "dev-token")
            .await
            .unwrap();
        binding.unbind("dev").await.unwrap();

        let error = revalidate_stream_token(&binding, "dev-token")
            .await
            .unwrap_err();
        assert_eq!(error.code(), Code::Unauthenticated);
    }
}
