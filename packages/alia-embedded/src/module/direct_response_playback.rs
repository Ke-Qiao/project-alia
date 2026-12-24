use std::fs::OpenOptions;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tracing::{debug, error, info};

use crate::module::audio_debug::AudioDebugRecorder;
use crate::module::context::{EventBus, ModuleEvent};
use crate::module::traits::{AudioPlaybackBackend, DirectResponseAction, DirectResponseEngine};

pub const MAX_DIRECT_RESPONSE_WAV_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_DIRECT_RESPONSE_WAV_SECONDS: u64 = 30;
const MIN_DIRECT_RESPONSE_SAMPLE_RATE: u32 = 8_000;
const MAX_DIRECT_RESPONSE_SAMPLE_RATE: u32 = 48_000;

pub async fn play_direct_response(
    action: DirectResponseAction,
    playback: Arc<dyn AudioPlaybackBackend>,
    event_bus: EventBus,
    audio_debug: AudioDebugRecorder,
) -> bool {
    if let Some(action_name) = action.action.as_deref() {
        info!(action = action_name, "direct response action matched");
    }

    let Some(audio_path) = action.audio_path.as_deref() else {
        if action.action.as_deref().is_some() {
            debug!(
                action = action.action.as_deref().unwrap_or("<unspecified>"),
                "direct response action has no local audio; continuing without playback"
            );
        } else {
            error!("direct response audio is not configured; continuing without playback");
        }
        return false;
    };

    match read_pcm16_wav(Path::new(audio_path)).await {
        Ok(wav) => {
            audio_debug.record_playback("direct-response", &wav.pcm, wav.sample_rate, 1);
            info!(
                audio = %audio_path,
                source_sample_rate = wav.sample_rate,
                source_channels = wav.source_channels,
                pcm_samples = wav.pcm.len(),
                "playing direct response audio"
            );
            event_bus.publish(ModuleEvent::PlaybackStarted {
                source: audio_path.to_string(),
            });
            if let Err(error) = playback.play(&wav.pcm, wav.sample_rate) {
                error!(error = %error, audio = %audio_path, "direct response playback failed");
                event_bus.publish(ModuleEvent::PlaybackFinished {
                    source: audio_path.to_string(),
                });
                false
            } else if let Some(duration) = pcm_duration(&wav.pcm, wav.sample_rate) {
                tokio::time::sleep(duration).await;
                event_bus.publish(ModuleEvent::PlaybackFinished {
                    source: audio_path.to_string(),
                });
                true
            } else {
                event_bus.publish(ModuleEvent::PlaybackFinished {
                    source: audio_path.to_string(),
                });
                true
            }
        }
        Err(error) => {
            error!(error = %error, audio = %audio_path, "failed to read direct response audio");
            false
        }
    }
}

pub async fn play_direct_response_action(
    action: &str,
    direct_response: Arc<dyn DirectResponseEngine>,
    playback: Arc<dyn AudioPlaybackBackend>,
    event_bus: EventBus,
    audio_debug: AudioDebugRecorder,
) -> bool {
    let Some(response) = direct_response.match_action(action) else {
        error!(
            action,
            "direct response is not configured; continuing without playback"
        );
        return false;
    };
    play_direct_response(response, playback, event_bus, audio_debug).await
}

pub async fn play_direct_response_action_or_keyword(
    action: &str,
    keyword: &str,
    direct_response: Arc<dyn DirectResponseEngine>,
    playback: Arc<dyn AudioPlaybackBackend>,
    event_bus: EventBus,
    audio_debug: AudioDebugRecorder,
) -> bool {
    let response = direct_response
        .match_action(action)
        .or_else(|| direct_response.match_keyword(keyword));
    let Some(response) = response else {
        error!(
            action,
            keyword, "direct response is not configured; continuing without playback"
        );
        return false;
    };
    play_direct_response(response, playback, event_bus, audio_debug).await
}

pub fn pcm_duration(pcm: &[i16], sample_rate: u32) -> Option<Duration> {
    if pcm.is_empty() || sample_rate == 0 {
        return None;
    }

    Some(Duration::from_secs_f64(
        pcm.len() as f64 / sample_rate as f64,
    ))
}

#[derive(Debug)]
pub struct DecodedPcmWav {
    pub pcm: Vec<i16>,
    pub sample_rate: u32,
    pub source_channels: u16,
}

async fn read_pcm16_wav(path: &Path) -> Result<DecodedPcmWav> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || read_pcm16_wav_blocking(&path))
        .await
        .context("joining WAV reader task")?
}

pub fn read_pcm16_wav_blocking(path: &Path) -> Result<DecodedPcmWav> {
    let data = read_regular_file_limited(path, MAX_DIRECT_RESPONSE_WAV_BYTES)
        .with_context(|| format!("reading WAV: {}", path.display()))?;
    decode_pcm16_wav(&data, path)
}

pub fn validate_direct_response_wav(data: &[u8]) -> Result<()> {
    parse_pcm16_wav(data, Path::new("<uploaded WAV>"))?;
    Ok(())
}

fn decode_pcm16_wav(data: &[u8], path: &Path) -> Result<DecodedPcmWav> {
    let layout = parse_pcm16_wav(data, path)?;
    let pcm_bytes = &data[layout.data_offset..layout.data_offset + layout.data_len];
    let samples: Vec<i16> = pcm_bytes
        .chunks_exact(2)
        .map(|chunk| i16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();

    if layout.channels == 1 {
        return Ok(DecodedPcmWav {
            pcm: samples,
            sample_rate: layout.sample_rate,
            source_channels: layout.channels,
        });
    }

    let mono = samples
        .chunks_exact(layout.channels as usize)
        .map(|frame| frame[0])
        .collect();
    Ok(DecodedPcmWav {
        pcm: mono,
        sample_rate: layout.sample_rate,
        source_channels: layout.channels,
    })
}

#[derive(Debug)]
struct PcmWavLayout {
    sample_rate: u32,
    channels: u16,
    data_offset: usize,
    data_len: usize,
}

fn parse_pcm16_wav(data: &[u8], path: &Path) -> Result<PcmWavLayout> {
    if data.len() > MAX_DIRECT_RESPONSE_WAV_BYTES {
        bail!(
            "{} exceeds the {} byte direct response WAV limit",
            path.display(),
            MAX_DIRECT_RESPONSE_WAV_BYTES
        );
    }
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        bail!("{} is not a RIFF/WAVE file", path.display());
    }

    let riff_size = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
    let riff_end = riff_size.checked_add(8).context("WAV RIFF size overflow")?;
    if riff_end != data.len() {
        bail!("invalid WAV RIFF size in {}", path.display());
    }

    let mut offset = 12;
    let mut sample_rate = None;
    let mut channels = None;
    let mut bits_per_sample = None;
    let mut audio_format = None;
    let mut pcm_bytes = None;

    let mut block_align = None;
    let mut byte_rate = None;
    let mut data_range = None;

    while offset + 8 <= riff_end {
        let id = &data[offset..offset + 4];
        let size = u32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as usize;
        offset += 8;
        let chunk_end = offset
            .checked_add(size)
            .context("WAV chunk size overflow")?;
        if chunk_end > riff_end {
            bail!("malformed WAV chunk in {}", path.display());
        }

        match id {
            b"fmt " => {
                if size < 16 {
                    bail!("invalid WAV fmt chunk in {}", path.display());
                }
                audio_format = Some(u16::from_le_bytes(
                    data[offset..offset + 2].try_into().unwrap(),
                ));
                channels = Some(u16::from_le_bytes(
                    data[offset + 2..offset + 4].try_into().unwrap(),
                ));
                sample_rate = Some(u32::from_le_bytes(
                    data[offset + 4..offset + 8].try_into().unwrap(),
                ));
                byte_rate = Some(u32::from_le_bytes(
                    data[offset + 8..offset + 12].try_into().unwrap(),
                ));
                block_align = Some(u16::from_le_bytes(
                    data[offset + 12..offset + 14].try_into().unwrap(),
                ));
                bits_per_sample = Some(u16::from_le_bytes(
                    data[offset + 14..offset + 16].try_into().unwrap(),
                ));
            }
            b"data" => {
                if data_range.is_some() {
                    bail!("multiple WAV data chunks in {}", path.display());
                }
                pcm_bytes = Some(&data[offset..chunk_end]);
                data_range = Some((offset, size));
            }
            _ => {}
        }

        offset = chunk_end
            .checked_add(size % 2)
            .context("WAV padding size overflow")?;
        if offset > riff_end {
            bail!("missing WAV chunk padding in {}", path.display());
        }
    }

    if offset != riff_end {
        bail!("trailing partial WAV chunk in {}", path.display());
    }

    if audio_format != Some(1) {
        bail!("{} must be PCM WAV", path.display());
    }
    if bits_per_sample != Some(16) {
        bail!("{} must be 16-bit PCM WAV", path.display());
    }

    let channels = channels.context("missing WAV channel count")?;
    let sample_rate = sample_rate.context("missing WAV sample rate")?;
    let pcm_bytes = pcm_bytes.context("missing WAV data chunk")?;
    let block_align = block_align.context("missing WAV block alignment")?;
    let byte_rate = byte_rate.context("missing WAV byte rate")?;
    if !(1..=2).contains(&channels) {
        bail!("{} must contain one or two audio channels", path.display());
    }
    if !(MIN_DIRECT_RESPONSE_SAMPLE_RATE..=MAX_DIRECT_RESPONSE_SAMPLE_RATE).contains(&sample_rate) {
        bail!(
            "{} sample rate must be between {} and {} Hz",
            path.display(),
            MIN_DIRECT_RESPONSE_SAMPLE_RATE,
            MAX_DIRECT_RESPONSE_SAMPLE_RATE
        );
    }
    let expected_block_align = channels * 2;
    if block_align != expected_block_align {
        bail!("invalid WAV block alignment in {}", path.display());
    }
    if byte_rate != sample_rate * u32::from(expected_block_align) {
        bail!("invalid WAV byte rate in {}", path.display());
    }
    if pcm_bytes.len() % usize::from(block_align) != 0 {
        bail!(
            "WAV data does not end on a frame boundary in {}",
            path.display()
        );
    }
    let frames = pcm_bytes.len() / usize::from(block_align);
    if frames as u64 > u64::from(sample_rate) * MAX_DIRECT_RESPONSE_WAV_SECONDS {
        bail!(
            "{} exceeds the {} second direct response WAV limit",
            path.display(),
            MAX_DIRECT_RESPONSE_WAV_SECONDS
        );
    }
    let (data_offset, data_len) = data_range.context("missing WAV data range")?;
    Ok(PcmWavLayout {
        sample_rate,
        channels,
        data_offset,
        data_len,
    })
}

fn read_regular_file_limited(path: &Path, max_bytes: usize) -> Result<Vec<u8>> {
    let link_metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("reading file metadata: {}", path.display()))?;
    if link_metadata.file_type().is_symlink() || !link_metadata.file_type().is_file() {
        bail!("{} must be a regular, non-symlink file", path.display());
    }

    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .with_context(|| format!("opening regular file: {}", path.display()))?;
    let metadata = file
        .metadata()
        .with_context(|| format!("reading opened file metadata: {}", path.display()))?;
    if !metadata.file_type().is_file() {
        bail!("{} must be a regular file", path.display());
    }
    if metadata.len() > max_bytes as u64 {
        bail!("{} exceeds the {} byte limit", path.display(), max_bytes);
    }

    let mut data = Vec::with_capacity(metadata.len() as usize);
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut data)
        .with_context(|| format!("reading regular file: {}", path.display()))?;
    if data.len() > max_bytes {
        bail!("{} exceeds the {} byte limit", path.display(), max_bytes);
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_wav(frames: usize, sample_rate: u32, channels: u16) -> Vec<u8> {
        let data_len = frames * usize::from(channels) * 2;
        let block_align = channels * 2;
        let mut wav = Vec::with_capacity(44 + data_len);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data_len as u32).to_le_bytes());
        wav.resize(44 + data_len, 0);
        wav
    }

    #[test]
    fn rejects_oversized_and_overlong_wav() {
        let oversized = vec![0; MAX_DIRECT_RESPONSE_WAV_BYTES + 1];
        assert!(validate_direct_response_wav(&oversized).is_err());

        let overlong = test_wav(
            8_000 * (MAX_DIRECT_RESPONSE_WAV_SECONDS as usize + 1),
            8_000,
            1,
        );
        assert!(validate_direct_response_wav(&overlong).is_err());
    }

    #[test]
    fn rejects_wav_with_incomplete_frame() {
        let mut wav = test_wav(2, 16_000, 2);
        wav.pop();
        let riff_size = (wav.len() - 8) as u32;
        wav[4..8].copy_from_slice(&riff_size.to_le_bytes());
        let data_size = (wav.len() - 44) as u32;
        wav[40..44].copy_from_slice(&data_size.to_le_bytes());
        assert!(validate_direct_response_wav(&wav).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn playback_reader_rejects_symlink_and_fifo_without_opening_them() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let wav_path = dir.path().join("audio.wav");
        std::fs::write(&wav_path, test_wav(1, 16_000, 1)).unwrap();

        let symlink_path = dir.path().join("linked.wav");
        symlink(&wav_path, &symlink_path).unwrap();
        assert!(read_pcm16_wav_blocking(&symlink_path).is_err());

        let fifo_path = dir.path().join("audio-fifo.wav");
        let fifo_path_c = CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
        // SAFETY: `fifo_path_c` is a valid, NUL-terminated path owned for the duration of the call.
        assert_eq!(unsafe { libc::mkfifo(fifo_path_c.as_ptr(), 0o600) }, 0);
        assert!(read_pcm16_wav_blocking(&fifo_path).is_err());
    }
}
