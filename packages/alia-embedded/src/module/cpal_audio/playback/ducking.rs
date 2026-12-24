//! A 40 ms linear ramp between unity and half amplitude (-6 dB). One
//! position per native frame keeps channels aligned and the mixed playback
//! reference exact. No changes to ownership, media cursors or system volume.
use super::AudioSubmission;

#[derive(Clone, Copy, Default)]
pub(super) struct VoiceLevel {
    generation: u64,
    position: i32,
    frames: i32,
}

impl VoiceLevel {
    pub(super) fn advance(&mut self, owner: &AudioSubmission, overlap: bool, count: usize) {
        if !overlap && self.position == 0 {
            return;
        }
        if self.generation != owner.generation || self.frames == 0 {
            self.generation = owner.generation;
            self.frames = (owner.backend.output_sample_rate_hz / 25).max(1) as i32;
            self.position = 0;
        }
        let delta = count.min(self.frames as usize) as i32;
        self.position = if overlap {
            (self.position + delta).min(self.frames)
        } else {
            (self.position - delta).max(0)
        };
    }

    pub(super) fn scale(&self, sample: i16) -> i16 {
        if self.position == 0 {
            return sample;
        }
        let total = self.frames * 2;
        (i32::from(sample) * (total - self.position) / total) as i16
    }
}
