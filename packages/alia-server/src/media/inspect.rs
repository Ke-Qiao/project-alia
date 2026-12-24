//! Validate actual content before publishing a reference. Only return fields
//! derived from bounded parsing. Tags and document properties stay private.
use anyhow::{Result, bail, ensure};
use serde_json::Value;
use std::time::Duration;

pub(super) mod av;
mod pdf;
pub(super) mod process;

use super::MAX_RAW_BYTES;
const MAX_SECONDS: u64 = 60;

pub(crate) async fn inspect(mime: &str, bytes: &[u8]) -> Result<Value> {
    ensure!(
        (1..=MAX_RAW_BYTES).contains(&bytes.len()),
        "invalid upload size"
    );
    tokio::time::timeout(Duration::from_secs(15), async {
        match mime {
            "audio/wav" => super::ranges::wav::inspect(bytes),
            "video/mp4" => Ok(av::video(bytes).await?.metadata()),
            "audio/mpeg" => av::mp3(bytes).await,
            "image/png" | "image/jpeg" | "image/webp" => av::image(mime, bytes).await,
            "application/pdf" => pdf::inspect(bytes).await,
            super::office::DOCX | super::office::ODT => {
                let mime = mime.to_owned();
                let data = bytes.to_vec();
                tokio::task::spawn_blocking(move || super::office::inspect(&mime, &data)).await?
            }
            _ => bail!("unsupported native file type"),
        }
    })
    .await?
}

pub(super) fn check_audio(rate: u64, channels: u64, frames: u64) -> Result<()> {
    ensure!(
        (8_000..=48_000).contains(&rate)
            && (1..=2).contains(&channels)
            && (1..=rate * MAX_SECONDS).contains(&frames),
        "invalid audio format or sample budget"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
