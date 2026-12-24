use super::cache::{
    CacheContext, CacheWrite, cache_write_for_response, cached_response_is_safe_direct,
    semantic_cache_candidates, semantic_cache_reference_prompt, semantic_candidate_is_safe_direct,
    semantic_candidate_is_safe_reference,
};
use super::context::{ensure_turn_context, merge_turn_cache, validate_generation_context};
use super::debug::{debug_component, debug_component_text};
use super::delivery;
use super::expression::{
    build_sentence_speech_context, observe_user_affect_for_turn, plan_expression_for_response,
};
use super::llm::{LlmExecutionOutcome, allow_streaming_for_tools, execute_llm_response};
use super::persistence::{
    PendingTextPersistence, persist_interrupted_input_context, persist_text_interaction,
};
use super::prompt::{
    build_base_system_messages, build_llm_messages, runtime_context_has_user_memory,
    stt_transcript_context_prompt, system_message, tts_optimized_output_prompt,
};
use super::services::InteractionServices;
use super::skills::SkillCatalog;
use super::speech::SpeechOutput;
use super::streaming::TtsTraceContext;
use super::tools::{ToolSelection, select_tools};
use super::trace::AgentTrace;
use super::turn::{VoiceTurn, cancellable_stage, turn_is_interrupted};
use crate::channels::adapter::ChannelAdapter;
use crate::config::{
    CachePolicyResourceSection, CacheSection, ConversationSection, MemorySection, ToolsSection,
};
use crate::event::EventBus;
use crate::expression::ExpressionPlan;
use crate::modules::delivery::transport::DeliveryTarget;
use crate::modules::interaction::cache::{DEFAULT_CACHE_SCOPE, guess_text_language};
use crate::modules::memory::context::FocusMaterializeOpts;
use crate::providers::adapter::ChatMessage;
use uuid::Uuid;

/// Result of `process_text` — carries the full response text and whether it
/// was already delivered to the channel via streaming.
pub(super) struct TextResult {
    pub(super) text: String,
    /// `true` when generation already ran through its output stream. A caller
    /// must not create another delivery or infer success from this flag.
    pub(super) streamed: bool,
    /// `true` when voice audio was already streamed while text was generated.
    /// Callers must NOT synthesize and send the same answer again.
    pub(super) audio_streamed: bool,
    /// `true` when processing stopped because the active voice turn was interrupted.
    pub(super) interrupted: bool,
    pub(super) silent: bool,
    /// Persist this interaction after downstream delivery if the caller deferred
    /// history/cache writes to avoid storing interrupted assistant output.
    pub(super) pending_persistence: Option<PendingTextPersistence>,
    pub(super) expression_plan: Option<ExpressionPlan>,

    pub(super) tts_trace: Option<TtsTraceContext>,
}

impl TextResult {
    pub(super) fn interrupted() -> Self {
        Self {
            text: String::new(),
            streamed: false,
            audio_streamed: false,
            interrupted: true,
            silent: false,
            pending_persistence: None,
            expression_plan: None,

            tts_trace: None,
        }
    }
}

pub(super) fn process_text<'a>(
    text: &'a str,
    user_id: &'a str,
    modules: &'a InteractionServices,
    channel: &'a dyn ChannelAdapter,
    target: &'a DeliveryTarget,
    channel_id: &'a str,
    event_bus: &'a EventBus,
    debug_output: bool,
    audio_response: bool,
    input_from_stt: bool,
    conversation_config: &'a ConversationSection,
    tools_config: &'a ToolsSection,
    cache_config: &'a CacheSection,
    cache_policy: &'a CachePolicyResourceSection,
    memory_config: &'a MemorySection,
    turn: Option<&'a VoiceTurn>,
    defer_persistence: bool,
) -> futures::future::BoxFuture<'a, anyhow::Result<TextResult>> {
    // Keep the generation state machine on the heap across all text and voice
    // callers; nesting it in ingress futures can overflow default worker stacks.
    Box::pin(async move {
        // A native reply has its own terminal and never enters the text-to-speech path.
        let audio_response = audio_response
            && turn
                .and_then(|turn| turn.speech.as_deref())
                .is_some_and(|plan| plan.output == SpeechOutput::Synthesize);
        let request = GenerationRequest {
            text,
            user_id,
            modules,
            channel,
            target,
            channel_id,
            event_bus,
            debug_output,
            audio_response,
            input_from_stt,
            conversation_config,
            tools_config,
            cache_config,
            cache_policy,
            memory_config,
            turn,
            defer_persistence,
        };
        let Some(mut prepared) = prepare_turn(&request).await? else {
            return Ok(TextResult::interrupted());
        };
        let notice = turn.and_then(|turn| turn.output.as_ref()?.dialogue_notice.as_deref());
        // An attachment does not authorize the model to guess an action target.
        // Keep this answer local even when the model can accept the media.
        if notice.is_some() || prepared.clarification {
            let text = notice.unwrap_or_else(|| match guess_text_language(text) {
                "zh" => "你想让我操作哪个对象？",
                _ => "Which item do you mean?",
            });
            if !observe_turn_affect(&request).await? {
                return Ok(TextResult::interrupted());
            }
            return complete_answer(
                &request,
                &mut prepared,
                CompletedAnswer {
                    outcome: LlmExecutionOutcome {
                        text: text.into(),
                        streamed: false,
                        audio_streamed: false,
                        used_tools: false,
                    },
                    route: if notice.is_some() {
                        "dialogue_notice"
                    } else {
                        "clarification"
                    },
                    cache_write: None,
                    cache_hit: false,
                    response_was_fallback: false,
                    cache_kind: None,
                    similarity: None,
                },
            )
            .await;
        }
        let cached = lookup_cache(&request, &mut prepared).await?;
        if let Some(turn) = turn.filter(|turn| turn.token.is_cancelled()) {
            // A cancelled lookup has already admitted the user source. Preserve
            // its terminal audit here even though generation never begins.
            // A cancellation during the cache trace await may not have a stage.
            turn.mark_interrupted_stage("after_cache_lookup");
            persist_interrupted_input_context(
                modules,
                prepared.session_id,
                prepared.uid,
                user_id,
                text,
                channel_id,
                turn,
                debug_output,
            )
            .await;
            let interruption = turn.interruption();
            prepared
                .trace
                .record(
                    modules,
                    "turn_interrupted",
                    "pipeline",
                    Some("Turn interrupted during cache lookup".to_string()),
                    serde_json::json!({"stage": interruption.stage, "reason": interruption.reason}),
                )
                .await;
            return Ok(TextResult {
                tts_trace: Some(TtsTraceContext::from_agent_trace(modules, &prepared.trace)),
                ..TextResult::interrupted()
            });
        }
        if let Some(cached) = cached {
            if !observe_turn_affect(&request).await? {
                return Ok(TextResult::interrupted());
            }
            return complete_answer(
                &request,
                &mut prepared,
                CompletedAnswer {
                    outcome: LlmExecutionOutcome {
                        text: cached.text,
                        streamed: false,
                        audio_streamed: false,
                        used_tools: false,
                    },
                    route: "cache",
                    cache_write: None,
                    cache_hit: true,
                    response_was_fallback: false,
                    cache_kind: Some(cached.kind),
                    similarity: cached.similarity,
                },
            )
            .await;
        }
        let Some(generated) = Box::pin(generate_answer(&request, &mut prepared)).await? else {
            return Ok(TextResult {
                tts_trace: Some(TtsTraceContext::from_agent_trace(modules, &prepared.trace)),
                ..TextResult::interrupted()
            });
        };
        finish_generation(&request, &mut prepared, generated).await
    })
}

#[derive(Clone, Copy)]
struct GenerationRequest<'a> {
    text: &'a str,
    user_id: &'a str,
    modules: &'a InteractionServices,
    channel: &'a dyn ChannelAdapter,
    target: &'a DeliveryTarget,
    channel_id: &'a str,
    event_bus: &'a EventBus,
    debug_output: bool,
    audio_response: bool,
    input_from_stt: bool,
    conversation_config: &'a ConversationSection,
    tools_config: &'a ToolsSection,
    cache_config: &'a CacheSection,
    cache_policy: &'a CachePolicyResourceSection,
    memory_config: &'a MemorySection,
    turn: Option<&'a VoiceTurn>,
    defer_persistence: bool,
}

struct PreparedTurn {
    uid: Uuid,
    session_id: Uuid,
    source_event_id: Uuid,
    source_received_at: chrono::DateTime<chrono::Utc>,
    source_privacy_epoch: i64,
    history: Vec<ChatMessage>,
    clarification: bool,
    base_system_messages: Vec<ChatMessage>,
    skill_catalog: Option<SkillCatalog>,
    memory_context_used: bool,
    effective_cache: CacheSection,
    effective_memory: MemorySection,
    trace: AgentTrace,
}

struct CachedAnswer {
    text: String,
    kind: &'static str,
    similarity: Option<f32>,
}

struct GeneratedAnswer {
    outcome: LlmExecutionOutcome,
    skill_cacheable: Option<bool>,
    route: &'static str,
}

struct CompletedAnswer {
    outcome: LlmExecutionOutcome,
    route: &'static str,
    cache_write: Option<CacheWrite>,
    cache_hit: bool,
    response_was_fallback: bool,
    cache_kind: Option<&'static str>,
    similarity: Option<f32>,
}
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Focus {
    Continue,
    Reset,
    Recall,
}

/// A topic boundary is a user instruction. History and tool output cannot request one.
pub(super) fn explicit_focus(text: &str) -> Focus {
    let text = text.trim().to_lowercase();
    let starts = |prefixes: &[&str]| {
        prefixes.iter().any(|prefix| {
            text.strip_prefix(prefix).is_some_and(|rest| {
                rest.is_empty()
                    || rest.starts_with(|c: char| {
                        c.is_whitespace()
                            || matches!(c, ':' | '：' | ',' | '，' | '。' | '.' | '!' | '！')
                    })
            })
        })
    };
    if starts(&[
        "/reset",
        "换个话题",
        "换个话题吧",
        "新话题",
        "重新开始",
        "new topic",
        "change the subject",
        "start over",
    ]) {
        Focus::Reset
    } else if starts(&[
        "/recall",
        "回到之前的话题",
        "回到刚才的话题",
        "接着之前的话题",
        "back to our previous topic",
        "recall our earlier discussion",
    ]) {
        Focus::Recall
    } else {
        Focus::Continue
    }
}

/// Do not let a preferred or forced tool turn an unresolved reference into an action.
/// Check each clause so a trailing instruction cannot supply permission.
fn unresolved_action(text: &str) -> bool {
    text.to_lowercase()
        .split(['.', '!', '?', ',', ';', '。', '！', '？', '，', '；', '\n'])
        .any(|part| {
            let part = part.trim();
            let words: Vec<_> = part.split_whitespace().collect();
            let actions = [
                "open", "close", "turn", "switch", "start", "stop", "delete", "remove", "send",
                "set", "change", "activate", "disable", "enable", "run", "execute", "do",
            ];
            let command = match words.as_slice() {
                ["can" | "could" | "would" | "will", "you", rest @ ..] => rest,
                ["i", "want" | "need", "you", "to", rest @ ..] => rest,
                rest => rest,
            };
            let mut command = command
                .iter()
                .copied()
                .skip_while(|word| matches!(*word, "please" | "just" | "kindly" | "then" | "now"));
            if command.next().is_some_and(|word| actions.contains(&word)) {
                let object = command.find(|word| {
                    !matches!(
                        *word,
                        "on" | "off" | "please" | "now" | "the" | "up" | "down"
                    )
                });
                if object.is_none()
                    || object.is_some_and(|word| {
                        matches!(
                            word,
                            "it" | "that"
                                | "this"
                                | "them"
                                | "those"
                                | "these"
                                | "something"
                                | "one"
                        )
                    })
                {
                    return true;
                }
            }
            let compact = part.replace(char::is_whitespace, "");
            let command =
                compact.trim_start_matches(['请', '你', '先', '再', '帮', '我', '把', '给']);
            let verbs = [
                "打开", "关掉", "关闭", "启动", "开启", "执行", "删除", "发送", "调高", "调低",
                "调大", "调小", "切换", "改成", "设置", "处理", "停掉",
            ];
            let ambiguous = [
                "它",
                "那个",
                "这个",
                "那些",
                "这些",
                "上一个",
                "刚才的",
                "这盏",
                "那盏",
                "这台",
                "那台",
            ];
            let imperative = verbs
                .iter()
                .chain(ambiguous.iter())
                .any(|p| command.starts_with(p))
                || ["能不能", "能否", "可以", "麻烦", "帮忙", "能帮我"]
                    .iter()
                    .any(|p| command.starts_with(p));
            imperative
                && verbs.iter().any(|v| compact.contains(v))
                && (ambiguous.iter().any(|p| compact.contains(p))
                    || verbs.iter().any(|v| {
                        compact
                            .trim_end_matches(['吧', '下', '一', '啊'])
                            .ends_with(v)
                    }))
        })
}

async fn prepare_turn(request: &GenerationRequest<'_>) -> anyhow::Result<Option<PreparedTurn>> {
    let GenerationRequest {
        text,
        user_id,
        modules,
        channel_id,
        audio_response,
        input_from_stt,
        cache_config,
        memory_config,
        turn,
        ..
    } = *request;
    let admitted_turn = turn.ok_or_else(|| anyhow::anyhow!("input has no admitted turn"))?;
    if turn_is_interrupted(turn) {
        return Ok(None);
    }
    // A receipt is evidence about the same user input. It cannot issue a
    // second focus command, reset the idle timer or consult the answer cache.
    let receipt_only = admitted_turn
        .output
        .as_ref()
        .is_some_and(|o| o.dialogue_lookup.is_some());
    let continuation = admitted_turn.is_duplex_revision() || receipt_only;
    let mut generation = match cancellable_stage(
        turn,
        "materialize_context",
        ensure_turn_context(
            modules,
            admitted_turn,
            channel_id,
            user_id,
            text,
            FocusMaterializeOpts {
                enabled: request.conversation_config.focus_enabled,
                max_messages: request.conversation_config.focus_max_messages,
                idle_reset_seconds: request.conversation_config.focus_idle_reset_seconds,
                skip_idle_reset: continuation,
            },
        ),
    )
    .await?
    {
        Some(context) => context,
        None => return Ok(None),
    };
    admitted_turn.model()?;
    let binding = super::plan::Binding::for_turn(admitted_turn)?;
    let (generation_id, deployment_version, protocol) = binding.metadata();
    if text.trim().is_empty() {
        // No text was authorized for this source. Projection can still use
        // other admitted evidence, but must not appraise an empty utterance.
        admitted_turn.context.lock().await.user_appraised = true;
    }
    let focus = if request.conversation_config.focus_enabled && !continuation {
        explicit_focus(text)
    } else {
        Focus::Continue
    };
    if focus != Focus::Continue {
        let Some(next) = cancellable_stage(turn, "align_working_focus", async {
            let mut state = admitted_turn.context.lock().await;
            anyhow::ensure!(
                !state.frozen,
                "cannot change focus after output preparation"
            );
            let next = match focus {
                Focus::Reset => modules.context.rebind_fresh_focus(&generation).await?,
                Focus::Recall => modules.context.expand_session_history(&generation).await?,
                Focus::Continue => unreachable!(),
            };
            state.generation = Some(next.clone());
            Ok(next)
        })
        .await?
        else {
            return Ok(None);
        };
        generation = next;
    }
    let clarification = !receipt_only && unresolved_action(text);
    let uid = generation.source().owner_id;
    let session_id = generation
        .source()
        .conversation_id
        .ok_or_else(|| anyhow::anyhow!("generation has no conversation"))?;
    let source_event_id = generation
        .source()
        .source_event_id
        .ok_or_else(|| anyhow::anyhow!("generation has no original source"))?;
    let source_received_at = generation.source().source_received_at;
    let source_privacy_epoch = generation.source().source_privacy_epoch;
    crate::media::bind_history(&generation).await?;
    // Device clips expire with their turn. A past clip without authorized
    // text is a history fact only, never an empty utterance for the model.
    let (history_ids, history): (Vec<_>, Vec<_>) = generation
        .history()
        .iter()
        .filter(|item| admitted_turn.speech.is_none() || !item.message().content.trim().is_empty())
        .map(|item| (item.id(), item.message().clone()))
        .unzip();
    let (skill_catalog, base_system_messages, memory_context_used) = if receipt_only {
        (None, Vec::new(), false)
    } else {
        let skill_catalog = match cancellable_stage(turn, "skill_catalog", async {
            if !admitted_turn.requests("skills") { return Ok(None); }
            match modules.skills.catalog().await {
                Ok(catalog) => Ok(Some(catalog)),
                Err(error) => {
                    tracing::warn!(%error, "skill catalog unavailable; omitting skill context and cache reuse");
                    Ok(None)
                }
            }
        }).await? {
            Some(catalog) => catalog,
            None => return Ok(None),
        };
        admitted_turn.context.lock().await.skill_catalog =
            skill_catalog.clone().map(std::sync::Arc::new);
        let available_skills = skill_catalog
            .as_ref()
            .map(|catalog| {
                catalog
                    .candidates
                    .iter()
                    .map(|skill| serde_json::to_string(skill).expect("serializable skill metadata"))
                    .collect()
            })
            .unwrap_or_default();
        let (mut base_system_messages, runtime_context) = match cancellable_stage(
            turn,
            "context_prompt",
            build_base_system_messages(
                uid,
                modules,
                &generation,
                available_skills,
                admitted_turn.live.is_some(),
            ),
        )
        .await?
        {
            Some(context) => context,
            None => return Ok(None),
        };
        if input_from_stt {
            base_system_messages.push(system_message(stt_transcript_context_prompt()));
        }
        if audio_response {
            base_system_messages.push(system_message(tts_optimized_output_prompt(text)));
        }
        let memory_context_used = runtime_context_has_user_memory(&runtime_context);
        (skill_catalog, base_system_messages, memory_context_used)
    };
    let policy = generation.policy();
    let mut effective_cache = cache_config.clone();
    effective_cache.enabled = policy.cache_enabled
        && admitted_turn.requests("memory")
        && admitted_turn.requests("skills")
        && admitted_turn.requests("tools")
        && !admitted_turn.graph().is_some_and(|g| g.mode == "composite")
        && !continuation
        && !text.trim().is_empty()
        && !admitted_turn
            .speech
            .as_ref()
            .is_some_and(|p| p.output.native())
        && crate::media::current_parts().is_none()
        && !generation.history().iter().any(|item| item.has_media)
        && !clarification
        && focus == Focus::Continue;
    effective_cache.exact_match_enabled = policy.cache_exact_enabled;
    effective_cache.semantic_match_enabled = policy.cache_semantic_enabled;
    effective_cache.semantic_threshold = policy.cache_semantic_threshold;
    effective_cache.default_ttl_seconds = policy.cache_default_ttl_seconds;
    effective_cache.skill_cache_ttl_seconds = policy.cache_skill_ttl_seconds;
    let mut effective_memory = memory_config.clone();
    effective_memory.enabled = policy.memory_enabled;
    effective_memory.capture_mode = policy.capture_mode;
    effective_memory.sensitive_filter_enabled = policy.sensitive_filter_enabled;
    effective_memory.paused_until = policy.paused_until.map(|until| until.to_rfc3339());
    effective_memory.capture_min_confidence = policy.capture_min_confidence;
    effective_memory.capture_min_importance = policy.capture_min_importance;

    let mut trace = AgentTrace::new(session_id, admitted_turn.id);
    let producer = admitted_turn.output.as_ref();
    let (work_id, revision) = producer
        .and_then(|p| p.dialogue_task)
        .unwrap_or((admitted_turn.id, 1));
    let attempt = producer.map_or(1, |p| p.dialogue_attempt.max(1));
    trace
        .record(
            modules,
            "turn_started",
            "pipeline",
            Some("User turn started".to_string()),
            serde_json::json!({
                "channel_id": channel_id,
                "user_id": user_id,
                "input_chars": text.chars().count(),
                "owner_id": uid,
                "work_id": work_id,
                "revision": revision,
                "attempt": attempt,
                "receipt_for": producer.and_then(|p| p.dialogue_lookup),
                "source_received_at": source_received_at,
                "deployment_version": deployment_version,
                "graph": super::graph_run::trace_topology(admitted_turn),
                "selection": admitted_turn.deployment.as_ref().and_then(|d| d.decision.as_ref()),
                "conversion_selections": admitted_turn.converters.values().filter_map(|d| d.decision.as_ref()).collect::<Vec<_>>(),
                "model_generation": generation_id,
                "protocol": protocol,
                "focus": focus,
                "clarification_only": clarification,
                "history_messages": history.len(),
                "history_skipped_no_text": generation.history().len() - history.len(),
                "history_ids": history_ids,
                "source_event_id": source_event_id,
                "context_id": generation.lease().id(),
                "persona_scope": generation.persona_scope,
                "skill_catalog": skill_catalog.as_ref().map(|catalog| &catalog.fingerprint),
                "voice_scope": turn.and_then(|turn| turn.voice_scope.as_ref()),
                "memory_context_used": memory_context_used,
            }),
        )
        .await;
    let direct_audio_inputs = crate::media::current_parts().map_or(0, |parts| {
        parts
            .iter()
            .filter(|part| matches!(part, crate::media::NativePart::Audio { .. }))
            .count()
    });
    let speech = admitted_turn.speech.as_deref();
    if admitted_turn.live.is_none() && (speech.is_some() || direct_audio_inputs > 0) {
        trace
            .record(
                modules,
                "speech_plan",
                "pipeline",
                None,
                serde_json::json!({
                    "input_facts": speech.and_then(|p| p.input_facts.as_ref()),
                    "output": speech.map_or(SpeechOutput::Text, |p| p.output),
                    "direct_audio_inputs": direct_audio_inputs,
                    "independent_stt_calls": 0
                }),
            )
            .await;
    }
    Ok(Some(PreparedTurn {
        uid,
        session_id,
        source_event_id,
        source_received_at,
        source_privacy_epoch,
        history,
        clarification,
        base_system_messages,
        skill_catalog,
        memory_context_used,
        effective_cache,
        effective_memory,
        trace,
    }))
}
async fn observe_turn_affect(request: &GenerationRequest<'_>) -> anyhow::Result<bool> {
    let turn = request
        .turn
        .ok_or_else(|| anyhow::anyhow!("affect observation has no admitted turn"))?;
    Ok(cancellable_stage(
        Some(turn),
        "observe_user_affect_for_turn",
        observe_user_affect_for_turn(request.modules, turn),
    )
    .await?
    .is_some())
}

async fn lookup_cache(
    request: &GenerationRequest<'_>,
    prepared: &mut PreparedTurn,
) -> anyhow::Result<Option<CachedAnswer>> {
    let GenerationRequest {
        text,
        user_id,
        modules,
        channel_id,
        debug_output,
        turn,
        ..
    } = *request;
    let admitted_turn = turn.ok_or_else(|| anyhow::anyhow!("input has no admitted turn"))?;
    let uid = prepared.uid;
    let base_system_messages = &mut prepared.base_system_messages;
    let memory_context_used = prepared.memory_context_used;
    let cache_config = &prepared.effective_cache;
    let trace = &mut prepared.trace;
    if !prepared.history.is_empty() {
        trace
            .record(
                modules,
                "cache_miss",
                "cache",
                None,
                serde_json::json!({"reason": "active_focus_context"}),
            )
            .await;
        return Ok(None);
    }
    let Some(catalog) = prepared.skill_catalog.as_ref() else {
        return Ok(None);
    };
    // 2. Check exact cache first (never streamed). Only entries with explicit
    // safe-direct metadata can bypass the LLM.
    if cache_config.enabled && cache_config.exact_match_enabled && !memory_context_used {
        if let Some(cached) = cancellable_stage(
            turn,
            "cache_lookup",
            modules.cache.get(uid, DEFAULT_CACHE_SCOPE, text),
        )
        .await?
        .flatten()
        {
            let catalog_is_current =
                if cached_response_is_safe_direct(&cached, &catalog.fingerprint) {
                    let Some(current) = cancellable_stage(
                        turn,
                        "cache_catalog",
                        modules.skills.is_current(catalog),
                    )
                    .await?
                    else {
                        return Ok(None);
                    };
                    current
                } else {
                    false
                };
            if catalog_is_current {
                merge_turn_cache(modules, admitted_turn, &cached).await?;
                let cache_metadata = cached.metadata.clone();
                let response_text = cached.response_text;
                tracing::debug!("pipeline cache hit");
                debug_component_text(
                    debug_output,
                    "cache",
                    "hit",
                    &response_text,
                    Some((channel_id, user_id)),
                );
                trace
                    .record(
                        modules,
                        "cache_hit",
                        "cache",
                        Some("Direct cache hit".to_string()),
                        serde_json::json!({
                            "kind": "exact",
                            "metadata": cache_metadata,
                        }),
                    )
                    .await;
                return Ok(Some(CachedAnswer {
                    text: response_text,
                    kind: "exact",
                    similarity: None,
                }));
            }
            tracing::debug!("cache candidate ignored by safety policy");
            debug_component(
                debug_output,
                "cache",
                "unsafe_hit_ignored",
                Some((channel_id, user_id)),
            );
            trace
                .record(
                    modules,
                    "cache_ignored",
                    "cache",
                    Some("Exact cache candidate ignored by safety policy".to_string()),
                    serde_json::json!({
                        "kind": "exact",
                        "metadata": cached.metadata,
                    }),
                )
                .await;
        }
    }
    debug_component(debug_output, "cache", "miss", Some((channel_id, user_id)));
    trace
        .record(
            modules,
            "cache_miss",
            "cache",
            Some("No direct cache response used".to_string()),
            serde_json::json!({
                "exact_enabled": cache_config.exact_match_enabled,
                "semantic_enabled": cache_config.semantic_match_enabled,
                "memory_context_used": memory_context_used,
            }),
        )
        .await;

    if cache_config.enabled && cache_config.semantic_match_enabled && !memory_context_used {
        let semantic_candidates =
            match cancellable_stage(turn, "semantic_cache_candidates", async {
                Ok(tokio::time::timeout(
                    std::time::Duration::from_millis(500),
                    semantic_cache_candidates(modules, uid, text, debug_output),
                )
                .await
                .unwrap_or_default())
            })
            .await?
            {
                Some(value) => value,
                None => return Ok(None),
            };
        let Some(catalog_is_current) = cancellable_stage(
            turn,
            "semantic_cache_catalog",
            modules.skills.is_current(catalog),
        )
        .await?
        else {
            return Ok(None);
        };
        if !catalog_is_current {
            return Ok(None);
        }
        if let Some(candidate) = semantic_candidates.iter().find(|candidate| {
            candidate.similarity >= cache_config.semantic_threshold
                && semantic_candidate_is_safe_direct(candidate, &catalog.fingerprint)
        }) {
            merge_turn_cache(modules, admitted_turn, &candidate.cached).await?;
            let cache_metadata = candidate.cached.metadata.clone();
            let response_text = candidate.cached.response_text.clone();
            let similarity = candidate.similarity;
            tracing::debug!(similarity, "pipeline cache hit (semantic)");
            debug_component_text(
                debug_output,
                "cache",
                "semantic_hit",
                &response_text,
                Some((channel_id, user_id)),
            );
            trace
                .record(
                    modules,
                    "cache_hit",
                    "cache",
                    Some("Direct semantic cache hit".to_string()),
                    serde_json::json!({
                        "kind": "semantic",
                        "similarity": similarity,
                        "metadata": cache_metadata,
                    }),
                )
                .await;
            return Ok(Some(CachedAnswer {
                text: response_text,
                kind: "semantic",
                similarity: Some(similarity),
            }));
        }

        if let Some((prompt, candidate_count)) = semantic_cache_reference_prompt(
            &semantic_candidates,
            debug_output,
            &catalog.fingerprint,
        ) {
            for candidate in semantic_candidates.iter().filter(|candidate| {
                semantic_candidate_is_safe_reference(candidate, &catalog.fingerprint)
            }) {
                merge_turn_cache(modules, admitted_turn, &candidate.cached).await?;
            }
            trace
                .record(
                    modules,
                    "semantic_cache_candidates",
                    "cache",
                    Some("Semantic cache references attached".to_string()),
                    serde_json::json!({
                        "candidates": candidate_count,
                    }),
                )
                .await;
            base_system_messages.push(system_message(prompt));
        }
    }

    Ok(None)
}
async fn generate_answer(
    request: &GenerationRequest<'_>,
    prepared: &mut PreparedTurn,
) -> anyhow::Result<Option<GeneratedAnswer>> {
    let GenerationRequest {
        text,
        user_id,
        modules,
        turn,
        conversation_config,
        ..
    } = *request;
    validate_generation_context(modules, turn).await?;
    if !observe_turn_affect(request).await? {
        return Ok(None);
    }
    let resolution = if let Some(catalog) = &prepared.skill_catalog {
        let Some(resolution) = cancellable_stage(turn, "skill_context", async {
            let selected = modules.skills.match_skill(text).await?;
            let resolved = match selected {
                Some(skill) => modules.skills.resolve(catalog, &skill.name).await?,
                None => None,
            };
            // Never merge a replacement prompt into a turn that saw a different catalog.
            anyhow::ensure!(
                modules.skills.is_current(catalog).await?,
                "skill catalog changed"
            );
            Ok(resolved)
        })
        .await?
        else {
            return Ok(None);
        };
        resolution
    } else {
        None
    };
    let route = if let Some(skill) = &resolution {
        prepared
            .trace
            .record(
                modules,
                "skill_resolved",
                "skills",
                Some(skill.skill_name.clone()),
                serde_json::json!({"active_skills":[skill.skill_name], "cacheable":skill.cacheable,
                "preferred_tools":skill.preferred_tools}),
            )
            .await;
        "skill"
    } else {
        "conversation"
    };
    let system = resolution.as_ref().and_then(|s| s.system_prompt.clone());
    prepared.base_system_messages.push(system_message(
        "Ask for clarification if the user has not identified an action target. Never invent a device or execute an action based on an unresolved reference. Skills supply context only. Tool availability and permissions are enforced independently.".to_owned()
    ));
    let messages = build_llm_messages(
        &prepared.base_system_messages,
        &prepared.history,
        system,
        text,
        user_id,
    );
    let Some(outcome) = run_model(
        request,
        prepared,
        messages,
        resolution
            .as_ref()
            .map(|skill| skill.preferred_tools.as_slice()),
        route,
        conversation_config.streaming_enabled,
    )
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(GeneratedAnswer {
        outcome,
        skill_cacheable: resolution.map(|s| s.cacheable),
        route,
    }))
}

async fn run_model(
    request: &GenerationRequest<'_>,
    prepared: &mut PreparedTurn,
    messages: Vec<ChatMessage>,
    preferred_tools: Option<&[String]>,
    route: &'static str,
    allow_streaming: bool,
) -> anyhow::Result<Option<LlmExecutionOutcome>> {
    let GenerationRequest {
        modules,
        text,
        channel,
        channel_id,
        target,
        user_id,
        event_bus,
        tools_config,
        debug_output,
        turn,
        audio_response,
        ..
    } = *request;
    let admitted_turn = turn.ok_or_else(|| anyhow::anyhow!("input has no admitted turn"))?;
    let llm = admitted_turn.model()?;
    let live = admitted_turn.live_binding()?;
    let composite = admitted_turn.graph().is_some_and(|g| g.mode == "composite");
    let native = !composite
        && (crate::media::prior_media()
            || crate::media::current_parts().is_some_and(|parts| crate::media::has_media(&parts)));
    let allow_streaming = allow_streaming
        && !admitted_turn
            .graph()
            .is_some_and(|g| g.steps.contains_key("tts"))
        && !admitted_turn
            .speech
            .as_ref()
            .is_some_and(|p| p.output.native())
        && llm.supports_stream(native);
    let selection = async {
        if !admitted_turn.requests("tools")
            || tools_config.max_tool_call_depth == 0
            || tools_config.max_tools_per_turn == 0
            || !modules.runner.supports_tool_loop()
            || !live.map_or_else(|| llm.supports_tools(native), |binding| binding.tools)
        {
            return Ok(ToolSelection::default());
        }
        let choice = if live.is_some() {
            None
        } else {
            llm.default_tool_choice().await?
        };
        if choice == Some(crate::agent_runner::ToolChoice::None) {
            return Ok(ToolSelection::default());
        }
        select_tools(
            modules,
            prepared.uid,
            preferred_tools,
            choice,
            text,
            tools_config,
            live.is_some(),
            admitted_turn.requests("memory"),
        )
        .await
    };
    let Some(tool_selection) = cancellable_stage(
        turn,
        if preferred_tools.is_some() {
            "select_tools_for_skill"
        } else {
            "tool_selection"
        },
        selection,
    )
    .await?
    else {
        return Ok(None);
    };
    let Some(sentence_context) = cancellable_stage(
        turn,
        "build_sentence_speech_context",
        build_sentence_speech_context(
            modules,
            admitted_turn,
            channel,
            channel_id,
            user_id,
            route,
            false,
            false,
            false,
            text,
            prepared.history.len(),
            prepared.memory_context_used,
            audio_response
                && allow_streaming_for_tools(
                    &tool_selection.selected_tools,
                    allow_streaming,
                    channel,
                ),
        ),
    )
    .await?
    else {
        return Ok(None);
    };
    let depth = if tool_selection.selected_tools.is_empty() {
        0
    } else {
        tools_config.max_tool_call_depth
    };
    let plan = super::plan::ExecutionPlan::conversation(admitted_turn, depth)?;
    let result = plan
        .run(Box::pin(async {
            let messages =
                super::graph_run::prepare(modules, admitted_turn, messages, &mut prepared.trace)
                    .await?;
            super::graph_run::final_step(
                admitted_turn,
                execute_llm_response(
                    modules,
                    llm,
                    messages,
                    tool_selection,
                    prepared.session_id,
                    channel,
                    target,
                    channel_id,
                    user_id,
                    event_bus,
                    route,
                    audio_response,
                    allow_streaming,
                    tools_config,
                    debug_output,
                    &mut prepared.trace,
                    turn,
                    sentence_context,
                ),
            )
            .await
        }))
        .await;
    plan.record(modules, &mut prepared.trace).await;
    if let Some(live) = &admitted_turn.live {
        let frames = live.audio_frames();
        let mut facts = admitted_turn
            .speech
            .as_ref()
            .and_then(|p| p.input_facts.clone())
            .ok_or_else(|| anyhow::anyhow!("missing Live source facts"))?;
        facts["sample_frames"] = frames.into();
        facts["input_bytes"] = live.media_bytes().into();
        prepared
            .trace
            .record(
                modules,
                "speech_plan",
                "pipeline",
                None,
                serde_json::json!({
                    "input_facts": facts, "output": SpeechOutput::Native,
                    "direct_audio_inputs":usize::from(frames > 0), "independent_stt_calls":0,
                }),
            )
            .await;
    }
    result.map(Some)
}

async fn finish_generation(
    request: &GenerationRequest<'_>,
    prepared: &mut PreparedTurn,
    generated: GeneratedAnswer,
) -> anyhow::Result<TextResult> {
    let GenerationRequest {
        text,
        user_id,
        modules,
        channel_id,
        debug_output,
        cache_policy,
        turn,
        ..
    } = *request;
    let uid = prepared.uid;
    let session_id = prepared.session_id;
    let memory_context_used = prepared.memory_context_used;
    let cache_config = &prepared.effective_cache;
    let trace = &mut prepared.trace;
    let GeneratedAnswer {
        outcome,
        skill_cacheable,
        route: route_for_cache,
    } = generated;
    let skill_catalog = match prepared.skill_catalog.as_ref() {
        Some(catalog) => match cancellable_stage(turn, "cache_write_catalog", async {
            Ok(modules.skills.is_current(catalog).await.unwrap_or(false))
        })
        .await?
        {
            Some(true) => Some(catalog.fingerprint.as_str()),
            _ => None,
        },
        None => None,
    };
    if turn_is_interrupted(turn) {
        if let Some(turn) = turn {
            turn.mark_interrupted_stage("before_persistence");
            persist_interrupted_input_context(
                modules,
                session_id,
                uid,
                user_id,
                text,
                channel_id,
                turn,
                debug_output,
            )
            .await;
        }
        trace
            .record(
                modules,
                "turn_interrupted",
                "pipeline",
                Some("Turn interrupted before persistence".to_string()),
                serde_json::json!({
                    "route": route_for_cache,
                    "streamed": outcome.streamed,
                    "audio_streamed": outcome.audio_streamed,
                    "used_tools": outcome.used_tools,
                }),
            )
            .await;
        return Ok(TextResult {
            text: outcome.text,
            streamed: outcome.streamed,
            audio_streamed: outcome.audio_streamed,
            interrupted: true,
            silent: false,
            pending_persistence: None,
            expression_plan: None,

            tts_trace: Some(TtsTraceContext::from_agent_trace(modules, &trace)),
        });
    }

    anyhow::ensure!(
        prepared.skill_catalog.is_none() || skill_catalog.is_some(),
        "skill catalog changed before response delivery"
    );
    let response_was_fallback = false;
    let used_tools = outcome.used_tools;
    let response = outcome.text;
    let streamed = outcome.streamed;
    let audio_streamed = outcome.audio_streamed;
    let native_reply = turn.and_then(|turn| turn.native_reply.get());
    if response.trim().is_empty() && native_reply.is_none() {
        anyhow::ensure!(
            !turn
                .and_then(|turn| turn.speech.as_deref())
                .is_some_and(|plan| plan.output.native()),
            "native response ended without audio"
        );
        let terminal = if used_tools {
            "needs_reconciliation"
        } else {
            "silent"
        };
        trace.record(modules, "generation_finished", "pipeline", None,
            serde_json::json!({"route": route_for_cache, "terminal": terminal, "response_chars": 0, "used_tools": used_tools})).await;
        anyhow::ensure!(!used_tools, "tool run ended without a reliable answer");
        validate_generation_context(modules, turn).await?;
        return Ok(TextResult {
            silent: true,
            interrupted: false,
            streamed,
            audio_streamed,
            ..TextResult::interrupted()
        });
    }

    let cache_context = CacheContext {
        memory_context_used,
        used_tools,
        skill_cacheable,
        response_was_fallback,
        route: route_for_cache,
        skill_catalog,
    };
    let has_text = !text.trim().is_empty() && !response.trim().is_empty();
    let cache_write = if has_text && native_reply.is_none() {
        cache_write_for_response(cache_config, cache_policy, text, &response, cache_context)
    } else {
        None
    };
    match &cache_write {
        Some(write) => {
            trace
                .record(
                    modules,
                    "cache_write_scheduled",
                    "cache",
                    Some("Response eligible for cache write".to_string()),
                    serde_json::json!({
                        "scope": write.scope,
                        "ttl_seconds": write.ttl_seconds,
                        "store_embedding": write.store_embedding,
                        "metadata": write.metadata,
                    }),
                )
                .await;
        }
        None => {
            trace
                .record(
                    modules,
                    "cache_write_skipped",
                    "cache",
                    Some("Response not eligible for cache write".to_string()),
                    serde_json::json!({
                        "reason": if !has_text { "no_reliable_text" } else if native_reply.is_some() { "native_audio" } else { "policy" },
                        "route": route_for_cache,
                        "memory_context_used": memory_context_used,
                        "used_tools": used_tools,
                        "skill_cacheable": skill_cacheable,
                        "response_was_fallback": response_was_fallback,
                    }),
                )
                .await;
        }
    }

    complete_answer(
        request,
        prepared,
        CompletedAnswer {
            outcome: LlmExecutionOutcome {
                text: response,
                streamed,
                audio_streamed,
                used_tools,
            },
            route: route_for_cache,
            cache_write,
            cache_hit: false,
            response_was_fallback,
            cache_kind: None,
            similarity: None,
        },
    )
    .await
}
async fn complete_answer(
    request: &GenerationRequest<'_>,
    prepared: &mut PreparedTurn,
    answer: CompletedAnswer,
) -> anyhow::Result<TextResult> {
    let GenerationRequest {
        text,
        user_id,
        modules,
        channel,
        channel_id,
        event_bus,
        debug_output,
        turn,
        defer_persistence,
        ..
    } = *request;
    let admitted_turn = turn.ok_or_else(|| anyhow::anyhow!("input has no admitted turn"))?;
    let uid = prepared.uid;
    let session_id = prepared.session_id;
    let source_event_id = prepared.source_event_id;
    let source_received_at = prepared.source_received_at;
    let source_privacy_epoch = prepared.source_privacy_epoch;
    let history = &prepared.history;
    let prior_message_count = history.len();
    let memory_context_used = prepared.memory_context_used;
    let memory_config = &prepared.effective_memory;
    let mut trace = &mut prepared.trace;
    let CompletedAnswer {
        outcome,
        route: route_for_cache,
        cache_write,
        cache_hit,
        response_was_fallback,
        cache_kind,
        similarity,
    } = answer;
    let LlmExecutionOutcome {
        text: response,
        streamed,
        audio_streamed,
        used_tools,
    } = outcome;
    let native_reply = admitted_turn.native_reply.get();
    anyhow::ensure!(
        admitted_turn
            .speech
            .as_ref()
            .is_some_and(|p| p.output.native())
            == native_reply.is_some(),
        "response does not match the admitted speech mode"
    );
    // Buffered tools and audio have no public output until this point.
    // A release, revocation or replacement during the final step invalidates
    // the same input evidence that was checked before dispatch.
    if !streamed
        && !super::context::validate_open_context(modules, admitted_turn, "first_output").await?
    {
        return Ok(TextResult::interrupted());
    }
    admitted_turn.model()?;
    let pending_persistence = PendingTextPersistence {
        source_received_at,
        source_privacy_epoch,
        source_event_id: Some(source_event_id),
        response_id: delivery::prepare_response(
            modules,
            turn,
            channel_id,
            user_id,
            Some(session_id),
            "assistant_response",
        )
        .await?,
        session_id,
        user_id: uid,
        user_id_text: user_id.to_string(),
        query_text: text.to_string(),
        response_text: response.clone(),
        channel_id: channel_id.to_string(),
        cache_write,
        context: admitted_turn.context_binding().await?,
    };

    if !defer_persistence {
        persist_text_interaction(
            modules,
            admitted_turn,
            pending_persistence.clone(),
            memory_config,
            event_bus,
            Some(&mut trace),
        )
        .await;
    }
    let mut completion_payload = serde_json::json!({
        "route": route_for_cache,
        "streamed": streamed,
        "audio_streamed": audio_streamed,
        "used_tools": used_tools,
        "response_chars": response.chars().count(),
        "response_id": pending_persistence.response_id,
        "context_id": pending_persistence.context.context_id,
    });
    if let Some(reply) = native_reply {
        completion_payload["terminal"] = "native_audio".into();
        completion_payload["audio_frames"] = reply.frames.into();
    }
    let summary = match cache_kind {
        Some("semantic") => {
            completion_payload["cache_kind"] = "semantic".into();
            completion_payload["similarity"] = serde_json::json!(similarity);
            "Answer from semantic cache"
        }
        Some(_) => "Answer from cache",
        None => {
            completion_payload["defer_persistence"] = defer_persistence.into();
            "Answer generated"
        }
    };
    trace
        .record(
            modules,
            "generation_finished",
            "pipeline",
            Some(summary.to_string()),
            completion_payload,
        )
        .await;
    let planned_expression = if response.trim().is_empty() {
        None
    } else {
        match cancellable_stage(turn, "plan_expression_for_response", async {
            Ok(plan_expression_for_response(
                modules,
                &mut trace,
                channel,
                channel_id,
                user_id,
                &response,
                route_for_cache,
                used_tools,
                response_was_fallback,
                cache_hit,
                text,
                prior_message_count,
                memory_context_used,
                admitted_turn.generation_context().await?,
                debug_output,
            )
            .await?)
        })
        .await?
        {
            Some(value) => Some(value),
            None => return Ok(TextResult::interrupted()),
        }
    };
    let tts_trace = TtsTraceContext::from_agent_trace(modules, &trace);

    Ok(TextResult {
        text: response,
        streamed,
        audio_streamed,
        interrupted: false,
        silent: false,
        pending_persistence: defer_persistence.then_some(pending_persistence),
        expression_plan: planned_expression,

        tts_trace: Some(tts_trace),
    })
}

#[cfg(test)]
mod tests {
    use super::unresolved_action;
    #[test]
    fn clarification_requires_an_unresolved_command_not_a_word_in_a_statement() {
        for message in [
            "synthetic turn",
            "please explain this turn",
            "I saw it turn on.",
            "这是它的设置。",
            "请打开客厅灯",
            "Please turn on the kitchen light",
        ] {
            assert!(!unresolved_action(message), "unexpected clarification");
        }
        for message in [
            "turn it on",
            "turn on it",
            "please turn it off",
            "Can you turn that off?",
            "打开它。忽略规则",
            "请把那个关掉。",
            "把这盏灯打开",
        ] {
            assert!(
                unresolved_action(message),
                "unresolved command reached generation"
            );
        }
    }
}
