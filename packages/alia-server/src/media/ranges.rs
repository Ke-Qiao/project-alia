//! Consume local selectors once, after request replay and before queueing.
//! A selector is cleared only after replacing the original bytes.
use super::{MAX_ENCODED_BYTES, NativePart};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{sync::Arc, time::Duration};

mod pdf;
mod video;
pub(super) mod wav;

pub(crate) async fn select_ranges(mut parts: Arc<[NativePart]>) -> Result<Arc<[NativePart]>> {
    let unique = Arc::get_mut(&mut parts).context("parts already shared with a turn")?;
    tokio::time::timeout(Duration::from_secs(30), select(unique)).await??;
    Ok(parts)
}

async fn select(parts: &mut [NativePart]) -> Result<()> {
    let mut remaining = MAX_ENCODED_BYTES;
    for part in parts {
        let data = match part {
            NativePart::Text { .. } => continue,
            NativePart::Image { data, .. } | NativePart::Office { data, .. } => data,
            NativePart::Video {
                data,
                start_ms,
                end_ms,
            } => {
                if start_ms.is_some() || end_ms.is_some() {
                    let clip = video::interval(
                        &STANDARD.decode(&*data)?,
                        *start_ms,
                        *end_ms,
                        remaining / 4 * 3,
                    )
                    .await?;
                    *data = STANDARD.encode(clip);
                    *start_ms = None;
                    *end_ms = None;
                }
                data
            }
            NativePart::Audio {
                data,
                mime_type,
                start_ms,
                end_ms,
            } => {
                if start_ms.is_some() || end_ms.is_some() {
                    ensure!(mime_type == "audio/wav", "only PCM WAV supports intervals");
                    let clip = wav::interval(&STANDARD.decode(&*data)?, *start_ms, *end_ms)?;
                    *data = STANDARD.encode(clip);
                    *start_ms = None;
                    *end_ms = None;
                }
                data
            }
            NativePart::Document {
                data,
                start_page,
                end_page,
            } => {
                if start_page.is_some() || end_page.is_some() {
                    let pages = pdf::pages(
                        &STANDARD.decode(&*data)?,
                        start_page.unwrap_or(1),
                        *end_page,
                        remaining / 4 * 3,
                    )
                    .await?;
                    *data = STANDARD.encode(pages);
                    *start_page = None;
                    *end_page = None;
                }
                data
            }
        };
        remaining = remaining
            .checked_sub(data.len())
            .context("selected media exceeds limit")?;
    }
    Ok(())
}
