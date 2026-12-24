use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

use crate::config::{AudioConfig, PlaybackLimits};

pub const AUDIO_VOLUME_STATE_KEY: &str = "audio_volume";
pub const MIN_AUDIO_VOLUME: f32 = 0.0;
pub const MAX_AUDIO_VOLUME: f32 = 8.0;

const VOLUME_SCALE: f32 = 1_000.0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct AudioVolumeConfig {
    #[serde(default = "default_audio_volume")]
    pub capture_volume: f32,
    #[serde(default = "default_audio_volume")]
    pub playback_volume: f32,
}

impl AudioVolumeConfig {
    pub fn from_audio_config(config: &AudioConfig) -> Self {
        Self {
            capture_volume: config.capture_volume,
            playback_volume: config.playback_volume,
        }
        .sanitized()
    }

    pub fn sanitized(self) -> Self {
        Self {
            capture_volume: sanitize_volume(self.capture_volume),
            playback_volume: sanitize_volume(self.playback_volume),
        }
    }
}

impl Default for AudioVolumeConfig {
    fn default() -> Self {
        Self {
            capture_volume: default_audio_volume(),
            playback_volume: default_audio_volume(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AudioVolumeState {
    capture_milli: Arc<AtomicU32>,
    playback_milli: Arc<AtomicU32>,
    playback_ceiling: u32,
}

impl AudioVolumeState {
    pub fn new(config: AudioVolumeConfig) -> Self {
        Self::with_limits(config, PlaybackLimits::default())
    }

    pub fn with_limits(config: AudioVolumeConfig, limits: PlaybackLimits) -> Self {
        // Round the ceiling down, never above the local limit. Malformed
        // settings and explicit mute fail closed even after SQLite restore.
        let ceiling = if limits.muted
            || !limits.max_gain.is_finite()
            || (limits.night_mode && !limits.night_max_gain.is_finite())
        {
            0.0
        } else if limits.night_mode {
            limits.max_gain.min(limits.night_max_gain)
        } else {
            limits.max_gain
        };
        let playback_ceiling = (ceiling.clamp(0.0, MAX_AUDIO_VOLUME) * VOLUME_SCALE).floor() as u32;
        let config = config.sanitized();
        Self {
            capture_milli: Arc::new(AtomicU32::new(volume_to_milli(config.capture_volume))),
            playback_milli: Arc::new(AtomicU32::new(
                volume_to_milli(config.playback_volume).min(playback_ceiling),
            )),
            playback_ceiling,
        }
    }

    pub fn get(&self) -> AudioVolumeConfig {
        AudioVolumeConfig {
            capture_volume: milli_to_volume(self.capture_milli.load(Ordering::Relaxed)),
            playback_volume: milli_to_volume(self.playback_milli.load(Ordering::Relaxed)),
        }
    }

    pub fn set(&self, config: AudioVolumeConfig) -> AudioVolumeConfig {
        let config = config.sanitized();
        self.capture_milli
            .store(volume_to_milli(config.capture_volume), Ordering::Relaxed);
        self.playback_milli.store(
            volume_to_milli(config.playback_volume).min(self.playback_ceiling),
            Ordering::Release,
        );
        self.get()
    }

    pub fn capture_volume(&self) -> f32 {
        milli_to_volume(self.capture_milli.load(Ordering::Relaxed))
    }

    pub fn playback_volume(&self) -> f32 {
        milli_to_volume(self.playback_milli.load(Ordering::Acquire))
    }
}

pub fn default_audio_volume() -> f32 {
    1.0
}

pub fn sanitize_volume(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_AUDIO_VOLUME, MAX_AUDIO_VOLUME)
    } else {
        default_audio_volume()
    }
}

pub fn apply_gain_in_place(pcm: &mut [i16], gain: f32) {
    let gain = sanitize_volume(gain);
    if (gain - 1.0).abs() < f32::EPSILON {
        return;
    }

    for sample in pcm {
        let scaled = (*sample as f32 * gain).round();
        *sample = scaled.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
    }
}

fn volume_to_milli(value: f32) -> u32 {
    (sanitize_volume(value) * VOLUME_SCALE).round() as u32
}

fn milli_to_volume(value: u32) -> f32 {
    sanitize_volume(value as f32 / VOLUME_SCALE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_playback_limits_apply_to_restored_gain_live_updates_and_rendered_samples() {
        let restored = AudioVolumeConfig {
            playback_volume: 7.0,
            ..Default::default()
        };
        let mut limits = PlaybackLimits {
            max_gain: 0.6009,
            ..Default::default()
        };
        for (night, muted, expected) in [(false, false, 600), (true, false, 250), (true, true, 0)] {
            limits.night_mode = night;
            limits.muted = muted;
            let state = AudioVolumeState::with_limits(restored, limits);
            let backend = state.clone();
            assert_eq!(state.playback_volume(), expected as f32 / 1000.0);
            let changed = state.set(AudioVolumeConfig {
                playback_volume: 99.0,
                ..restored
            });
            assert_eq!(changed.playback_volume, backend.playback_volume());
            let mut rendered = [1000, -1000];
            apply_gain_in_place(&mut rendered, backend.playback_volume());
            assert_eq!(rendered, [expected, -expected]);
            state.set(AudioVolumeConfig {
                playback_volume: 0.0,
                ..restored
            });
            assert_eq!(backend.playback_volume(), 0.0);
        }
        limits.muted = false;
        limits.max_gain = f32::NAN;
        assert_eq!(
            AudioVolumeState::with_limits(restored, limits).playback_volume(),
            0.0
        );
    }
}
