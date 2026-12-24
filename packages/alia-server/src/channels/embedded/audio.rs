use crate::modules::delivery::audio::MAX_PCM_PAYLOAD_BYTES;
use crate::modules::delivery::transport::{AudioFormat, AudioPayload};

pub fn normalize_embedded_playback_payload(audio: AudioPayload) -> anyhow::Result<AudioPayload> {
    anyhow::ensure!(
        audio.data.len() <= MAX_PCM_PAYLOAD_BYTES,
        "decoder input exceeds 2 MiB"
    );
    if audio.format == AudioFormat::Wav {
        crate::modules::delivery::audio::pcm16_wav(&audio.data)?;
    }
    let mut decoder = super::playback::PcmDecoder::default();
    let samples = decoder.push(audio.clone())?;
    decoder.finish()?;
    Ok(AudioPayload {
        source: audio.source,
        data: audio.data.derived_pcm(samples)?,
        sample_rate: decoder.spec.expect("finished decoder").0,
        channels: 1,
        format: AudioFormat::Pcm16,
    })
}

pub fn pcm16_to_le_bytes(pcm: &[i16]) -> Vec<u8> {
    pcm.iter().flat_map(|sample| sample.to_le_bytes()).collect()
}

pub fn pcm16le_bytes_to_samples(bytes: &[u8]) -> anyhow::Result<Vec<i16>> {
    if bytes.len() % 2 != 0 {
        anyhow::bail!("PCM16LE byte payload must have even length");
    }

    Ok(bytes
        .chunks_exact(2)
        .map(|chunk| i16::from_le_bytes([chunk[0], chunk[1]]))
        .collect())
}
