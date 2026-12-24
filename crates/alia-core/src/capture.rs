//! Bounded model windows assembled from a continuous device sample clock.

use std::collections::VecDeque;
use std::time::SystemTime;

use crate::voice::{MAX_WINDOW_BYTES, PcmWindow, SAMPLE_RATE_HZ};

mod endpoint;

const PRE_ROLL_BYTES: usize = 9_600; // 300 ms.
// Silero qualifies the onset before marking a frame as speech. Keep enough
// history for a brief interjection followed by a more sustained correction.
const DIALOGUE_PRE_ROLL_BYTES: usize = SAMPLE_RATE_HZ as usize * 2;
const ENDPOINT_SAMPLES: u64 = 11_200; // 700 ms, an evaluation cadence, not turn completion.
const FIRST_CHECK_SAMPLES: u64 = 3_200; // 200 ms after device endpoint.
pub const MAX_FRAME_SAMPLES: usize = 1_600;

/// Immutable detector input and its half-open interval on the original
/// mono capture clock. The snapshot owns its samples across window reuse.
#[derive(Debug)]
pub struct CaptureSnapshot {
    pcm: PcmWindow,
    start: u64,
    revision: u64,
    through_sequence: u64,
}

impl CaptureSnapshot {
    pub fn pcm(&self) -> &PcmWindow {
        &self.pcm
    }

    pub fn frames(&self) -> std::ops::Range<u64> {
        self.start..self.start + self.pcm.as_bytes().len() as u64 / 2
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn through_sequence(&self) -> u64 {
        self.through_sequence
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CaptureError {
    #[error("capture sequence or sample clock is discontinuous")]
    Discontinuity,
    #[error("capture frame must contain 1..1600 complete PCM16 samples")]
    InvalidFrame,
    #[error("utterance exceeds the bounded 30 second model window")]
    WindowTooLong,
    #[error("capture clock exhausted")]
    ClockExhausted,
}

#[derive(Default)]
pub struct CaptureWindow {
    next_sequence: u64,
    next_sample: u64,
    revision: u64,
    silence_samples: u64,
    active: bool,
    audio_start: u64,
    audio: Vec<u8>,
    pre_roll: Vec<u8>,
    pre_roll_received: VecDeque<(usize, SystemTime)>,
    source_received_at: Option<SystemTime>,
    evaluated_revision: Option<u64>,
    extended_endpoint: bool,
    overflowed: bool,
    brief_speech: bool,
    evaluated_silence: u64,
    recheck_revision: Option<u64>,
    rechecked_revision: Option<u64>,
    last_received_at: Option<SystemTime>,
}

impl CaptureWindow {
    pub fn with_extended_endpoint(enabled: bool) -> Self {
        Self {
            extended_endpoint: enabled,
            ..Default::default()
        }
    }

    pub fn recheck_after_silence(&mut self) {
        self.recheck_revision = Some(self.revision);
    }

    /// The last snapshot had a measurable voiced span of at most one second.
    /// This only informs whether more context may be worth requesting.
    pub fn brief_speech(&self) -> bool {
        self.brief_speech && self.evaluated_revision == Some(self.revision)
    }

    /// `received_at` is supplied by the receiving host when it accepts the
    /// frame; a device-provided capture timestamp is not a trusted source time.
    pub fn push(
        &mut self,
        sequence: u64,
        sample_offset: u64,
        pcm: &[u8],
        speech: bool,
        received_at: SystemTime,
    ) -> Result<(), CaptureError> {
        if sequence != self.next_sequence || sample_offset != self.next_sample {
            return Err(CaptureError::Discontinuity);
        }
        if pcm.is_empty() || pcm.len() % 2 != 0 || pcm.len() > MAX_FRAME_SAMPLES * 2 {
            return Err(CaptureError::InvalidFrame);
        }
        let next_sequence = sequence
            .checked_add(1)
            .ok_or(CaptureError::ClockExhausted)?;
        let next_sample = sample_offset
            .checked_add(pcm.len() as u64 / 2)
            .ok_or(CaptureError::ClockExhausted)?;
        let revision = self
            .revision
            .checked_add(u64::from(speech))
            .ok_or(CaptureError::ClockExhausted)?;
        // Until the result returns, post-snapshot frames could belong to
        // either this utterance or the beginning of the next one.
        let after_snapshot = self.evaluated_revision == Some(self.revision);
        let full = self.active && next_sample - self.audio_start > (MAX_WINDOW_BYTES / 2) as u64;
        if full && speech && !self.extended_endpoint {
            return Err(CaptureError::WindowTooLong);
        }

        self.next_sequence = next_sequence;
        self.next_sample = next_sample;
        self.revision = revision;
        self.last_received_at = Some(received_at);
        if full && speech {
            // A missing pause must never be spliced out to fit a continuation.
            self.overflowed = true;
            self.audio = Vec::new();
            self.pre_roll.clear();
            self.pre_roll_received.clear();
        } else if !self.overflowed {
            if speech {
                if !self.active {
                    self.active = true;
                    self.audio_start = sample_offset - self.pre_roll.len() as u64 / 2;
                    self.source_received_at.get_or_insert(
                        self.pre_roll_received
                            .front()
                            .map_or(received_at, |(_, received_at)| *received_at),
                    );
                    self.audio = std::mem::take(&mut self.pre_roll);
                }
                self.pre_roll.clear();
                self.pre_roll_received.clear();
            }
            // Keep an uninterrupted source for a potential continuation.
            // A full window can still be evaluated after trailing silence.
            if self.active && !full {
                self.audio.extend_from_slice(pcm);
            }
        }
        if !self.overflowed && !speech && (!self.active || after_snapshot) {
            self.pre_roll.extend_from_slice(pcm);
            self.pre_roll_received.push_back((pcm.len(), received_at));
            let limit = if self.extended_endpoint {
                DIALOGUE_PRE_ROLL_BYTES
            } else {
                PRE_ROLL_BYTES
            };
            let excess = self.pre_roll.len().saturating_sub(limit);
            self.pre_roll.drain(..excess);
            let mut remaining = excess;
            while remaining > 0 {
                let (bytes, _) = self
                    .pre_roll_received
                    .front_mut()
                    .expect("retained PCM frame");
                let removed = remaining.min(*bytes);
                *bytes -= removed;
                remaining -= removed;
                if *bytes == 0 {
                    self.pre_roll_received.pop_front();
                }
            }
        }
        self.silence_samples = if speech {
            0
        } else {
            self.silence_samples.saturating_add(pcm.len() as u64 / 2)
        };
        Ok(())
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn through_sequence(&self) -> u64 {
        self.next_sequence.saturating_sub(1)
    }

    pub fn has_frames(&self) -> bool {
        self.next_sequence != 0
    }

    /// A pending utterance remains occupied even after silence or an Incomplete
    /// model result. Only its semantic owner may call finish_utterance.
    pub fn is_idle(&self) -> bool {
        self.source_received_at.is_none()
    }

    /// Host receive time, absent until the first continuous frame is accepted.
    pub fn last_received_at(&self) -> Option<SystemTime> {
        self.last_received_at
    }

    /// Trusted receiver time of the first frame retained in this utterance.
    /// Partial pre-roll trimming retains that frame's original receiver time;
    /// model snapshots, retries and continued speech never refresh it.
    pub fn source_received_at(&self) -> Option<SystemTime> {
        self.source_received_at
    }

    /// No usable boundary before the model limit. Wait for the user to yield,
    /// then have the session ask for a shorter restatement without running ASR.
    pub fn needs_restatement(&self) -> bool {
        self.overflowed && self.silence_samples >= ENDPOINT_SAMPLES
    }

    /// The caller retained the snapshot of a long, incomplete phrase at a
    /// real pause. Keep its original source time and block other admissions.
    pub fn split_at_pause(&mut self) -> bool {
        if !self.extended_endpoint
            || self.overflowed
            || self.evaluated_revision != Some(self.revision)
            || self.audio.len() < MAX_WINDOW_BYTES / 2
        {
            return false;
        }
        self.active = false;
        self.audio = Vec::new();
        self.evaluated_revision = None;
        self.recheck_revision = None;
        self.rechecked_revision = None;
        true
    }

    /// A requested second look uses additional observed silence, at most once per revision.
    pub fn take_ready(&mut self) -> Option<CaptureSnapshot> {
        if !self.active || self.overflowed || self.silence_samples < FIRST_CHECK_SAMPLES {
            return None;
        }
        let recheck = self.extended_endpoint
            && self.recheck_revision == Some(self.revision)
            && self.rechecked_revision != Some(self.revision)
            && self.silence_samples >= self.evaluated_silence.saturating_add(ENDPOINT_SAMPLES);
        if self.evaluated_revision == Some(self.revision) && !recheck {
            return None;
        }
        // Keep the original audio intact for a continuation. A requested
        // second look uses more captured context than the first.
        let (view, brief) = if self.extended_endpoint {
            endpoint::snapshot(
                &self.audio,
                self.silence_samples >= ENDPOINT_SAMPLES,
                recheck,
            )?
        } else if self.silence_samples >= ENDPOINT_SAMPLES {
            (0..self.audio.len(), false)
        } else {
            return None;
        };
        let start = self.audio_start + view.start as u64 / 2;
        let pcm = PcmWindow::new(self.audio[view].to_vec(), SAMPLE_RATE_HZ, 1).ok()?;
        self.pre_roll.clear();
        self.pre_roll_received.clear();
        self.brief_speech = brief;
        if recheck {
            self.rechecked_revision = Some(self.revision);
        } else {
            self.evaluated_silence = self.silence_samples;
        }
        self.evaluated_revision = Some(self.revision);
        Some(CaptureSnapshot {
            pcm,
            start,
            revision: self.revision,
            through_sequence: self.through_sequence(),
        })
    }

    pub fn finish_utterance(&mut self) {
        // Keep only capture received *after* the accepted snapshot. VAD
        // confirmation of the next word may still be in flight.
        if self.evaluated_revision != Some(self.revision) || self.overflowed {
            self.pre_roll.clear();
            self.pre_roll_received.clear();
        }
        self.active = false;
        self.audio = Vec::new();
        self.source_received_at = None;
        self.silence_samples = 0;
        self.overflowed = false;
        self.brief_speech = false;
        self.evaluated_silence = 0;
        self.evaluated_revision = None;
        self.recheck_revision = None;
        self.rechecked_revision = None;
    }

    /// Admission was rejected before model execution; a bounded scheduler may
    /// retry the latest window without manufacturing another speech revision.
    pub fn retry_after_busy(&mut self) {
        if self.rechecked_revision == Some(self.revision) {
            // Retry the rejected review itself, with its wider context.
            self.rechecked_revision = None;
        } else {
            self.evaluated_revision = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(window: &mut CaptureWindow, speech: bool) {
        window
            .push(
                window.next_sequence,
                window.next_sample,
                &[0; 3200],
                speech,
                SystemTime::UNIX_EPOCH
                    + std::time::Duration::from_millis(window.next_sequence * 100),
            )
            .unwrap();
    }

    #[test]
    fn correction_recheck_requires_more_silence_and_does_not_loop() {
        let mut window = CaptureWindow::with_extended_endpoint(true);
        frame(&mut window, true);
        for _ in 0..7 {
            frame(&mut window, false);
        }
        let first = window.take_ready().unwrap();
        window.recheck_after_silence();
        for _ in 0..6 {
            frame(&mut window, false);
            assert!(window.take_ready().is_none());
        }
        frame(&mut window, false);
        assert_eq!(
            window.take_ready().unwrap().pcm().duration_ms(),
            first.pcm().duration_ms() + 700
        );
        window.recheck_after_silence();
        for _ in 0..10 {
            frame(&mut window, false);
            assert!(window.take_ready().is_none());
        }
    }

    #[test]
    fn continuous_silence_is_bounded_and_cannot_trigger_inference() {
        let mut window = CaptureWindow::default();
        for _ in 0..10_000 {
            frame(&mut window, false);
        }
        assert_eq!(window.pre_roll.len(), PRE_ROLL_BYTES);
        assert!(window.take_ready().is_none());
        frame(&mut window, true);
        for _ in 0..7 {
            frame(&mut window, false);
        }
        assert_eq!(window.take_ready().unwrap().pcm().duration_ms(), 1_100);
        for _ in 0..10_000 {
            frame(&mut window, false);
        }
        assert!(window.take_ready().is_none());
        assert_eq!(window.audio.len(), MAX_WINDOW_BYTES);
    }

    #[test]
    fn continued_speech_extends_the_same_window_and_changes_revision() {
        let mut window = CaptureWindow::default();
        frame(&mut window, true);
        for _ in 0..7 {
            frame(&mut window, false);
        }
        let first = window.take_ready().unwrap();
        let revision = window.revision();
        frame(&mut window, true);
        for _ in 0..7 {
            frame(&mut window, false);
        }
        assert!(window.take_ready().unwrap().pcm().duration_ms() > first.pcm().duration_ms());
        assert!(window.revision() > revision);
        window.finish_utterance();
        frame(&mut window, true);
        assert_eq!(window.audio.len(), 3200);
    }

    #[test]
    fn idle_snapshot_requires_semantic_completion_and_preserves_frame_time() {
        let mut window = CaptureWindow::default();
        assert!(window.is_idle());
        assert_eq!(window.last_received_at(), None);
        let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(10);
        window.push(0, 0, &[0; 3200], true, at).unwrap();
        for n in 1..=7 {
            window.push(n, n * 1600, &[0; 3200], false, at).unwrap();
        }
        assert!(window.take_ready().is_some());
        assert!(!window.is_idle());
        window.finish_utterance();
        assert!(window.is_idle());
        assert_eq!(window.last_received_at(), Some(at));
        assert!(
            window
                .push(100, 0, &[0; 2], false, SystemTime::now())
                .is_err()
        );
        assert_eq!(window.last_received_at(), Some(at));
    }

    #[test]
    fn gaps_overlong_input_and_bad_frame_sizes_are_rejected() {
        let mut window = CaptureWindow::default();
        assert_eq!(
            window.push(1, 0, &[0; 2], true, SystemTime::UNIX_EPOCH),
            Err(CaptureError::Discontinuity)
        );
        assert_eq!(
            window.push(0, 0, &[0; 3], true, SystemTime::UNIX_EPOCH),
            Err(CaptureError::InvalidFrame)
        );
        assert_eq!(
            window.push(0, 1, &[0; 2], true, SystemTime::UNIX_EPOCH),
            Err(CaptureError::Discontinuity)
        );
        for _ in 0..300 {
            frame(&mut window, true);
        }
        assert_eq!(
            window.push(300, 480_000, &[0; 2], true, SystemTime::UNIX_EPOCH),
            Err(CaptureError::WindowTooLong)
        );
        assert_eq!(window.audio.len(), MAX_WINDOW_BYTES);
    }
    #[test]
    fn retained_frame_time_survives_partial_trim_snapshots_and_busy_retries() {
        let mut window = CaptureWindow::default();
        let at = |seconds| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        for (sequence, bytes) in [(0, 3200), (1, 3200), (2, 3200), (3, 1600)] {
            window
                .push(
                    sequence,
                    window.next_sample,
                    &vec![0; bytes],
                    false,
                    at(sequence),
                )
                .unwrap();
        }
        // Half the first frame remains in pre-roll. Its original acceptance
        // time must survive rather than being replaced by the speech frame time.
        window
            .push(4, window.next_sample, &[0; 3200], true, at(4))
            .unwrap();
        assert_eq!(window.source_received_at(), Some(at(0)));
        for _ in 0..7 {
            frame(&mut window, false);
        }
        assert!(window.take_ready().is_some());
        window.retry_after_busy();
        assert!(window.take_ready().is_some());
        frame(&mut window, true);
        for _ in 0..7 {
            frame(&mut window, false);
        }
        assert!(window.take_ready().is_some());
        assert_eq!(window.source_received_at(), Some(at(0)));
        window.finish_utterance();
        assert_eq!(window.source_received_at(), None);
        window
            .push(
                window.next_sequence,
                window.next_sample,
                &[0; 3200],
                true,
                at(100),
            )
            .unwrap();
        assert_eq!(window.source_received_at(), Some(at(100)));
    }

    #[test]
    fn discarded_pre_roll_times_are_bounded_and_do_not_date_a_later_utterance() {
        let mut window = CaptureWindow::default();
        for _ in 0..10_000 {
            frame(&mut window, false);
        }
        assert_eq!(window.pre_roll_received.len(), 3);
        assert_eq!(window.source_received_at(), None);
        frame(&mut window, true);
        assert_eq!(
            window.source_received_at(),
            Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(999_700))
        );
        assert!(window.pre_roll_received.is_empty());
        assert_eq!(
            window.push(
                window.next_sequence + 1,
                window.next_sample,
                &[0; 2],
                true,
                SystemTime::UNIX_EPOCH
            ),
            Err(CaptureError::Discontinuity)
        );
        assert_eq!(
            window.source_received_at(),
            Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(999_700))
        );
    }
}

#[cfg(test)]
mod dialogue_tests {
    use super::*;
    use std::time::Duration;

    fn push(window: &mut CaptureWindow, speech: bool, level: i16) {
        let pcm = level.to_le_bytes().repeat(MAX_FRAME_SAMPLES);
        window
            .push(
                window.next_sequence,
                window.next_sample,
                &pcm,
                speech,
                SystemTime::UNIX_EPOCH + Duration::from_millis(window.next_sequence * 100),
            )
            .unwrap();
    }

    #[test]
    fn use_silence_inside_vad_hangover_only_for_first_dialogue_snapshot() {
        for conversational in [false, true] {
            let mut window = CaptureWindow::with_extended_endpoint(conversational);
            for _ in 0..10 {
                push(&mut window, false, 0);
            }
            for _ in 0..4 {
                push(&mut window, true, 2000);
            }
            for _ in 0..7 {
                push(&mut window, true, 0);
                assert!(window.take_ready().is_none(), "voice flag still active");
            }
            push(&mut window, false, 0);
            assert!(window.take_ready().is_none());
            push(&mut window, false, 0);
            if conversational {
                let snapshot = window.take_ready().unwrap();
                assert_eq!(snapshot.pcm().duration_ms(), 150 + 400 + 300);
                assert_eq!(snapshot.frames(), 13_600..27_200);
                assert_eq!(snapshot.revision(), 11);
                assert_eq!(snapshot.through_sequence(), 22);
                assert_eq!(
                    &snapshot.pcm().as_bytes()[150 * 32..550 * 32],
                    &2000i16.to_le_bytes().repeat(6400)
                );
                assert_eq!(window.audio.len(), 2300 * 32);
                assert_eq!(window.source_received_at(), Some(SystemTime::UNIX_EPOCH));
                assert!(window.take_ready().is_none());
                window.recheck_after_silence();
                for _ in 0..6 {
                    push(&mut window, false, 0);
                    assert!(window.take_ready().is_none());
                }
                push(&mut window, false, 0);
                let wider = window.take_ready().unwrap();
                assert_eq!(wider.pcm().duration_ms(), 300 + 400 + 700);
                assert_eq!(wider.frames(), 11_200..33_600);
                assert_eq!(wider.revision(), snapshot.revision());
                assert!(window.brief_speech());
                assert_eq!(window.audio.len(), 3000 * 32);
                window.retry_after_busy();
                assert_eq!(
                    window.take_ready().unwrap().pcm().as_bytes(),
                    wider.pcm().as_bytes()
                );
                assert!(window.take_ready().is_none());
            } else {
                assert!(window.take_ready().is_none());
                for _ in 0..5 {
                    push(&mut window, false, 0);
                }
                assert_eq!(window.take_ready().unwrap().pcm().duration_ms(), 2100);
            }
        }
    }

    #[test]
    fn uncertain_audio_or_short_gap_cannot_open_the_early_path() {
        for (voice, tail) in [(0, 0), (1000, 850), (1000, 0)] {
            let mut window = CaptureWindow::with_extended_endpoint(true);
            for _ in 0..10 {
                push(&mut window, true, voice);
            }
            for _ in 0..6 {
                push(&mut window, false, tail);
                assert!(window.take_ready().is_none());
            }
            push(&mut window, false, tail);
            let view = window.take_ready().unwrap();
            assert_eq!(
                view.pcm().duration_ms(),
                if voice == 1000 && tail == 0 {
                    1300
                } else {
                    1700
                }
            );
            assert_eq!(window.audio.len(), 1700 * 32);
        }
    }

    #[test]
    fn speech_start_arriving_during_a_completed_detection_belongs_to_the_next_turn() {
        let mut window = CaptureWindow::with_extended_endpoint(true);
        push(&mut window, true, 2000);
        for _ in 0..7 {
            push(&mut window, false, 0);
        }
        let first = window.take_ready().unwrap();
        assert_eq!(first.pcm().duration_ms(), 400);
        let next_start = SystemTime::UNIX_EPOCH + Duration::from_millis(800);
        for _ in 0..3 {
            // PCM from the following turn, before device VAD confirmation.
            push(&mut window, false, 1234);
        }
        window.finish_utterance();
        assert!(window.is_idle() && window.source_received_at().is_none());
        push(&mut window, true, 2345);
        assert_eq!(window.source_received_at(), Some(next_start));
        for _ in 0..7 {
            push(&mut window, false, 0);
        }
        let second = window.take_ready().unwrap();
        assert_eq!(second.pcm().duration_ms(), 700);
        assert_eq!(
            &second.pcm().as_bytes()[..300 * 32],
            &1234i16.to_le_bytes().repeat(3 * MAX_FRAME_SAMPLES)
        );
    }

    #[test]
    fn a_late_continuation_keeps_the_audio_before_vad_confirmation() {
        let mut window = CaptureWindow::with_extended_endpoint(true);
        push(&mut window, true, 1600);
        for _ in 0..7 {
            push(&mut window, false, 0);
        }
        let first = window.take_ready().unwrap();
        for _ in 0..40 {
            push(&mut window, false, 0);
        }
        assert!(window.take_ready().is_none());
        let onset = 1234i16;
        for _ in 0..3 {
            push(&mut window, false, onset);
        }
        push(&mut window, true, 2200);
        for _ in 0..7 {
            push(&mut window, false, 0);
        }
        let next = window.take_ready().unwrap();
        assert_eq!(first.frames(), 0..6400);
        assert_eq!(next.frames(), 0..(52 + 3) * 1600);
        let prior = next
            .pcm()
            .as_bytes()
            .chunks_exact(2)
            .filter(|sample| *sample == onset.to_le_bytes())
            .count();
        assert_eq!(prior, 3 * MAX_FRAME_SAMPLES);
        assert_eq!(window.source_received_at(), Some(SystemTime::UNIX_EPOCH));
    }

    #[test]
    fn p3_01_never_delete_a_long_pause_to_fit_the_window() {
        let mut window = CaptureWindow::with_extended_endpoint(true);
        push(&mut window, true, 1600);
        for _ in 0..7 {
            push(&mut window, false, 0);
        }
        let first = window.take_ready().unwrap();
        for _ in 0..400 {
            push(&mut window, false, 0);
        }
        push(&mut window, true, 2200);
        for _ in 0..7 {
            push(&mut window, false, 0);
        }
        assert!(window.needs_restatement() && window.take_ready().is_none());
        assert!(window.revision() > first.revision());
        assert_eq!(window.audio.capacity(), 0);
        window.finish_utterance();
        assert!(window.is_idle());
    }

    #[test]
    fn split_only_after_a_real_pause_and_keep_original_source_time() {
        let mut window = CaptureWindow::with_extended_endpoint(true);
        for _ in 0..170 {
            push(&mut window, true, 2400);
        }
        assert!(!window.split_at_pause());
        for _ in 0..7 {
            push(&mut window, false, 0);
        }
        assert!(window.take_ready().is_some());
        assert!(window.split_at_pause());
        for _ in 0..20 {
            push(&mut window, false, 0);
        }
        assert!(window.take_ready().is_none());
        assert!(!window.is_idle());
        assert!(window.pre_roll.len() <= DIALOGUE_PRE_ROLL_BYTES);
        for _ in 0..170 {
            push(&mut window, true, 2000);
        }
        for _ in 0..7 {
            push(&mut window, false, 0);
        }
        let view = window.take_ready().unwrap();
        assert!(!window.needs_restatement());
        assert!(view.pcm().duration_ms() >= 17_000 && view.pcm().duration_ms() < 19_000);
        assert_eq!(window.source_received_at(), Some(SystemTime::UNIX_EPOCH));
        window.finish_utterance();
        assert!(window.is_idle());
    }

    #[test]
    fn too_long_drops_the_entire_turn_not_the_clock_or_next_turn() {
        let mut window = CaptureWindow::with_extended_endpoint(true);
        for _ in 0..620 {
            push(&mut window, true, 950);
            assert!(window.audio.len() <= MAX_WINDOW_BYTES);
            assert!(!window.needs_restatement());
        }
        assert_eq!(window.revision(), 620);
        assert!(!window.is_idle());
        assert!(window.audio.is_empty());
        for _ in 0..6 {
            push(&mut window, false, 0);
            assert!(!window.needs_restatement());
        }
        push(&mut window, false, 0);
        assert!(window.needs_restatement());
        assert!(window.take_ready().is_none());
        assert_eq!(
            window.push(628, window.next_sample, &[0; 4], false, SystemTime::now()),
            Err(CaptureError::Discontinuity)
        );
        assert_eq!(
            window.push(627, window.next_sample, &[0; 3], false, SystemTime::now()),
            Err(CaptureError::InvalidFrame)
        );
        window.finish_utterance();
        assert!(window.is_idle());
        push(&mut window, true, 999);
        for _ in 0..7 {
            push(&mut window, false, 0);
        }
        assert!(!window.needs_restatement());
        assert_eq!(window.through_sequence(), 634);
        let view = window.take_ready().unwrap();
        assert_eq!(
            &view.pcm().as_bytes()[..3200],
            &999i16.to_le_bytes().repeat(1600)
        );
    }

    #[test]
    fn exact_limit_allows_silence_without_losing_a_speech_sample() {
        let mut window = CaptureWindow::with_extended_endpoint(true);
        for _ in 0..300 {
            push(&mut window, true, 800);
        }
        for _ in 0..7 {
            push(&mut window, false, 0);
        }
        assert!(!window.needs_restatement());
        assert_eq!(
            window.take_ready().unwrap().pcm().as_bytes().len(),
            MAX_WINDOW_BYTES
        );
    }
}
