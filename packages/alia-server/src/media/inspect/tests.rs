use super::{
    MAX_RAW_BYTES, inspect,
    process::{command, filter},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, write::ZlibEncoder};
use std::io::Write;

const VIDEO: &[u8] = include_bytes!("../../../tests/fixtures/av-probe.mp4");
const PDF: &[u8] = include_bytes!("../../../tests/fixtures/native-probe.pdf");

async fn generate(args: &[&str]) -> Vec<u8> {
    let mut cmd = command("ffmpeg").unwrap();
    cmd.args(["-nostdin", "-v", "error"]).args(args).arg("fd:");
    filter(cmd, &[], MAX_RAW_BYTES).await.unwrap()
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], payload: &[u8]| {
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(payload);
        file.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        file.extend_from_slice(kind);
        file.extend_from_slice(payload);
        file.extend_from_slice(&crc.sum().to_be_bytes());
    };
    let mut header = width.to_be_bytes().to_vec();
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[1, 0, 0, 0, 0]);
    chunk(b"IHDR", &header);
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(&vec![0; ((width.div_ceil(8) + 1) * height) as usize])
        .unwrap();
    chunk(b"IDAT", &encoder.finish().unwrap());
    chunk(b"IEND", &[]);
    file
}

#[tokio::test]
async fn p2_04_still_images_must_decode_and_respect_pixel_and_side_limits() {
    let mut bytes = png(8192, 2048);
    let image = inspect("image/png", &bytes).await.unwrap();
    assert_eq!(image["pixels"], 16_777_216);
    assert!(inspect("image/jpeg", &bytes).await.is_err());
    assert!(inspect("image/png", &png(8192, 2049)).await.is_err());
    assert!(inspect("image/png", &png(8193, 1)).await.is_err());
    bytes[36] ^= 1;
    assert!(inspect("image/png", &bytes).await.is_err());
    let jpeg = generate(&[
        "-f",
        "lavfi",
        "-i",
        "color=black:size=16x16",
        "-frames:v",
        "1",
        "-f",
        "mjpeg",
    ])
    .await;
    assert_eq!(inspect("image/jpeg", &jpeg).await.unwrap()["height"], 16);
    let webp = STANDARD
        .decode("UklGRhoAAABXRUJQVlA4TA4AAAAvAAAAAAcQEf0PRET/Aw==")
        .unwrap();
    assert_eq!(inspect("image/webp", &webp).await.unwrap()["width"], 1);
    assert!(
        inspect("image/webp", &webp[..webp.len() - 1])
            .await
            .is_err()
    );
}

fn wav(rate: u32, samples: usize) -> Vec<u8> {
    let len = samples.next_multiple_of(2);
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&(36 + len as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(b"\x01\0\x08\0data");
    bytes.extend_from_slice(&(samples as u32).to_le_bytes());
    bytes.resize(44 + len, 0);
    bytes
}

#[tokio::test]
async fn p2_04_audio_duration_raw_size_and_unsupported_formats() {
    let mut max = wav(48_000, MAX_RAW_BYTES - 44);
    assert!(inspect("audio/wav", &max).await.is_ok());
    max.push(0);
    assert!(
        inspect("audio/wav", &max)
            .await
            .unwrap_err()
            .to_string()
            .contains("upload size")
    );
    assert_eq!(
        inspect("audio/wav", &wav(8000, 480000)).await.unwrap()["duration_ms"],
        60000
    );
    assert!(inspect("audio/wav", &wav(8000, 480001)).await.is_err());
    assert!(inspect("audio/wav", &wav(7999, 100)).await.is_err());
    assert!(inspect("audio/wav", &wav(48_001, 100)).await.is_err());
    let mp3 = generate(&[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=800:sample_rate=16000:duration=1",
        "-c:a",
        "libmp3lame",
        "-f",
        "mp3",
    ])
    .await;
    let audio = inspect("audio/mpeg", &mp3).await.unwrap();
    assert!(inspect("audio/mpeg", &mp3[..mp3.len() - 1]).await.is_err());
    assert_eq!(audio["sample_frames"], 16_000);
    assert_eq!(audio["channels"], 1);
    assert!(inspect("audio/mpeg", b"ID3").await.is_err());
    for mime in [
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "application/vnd.oasis.opendocument.spreadsheet",
        "application/pdf",
    ] {
        assert!(inspect(mime, b"PK\x03\x04").await.is_err());
    }
}

#[tokio::test]
async fn p2_04_probe_requires_one_video_one_audio_and_complete_container() {
    let stats = inspect("video/mp4", VIDEO).await.unwrap();
    assert_eq!(stats["video_stream_index"], 0);
    assert_eq!(stats["audio_stream_index"], 1);
    assert_eq!(stats["time_base"], "1/16384");
    assert_eq!(stats["audio_time_base"], "1/8000");
    assert_eq!(stats["sample_frames"], 8000);
    assert_eq!(stats["duration_ms"], 1000);
    assert!(
        inspect("video/mp4", &VIDEO[..VIDEO.len() - 1])
            .await
            .is_err()
    );
    let silent = generate(&[
        "-f",
        "lavfi",
        "-i",
        "color=s=16x16:r=1:d=1",
        "-c:v",
        "libx264",
        "-f",
        "mp4",
    ])
    .await;
    assert!(inspect("video/mp4", &silent).await.is_err());
    let excess = generate(&[
        "-f",
        "lavfi",
        "-i",
        "color=s=16x16:r=1:d=61",
        "-f",
        "lavfi",
        "-i",
        "anullsrc=r=8000:cl=mono:d=1",
        "-c:v",
        "libx264",
        "-c:a",
        "aac",
        "-f",
        "mp4",
    ])
    .await;
    assert!(
        inspect("video/mp4", &excess)
            .await
            .unwrap_err()
            .to_string()
            .contains("duration")
    );
    let mut corrupt = VIDEO.to_vec();
    corrupt[1569..1573].fill(255);
    assert!(inspect("video/mp4", &corrupt).await.is_err());
}

#[tokio::test]
async fn p2_04_document_must_be_parseable_only_safe_metadata_returned() {
    let stats = inspect("application/pdf", PDF).await.unwrap();
    assert_eq!(stats["pages"], 1);
    assert_eq!(stats["container"], "pdf");
    assert!(
        inspect("application/pdf", &PDF[..PDF.len() - 8])
            .await
            .is_err()
    );
}
