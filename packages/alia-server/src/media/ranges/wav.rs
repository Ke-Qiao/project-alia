//! Rewrap complete interleaved PCM frames. Never copy other RIFF chunks
//! (a LIST, cue, or a second data chunk could disclose unselected content).
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

fn word(field: &[u8]) -> u32 {
    u32::from_le_bytes(field.try_into().expect("four-byte WAV field"))
}

fn short(field: &[u8]) -> u16 {
    u16::from_le_bytes(field.try_into().expect("two-byte WAV field"))
}

struct Pcm<'a> {
    format: &'a [u8],
    samples: &'a [u8],
    rate: u32,
    channels: u16,
    align: u16,
    frames: u64,
}

fn parse(file: &[u8]) -> Result<Pcm<'_>> {
    ensure!(
        file.len() >= 12
            && &file[..4] == b"RIFF"
            && &file[8..12] == b"WAVE"
            && word(&file[4..8]) as usize == file.len() - 8,
        "invalid WAV header"
    );
    let mut chunks = &file[12..];
    let mut count = 0;
    let (mut format, mut samples) = (None, None);
    while !chunks.is_empty() {
        count += 1;
        ensure!(count <= 128, "too many WAV chunks");
        ensure!(chunks.len() >= 8, "short WAV chunk");
        let kind = &chunks[..4];
        let len = word(&chunks[4..8]) as usize;
        chunks = &chunks[8..];
        let chunk = chunks.get(..len).context("truncated WAV chunk")?;
        match kind {
            b"fmt " => {
                ensure!(
                    format.is_none() && (len == 16 || (len == 18 && chunk[16..] == [0, 0])),
                    "invalid WAV format"
                );
                format = Some(&chunk[..16]);
            }
            b"data" => {
                ensure!(format.is_some() && samples.is_none(), "ambiguous WAV data");
                samples = Some(chunk);
            }
            _ => (),
        }
        chunks = chunks
            .get(len..)
            .and_then(|rest| rest.get(len % 2..))
            .context("missing WAV padding")?;
    }
    let format = format.context("missing WAV format")?;
    let samples = samples.context("missing WAV data")?;
    let channels = short(&format[2..4]);
    let rate = word(&format[4..8]);
    let align = short(&format[12..14]);
    let bits = short(&format[14..16]);
    ensure!(
        short(&format[..2]) == 1
            && matches!(bits, 8 | 16 | 24 | 32)
            && channels > 0
            && channels.checked_mul(bits / 8) == Some(align)
            && rate > 0
            && rate.checked_mul(u32::from(align)) == Some(word(&format[8..12]))
            && samples.len().is_multiple_of(usize::from(align)),
        "invalid PCM layout"
    );
    let frames = samples.len() as u64 / u64::from(align);
    crate::media::inspect::check_audio(u64::from(rate), u64::from(channels), frames)?;
    Ok(Pcm {
        format,
        samples,
        rate,
        channels,
        align,
        frames,
    })
}

pub(in crate::media) fn inspect(file: &[u8]) -> Result<Value> {
    let Pcm {
        format,
        rate,
        channels,
        frames,
        ..
    } = parse(file)?;
    Ok(
        json!({"container":"wav","audio_codec":"pcm","sample_rate":rate,
        "channels":channels,"sample_frames":frames,"bits_per_sample":short(&format[14..16]),
        "audio_track":0,"time_base":format!("1/{rate}"),"start_pts":0,
        "duration_ms":(frames*1000).div_ceil(u64::from(rate))}),
    )
}

pub(super) fn interval(file: &[u8], start: Option<u32>, end: Option<u32>) -> Result<Vec<u8>> {
    let Pcm {
        format,
        samples,
        rate,
        align,
        frames,
        ..
    } = parse(file)?;
    // Include precisely those frame timestamps in [start, end), even at 44.1 kHz.
    let frame = |ms: u32| (u64::from(ms) * u64::from(rate)).div_ceil(1000);
    let from = frame(start.unwrap_or(0));
    let to = end.map(frame).unwrap_or(frames);
    ensure!(from < to && to <= frames, "interval exceeds WAV duration");
    let payload = &samples[from as usize * usize::from(align)..to as usize * usize::from(align)];
    let size = payload.len().next_multiple_of(2);
    let mut clip = Vec::with_capacity(44 + size);
    clip.extend_from_slice(b"RIFF");
    clip.extend_from_slice(&(36 + size as u32).to_le_bytes());
    clip.extend_from_slice(b"WAVEfmt \x10\0\0\0");
    clip.extend_from_slice(format);
    clip.extend_from_slice(b"data");
    clip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    clip.extend_from_slice(payload);
    clip.resize(44 + size, 0);
    Ok(clip)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stereo() -> Vec<u8> {
        let mut file = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0".to_vec();
        file.extend_from_slice(&44100_u32.to_le_bytes());
        file.extend_from_slice(&176400_u32.to_le_bytes());
        file.extend_from_slice(b"\x04\0\x10\0LIST\x03\0\0\0XYZ\0data");
        file.extend_from_slice(&400_u32.to_le_bytes());
        for n in 0..100_u16 {
            file.extend_from_slice(&n.to_le_bytes());
            file.extend_from_slice(&(!n).to_le_bytes());
        }
        let size = file.len() as u32 - 8;
        file[4..8].copy_from_slice(&size.to_le_bytes());
        file
    }

    #[test]
    fn p1_wav_fractional_frame_boundaries_keep_only_authorized_interleaved_samples() {
        let file = stereo();
        let first = interval(&file, None, Some(1)).unwrap();
        let last = interval(&file, Some(1), None).unwrap();
        assert!(first[44..] == file[56..56 + 45 * 4]);
        assert!(last[44..] == file[56 + 45 * 4..]);
        assert!(interval(&file, None, Some(3)).is_err());
        assert!(interval(&file, Some(u32::MAX), None).is_err());
        assert!(interval(&file[..file.len() - 1], None, Some(1)).is_err());
        assert!(!first.windows(3).any(|w| w == b"XYZ"));
        let mut invalid = file;
        invalid[32] = 0;
        assert!(interval(&invalid, None, Some(1)).is_err());
    }
}
