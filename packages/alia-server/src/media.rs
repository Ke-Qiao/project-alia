//! Browser references are locators. Only the server creates native payloads,
//! after checking the complete ordered intent against the frozen model binding.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{future::Future, sync::Arc};
use uuid::Uuid;

pub(crate) mod inspect;
pub(crate) mod office;
mod ranges;
pub(crate) mod store;
pub use store::sweep as reclaim_expired;
mod turn;
pub(crate) use turn::{Access, bind_history, prior_media, prior_parts, recheck, with_access};

const MAX_ENCODED_BYTES: usize = 3 * 1024 * 1024;
pub(crate) const MAX_RAW_BYTES: usize = MAX_ENCODED_BYTES / 4 * 3;

#[derive(Deserialize, Serialize, utoipa::ToSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputPart {
    Text {
        text: String,
    },
    Media {
        media_id: Uuid,
        start_ms: Option<u32>,
        end_ms: Option<u32>,
        audio_track: Option<u32>,
        start_page: Option<u32>,
        end_page: Option<u32>,
        sheet: Option<String>,
    },
}

impl InputPart {
    pub(crate) fn id(&self) -> Option<Uuid> {
        match self {
            Self::Text { .. } => None,
            Self::Media { media_id, .. } => Some(*media_id),
        }
    }
}

/// Already authorized transport input. Never deserialize this from a request,
/// serialize it to a trace, or keep it in a conversation record.
pub(crate) enum NativePart {
    Text {
        text: String,
    },
    Image {
        mime_type: String,
        data: String,
    },
    Video {
        data: String,
        start_ms: Option<u32>,
        end_ms: Option<u32>,
    },
    Audio {
        mime_type: String,
        data: String,
        start_ms: Option<u32>,
        end_ms: Option<u32>,
    },
    Office {
        mime_type: String,
        data: String,
    },
    Document {
        data: String,
        start_page: Option<u32>,
        end_page: Option<u32>,
    },
}

#[derive(Deserialize, Serialize, utoipa::ToSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HistoryPart {
    Text {
        text: String,
    },
    Image {
        media_id: Uuid,
        mime_type: String,
        available: bool,
        derived: bool,
    },
    Video {
        media_id: Uuid,
        mime_type: String,
        available: bool,
        derived: bool,
        audio_track: u32,
        start_ms: Option<u32>,
        end_ms: Option<u32>,
    },
    Audio {
        media_id: Uuid,
        mime_type: String,
        available: bool,
        derived: bool,
        start_ms: Option<u32>,
        end_ms: Option<u32>,
    },
    Document {
        media_id: Uuid,
        mime_type: String,
        available: bool,
        derived: bool,
        start_page: Option<u32>,
        end_page: Option<u32>,
    },
}

impl HistoryPart {
    pub(crate) fn reference(&self) -> Option<(Uuid, bool)> {
        match self {
            Self::Text { .. } => None,
            Self::Image {
                media_id, derived, ..
            }
            | Self::Video {
                media_id, derived, ..
            }
            | Self::Audio {
                media_id, derived, ..
            }
            | Self::Document {
                media_id, derived, ..
            } => Some((*media_id, *derived)),
        }
    }

    pub(crate) fn refresh(&mut self, visible: &std::collections::HashSet<Uuid>) {
        match self {
            Self::Text { .. } => (),
            Self::Image {
                media_id,
                available,
                ..
            }
            | Self::Video {
                media_id,
                available,
                ..
            }
            | Self::Audio {
                media_id,
                available,
                ..
            }
            | Self::Document {
                media_id,
                available,
                ..
            } => *available = visible.contains(media_id),
        }
    }
}

pub(crate) fn validate_intent(parts: &[InputPart]) -> Result<String> {
    ensure!((1..=16).contains(&parts.len()), "expected 1 to 16 parts");
    let mut texts = Vec::new();
    let mut meaningful = false;
    for part in parts {
        match part {
            InputPart::Text { text } => {
                ensure!(!text.contains('\0'), "invalid text part");
                meaningful |= !text.trim().is_empty();
                texts.push(text.as_str());
            }
            InputPart::Media { media_id, .. } => {
                ensure!(!media_id.is_nil(), "invalid media reference");
                meaningful = true;
            }
        }
    }
    ensure!(meaningful, "empty message");
    let text = texts.join("\n");
    ensure!(
        text.chars().count() <= 16000,
        "text exceeds 16000 characters"
    );
    Ok(text)
}

pub(crate) fn has_media(parts: &[NativePart]) -> bool {
    parts
        .iter()
        .any(|part| !matches!(part, NativePart::Text { .. }))
}

pub(crate) fn project_text(parts: &[NativePart]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            NativePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

tokio::task_local! {
    static PARTS: Option<Arc<[NativePart]>>;
}

pub(crate) async fn with_parts<T>(parts: Arc<[NativePart]>, future: impl Future<Output = T>) -> T {
    let attach = !matches!(parts.as_ref(), [] | [NativePart::Text { .. }]);
    PARTS.scope(attach.then_some(parts), future).await
}

pub(crate) fn current_parts() -> Option<Arc<[NativePart]>> {
    PARTS.try_with(Clone::clone).ok().flatten()
}

fn fingerprint(value: &impl Serialize) -> String {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, value).expect("infallible digest writer");
    format!("{:x}", hash.finalize())
}

pub(crate) fn target(binding: &crate::deployment::ModelBinding) -> String {
    fingerprint(&(
        binding.version,
        &binding.profile,
        &binding.protocol,
        &binding.endpoint,
        &binding.model,
        &binding.credential_env,
        &binding.combinations,
    ))
}

pub(crate) fn destination(
    snapshot: &crate::deployment::DeploymentSnapshot,
    binding: &crate::deployment::ModelBinding,
) -> String {
    // The selector can narrow incidental capabilities (e.g. streaming).
    // Identity is the originally authorized deployment of this generation.
    let published = snapshot
        .models
        .get(&binding.profile)
        .filter(|model| model.generation == binding.generation)
        .map_or(binding, |model| model.as_ref());
    fingerprint(&(
        &binding.profile,
        snapshot.media_revision(&binding.profile),
        &binding.protocol,
        &binding.endpoint,
        &binding.model,
        &binding.credential_env,
        &published.combinations,
    ))
}

/// A media grant is limited to the immutable transports on the published
/// media path. Text-only branches and background profiles cannot consume it.
pub(crate) fn recipients(snapshot: &crate::deployment::DeploymentSnapshot) -> Vec<String> {
    let Some(graph) = &snapshot.graph else {
        return vec![destination(snapshot, &snapshot.conversation)];
    };
    let mut targets = graph
        .bindings
        .iter()
        .filter(|(kind, _)| {
            matches!(
                kind.as_str(),
                "native" | "transcribe" | "describe_image" | "describe_video"
            )
        })
        .flat_map(|(_, binding)| &binding.candidates)
        .filter_map(|id| snapshot.models.get(id))
        .map(|model| destination(snapshot, model))
        .collect::<Vec<_>>();
    targets.sort();
    targets.dedup();
    targets
}

/// Converted text goes only to an explicitly connected summarizer. These
/// grants never authorize a model to receive original bytes.
pub(crate) fn summarizers(snapshot: &crate::deployment::DeploymentSnapshot) -> Vec<String> {
    snapshot
        .graph
        .as_ref()
        .and_then(|g| g.bindings.get("summarize"))
        .into_iter()
        .flat_map(|b| &b.candidates)
        .filter_map(|id| snapshot.models.get(id))
        .map(|model| destination(snapshot, model))
        .collect()
}

/// The original versioned key remains valid only for its own generation.
/// New objects also retain the exact approved recipients across edits to
/// unrelated graph nodes, soft preferences and saved-only profiles.
pub(crate) fn media_grants(snapshot: &crate::deployment::DeploymentSnapshot) -> Vec<String> {
    let mut grants = recipients(snapshot);
    grants.push(target(&snapshot.conversation));
    grants
}

pub(crate) fn check_native_ranges(parts: &[NativePart]) -> Result<()> {
    for part in parts {
        match part {
            NativePart::Audio {
                start_ms, end_ms, ..
            }
            | NativePart::Video {
                start_ms, end_ms, ..
            } => ensure!(
                start_ms.is_none() && end_ms.is_none(),
                "unprocessed time interval"
            ),
            NativePart::Document {
                start_page,
                end_page,
                ..
            } => ensure!(
                start_page.is_none() && end_page.is_none(),
                "unprocessed page interval"
            ),
            _ => (),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn p1_part_scope_is_nested_and_cleared_after_the_turn() {
        let outer = Arc::from([NativePart::Document {
            start_page: None,
            end_page: None,
            data: String::new(),
        }]);
        let inner = Arc::from([NativePart::Text {
            text: "single".into(),
        }]);
        with_parts(outer, async {
            assert!(has_media(&current_parts().unwrap()));
            with_parts(inner, async {
                assert!(current_parts().is_none());
            })
            .await;
            assert!(has_media(&current_parts().unwrap()));
        })
        .await;
        assert!(current_parts().is_none());
    }

    #[test]
    fn p2_intent_preserves_whitespace_and_limits() {
        let part = |n| InputPart::Text {
            text: "好".repeat(n),
        };
        assert!(validate_intent(&[part(16000)]).is_ok());
        assert!(validate_intent(&[part(16001)]).is_err());
        assert!(validate_intent(&(0..16).map(|_| part(1)).collect::<Vec<_>>()).is_ok());
        assert!(validate_intent(&(0..17).map(|_| part(1)).collect::<Vec<_>>()).is_err());
        assert!(validate_intent(&[InputPart::Text { text: " \t".into() }]).is_err());
        assert_eq!(
            validate_intent(&[part(1), InputPart::Text { text: " \t".into() }]).unwrap(),
            "好\n \t"
        );
    }
}
