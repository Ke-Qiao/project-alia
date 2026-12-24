//! Capture admission and resume share the Session mutex. Upload success is not
//! the capture clock: even queued frames must fence an older semantic decision.
use super::PlaybackSession;
use anyhow::{Result, ensure};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct CaptureControlBarrier(Arc<Mutex<Watermarks>>);
#[derive(Default)]
struct Watermarks {
    through: Option<u64>,
    speech: Option<u64>,
    retired: bool,
    duck_requested: bool,
    overlap: Option<Overlap>,
}

/// The device VAD also stays active through its silence hangover. Count
/// voiced audio only, on the capture clock, never inside a native callback.
#[derive(Default)]
struct Overlap {
    generation: u64,
    voiced: usize,
    quiet: usize,
}
impl Overlap {
    fn observe(&mut self, generation: u64, speech: bool, pcm: &[i16]) -> bool {
        const SAMPLES_PER_MS: usize = 16;
        const ATTACK: usize = 560 * SAMPLES_PER_MS;
        const RELEASE: usize = 100 * SAMPLES_PER_MS;
        if !speech || self.generation != generation || pcm.is_empty() {
            *self = Self {
                generation,
                ..Default::default()
            };
            if !speech || pcm.is_empty() {
                return false;
            }
        }
        for frame in pcm.chunks(10 * SAMPLES_PER_MS) {
            let power = frame.iter().map(|&s| i64::from(s).pow(2)).sum::<i64>();
            if power > 220 * 220 * frame.len() as i64 {
                self.quiet = 0;
                self.voiced = (self.voiced + frame.len()).min(ATTACK);
            } else {
                self.quiet = (self.quiet + frame.len()).min(RELEASE);
                if self.quiet == RELEASE {
                    self.voiced = 0;
                }
            }
        }
        self.voiced == ATTACK
    }
}
impl CaptureControlBarrier {
    pub(crate) fn is_current(&self) -> bool {
        self.0.lock().is_ok_and(|state| !state.retired)
    }
    pub(crate) fn new(duck_requested: bool) -> Self {
        Self(Arc::new(Mutex::new(Watermarks {
            duck_requested,
            ..Default::default()
        })))
    }
    pub(crate) fn enable_dialogue(&self) -> Result<()> {
        let mut clock = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("capture lock poisoned"))?;
        ensure!(!clock.retired, "capture owner retired");
        clock.overlap = clock.duck_requested.then(Overlap::default);
        Ok(())
    }
    pub(super) fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub(super) fn watermarks(&self) -> Result<(Option<u64>, Option<u64>)> {
        let state = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("capture lock poisoned"))?;
        ensure!(!state.retired, "capture owner has been retired");
        Ok((state.through, state.speech))
    }
    pub(super) fn mark_retired(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).retired = true;
    }
}
impl PlaybackSession {
    /// Local Live Stop, replacement and revocation close the old gate even if
    /// the network writer is blocked. Keep the original capture owner alive.
    /// Include a Begin already handed to gRPC whose Fence is still in flight.
    pub(crate) fn retire_live_turn(
        &self,
        capture: &CaptureControlBarrier,
        through_epoch: u64,
    ) -> Result<()> {
        let mut state = self.lock()?;
        let active = state
            .as_mut()
            .filter(|s| {
                s.capture
                    .as_ref()
                    .is_some_and(|owner| owner.same_owner(capture))
            })
            .ok_or_else(|| anyhow::anyhow!("live capture owner changed"))?;
        ensure!(
            active.scope.generation_epoch <= through_epoch,
            "unexpected Live output epoch"
        );
        let next = alia_core::delivery::VoiceScope {
            generation_epoch: through_epoch
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("Live epoch exhausted"))?,
            ..active.scope
        };
        let motion = self
            .output_fence
            .as_ref()
            .map_or(Ok(()), |sink| sink.fence_voice(&next));
        let audio = self.retire(active, "local Live turn retired");
        self.remember_retirement_error(active.scope, "motion", &motion);
        active.scope.generation_epoch = through_epoch;
        motion.and(audio)
    }

    /// `enqueue` must be a nonblocking local try_send. It runs after the real
    /// capture watermark changes, before releasing the resume admission mutex.
    pub fn accept_capture<T>(
        &self,
        capture: &CaptureControlBarrier,
        sequence: u64,
        speech: bool,
        enqueue: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.accept_capture_audio(capture, sequence, speech, &[], enqueue)
    }
    pub(crate) fn accept_capture_audio<T>(
        &self,
        capture: &CaptureControlBarrier,
        sequence: u64,
        speech: bool,
        pcm: &[i16],
        enqueue: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let mut state = self.lock()?;
        let active = state.as_mut().filter(|active| {
            active
                .capture
                .as_ref()
                .is_some_and(|owner| owner.same_owner(capture))
        });
        let result = (|| {
            ensure!(!self.shutdown.is_cancelled(), "playback runtime stopped");
            let mut clock = capture
                .0
                .lock()
                .map_err(|_| anyhow::anyhow!("capture lock poisoned"))?;
            ensure!(!clock.retired, "capture owner retired");
            ensure!(
                match clock.through {
                    None => sequence == 0,
                    Some(previous) => previous.checked_add(1) == Some(sequence),
                },
                "capture sequence lost continuity"
            );
            clock.through = Some(sequence);
            if speech {
                clock.speech = Some(sequence);
            }
            if let Some(owner) = active.as_ref()
                && let Some(control) = owner.control.as_ref()
            {
                use alia_core::playback_control::ControlPhase;
                // An expired output cannot return, but capture may admit a
                // genuinely new generation under the same continuous session.
                let phase = control.snapshot().phase;
                if phase != ControlPhase::Retired {
                    control.observe_capture(sequence, speech)?;
                    if let Some(overlap) = clock.overlap.as_mut() {
                        let ordinary_reply = phase == ControlPhase::Running
                            && owner
                                .registration
                                .as_ref()
                                .is_some_and(|r| r.binding.initiative_capture.is_none());
                        control.set_overlap(overlap.observe(
                            control.generation,
                            ordinary_reply && speech,
                            pcm,
                        ));
                    }
                }
            }
            enqueue()
        })();
        if result.is_err() {
            capture.mark_retired();
            if let Some(active) = active {
                self.retire(active, "capture continuity or upload ownership lost")?;
            }
        }
        result
    }
    /// Close only the Session owned by this actual capture handle. Wire scope
    /// equality alone cannot authorize cleanup after binding replacement.
    pub fn close_capture(&self, capture: &CaptureControlBarrier) -> Result<bool> {
        let mut state = self.lock()?;
        capture.mark_retired();
        if !state.as_ref().is_some_and(|active| {
            active
                .capture
                .as_ref()
                .is_some_and(|owner| owner.same_owner(capture))
        }) {
            return Ok(false);
        }
        let mut retired = state.take().expect("matching capture owner checked");
        let motion = self
            .output_fence
            .as_ref()
            .map_or(Ok(()), |sink| sink.close_voice(&retired.scope));
        let audio = self.retire(&mut retired, "voice capture owner closed");
        self.remember_retirement_error(retired.scope, "motion", &motion);
        motion.and(audio)?;
        Ok(true)
    }
    pub fn retire_capture(&self, capture: &CaptureControlBarrier) -> Result<()> {
        let mut state = self.lock()?;
        capture.mark_retired();
        if let Some(active) = state.as_mut().filter(|active| {
            active
                .capture
                .as_ref()
                .is_some_and(|owner| owner.same_owner(capture))
        }) {
            self.retire(active, "capture owner closed")?;
        }
        Ok(())
    }

    /// Call after the capture worker is joined. Original owner handles survive
    /// scope replacement; this observes native submission, not acoustic silence.
    pub async fn wait_capture_retired(&self, capture: &CaptureControlBarrier) -> Result<()> {
        let retired: Vec<_> = self
            .retired
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .filter(|owner| {
                owner
                    .capture
                    .as_ref()
                    .is_some_and(|original| original.same_owner(capture))
            })
            .cloned()
            .collect();
        tokio::time::timeout(std::time::Duration::from_millis(1500), async {
            for owner in retired {
                if let Some(error) = &owner.stop_error {
                    anyhow::bail!("original capture output retirement failed: {error}");
                }
                while !owner.quiescent() {
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| anyhow::anyhow!("original capture output writes did not settle"))?
    }
}
