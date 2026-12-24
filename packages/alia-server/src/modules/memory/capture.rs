use crate::providers::llm::LlmService;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::time;

use crate::config::{MemoryCaptureMode, MemorySection};
use crate::modules::memory::context::{ContextBinding, ContextService, ContextUse};
use crate::modules::memory::policy::{
    detect_sensitive_memory, memory_content_equivalent, memory_merge_key, merge_memory_patch,
    normalize_memory_layer, normalize_memory_node_type,
};
use crate::providers::adapter::ChatMessage;
use uuid::Uuid;

use super::{MemoryListOpts, MemoryNode, MemoryService, MemoryWriteContext, MemoryWriteOrigin};

/// A completed interaction's immutable inputs. Memory owns extraction and write
/// authorization; callers provide only the original material and context lease.
#[derive(Debug, Clone)]
pub struct CaptureTurn {
    pub context: ContextBinding,
    pub source_privacy_epoch: i64,
    pub session_id: Uuid,
    pub user_id: Uuid,
    pub user_id_text: String,
    pub query_text: String,
    pub response_text: String,
    pub channel_id: String,
}

const MEMORY_CAPTURE_SYSTEM_PROMPT: &str = r#"You decide whether a personal AI assistant should remember anything from one completed conversation turn.

Return exactly one JSON object with this schema:
{
  "memories": [
    {
      "content": "string",
      "memory_layer": "core|preference|episodic|relationship|project|boundary",
      "node_type": "fact|preference|relationship|goal|habit|event|project|boundary|insight",
      "kind": "episodic|semantic|preference|social|affective_pattern|project|boundary",
      "scope": "session|user|global|device",
      "importance": 0.0,
      "confidence": 0.0,
      "salience": 0.0,
      "topic_tags": ["string"],
      "affect_tags": ["string"],
      "reason": "string"
    }
  ]
}

Rules:
- For long-term memory: Store only durable user facts, explicit preferences, stable profile details, long-term goals, recurring habits, or relationship context.
- Also allow concrete real-world events, completed actions or definite plans from today or the near future. Examples: 刚把水烧上了, 下午三点去拔智齿, 晚饭吃了酸汤鱼. Use memory_layer "episodic", node_type "event", kind "episodic", scope "user". Include meaningful topic_tags.
- Exclude momentary companion interactions, greetings, exclamations and emotional filler (正在摸猫尾巴, 哈哈好软, 打招呼). For these alone return {"memories":[]}.
- Do not store transient chat tasks, assistant guesses, secrets, current time/weather/news, tool outputs, or anything uncertain.
- Do not store secrets or sensitive personal categories from chat-derived context. Sensitive memories can only be stored by a direct user memory-management action.
- If nothing should be remembered, return {"memories":[]}.
- Write memories in third person or neutral wording, without mentioning internal prompts or this policy.
- Be conservative. A personal assistant should remember less, but remember it well."#;

#[derive(Debug, Clone, Serialize)]
pub struct MemoryCaptureTrace {
    pub mode: MemoryCaptureMode,
    pub model: Option<String>,
    pub candidates: usize,
    pub stored: u32,
    pub skipped: u32,
    pub status: MemoryCaptureStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_traces: Vec<MemoryCandidateTrace>,
}

impl MemoryCaptureTrace {
    pub fn skipped(mode: MemoryCaptureMode, reason: impl Into<String>) -> Self {
        Self {
            mode,
            model: None,
            candidates: 0,
            stored: 0,
            skipped: 0,
            status: MemoryCaptureStatus::Skipped,
            reason: Some(reason.into()),
            candidate_traces: Vec::new(),
        }
    }

    fn failed(mode: MemoryCaptureMode, model: Option<String>, reason: impl Into<String>) -> Self {
        Self {
            mode,
            model,
            candidates: 0,
            stored: 0,
            skipped: 0,
            status: MemoryCaptureStatus::Failed,
            reason: Some(reason.into()),
            candidate_traces: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryCaptureStatus {
    Completed,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryCandidateTrace {
    pub action: MemoryCandidateAction,
    pub content_preview: String,
    pub memory_layer: String,
    pub node_type: String,
    pub confidence: f32,
    pub importance: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryCandidateAction {
    Stored,
    Updated,
    Skipped,
}

#[derive(Debug, Deserialize)]
struct MemoryCaptureResponse {
    #[serde(default)]
    memories: Vec<MemoryCaptureCandidate>,
}

#[derive(Debug, Deserialize)]
struct MemoryCaptureCandidate {
    content: String,
    #[serde(default)]
    memory_layer: Option<String>,
    #[serde(default)]
    layer: Option<String>,
    #[serde(default)]
    node_type: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    importance: Option<f32>,
    #[serde(default)]
    confidence: Option<f32>,
    #[serde(default)]
    salience: Option<f32>,
    #[serde(default)]
    topic_tags: Vec<String>,
    #[serde(default)]
    affect_tags: Vec<String>,
    #[serde(default)]
    reason: Option<String>,
}

pub async fn capture_turn_memory(
    context: &ContextService,
    llm: &LlmService,
    memory: &MemoryService,
    pending: &CaptureTurn,
    memory_config: &MemorySection,
) -> MemoryCaptureTrace {
    let validated = match context
        .validate(&pending.context, ContextUse::ResponseCommit)
        .await
    {
        Ok(context) => context,
        Err(error) => {
            return MemoryCaptureTrace::failed(
                MemoryCaptureMode::LlmSelected,
                None,
                format!("context_revoked: {error}"),
            );
        }
    };
    let mut effective = memory_config.clone();
    effective.enabled = validated.policy.memory_enabled;
    effective.capture_mode = validated.policy.capture_mode;
    effective.sensitive_filter_enabled = validated.policy.sensitive_filter_enabled;
    effective.capture_min_confidence = validated.policy.capture_min_confidence;
    effective.capture_min_importance = validated.policy.capture_min_importance;
    if !effective.enabled || validated.policy.paused_until.is_some() {
        return MemoryCaptureTrace::skipped(effective.capture_mode, "memory_policy_disabled");
    }
    capture_turn_memory_with_model(llm, memory, pending, &effective).await
}

pub async fn capture_turn_memory_with_model(
    llm: &LlmService,
    memory: &MemoryService,
    pending: &CaptureTurn,
    memory_config: &MemorySection,
) -> MemoryCaptureTrace {
    match memory_config.capture_mode {
        MemoryCaptureMode::None => {
            MemoryCaptureTrace::skipped(memory_config.capture_mode, "memory_capture_disabled")
        }
        MemoryCaptureMode::ExplicitToolOnly => {
            MemoryCaptureTrace::skipped(memory_config.capture_mode, "explicit_tool_only")
        }
        MemoryCaptureMode::LlmSelected => {
            llm_selected_turn_memory(llm, memory, pending, memory_config).await
        }
    }
}

async fn llm_selected_turn_memory(
    llm: &LlmService,
    memory: &MemoryService,
    pending: &CaptureTurn,
    memory_config: &MemorySection,
) -> MemoryCaptureTrace {
    let model = llm.name().to_string();

    let mut context = match memory.write_snapshot(pending.user_id).await {
        Ok(context) => context,
        Err(error) => {
            return MemoryCaptureTrace::failed(
                MemoryCaptureMode::LlmSelected,
                Some(model),
                format!("memory_snapshot_failed: {error}"),
            );
        }
    };
    if context.privacy_epoch != pending.source_privacy_epoch {
        return MemoryCaptureTrace::skipped(
            MemoryCaptureMode::LlmSelected,
            "source_privacy_epoch_revoked",
        );
    }
    context = match memory
        .bind_context(
            context,
            pending.context.context_id,
            MemoryWriteOrigin::Automatic,
        )
        .await
    {
        Ok(context) => context,
        Err(error) => {
            return MemoryCaptureTrace::failed(
                MemoryCaptureMode::LlmSelected,
                Some(model),
                format!("context_binding_failed: {error}"),
            );
        }
    };
    if let Err(error) = memory.validate_write_context(&context).await {
        return MemoryCaptureTrace::failed(
            MemoryCaptureMode::LlmSelected,
            Some(model),
            format!("invalid_memory_source: {error}"),
        );
    }

    let messages = vec![
        ChatMessage::new("system", MEMORY_CAPTURE_SYSTEM_PROMPT),
        ChatMessage::new(
            "user",
            format!(
                "User id: {}\nChannel id: {}\nConversation id: {}\n\nUser message:\n{}\n\nAssistant response:\n{}",
                pending.user_id_text,
                pending.channel_id,
                pending.session_id,
                pending.query_text,
                pending.response_text
            ),
        ),
    ];
    let response = match time::timeout(
        Duration::from_secs(memory_config.capture_timeout_sec.max(1)),
        llm.text(&messages),
    )
    .await
    {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => {
            tracing::debug!(error = ?error, "memory capture LLM failed");
            return MemoryCaptureTrace::failed(
                MemoryCaptureMode::LlmSelected,
                Some(model),
                "llm_failed",
            );
        }
        Err(_) => {
            tracing::debug!("memory capture LLM timed out");
            return MemoryCaptureTrace::failed(
                MemoryCaptureMode::LlmSelected,
                Some(model),
                "llm_timeout",
            );
        }
    };

    let Some(parsed) = parse_memory_capture_response(&response) else {
        tracing::debug!("memory capture LLM returned invalid JSON");
        return MemoryCaptureTrace::failed(
            MemoryCaptureMode::LlmSelected,
            Some(model),
            "invalid_json",
        );
    };
    let candidate_count = parsed.memories.len();
    let (stored, skipped, candidate_traces) =
        store_memory_capture_candidates(memory, pending, &context, memory_config, parsed.memories)
            .await;
    tracing::debug!(
        user_id = %pending.user_id,
        session_id = %pending.session_id,
        model,
        candidate_count,
        stored,
        skipped,
        "memory capture completed"
    );
    MemoryCaptureTrace {
        mode: memory_config.capture_mode,
        model: Some(model),
        candidates: candidate_count,
        stored,
        skipped,
        status: MemoryCaptureStatus::Completed,
        reason: None,
        candidate_traces,
    }
}

async fn store_memory_capture_candidates(
    memory: &MemoryService,
    pending: &CaptureTurn,
    context: &MemoryWriteContext,
    memory_config: &MemorySection,
    candidates: Vec<MemoryCaptureCandidate>,
) -> (u32, u32, Vec<MemoryCandidateTrace>) {
    let mut stored = 0;
    let mut skipped = 0;
    let mut traces = Vec::new();
    let min_confidence = memory_config.capture_min_confidence.clamp(0.0, 1.0);
    let min_importance = memory_config.capture_min_importance.clamp(0.0, 1.0);
    for candidate in candidates {
        let content = candidate.content.trim();
        let confidence = candidate.confidence.unwrap_or(1.0).clamp(0.0, 1.0);
        let supplied_layer = candidate
            .memory_layer
            .as_deref()
            .or(candidate.layer.as_deref())
            .unwrap_or("core");
        let intraday = matches!(
            supplied_layer.trim().to_ascii_lowercase().as_str(),
            "episodic" | "event" | "events"
        );
        let layer = normalize_memory_layer(supplied_layer);
        let node_type = if intraday {
            "event".into()
        } else {
            candidate
                .node_type
                .as_deref()
                .map(normalize_memory_node_type)
                .unwrap_or_else(|| "fact".into())
        };
        let importance = candidate.importance.unwrap_or(0.6).clamp(0.0, 1.0);
        let salience = candidate.salience.unwrap_or(importance).clamp(0.0, 1.0);
        let kind = if intraday {
            "episodic".into()
        } else {
            candidate
                .kind
                .as_deref()
                .map(normalize_memory_kind)
                .unwrap_or_else(|| infer_kind_from_layer_and_type(&layer, &node_type))
        };
        let scope = if intraday {
            "user".into()
        } else {
            candidate
                .scope
                .as_deref()
                .map(normalize_memory_scope)
                .unwrap_or_else(|| match kind.as_str() {
                    "episodic" => "session".to_string(),
                    _ => "user".to_string(),
                })
        };
        let reason = candidate.reason;

        if content.is_empty() {
            skipped += 1;
            traces.push(candidate_trace(
                MemoryCandidateAction::Skipped,
                content,
                layer,
                node_type,
                confidence,
                importance,
                reason,
                Some("empty_content".to_string()),
            ));
            continue;
        }
        if memory_config.sensitive_filter_enabled
            && let Some(sensitive) = detect_sensitive_memory(content)
        {
            skipped += 1;
            traces.push(candidate_trace(
                MemoryCandidateAction::Skipped,
                content,
                layer,
                node_type,
                confidence,
                importance,
                reason,
                Some(format!("sensitive_memory_blocked:{}", sensitive.category)),
            ));
            continue;
        }
        if confidence < min_confidence {
            skipped += 1;
            traces.push(candidate_trace(
                MemoryCandidateAction::Skipped,
                content,
                layer,
                node_type,
                confidence,
                importance,
                reason,
                Some("low_confidence".to_string()),
            ));
            continue;
        }
        if importance < super::policy::capture_importance_threshold(min_importance, intraday) {
            skipped += 1;
            traces.push(candidate_trace(
                MemoryCandidateAction::Skipped,
                content,
                layer,
                node_type,
                confidence,
                importance,
                reason,
                Some("low_importance".to_string()),
            ));
            continue;
        }

        let mut metadata = serde_json::json!({
            "source": "pipeline",
            "capture_mode": "llm_selected",
            "confidence": confidence,
            "reason": reason.clone(),
            "channel_id": pending.channel_id,
            "conversation_id": pending.session_id,
            "user_id_text": pending.user_id_text,
        });
        if intraday {
            metadata["retention"] = "intraday".into();
            metadata["observed_at"] = serde_json::json!(context.source_received_at);
        }
        let mut incoming = MemoryNode::new(
            layer.clone(),
            node_type.clone(),
            content.to_string(),
            importance,
        )
        .with_metadata(metadata)
        .with_runtime_fields(kind, scope, confidence, salience, "internal");
        incoming.topic_tags = candidate.topic_tags;
        incoming.affect_tags = candidate.affect_tags;
        incoming.evidence = serde_json::json!({
            "source": "conversation_turn",
            "summary": reason.clone().unwrap_or_else(|| "LLM-selected durable memory candidate.".to_string()),
        });
        match upsert_memory_candidate(memory, pending, context, &incoming).await {
            Ok(MemoryUpsertAction::Stored) => {
                stored += 1;
                traces.push(candidate_trace(
                    MemoryCandidateAction::Stored,
                    content,
                    layer,
                    node_type,
                    confidence,
                    importance,
                    reason,
                    None,
                ));
            }
            Ok(MemoryUpsertAction::Updated) => {
                stored += 1;
                traces.push(candidate_trace(
                    MemoryCandidateAction::Updated,
                    content,
                    layer,
                    node_type,
                    confidence,
                    importance,
                    reason,
                    None,
                ));
            }
            Ok(MemoryUpsertAction::SkippedDuplicate) => {
                skipped += 1;
                traces.push(candidate_trace(
                    MemoryCandidateAction::Skipped,
                    content,
                    layer,
                    node_type,
                    confidence,
                    importance,
                    reason,
                    Some("duplicate_existing_memory".to_string()),
                ));
            }
            Err(error) => {
                skipped += 1;
                tracing::warn!(
                    user_id = %pending.user_id,
                    session_id = %pending.session_id,
                    error = ?error,
                    "failed to store selected memory candidate"
                );
                traces.push(candidate_trace(
                    MemoryCandidateAction::Skipped,
                    content,
                    layer,
                    node_type,
                    confidence,
                    importance,
                    reason,
                    Some("store_failed".to_string()),
                ));
            }
        }
    }
    (stored, skipped, traces)
}

enum MemoryUpsertAction {
    Stored,
    Updated,
    SkippedDuplicate,
}

async fn upsert_memory_candidate(
    memory: &MemoryService,
    pending: &CaptureTurn,
    context: &MemoryWriteContext,
    incoming: &MemoryNode,
) -> anyhow::Result<MemoryUpsertAction> {
    let merge_key = memory_merge_key(
        &incoming.memory_layer,
        &incoming.node_type,
        &incoming.content,
    );
    let existing = memory
        .list(
            pending.user_id,
            MemoryListOpts {
                max_results: Some(200),
                layers: Some(vec![incoming.memory_layer.clone()]),
            },
        )
        .await?;

    for node in existing {
        // A repeated event tomorrow is a new occurrence, even if its wording is identical.
        if incoming.metadata["retention"] == "intraday"
            && !node
                .metadata
                .get("observed_at")
                .and_then(|v| {
                    serde_json::from_value::<chrono::DateTime<chrono::Utc>>(v.clone()).ok()
                })
                .is_some_and(|at| {
                    (context.source_received_at - at).abs() < chrono::Duration::hours(24)
                })
        {
            continue;
        }
        if memory_content_equivalent(&node.content, &incoming.content) {
            return Ok(MemoryUpsertAction::SkippedDuplicate);
        }
        let Some(existing_id) = node.id.as_deref() else {
            continue;
        };
        if merge_key.is_some()
            && merge_key == memory_merge_key(&node.memory_layer, &node.node_type, &node.content)
        {
            memory
                .update_guarded(context, existing_id, merge_memory_patch(&node, incoming))
                .await?;
            return Ok(MemoryUpsertAction::Updated);
        }
    }

    memory.store_guarded(context, incoming.clone()).await?;
    Ok(MemoryUpsertAction::Stored)
}

fn candidate_trace(
    action: MemoryCandidateAction,
    content: &str,
    memory_layer: String,
    node_type: String,
    confidence: f32,
    importance: f32,
    reason: Option<String>,
    skip_reason: Option<String>,
) -> MemoryCandidateTrace {
    MemoryCandidateTrace {
        action,
        content_preview: preview_for_trace(content, 160),
        memory_layer,
        node_type,
        confidence,
        importance,
        reason,
        skip_reason,
    }
}

fn infer_kind_from_layer_and_type(layer: &str, node_type: &str) -> String {
    match (layer, node_type) {
        ("preference", _) | (_, "preference") | (_, "habit") => "preference",
        ("relationship", _) | (_, "relationship") => "social",
        ("project", _) | (_, "goal") | (_, "project") => "project",
        ("boundary", _) | (_, "boundary") => "boundary",
        ("reflection", "insight") => "affective_pattern",
        ("core", "fact") => "semantic",
        _ => "episodic",
    }
    .to_string()
}

fn normalize_memory_kind(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "episodic" | "semantic" | "preference" | "social" | "affective_pattern" | "system"
        | "project" | "boundary" => value.trim().to_ascii_lowercase(),
        "relationship" => "social".to_string(),
        "core" => "semantic".to_string(),
        _ => "episodic".to_string(),
    }
}

fn normalize_memory_scope(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "turn" | "session" | "user" | "global" | "device" => value.trim().to_ascii_lowercase(),
        "relationship" => "user".to_string(),
        _ => "user".to_string(),
    }
}

fn parse_memory_capture_response(response: &str) -> Option<MemoryCaptureResponse> {
    let json = json_object_slice(response)?;
    serde_json::from_str(json).ok()
}

fn json_object_slice(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape = false;
    for (offset, ch) in text[start..].char_indices() {
        if escape {
            escape = false;
            continue;
        }
        match ch {
            '\\' if in_string => escape = true,
            '"' => in_string = !in_string,
            '{' if !in_string => depth += 1,
            '}' if !in_string => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&text[start..start + offset + ch.len_utf8()]);
                }
            }
            _ => {}
        }
    }
    None
}

fn preview_for_trace(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let mut preview = trimmed.chars().take(max_chars).collect::<String>();
    if trimmed.chars().count() > max_chars {
        preview.push_str("...");
    }
    preview
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_json_with_surrounding_text() {
        let parsed = parse_memory_capture_response(
            "Here is the result:\n{\"memories\":[{\"content\":\"The user likes concise replies.\",\"confidence\":0.9}]}",
        )
        .expect("capture response should parse");

        assert_eq!(parsed.memories.len(), 1);
        assert_eq!(
            parsed.memories[0].content,
            "The user likes concise replies."
        );
    }
}
