use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use super::InteractionServices;
mod host;
mod live;
mod sources;
use super::turn::VoiceTurn;
use crate::config::ToolsSection;
use crate::modules::execution::{
    ToolPermit,
    types::{ApprovalKind, EffectKey, EffectStatus, ToolAdmission},
};
use crate::providers::adapter::{
    ChatMessage, ToolCall, ToolContext, ToolDefinition, ToolResult, ToolRoutingEmbedding,
    ToolRoutingIndexEntry,
};
use crate::registry::is_plugin_source;
pub(super) use host::run_turn;
pub use host::{CallRef, InteractionTurnHost, ModelRound};

const PREFERRED_TOOL_SCORE_BOOST: i32 = 4;

/// Shared by every continuation of this turn, including newly created hosts.
#[derive(Debug, Default)]
pub(super) struct ToolWork {
    proposals: usize,
    repeats: usize,
    unresolved: Option<&'static str>,
    receipts: HashMap<String, (tokio::time::Instant, ToolResult)>,
}
const TOOL_USE_SYSTEM_PROMPT: &str = "Use only the native tools advertised for this turn. Tools are the only executable units; skills are context. Arguments must match the tool schema. Never claim an action succeeded without its execution receipt. Pending, unknown, or confirmation-required results do not authorize retry or claims of completion. Explain a rejected request using the reason in its receipt and the user's language. After tool results, answer in natural language.";

#[derive(Debug, Clone)]
pub(super) struct TurnOutcome {
    pub audio_streamed: bool,
    pub text: String,
    pub used_tools: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ToolSelection {
    pub permits: HashMap<String, ToolPermit>,
    pub available_tools: Vec<ToolDefinition>,
    pub selected_tools: Vec<ToolDefinition>,
    pub preferred_tool_names: Vec<String>,
    pub choice: Option<crate::agent_runner::ToolChoice>,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn select_tools(
    modules: &InteractionServices,
    user_id: Uuid,
    preferred_names: Option<&[String]>,
    mut choice: Option<crate::agent_runner::ToolChoice>,
    user_text: &str,
    tools_config: &ToolsSection,
    fixed_catalog: bool,
    allow_memory: bool,
) -> anyhow::Result<ToolSelection> {
    let all_tools = modules.tools.list_tools_for(user_id).await?;
    let skill_context = preferred_names.is_some();
    let preferred_names = preferred_names
        .map(preferred_tool_names)
        .unwrap_or_default();

    let mut available_tools = all_tools
        .into_iter()
        .filter(|tool| {
            (allow_memory || tool.name != "memory_search")
                && tool.name != SEARCH_TOOLS
                && tool.name != sources::READ_SOURCE
                && (tools_config.allow_plugin_tools || !is_plugin_source(&tool.source))
        })
        .collect::<Vec<_>>();

    let permits = modules.execution.catalog(user_id, &available_tools).await?;
    available_tools.retain(|tool| permits.contains_key(&tool.name));
    available_tools.sort_by(|a, b| a.name.cmp(&b.name));

    let mut preferred_tool_names = preferred_names
        .iter()
        .filter(|name| permits.contains_key(*name))
        .cloned()
        .collect::<Vec<_>>();
    preferred_tool_names.sort();

    let total = available_tools.len();
    let mut selected_tools =
        if let Some(crate::agent_runner::ToolChoice::Specific(names)) = &mut choice {
            let matching: Vec<_> = available_tools
                .iter()
                .filter(|tool| names.contains(&tool.name))
                .take(tools_config.max_tools_per_turn)
                .cloned()
                .collect();
            *names = matching.iter().map(|tool| tool.name.clone()).collect();
            matching
        } else if fixed_catalog
            || (user_text.trim().is_empty() && crate::media::current_parts().is_some())
        {
            // The model can hear the user even when the host cannot rank
            // tools by text. Offer a bounded, stable subset of the same
            // authorized catalog. Never invent a query for an embedding.
            available_tools
                .iter()
                .take(tools_config.max_tools_per_turn)
                .cloned()
                .collect()
        } else {
            select_ranked_tools(
                modules,
                available_tools.clone(),
                &permits,
                user_text,
                tools_config,
                &preferred_names,
            )
            .await
        };
    if !fixed_catalog
        && selected_tools.len() < total
        && tools_config.max_tools_per_turn >= 2
        && tools_config.max_tool_call_depth >= 2
        && matches!(choice, None | Some(crate::agent_runner::ToolChoice::Auto))
    {
        selected_tools.truncate(tools_config.max_tools_per_turn - 1);
        selected_tools.push(discovery_definition()?);
    }
    if selected_tools.len() < total {
        tracing::debug!(
            total,
            selected = selected_tools.len(),
            skill_context,
            "tool router selected bounded tool set for turn"
        );
    }

    Ok(ToolSelection {
        permits,
        available_tools,
        selected_tools,
        preferred_tool_names,
        choice,
    })
}

const SEARCH_TOOLS: &str = "search_tools";

fn discovery_definition() -> anyhow::Result<ToolDefinition> {
    ToolDefinition::new(
        SEARCH_TOOLS,
        "Find an available tool by name or purpose. Results are catalog entries only. Call only tools declared in your next request.",
        serde_json::json!({
            "type":"object","additionalProperties":false,
            "properties":{"query":{"type":"string","pattern":r"\S","minLength":1,"maxLength":256}},
            "required":["query"]
        }),
        "turn_host",
    )
}

fn preferred_tool_names(names: &[String]) -> HashSet<String> {
    names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn preferred_tool_names_from_str(names: &[&str]) -> HashSet<String> {
    names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

pub trait ToolPreferenceArg {
    fn to_preferred_tool_names(&self, tools: &[ToolDefinition]) -> HashSet<String>;
}

impl ToolPreferenceArg for bool {
    fn to_preferred_tool_names(&self, tools: &[ToolDefinition]) -> HashSet<String> {
        if *self {
            tools.iter().map(|tool| tool.name.to_string()).collect()
        } else {
            HashSet::new()
        }
    }
}

impl ToolPreferenceArg for &[&str] {
    fn to_preferred_tool_names(&self, _tools: &[ToolDefinition]) -> HashSet<String> {
        preferred_tool_names_from_str(self)
    }
}

impl<const N: usize> ToolPreferenceArg for &[&str; N] {
    fn to_preferred_tool_names(&self, _tools: &[ToolDefinition]) -> HashSet<String> {
        preferred_tool_names_from_str(self.as_slice())
    }
}

async fn select_ranked_tools(
    modules: &InteractionServices,
    tools: Vec<ToolDefinition>,
    permits: &HashMap<String, ToolPermit>,
    user_text: &str,
    tools_config: &ToolsSection,
    preferred_names: &HashSet<String>,
) -> Vec<ToolDefinition> {
    let max_tools_per_turn = tools_config.max_tools_per_turn;
    if tools.is_empty() || max_tools_per_turn == 0 {
        return Vec::new();
    }

    let candidate_pool_size = tools_config
        .candidate_pool_size
        .max(max_tools_per_turn)
        .max(1);
    let index_by_name = load_tool_routing_index(modules, &tools).await;
    // Optional semantic ranking cannot monopolize the turn. The fallback
    // ranks the same authorized list using the local catalog.
    let ranked = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        indexed_rank_tool_candidates(
            modules,
            &tools,
            permits,
            user_text,
            candidate_pool_size,
            preferred_names,
            tools_config,
            &index_by_name,
        ),
    )
    .await
    .unwrap_or_default()
    .unwrap_or_else(|| {
        rank_tool_candidates(
            tools,
            user_text,
            candidate_pool_size,
            preferred_names,
            &index_by_name,
        )
    });

    ranked
        .into_iter()
        .take(max_tools_per_turn)
        .map(|candidate| candidate.tool)
        .collect()
}

pub fn rank_and_limit_tools(
    tools: Vec<ToolDefinition>,
    user_text: &str,
    max_tools_per_turn: usize,
    preferred_names: impl ToolPreferenceArg,
    _channel_id: &str,
) -> Vec<ToolDefinition> {
    if tools.is_empty() || max_tools_per_turn == 0 {
        return Vec::new();
    }

    let preferred_names = preferred_names.to_preferred_tool_names(&tools);
    rank_tool_candidates(
        tools,
        user_text,
        max_tools_per_turn,
        &preferred_names,
        &HashMap::new(),
    )
    .into_iter()
    .map(|candidate| candidate.tool)
    .collect()
}

pub fn rank_and_limit_tools_with_index(
    tools: Vec<ToolDefinition>,
    index_entries: Vec<ToolRoutingIndexEntry>,
    user_text: &str,
    max_tools_per_turn: usize,
    preferred_names: impl ToolPreferenceArg,
    _channel_id: &str,
) -> Vec<ToolDefinition> {
    if tools.is_empty() || max_tools_per_turn == 0 {
        return Vec::new();
    }

    let index_by_name = index_entries
        .into_iter()
        .map(|entry| (entry.name.clone(), entry))
        .collect::<HashMap<_, _>>();
    let preferred_names = preferred_names.to_preferred_tool_names(&tools);
    rank_tool_candidates(
        tools,
        user_text,
        max_tools_per_turn,
        &preferred_names,
        &index_by_name,
    )
    .into_iter()
    .map(|candidate| candidate.tool)
    .collect()
}

#[derive(Debug, Clone)]
struct RankedToolCandidate {
    score: i32,
    index: usize,
    semantic_similarity: Option<f32>,
    tool: ToolDefinition,
}

#[derive(Debug, Clone, Default)]
struct ToolRoutingMetadata {
    routing_text: String,
    routing_keywords: Vec<String>,
    routing_embedding: Option<ToolRoutingEmbedding>,
}

async fn load_tool_routing_index(
    modules: &InteractionServices,
    tools: &[ToolDefinition],
) -> HashMap<String, ToolRoutingIndexEntry> {
    if tools.is_empty() {
        return HashMap::new();
    }

    let tool_names = tools
        .iter()
        .map(|tool| tool.name.to_string())
        .collect::<Vec<_>>();
    let index_entries = match modules.tools.routing_index(&tool_names).await {
        Ok(entries) => entries,
        Err(error) => {
            tracing::debug!(error = ?error, "tool routing index lookup failed");
            Vec::new()
        }
    };
    let index_by_name = index_entries
        .into_iter()
        .map(|entry| (entry.name.clone(), entry))
        .collect::<HashMap<_, _>>();

    let missing = tools
        .iter()
        .filter(|tool| !index_by_name.contains_key(tool.name.as_str()))
        .map(|tool| tool.name.as_str())
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        tracing::debug!(
            tools = ?missing,
            "tool routing index missing entries; using ToolDefinition fallback metadata"
        );
    }

    index_by_name
}

async fn indexed_rank_tool_candidates(
    modules: &InteractionServices,
    tools: &[ToolDefinition],
    permits: &HashMap<String, ToolPermit>,
    user_text: &str,
    limit: usize,
    preferred_names: &HashSet<String>,
    tools_config: &ToolsSection,
    index_by_name: &HashMap<String, ToolRoutingIndexEntry>,
) -> Option<Vec<RankedToolCandidate>> {
    if !tools_config.indexed_search_enabled
        || tools.is_empty()
        || limit == 0
        || user_text.trim().is_empty()
        || !modules.embedding.enabled()
    {
        return None;
    }

    // A stored tool vector is reusable only in the exact same vector space.
    let profiled = modules
        .embedding
        .embed_profiled(&[user_text.to_owned()])
        .await
        .ok()??;
    let embedding_model = profiled.profile.id().ok()?;
    let [query] = profiled.vectors.as_slice() else {
        return None;
    };
    query.validate(&profiled.profile).ok()?;
    if query.input_digest != crate::providers::adapter::embedding_text_digest(user_text) {
        return None;
    }
    let query_embedding = &query.values;
    let mut embeddings_by_name = HashMap::<String, Vec<f32>>::new();
    let mut missing = Vec::<(String, String, String)>::new();
    for tool in tools {
        let routing = tool_routing_metadata(tool, index_by_name);
        // A name can be reused by another user or implementation. Bind the
        // stored vector to its generation, policy, principal and actual input.
        let scoped_model = permits
            .get(&tool.name)?
            .intent_key(&serde_json::json!([embedding_model, routing.routing_text]));
        if let Some(stored) = &routing.routing_embedding
            && stored.model.as_deref() == Some(scoped_model.as_str())
            && stored.vector.len() == query_embedding.len()
        {
            embeddings_by_name.insert(tool.name.to_string(), stored.vector.clone());
            continue;
        }

        if tools_config.indexed_search_refresh_missing_embeddings {
            missing.push((tool.name.to_string(), routing.routing_text, scoped_model));
        }
    }

    if !missing.is_empty() {
        let texts = missing
            .iter()
            .map(|(_, text, _)| text.clone())
            .collect::<Vec<_>>();
        if let Ok(Some(batch)) = modules.embedding.embed_profiled(&texts).await
            && batch.profile == profiled.profile
            && batch.vectors.len() == missing.len()
        {
            for ((tool_name, text, scoped_model), vector) in missing.into_iter().zip(batch.vectors)
            {
                if vector.validate(&batch.profile).is_err()
                    || vector.input_digest
                        != crate::providers::adapter::embedding_text_digest(&text)
                {
                    continue;
                }
                if let Err(error) = modules
                    .tools
                    .update_routing_embedding(&tool_name, &scoped_model, &vector.values)
                    .await
                {
                    tracing::debug!(tool=%tool_name, ?error, "failed to persist tool routing embedding");
                }
                embeddings_by_name.insert(tool_name, vector.values);
            }
        }
    }

    if embeddings_by_name.is_empty() {
        return None;
    }

    let query = user_text.to_lowercase();
    let query_terms = tokenize_for_tool_routing(user_text);
    let min_similarity = tools_config.indexed_search_min_similarity.clamp(0.0, 1.0);
    let mut ranked = tools
        .iter()
        .cloned()
        .enumerate()
        .filter_map(|(index, tool)| {
            let routing = tool_routing_metadata(&tool, index_by_name);
            let lexical_score = score_tool_candidate(
                &tool,
                &routing,
                &query,
                &query_terms,
                preferred_names.contains(tool.name.as_str()),
            );
            let semantic_similarity = embeddings_by_name
                .get(tool.name.as_str())
                .and_then(|embedding| cosine_similarity(query_embedding, embedding));
            let semantic_match = semantic_similarity.is_some_and(|score| score >= min_similarity);
            if lexical_score <= 0 && !semantic_match {
                return None;
            }

            let semantic_boost = semantic_similarity
                .map(|score| (score.clamp(0.0, 1.0) * 100.0).round() as i32)
                .unwrap_or_default();
            Some(RankedToolCandidate {
                score: lexical_score + semantic_boost,
                index,
                semantic_similarity,
                tool,
            })
        })
        .collect::<Vec<_>>();

    ranked.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| {
                right
                    .semantic_similarity
                    .partial_cmp(&left.semantic_similarity)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| {
                left.tool
                    .require_confirmation
                    .cmp(&right.tool.require_confirmation)
            })
            .then_with(|| left.index.cmp(&right.index))
    });
    ranked.truncate(limit);

    tracing::debug!(
        candidates = tools.len(),
        selected = ranked.len(),
        "indexed tool candidate search applied"
    );
    Some(ranked)
}

fn rank_tool_candidates(
    tools: Vec<ToolDefinition>,
    user_text: &str,
    limit: usize,
    preferred_names: &HashSet<String>,
    index_by_name: &HashMap<String, ToolRoutingIndexEntry>,
) -> Vec<RankedToolCandidate> {
    if tools.is_empty() || limit == 0 {
        return Vec::new();
    }

    let query = user_text.to_lowercase();
    let query_terms = tokenize_for_tool_routing(user_text);
    let mut ranked = tools
        .into_iter()
        .enumerate()
        .map(|(index, tool)| {
            let routing = tool_routing_metadata(&tool, index_by_name);
            let score = score_tool_candidate(
                &tool,
                &routing,
                &query,
                &query_terms,
                preferred_names.contains(tool.name.as_str()),
            );
            RankedToolCandidate {
                score,
                index,
                semantic_similarity: None,
                tool,
            }
        })
        .filter(|candidate| candidate.score > 0)
        .collect::<Vec<_>>();

    ranked.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| {
                left.tool
                    .require_confirmation
                    .cmp(&right.tool.require_confirmation)
            })
            .then_with(|| left.index.cmp(&right.index))
    });

    ranked.into_iter().take(limit).collect()
}

fn tool_routing_metadata(
    tool: &ToolDefinition,
    index_by_name: &HashMap<String, ToolRoutingIndexEntry>,
) -> ToolRoutingMetadata {
    if let Some(entry) = index_by_name.get(tool.name.as_str()) {
        let routing_text = entry
            .routing_text
            .trim()
            .is_empty()
            .then(|| fallback_tool_routing_text(tool))
            .unwrap_or_else(|| entry.routing_text.clone());
        let routing_keywords = if entry.routing_keywords.is_empty() {
            fallback_tool_routing_keywords(&routing_text)
        } else {
            normalized_keywords(entry.routing_keywords.clone())
        };
        return ToolRoutingMetadata {
            routing_text,
            routing_keywords,
            routing_embedding: entry.routing_embedding.clone(),
        };
    }

    let routing_text = fallback_tool_routing_text(tool);
    let routing_keywords = fallback_tool_routing_keywords(&routing_text);
    ToolRoutingMetadata {
        routing_text,
        routing_keywords,
        routing_embedding: None,
    }
}

fn fallback_tool_routing_keywords(routing_text: &str) -> Vec<String> {
    let mut keywords = tokenize_for_tool_routing(routing_text)
        .into_iter()
        .collect::<Vec<_>>();
    keywords.sort();
    keywords.dedup();
    keywords.truncate(24);
    keywords
}

fn normalized_keywords(keywords: Vec<String>) -> Vec<String> {
    let mut keywords = keywords
        .into_iter()
        .map(|keyword| keyword.trim().to_lowercase())
        .filter(|keyword| !keyword.is_empty())
        .collect::<Vec<_>>();
    keywords.sort();
    keywords.dedup();
    keywords.truncate(24);
    keywords
}

fn fallback_tool_routing_text(tool: &ToolDefinition) -> String {
    format!(
        "{}\n{}\nsource: {}\nparameters: {}\nhints: {}",
        tool.name,
        tool.description,
        tool.source,
        schema_property_names(&tool.parameters).join(" "),
        tool.routing_hints.join(" ")
    )
}

fn cosine_similarity(left: &[f32], right: &[f32]) -> Option<f32> {
    if left.len() != right.len() || left.is_empty() {
        return None;
    }

    let mut dot = 0.0_f32;
    let mut left_norm = 0.0_f32;
    let mut right_norm = 0.0_f32;
    for (left, right) in left.iter().zip(right.iter()) {
        if !left.is_finite() || !right.is_finite() {
            return None;
        }
        dot += left * right;
        left_norm += left * left;
        right_norm += right * right;
    }

    if left_norm <= f32::EPSILON || right_norm <= f32::EPSILON {
        return None;
    }
    Some((dot / (left_norm.sqrt() * right_norm.sqrt())).clamp(-1.0, 1.0))
}

fn score_tool_candidate(
    tool: &ToolDefinition,
    routing: &ToolRoutingMetadata,
    query: &str,
    query_terms: &HashSet<String>,
    preferred: bool,
) -> i32 {
    let mut score = if preferred {
        PREFERRED_TOOL_SCORE_BOOST
    } else {
        0
    };
    let name = tool.name.to_lowercase();
    let searchable_terms = tokenize_for_tool_routing(&routing.routing_text);
    let routing_keywords = routing
        .routing_keywords
        .iter()
        .map(|keyword| keyword.to_lowercase())
        .collect::<Vec<_>>();

    for term in query_terms {
        let term = term.as_str();
        if name == term {
            score += 16;
        } else if name.contains(term) {
            score += 8;
        }
        if searchable_terms.contains(term) {
            score += 3;
        }
        if routing_keywords.iter().any(|keyword| keyword == term) {
            score += 10;
        }
    }

    for term in searchable_terms
        .iter()
        .filter(|term| term.chars().any(|ch| !ch.is_ascii()))
        .take(8)
    {
        if query.contains(term.as_str()) {
            score += 3;
        }
    }

    for keyword in &routing_keywords {
        if !keyword.is_empty() && query.contains(keyword) {
            score += 12;
        }
    }

    if query.contains("http://") || query.contains("https://") {
        if name == "fetch" {
            score += 24;
        }
    }
    if looks_like_arithmetic(query) && name == "calculate" {
        score += 18;
    }

    score
}

fn tokenize_for_tool_routing(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric())
        .filter_map(|term| {
            let term = term.trim();
            (term.len() >= 3).then(|| term.to_string())
        })
        .collect()
}

fn schema_property_names(parameters: &serde_json::Value) -> Vec<String> {
    parameters
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .map(|properties| properties.keys().cloned().collect())
        .unwrap_or_default()
}

fn looks_like_arithmetic(query: &str) -> bool {
    let has_operator = query
        .chars()
        .any(|ch| matches!(ch, '+' | '*' | '/' | '^' | '='))
        || query.contains(" - ");
    let digit_count = query.chars().filter(|ch| ch.is_ascii_digit()).count();
    has_operator && digit_count >= 2
}

fn inject_tool_prompt(mut messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let insert_at = messages
        .iter()
        .rposition(|message| message.role == "system")
        .map(|index| index + 1)
        .unwrap_or(0);
    messages.insert(
        insert_at,
        ChatMessage::new("system", TOOL_USE_SYSTEM_PROMPT),
    );
    messages
}

pub(super) async fn execute_turn_tool_call(
    modules: &InteractionServices,
    call: &ToolCall,
    tool_map: &HashMap<String, ToolPermit>,
    ctx: &ToolContext,
    turn: &VoiceTurn,
) -> anyhow::Result<ToolResult> {
    let Some(permit) = tool_map.get(&call.tool_name) else {
        return Ok(ToolResult {
            presentation: None,
            call_id: call.call_id.clone(),
            success: false,
            output: serde_json::json!({"error":"tool_not_available"}),
            display: Some("The requested tool is not available.".into()),
        });
    };
    // Output admission and every tool extension share this gate. Hold it through
    // durable execution so preparation cannot freeze an incomplete read set.
    let mut guard = turn.context.lock().await;
    let state = &mut *guard;
    anyhow::ensure!(
        !state.frozen,
        "tool completion cannot extend a frozen response"
    );
    let original = state
        .generation
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("tool completion has no original context"))?;
    anyhow::ensure!(
        ctx.context_id == Some(original.lease().id()),
        "tool invocation changed its original context"
    );
    let voice_task = turn
        .output
        .as_ref()
        .filter(|producer| producer.dialogue_task.is_some());
    if let Some(producer) = voice_task {
        producer.claim_tool_admission(&ctx.invocation_key).await?;
    }
    // The voice admission gate can hold the task while its user revokes Context.
    let check = super::context::validate_open_binding(
        &modules.context,
        turn,
        "tool_admission",
        &original.lease().binding(),
        crate::modules::memory::context::ContextUse::Execution,
    )
    .await
    .and_then(|open| {
        anyhow::ensure!(open, "tool invocation cancelled");
        Ok(())
    });
    if let Err(error) = check {
        if let Some(producer) = voice_task {
            producer
                .record_tool_rejection(&ctx.invocation_key, "context_unavailable")
                .await?;
        }
        return Err(error);
    }
    turn.model()?;
    // Lost admission acknowledgements cancel the individual effect's guard.
    // The parent turn must still be able to explain the outcome.
    let mut admission_context = ctx.clone();
    admission_context.cancel = ctx.cancel.as_ref().map(|token| token.child_token());
    let mut admission = modules
        .execution
        .invoke(call.clone(), &admission_context, Some(permit))
        .await;
    let parent = original.lease().binding();
    if let ToolAdmission::Recorded(proposal) = &admission
        && proposal.requires_confirmation
        && proposal.status == EffectStatus::Proposed
    {
        anyhow::ensure!(
            proposal.key == EffectKey::from_context(ctx)
                && proposal.context_id == ctx.context_id
                && proposal.model_call_id == call.call_id
                && proposal.tool_name == call.tool_name
                && proposal.arguments == call.arguments,
            "approval proposal belongs to another invocation"
        );
        // Park only after the exact effect and intent are durable. The
        // native transcript and budget stay on this same host's stack.
        let wait = modules
            .execution
            .wait_for_confirmation(proposal.clone(), &admission_context);
        let observed = if turn.token.is_cancelled() {
            wait.await
        } else {
            super::supervision::wait_for_dependency(wait).await
        };
        anyhow::ensure!(
            observed.effect_id == proposal.effect_id
                && observed.intent_digest == proposal.intent_digest
                && observed.model_call_id == proposal.model_call_id
                && observed.requires_confirmation,
            "approval changed the proposed intent"
        );
        anyhow::ensure!(
            super::context::validate_open_binding(
                &modules.context,
                turn,
                "tool_confirmation",
                &parent,
                crate::modules::memory::context::ContextUse::Execution,
            )
            .await?,
            "turn cancelled while awaiting confirmation"
        );
        turn.model()?;
        admission = ToolAdmission::Recorded(observed);
    }
    apply_admission(
        modules,
        turn,
        state,
        &parent,
        call,
        &permit.definition,
        ctx,
        admission,
    )
    .await
}

/// Independent reads may share the same initial lease. Their evidence is
/// merged in protocol order, while each appraisal still uses its own parent.
#[allow(clippy::too_many_arguments)]
async fn apply_admission(
    modules: &InteractionServices,
    turn: &VoiceTurn,
    state: &mut super::turn::TurnContext,
    parent: &crate::modules::memory::context::ContextBinding,
    call: &ToolCall,
    tool: &ToolDefinition,
    ctx: &ToolContext,
    admission: crate::modules::execution::types::ToolAdmission,
) -> anyhow::Result<ToolResult> {
    let original = state
        .generation
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("missing original generation"))?;
    let voice_task = turn
        .output
        .as_ref()
        .filter(|producer| producer.dialogue_task.is_some());
    let record = match admission {
        ToolAdmission::Recorded(record) => record,
        other => {
            match (&other, voice_task) {
                (ToolAdmission::SubmissionUnconfirmed { .. }, _) => {
                    state.tools_closed = true;
                    state.tool_work.unresolved = Some(
                        "I could not verify whether the operation was submitted. Check the original operation before trying again.",
                    );
                }
                (ToolAdmission::Rejected(error), Some(producer)) => {
                    producer
                        .record_tool_rejection(&ctx.invocation_key, error.public_code())
                        .await?;
                }
                _ => {}
            }
            return Ok(other.into_tool_result(call.call_id.clone()));
        }
    };
    anyhow::ensure!(
        record.key == EffectKey::from_context(ctx)
            && record.context_id == ctx.context_id
            && record.source == ctx.source
            && record.source_received_at.timestamp_micros()
                == ctx.source_received_at.timestamp_micros()
            && record.source_event_id == ctx.source_event_id
            && record.source_privacy_epoch == ctx.source_privacy_epoch
            && record.channel_id == ctx.channel_id
            && record.conversation_id == ctx.conversation_id
            && record.tool_name == call.tool_name
            && record.arguments == call.arguments,
        "execution record belongs to another invocation"
    );
    if !record.status.is_terminal() || record.status == EffectStatus::Unknown {
        state.tools_closed = true;
    }
    anyhow::ensure!(
        !turn.token.is_cancelled(),
        "turn cancelled before tool result disclosure"
    );
    turn.model()?;
    let effect_id = record.effect_id;
    let (extended, canonical) = modules
        .context
        .extend_execution(original, effect_id)
        .await?;
    anyhow::ensure!(
        canonical["tool_name"] == record.tool_name
            && canonical["model_call_id"] == record.model_call_id
            && canonical["intent_digest"] == record.intent_digest,
        "canonical execution belongs to another tool invocation"
    );
    let status: EffectStatus = serde_json::from_value(canonical["status"].clone())?;
    if record.requires_confirmation && status.is_terminal() && status != EffectStatus::Cancelled {
        anyhow::ensure!(
            record.status == status
                && record.approval_kind == Some(ApprovalKind::Explicit)
                && record.approved_by == Some(ctx.user_id),
            "terminal execution lacks matching explicit approval"
        );
    }
    let success = status == EffectStatus::Succeeded;
    if original.policy().appraisal.affect.enabled && status.is_terminal() {
        Box::pin(modules.expression.observe_execution_completion(
            &modules.context,
            parent,
            effect_id,
        ))
        .await?;
        state.affect_dirty = true;
    }
    if success && call.tool_name == "memory_search" && tool.source == "builtin" {
        anyhow::ensure!(
            canonical["completion"]["status"] == "succeeded"
                && canonical["completion"]["receipt"]["success"] == true
                && canonical["completion"]["receipt"]["call_id"] == record.model_call_id
                && canonical["completion"]["receipt"]["output"]["context_read_requested"] == true,
            "memory search lacks a canonical successful read authorization"
        );
        let args: crate::tools::builtin::MemorySearchArgs =
            serde_json::from_value(record.arguments)?;
        let (query, opts) = args.into_search()?;
        let extended = modules
            .context
            .extend_memory_with_opts(&extended, query.trim(), opts)
            .await?;
        let result = ToolResult {
            presentation: None,
            call_id: call.call_id.clone(),
            success: true,
            output: serde_json::json!({
                "execution":canonical,
                "memory_context":extended.memory_prompt(),
            }),
            display: None,
        };
        state.generation = Some(extended);
        Box::pin(super::expression::project_turn_affect(modules, state)).await?;
        return Ok(result);
    }
    let display = match status {
        EffectStatus::Succeeded => "Execution succeeded.",
        EffectStatus::Failed => "Execution definitively failed.",
        EffectStatus::Cancelled => "Execution was cancelled before dispatch.",
        EffectStatus::Proposed if record.requires_confirmation => {
            "Authenticated confirmation is required before execution."
        }
        EffectStatus::Proposed | EffectStatus::Approved | EffectStatus::Dispatched => {
            "Execution is pending; do not claim completion or repeat it."
        }
        EffectStatus::Unknown => {
            "Execution outcome is unknown; inspect its record before any retry."
        }
    };
    if !status.is_terminal() || matches!(status, EffectStatus::Unknown | EffectStatus::Cancelled) {
        state.tools_closed = true;
        state.tool_work.unresolved = Some(display);
    }
    state.generation = Some(extended);
    Box::pin(super::expression::project_turn_affect(modules, state)).await?;
    let mut output = canonical;
    if !success {
        // Detailed adapter errors and raw failure bodies stay in the ledger.
        output["completion"] = serde_json::Value::Null;
    }
    if output.pointer("/completion/receipt/presentation").is_some() {
        anyhow::ensure!(
            success
                && record.status == EffectStatus::Succeeded
                && record.model_call_id == call.call_id
                && output["completion"]["receipt"]["call_id"] == call.call_id
                && output["completion"]["receipt"]["success"] == true
                && output["completion"] == serde_json::json!(record.completion),
            "invalid canonical tool receipt"
        );
    }
    // Add guidance only to the model's display copy; the Context digest covers
    // the unmodified ledger projection.
    output["message"] = display.into();
    Ok(ToolResult {
        presentation: None,
        call_id: call.call_id.clone(),
        success,
        output,
        display: Some(display.into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, description: &str) -> ToolDefinition {
        ToolDefinition::new(
            name,
            description,
            serde_json::json!({
                "type":"object", "properties":{"query":{"type":"string"}}
            }),
            "builtin",
        )
        .unwrap()
    }

    #[test]
    fn cosine_similarity_scores_parallel_vectors_highest() {
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]), Some(1.0));
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]), Some(0.0));
        assert!(cosine_similarity(&[0.0, 0.0], &[1.0, 0.0]).is_none());
    }

    #[test]
    fn tool_routing_text_contains_indexable_metadata() {
        let mut tool = tool("fetch", "Fetch a public HTTP URL");
        tool.routing_hints = vec!["latest".to_string()];
        let text = fallback_tool_routing_text(&tool);

        assert!(text.contains("fetch"));
        assert!(text.contains("Fetch a public HTTP URL"));
        assert!(text.contains("parameters: query"));
        assert!(text.contains("latest"));
    }
}
