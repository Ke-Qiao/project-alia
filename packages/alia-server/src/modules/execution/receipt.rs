//! The adapter can supply typed content, but cannot mint a durable media
//! reference. The worker creates references only after checking the actual bytes.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::types::{Completion, MAX_RECEIPT_BYTES};
use crate::providers::adapter::{ToolContentPart, ToolImageMimeType, ToolPresentation, ToolResult};

pub(super) const MAX_IMAGE_BYTES: usize = 512 * 1024;
pub(super) const MAX_IMAGES: usize = 4;
pub(super) const MAX_PARTS: usize = 129;

pub(super) struct Image {
    pub id: Uuid,
    pub ordinal: i32,
    pub mime: ToolImageMimeType,
    pub bytes: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum StoredPart {
    Text {
        text: String,
    },
    Json {
        value: Value,
    },
    Image {
        media_id: Uuid,
        mime_type: ToolImageMimeType,
        digest: String,
    },
}

pub(super) fn unavailable(call_id: &str, status: &str) -> Completion {
    Completion::Succeeded {
        receipt: json!({
            "call_id":call_id,"success":true,"output":{},
            "presentation_status":status,"display":null
        }),
    }
}

pub(super) fn check_image(data: &str) -> Result<Vec<u8>, &'static str> {
    if data.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
        return Err("image_too_large");
    }
    let bytes = STANDARD.decode(data).map_err(|_| "invalid_image")?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("image_too_large");
    }
    Ok(bytes)
}

async fn split(
    presentation: ToolPresentation,
) -> Result<(Vec<StoredPart>, Vec<Image>), &'static str> {
    let parts = presentation.into_parts();
    if !(1..=MAX_PARTS).contains(&parts.len()) {
        return Err("invalid_part_count");
    }
    let mut stored = Vec::with_capacity(parts.len());
    let mut images = Vec::new();
    for (index, part) in parts.into_iter().enumerate() {
        stored.push(match part {
            ToolContentPart::Text { text } => StoredPart::Text { text },
            ToolContentPart::Json { value } => StoredPart::Json { value },
            ToolContentPart::ImageBase64 { data, mime_type } => {
                if images.len() >= MAX_IMAGES {
                    return Err("too_many_images");
                }
                let bytes = check_image(&data)?;
                crate::media::inspect::inspect(mime_type.as_str(), &bytes)
                    .await
                    .map_err(|_| "invalid_image")?;
                let media_id = Uuid::new_v4();
                let digest = format!("{:x}", Sha256::digest(&bytes));
                images.push(Image {
                    id: media_id,
                    ordinal: index as i32,
                    mime: mime_type,
                    bytes,
                });
                StoredPart::Image {
                    media_id,
                    mime_type,
                    digest,
                }
            }
        });
    }
    Ok((stored, images))
}

// PostgreSQL JSONB rejects the null code point. A literal backslash followed
// by "u0000" in a tool's text is valid and must round-trip unchanged.
fn contains_nul(value: &Value) -> bool {
    match value {
        Value::Object(map) => map
            .iter()
            .any(|(key, v)| key.contains('\0') || contains_nul(v)),
        Value::Array(items) => items.iter().any(contains_nul),
        Value::String(text) => text.contains('\0'),
        _ => false,
    }
}

/// Preserve the known outcome even if its optional content cannot be published.
/// Charge the full JSON envelope, including escapes, status and references.
pub(super) async fn prepare(
    mut result: ToolResult,
    call_id: &str,
    definitive_failure: bool,
) -> (Completion, Vec<Image>) {
    if !result.call_id.is_empty() && result.call_id != call_id {
        return (
            Completion::Unknown {
                reason: "adapter call ID mismatch; reconcile the original execution".into(),
            },
            vec![],
        );
    }
    result.call_id = call_id.to_owned();
    let presentation = result.presentation.take();
    let mut images = vec![];
    let mut receipt = json!(result);
    let outcome = if result.success {
        if let Some(presentation) = presentation {
            let prepared =
                tokio::time::timeout(std::time::Duration::from_secs(3), split(presentation))
                    .await
                    .unwrap_or(Err("media_validation_timeout"));
            match prepared {
                Ok((parts, media)) => {
                    receipt["presentation"] = json!(parts);
                    images = media;
                }
                Err(status) => receipt["presentation_status"] = status.into(),
            }
        }
        Completion::Succeeded { receipt }
    } else if definitive_failure {
        Completion::Failed { evidence: receipt }
    } else {
        Completion::Unknown {
            reason: "adapter reported failure without evidence of non-execution".into(),
        }
    };
    let encoded = serde_json::to_vec(&outcome).expect("JSON receipt serializes");
    let status = if encoded.len() > MAX_RECEIPT_BYTES {
        "metadata_too_large"
    } else if match &outcome {
        Completion::Succeeded { receipt } => contains_nul(receipt),
        Completion::Failed { evidence } => contains_nul(evidence),
        Completion::Unknown { .. } => false,
    } {
        "invalid_metadata"
    } else {
        return (outcome, images);
    };
    let compact = if result.success {
        unavailable(call_id, status)
    } else {
        Completion::Failed {
            evidence: json!({"call_id":call_id, "presentation_status":status}),
        }
    };
    (compact, vec![])
}

#[cfg(test)]
pub(crate) fn png(size: usize) -> Vec<u8> {
    // One synthetic, decodable pixel and a private ancillary chunk. Construct
    // a valid image of the exact desired size, including its final CRC.
    let mut png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=").unwrap();
    let padding = size - png.len() - 12;
    let end = png.split_off(png.len() - 12);
    png.extend((padding as u32).to_be_bytes());
    let start = png.len();
    png.extend_from_slice(b"alIa");
    png.resize(png.len() + padding, 0x5a);
    let mut crc = flate2::Crc::new();
    crc.update(&png[start..]);
    png.extend(crc.sum().to_be_bytes());
    png.extend(end);
    assert_eq!(png.len(), size);
    png
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(output: Value) -> ToolResult {
        ToolResult {
            call_id: String::new(),
            success: true,
            output,
            display: None,
            presentation: None,
        }
    }

    #[tokio::test]
    async fn p2_05_size_charges_the_complete_escaped_envelope_including_status() {
        let measure = |v: &Completion| serde_json::to_vec(v).unwrap().len();
        let payload = |n| adapter(json!({"message": format!("\n\"{}", "s".repeat(n))}));
        let base = prepare(payload(0), "call", false).await.0;
        let available = MAX_RECEIPT_BYTES - measure(&base);
        let exact = prepare(payload(available), "call", false).await.0;
        assert_eq!(measure(&exact), MAX_RECEIPT_BYTES);
        let over = prepare(payload(available + 1), "call", false).await.0;
        assert_eq!(over, unavailable("call", "metadata_too_large"));
        assert!(measure(&over) < MAX_RECEIPT_BYTES);
        assert_eq!(
            prepare(adapter(json!({"body":"\0"})), "call", false)
                .await
                .0,
            unavailable("call", "invalid_metadata")
        );
        let literal = prepare(adapter(json!({"body":r"\u0000"})), "call", false)
            .await
            .0;
        assert_eq!(json!(literal)["receipt"]["output"]["body"], r"\u0000");
        let mut mismatch = adapter(json!({}));
        mismatch.call_id = "unrelated".into();
        assert!(matches!(
            prepare(mismatch, "call", false).await.0,
            Completion::Unknown { .. }
        ));
        eprintln!(
            "P2-05 completion_limit={} exact=accepted plus_one=metadata_too_large compact={} mismatched_call=unknown",
            measure(&exact),
            measure(&over)
        );
    }

    #[tokio::test]
    async fn p2_05_validates_image_bytes_and_mime_before_issuing_references() {
        let prepare_image = async |bytes: Vec<u8>, mime| {
            let mut result = adapter(json!({}));
            result.presentation = Some(
                ToolPresentation::parts(vec![ToolContentPart::image_base64(
                    STANDARD.encode(bytes),
                    mime,
                )])
                .unwrap(),
            );
            let (completion, images) = prepare(result, "call", false).await;
            let Completion::Succeeded { receipt } = completion else {
                panic!("lost execution fact")
            };
            (receipt, images)
        };
        let (receipt, images) = prepare_image(png(MAX_IMAGE_BYTES), ToolImageMimeType::Png).await;
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].bytes.len(), MAX_IMAGE_BYTES);
        assert_eq!(receipt["presentation"][0]["media_id"], json!(images[0].id));
        for (bytes, mime, status) in [
            (
                png(MAX_IMAGE_BYTES + 1),
                ToolImageMimeType::Png,
                "image_too_large",
            ),
            (png(256), ToolImageMimeType::Jpeg, "invalid_image"),
            (vec![1, 2, 3], ToolImageMimeType::Png, "invalid_image"),
        ] {
            let (receipt, images) = prepare_image(bytes, mime).await;
            assert!(images.is_empty());
            assert_eq!(receipt["presentation_status"], status);
            assert!(receipt.get("presentation").is_none());
        }
        eprintln!(
            "P2-05 raw_limit={} plus_one=image_too_large fake_mime=denied corrupt=denied",
            MAX_IMAGE_BYTES
        );
    }
}
