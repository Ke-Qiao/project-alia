//! Each authorized Begin owns a distinct microphone bus. The native worker is
//! stopped and joined before any successor can subscribe, even on cancellation.
use super::super::duplex::CaptureClock;
use super::*;
use crate::module::{
    context::{AudioBus, AudioFrame},
    traits::{AudioCaptureBackend, WakeWordEngine, WakeWordSource},
};
use uuid::Uuid;

impl LiveTurn {
    pub(super) fn audio(&self, frame: AudioFrame, clock: &mut CaptureClock) -> Result<()> {
        clock.accept(&frame)?;
        let mut s = self.current(true)?;
        ensure!(s.status.microphone, "Live microphone revoked");
        ensure!(frame.pcm.len() <= 3200, "Live microphone batch too large");
        let now = Instant::now();
        let start = s.origin.context("Live clock unavailable")?;
        let observed = now.duration_since(start).as_micros() as u64;
        let origin = *s.audio_origin.get_or_insert(observed);
        let drift = observed.abs_diff(origin + s.status.audio_samples * 1_000_000 / 16_000);
        s.status.max_audio_drift_us = s.status.max_audio_drift_us.max(drift);
        ensure!(drift <= 100_000, "Live microphone clock gap");
        for pcm in frame.pcm.chunks(1600) {
            let cursor = s.status.audio_samples;
            ensure!(
                cursor + pcm.len() as u64 <= 60 * 16_000,
                "Live microphone duration exceeded"
            );
            let event = Event::Audio(LiveAudio {
                sample_offset: cursor,
                pcm_s16le: pcm16_to_le_bytes(pcm),
            });
            self.shared.push(&mut s, event, now)?;
            s.status.audio_samples += pcm.len() as u64;
            s.supplied = true;
        }
        Ok(())
    }
}

pub(super) async fn run(
    shared: Arc<Shared>,
    boot: Uuid,
    backend: Option<Arc<dyn AudioCaptureBackend>>,
    keywords: Option<Arc<dyn WakeWordEngine>>,
) -> Result<()> {
    let mut changes = shared.mic.subscribe();
    loop {
        if shared.cancel.is_cancelled() {
            return Ok(());
        }
        let id = *changes.borrow_and_update();
        let Some(Microphone { id, local }) = id else {
            tokio::select! {
                _ = shared.cancel.cancelled() => return Ok(()),
                result = changes.changed() => { result?; continue; }
            }
        };
        let turn = LiveTurn {
            shared: shared.clone(),
            id,
        };
        let device = backend.clone().context("no Live microphone configured")?;
        let bus = AudioBus::with_boot(32, boot);
        let mut audio = bus.subscribe();
        let opener = device.clone();
        let owner = turn.clone();
        let input = bus.clone();
        let detector = keywords.clone().filter(|_| local);
        if let Some(kws) = &detector {
            kws.reset()?;
        }
        let started = tokio::task::spawn_blocking(move || {
            if !owner
                .current(false)
                .is_ok_and(|s| s.status.microphone && s.ended == local)
            {
                return Ok(false);
            }
            opener.start_capture(&input)?;
            ensure!(opener.is_available(), "Live microphone unavailable");
            Ok::<_, anyhow::Error>(true)
        })
        .await
        .context("joining Live microphone startup");
        let result = async {
            if !started?? {
                return Ok(());
            }
            {
                let mut state = shared.lock();
                state.status.recording = !local;
                state.status.listening = local;
            }
            let mut clock = CaptureClock::default();
            let stopped = bus.capture_stopped().unwrap_or_default();
            loop {
                tokio::select! {
                    biased;
                    _ = shared.cancel.cancelled() => break,
                    _ = changes.changed() => break,
                    _ = stopped.cancelled() => bail!("Live microphone stopped"),
                    frame = audio.recv() => {
                        let frame = frame?;
                        if let Some(kws) = &detector {
                            if turn.current(false).is_err() { break; }
                            clock.accept(&frame)?;
                            if let Some(event) = kws.detect(&frame.pcm)
                                && event.source == WakeWordSource::Local
                                && matches!(event.keyword.as_str(), "等一下" | "继续" | "停")
                            {
                                // The original turn checks authority again after detection.
                                let _ = turn.command(&event.keyword);
                            }
                        } else if let Err(error) = turn.audio(frame, &mut clock) {
                            if turn.current(true).is_err() { break; }
                            return Err(error);
                        }
                    }
                }
            }
            Ok(())
        }
        .await;
        if result.is_err() {
            shared.lock().status.audio_gaps += 1;
            shared.cancel.cancel();
        }
        let stopped = tokio::task::spawn_blocking(move || device.stop_capture()).await?;
        {
            let mut state = shared.lock();
            state.status.recording = false;
            state.status.listening = false;
        }
        if let Some(kws) = detector {
            kws.reset()?;
        }
        stopped?;
        result?;
    }
}
