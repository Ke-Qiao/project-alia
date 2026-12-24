//! Bounded application entrance for recognized speech. This is intentionally
//! separate from the lossy broadcast bus used for observations and UI updates.

use std::sync::Arc;

use crate::channels::adapter::ChannelAdapter;
use crate::modules::delivery::OutputProducer;
use alia_core::capture::CaptureSnapshot;
use alia_core::voice::{DetectionId, MAX_WINDOW_BYTES, SAMPLE_RATE_HZ};
use anyhow::{Result as AudioResult, ensure};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub struct RecognizedVoiceInput {
    pub(crate) audio: Option<VoiceAudio>,
    /// A live turn carries its own manual boundary. No clip or ASR text is replayed.
    pub(crate) live: Option<Arc<crate::realtime::LiveTurn>>,
    pub(crate) deployment: Option<Arc<crate::deployment::DeploymentSnapshot>>,
    /// Fixed before entering the bounded pipeline queue.
    pub request_id: Uuid,
    pub output: Option<RecognizedVoiceOutput>,
    pub channel_id: String,
    pub user_id: String,
    pub transcript: String,
    /// Server receive time of this utterance's first retained audio frame.
    pub source_received_at: DateTime<Utc>,
    /// Privacy version admitted before this session accepted any audio.
    pub source_privacy_epoch: i64,
    pub source_relationship_epoch: i64,
    pub session_id: Uuid,
    pub device_boot_id: Uuid,
    pub generation_epoch: u64,
    pub cancel: CancellationToken,
}

impl std::fmt::Debug for RecognizedVoiceInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecognizedVoiceInput")
            .field("request_id", &self.request_id)
            .field("generation_epoch", &self.generation_epoch)
            .field(
                "deployment_version",
                &self.deployment.as_ref().map(|d| d.version),
            )
            .finish_non_exhaustive()
    }
}

/// The recognized turn keeps its original channel for expression and capability
/// policy; Delivery retains only the same instance's output transport.
pub struct RecognizedVoiceOutput {
    pub producer: Arc<OutputProducer>,
    pub channel: Arc<dyn ChannelAdapter>,
}

impl std::fmt::Debug for RecognizedVoiceOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecognizedVoiceOutput")
            .field("producer", &self.producer)
            .field("channel_id", &self.channel.channel_id())
            .finish()
    }
}

#[derive(Clone)]
pub struct VoiceInputHandle {
    pub(crate) audio_budget: Arc<Semaphore>,
    deployment: Option<Arc<crate::deployment::DeploymentManager>>,
    sender: mpsc::Sender<RecognizedVoiceInput>,
}

pub(crate) fn channel_with_deployment(
    deployment: Arc<crate::deployment::DeploymentManager>,
) -> (VoiceInputHandle, mpsc::Receiver<RecognizedVoiceInput>) {
    let (mut handle, rx) = channel();
    handle.deployment = Some(deployment);
    (handle, rx)
}

/// A receiver-only transport for audio observers without a conversation worker.
pub fn channel() -> (VoiceInputHandle, mpsc::Receiver<RecognizedVoiceInput>) {
    let (sender, receiver) = mpsc::channel(8);
    (
        VoiceInputHandle {
            audio_budget: Arc::new(Semaphore::new(16 * MAX_CLIP_BYTES)),
            deployment: None,
            sender,
        },
        receiver,
    )
}

impl VoiceInputHandle {
    pub(crate) fn snapshot_for_admission(
        &self,
    ) -> anyhow::Result<Option<Arc<crate::deployment::DeploymentSnapshot>>> {
        self.deployment
            .as_ref()
            .map(|manager| manager.snapshot())
            .transpose()
    }

    pub fn try_submit(
        &self,
        mut input: RecognizedVoiceInput,
    ) -> Result<(), mpsc::error::TrySendError<RecognizedVoiceInput>> {
        if input.deployment.is_none()
            && let Some(manager) = &self.deployment
        {
            let Ok(snapshot) = manager.snapshot() else {
                input.cancel.cancel();
                return Err(mpsc::error::TrySendError::Closed(input));
            };
            input.deployment = Some(snapshot);
        }
        self.sender.try_send(input)
    }
}

// P2 permits up to 60 seconds per WAV. A detector view is at most 30 s.
// All sessions sharing the input queue draw from the same byte budget.
const MAX_CLIP_BYTES: usize = 2 * MAX_WINDOW_BYTES;

/// Created once from the authenticated connection before accepting audio.
/// A channel with the same name cannot substitute for the original adapter.
pub(crate) struct CaptureOrigin {
    pub session: Uuid,
    pub boot: Uuid,
    pub channel: Arc<dyn ChannelAdapter>,
    pub owner: Uuid,
    pub privacy: i64,
    pub relationship: i64,
    pub budget: Arc<Semaphore>,
}

struct ClipPart {
    detection: Option<DetectionId>,
    revision: u64,
    through_sequence: u64,
    detector_start: u64,
    start: u64,
    end: u64,
    pcm: Vec<u8>,
    _permit: OwnedSemaphorePermit,
}

/// One owned, non-serializable lease. Each interval maps one-to-one to
/// model sample frames. Segments may be separated by other turns.
pub(crate) struct VoiceClip {
    origin: Arc<CaptureOrigin>,
    parts: Vec<ClipPart>,
    detector_calls: u32,
}

impl VoiceClip {
    pub(crate) fn captured(
        origin: &Arc<CaptureOrigin>,
        snapshot: CaptureSnapshot,
        id: DetectionId,
        detector_calls: u32,
    ) -> AudioResult<Self> {
        let frames = snapshot.frames();
        let bytes = snapshot.pcm().as_bytes();
        let permit = origin
            .budget
            .clone()
            .try_acquire_many_owned(bytes.len() as u32)?;
        Ok(Self {
            origin: origin.clone(),
            parts: vec![ClipPart {
                detection: Some(id),
                revision: snapshot.revision(),
                through_sequence: snapshot.through_sequence(),
                detector_start: frames.start,
                start: frames.start,
                end: frames.end,
                pcm: bytes.to_vec(),
                _permit: permit,
            }],
            detector_calls,
        })
    }

    fn bytes(&self) -> usize {
        self.parts.iter().map(|part| part.pcm.len()).sum()
    }

    /// A later detection can cover the earlier view plus a new utterance.
    /// Only a byte-identical overlap on the same clock may be removed.
    pub(crate) fn split_after(&mut self, prior: &Self) -> AudioResult<()> {
        ensure!(
            prior.parts.len() == 1
                && self.parts.len() == 1
                && self.parts[0].start == prior.parts[0].start
                && self.detector_calls > prior.detector_calls,
            "uncertain capture split"
        );
        self.trim_overlap(prior)?;
        self.detector_calls -= prior.detector_calls;
        Ok(())
    }

    fn trim_overlap(&mut self, prior: &Self) -> AudioResult<()> {
        let previous = prior.parts.last().unwrap();
        let next = &mut self.parts[0];
        ensure!(
            Arc::ptr_eq(&self.origin, &prior.origin)
                && previous.revision < next.revision
                && previous.start <= next.start
                && previous.end < next.end,
            "ambiguous voice continuation"
        );
        let overlap = (previous.end.saturating_sub(next.start) * 2) as usize;
        ensure!(
            previous.pcm[previous.pcm.len() - overlap..] == next.pcm[..overlap],
            "capture overlap differs"
        );
        next.pcm.drain(..overlap);
        next.start += overlap as u64 / 2;
        Ok(())
    }

    pub(crate) fn append(&mut self, mut next: Self) -> AudioResult<()> {
        next.trim_overlap(self)?;
        ensure!(
            self.bytes() + next.bytes() <= MAX_CLIP_BYTES
                && self.parts.len() + next.parts.len() <= 8,
            "voice clip over budget"
        );
        self.detector_calls = self.detector_calls.saturating_add(next.detector_calls);
        self.parts.append(&mut next.parts);
        Ok(())
    }

    pub(crate) fn bind(
        self,
        input: &RecognizedVoiceInput,
        revision: usize,
    ) -> AudioResult<VoiceAudio> {
        let bound = VoiceAudio {
            clip: self,
            request: input.request_id,
            generation: input.generation_epoch,
            received: input.source_received_at,
            cancel: input.cancel.clone(),
            task_revision: revision,
        };
        bound.validate(input)?;
        Ok(bound)
    }
}

pub(crate) struct VoiceAudio {
    clip: VoiceClip,
    request: Uuid,
    generation: u64,
    received: DateTime<Utc>,
    cancel: CancellationToken,
    task_revision: usize,
}

impl VoiceAudio {
    pub(crate) fn validate(&self, input: &RecognizedVoiceInput) -> AudioResult<()> {
        let origin = &self.clip.origin;
        ensure!(
            !self.cancel.is_cancelled()
                && !input.cancel.is_cancelled()
                && input.request_id == self.request
                && input.generation_epoch == self.generation
                && input.session_id == origin.session
                && input.device_boot_id == origin.boot
                && input.user_id == origin.owner.to_string()
                && input.channel_id == origin.channel.channel_id()
                && input.source_privacy_epoch == origin.privacy
                && input.source_relationship_epoch == origin.relationship
                && input.source_received_at == self.received
                && input.output.as_ref().is_some_and(|out| {
                    Arc::ptr_eq(&origin.channel, &out.channel)
                        && out.producer.output().is_alive()
                        && out.producer.dialogue_notice.is_none()
                        && out
                            .producer
                            .dialogue_task
                            .is_none_or(|(_, revision)| revision == self.task_revision)
                }),
            "voice audio source retired or changed"
        );
        Ok(())
    }

    pub(crate) fn wav_bytes(&self) -> usize {
        44 + self.clip.bytes()
    }

    pub(crate) fn facts(&self) -> Value {
        let mut offset = 0;
        let intervals = self
            .clip
            .parts
            .iter()
            .map(|part| {
                let model_start = offset;
                offset += part.end - part.start;
                json!({
                    "start":part.start,"end":part.end,"revision":part.revision,
                    "model_start":model_start,"model_end":offset,
                    "detector_start":part.detector_start,"detector_end":part.end,
                    "through_sequence":part.through_sequence,
                    "detector_request_id":part.detection.map(|d|d.request_id),
                    "detector_generation":part.detection.map(|d|d.generation_epoch),
                })
            })
            .collect::<Vec<_>>();
        json!({
            "source_id":self.clip.origin.session,"device_boot_id":self.clip.origin.boot,
            "generation_epoch":self.generation,"task_revision":self.task_revision,
            "format":"pcm_s16le","sample_rate_hz":SAMPLE_RATE_HZ,"channels":1,
            "time_base":"1/16000","sample_frames":offset,"intervals":intervals,
            "detector_calls":self.clip.detector_calls
        })
    }

    pub(crate) fn wav(&self) -> AudioResult<Vec<u8>> {
        let size = self.clip.bytes();
        ensure!(
            !self.cancel.is_cancelled() && (2..=MAX_CLIP_BYTES).contains(&size),
            "voice audio retired or invalid"
        );
        let mut wav = wav_envelope(size);
        for part in &self.clip.parts {
            ensure!(
                part.end > part.start && (part.end - part.start) * 2 == part.pcm.len() as u64,
                "inconsistent capture interval"
            );
            wav.extend_from_slice(&part.pcm);
        }
        let mut data = &wav[44..];
        for part in &self.clip.parts {
            data = data
                .strip_prefix(part.pcm.as_slice())
                .ok_or_else(|| anyhow::anyhow!("WAV payload changed"))?;
        }
        ensure!(
            data.is_empty() && !self.cancel.is_cancelled(),
            "invalid or retired voice audio"
        );
        Ok(wav)
    }

    #[cfg(test)]
    pub(crate) fn direct(input: &RecognizedVoiceInput, samples: &[i16]) -> Self {
        let channel = input.output.as_ref().unwrap().channel.clone();
        let pcm: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
        let budget = Arc::new(Semaphore::new(MAX_CLIP_BYTES));
        let permit = budget
            .clone()
            .try_acquire_many_owned(pcm.len() as u32)
            .unwrap();
        let clip = VoiceClip {
            origin: Arc::new(CaptureOrigin {
                session: input.session_id,
                boot: input.device_boot_id,
                owner: input.user_id.parse().unwrap(),
                channel,
                privacy: input.source_privacy_epoch,
                relationship: input.source_relationship_epoch,
                budget,
            }),
            parts: vec![ClipPart {
                detection: None,
                revision: 1,
                through_sequence: 0,
                detector_start: 0,
                start: 0,
                end: samples.len() as u64,
                pcm,
                _permit: permit,
            }],
            detector_calls: 0,
        };
        clip.bind(input, 1).unwrap()
    }
}

/// A complete, bounded mono PCM16LE clip at the device clock.
pub(super) fn wav_envelope(size: usize) -> Vec<u8> {
    let mut wav = Vec::with_capacity(44 + size);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + size as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&SAMPLE_RATE_HZ.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE_HZ * 2).to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&(size as u32).to_le_bytes());
    wav
}
