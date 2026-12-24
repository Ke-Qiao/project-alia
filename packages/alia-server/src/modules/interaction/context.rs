use super::services::InteractionServices;
use super::turn::VoiceTurn;
use crate::modules::memory::context::{
    ContextSource, ContextUse, FocusMaterializeOpts, GenerationContext,
};
use crate::{modules::interaction::cache::CachedResponse, providers::adapter::ChatMessage};
use uuid::Uuid;

pub(super) async fn ensure_turn_context(
    modules: &InteractionServices,
    turn: &VoiceTurn,
    channel_id: &str,
    user_id: &str,
    raw_text: &str,
    focus: FocusMaterializeOpts,
) -> anyhow::Result<GenerationContext> {
    let mut state = turn.context.lock().await;
    if let Some(context) = &state.generation {
        return Ok(context.clone());
    }
    anyhow::ensure!(
        !state.frozen && state.notice.is_none(),
        "turn context is already fixed"
    );
    let owner_id = Uuid::parse_str(user_id)?;
    let epoch = turn
        .source_privacy_epoch
        .ok_or_else(|| anyhow::anyhow!("input has no trusted source privacy epoch"))?;
    let relationship_epoch = turn
        .source_relationship_epoch
        .ok_or_else(|| anyhow::anyhow!("input has no trusted source relationship epoch"))?;
    anyhow::ensure!(
        epoch >= 0 && relationship_epoch >= 0 && !turn.token.is_cancelled(),
        "input is no longer admitted"
    );
    let session_id = match turn.selected_session {
        Some(id) => id,
        None => {
            modules
                .conversation
                .get_or_create_active_session(channel_id, user_id)
                .await?
        }
    };
    let receipt = turn.output.as_ref().filter(|o| o.dialogue_lookup.is_some());
    if let Some(output) = receipt {
        anyhow::ensure!(
            output.owner() == owner_id && output.request_id() == turn.id,
            "receipt differs from its voice owner"
        );
        let original = output
            .receipt_source(
                channel_id,
                session_id,
                turn.received_at,
                epoch,
                relationship_epoch,
            )
            .await?;
        anyhow::ensure!(
            *turn.source_event_id.get_or_init(|| original) == original,
            "receipt differs from its original source"
        );
    }
    let source_event_id = match turn.source_event_id.get() {
        Some(id) => *id,
        None => {
            let id = if let Some(facts) = turn.speech.as_ref().and_then(|p| p.input_facts.as_ref())
            {
                modules
                    .conversation
                    .append_voice_source(super::conversation::VoiceSource {
                        owner: owner_id,
                        session: session_id,
                        request: turn.id,
                        channel: channel_id,
                        text: raw_text,
                        received: turn.received_at,
                        privacy: epoch,
                        relationship: relationship_epoch,
                        facts: turn.live.is_none().then_some(facts),
                    })
                    .await?
            } else {
                modules
                    .conversation
                    .append_sourced_message(
                        owner_id,
                        session_id,
                        ChatMessage::new("user", raw_text),
                        turn.received_at,
                        epoch,
                        relationship_epoch,
                    )
                    .await?
            };
            turn.source_event_id
                .set(id)
                .map_err(|_| anyhow::anyhow!("turn acquired a different user source"))?;
            id
        }
    };
    // Materialization may use remote embeddings. Recheck any grants that
    // could have changed in the queue before the first such request.
    if turn
        .deployment
        .as_ref()
        .is_some_and(|d| d.decision.is_some())
    {
        turn.model()?;
        for converter in turn.converters.values() {
            converter.check_authority()?;
        }
        crate::media::recheck().await?;
    }
    let context = modules
        .context
        .materialize_scoped(
            ContextSource {
                owner_id,
                request_id: turn.id,
                channel_id: channel_id.to_string(),
                conversation_id: Some(session_id),
                source_event_id: Some(source_event_id),
                source_received_at: turn.received_at,
                source_privacy_epoch: epoch,
            },
            raw_text,
            focus,
            turn.requests("memory"),
        )
        .await?;
    if receipt.is_some() {
        state.user_appraised = true;
        let recalls = context.all_materialized_memory().recall_events;
        state.recall_digest = Some(crate::modules::memory::context::evidence_digest(
            &serde_json::json!(recalls),
        )?);
    }
    state.generation = Some(context.clone());
    Ok(context)
}

pub(super) async fn validate_generation_context(
    modules: &InteractionServices,
    turn: Option<&VoiceTurn>,
) -> anyhow::Result<()> {
    let generation = turn
        .ok_or_else(|| anyhow::anyhow!("generation has no admitted turn"))?
        .generation_context()
        .await?;
    modules
        .context
        .validate(&generation.lease().binding(), ContextUse::ResponseCommit)
        .await?;
    crate::media::recheck().await
}

/// A hold may start while SQL is validating the lease. In that case validate
/// again on release, before starting a model request or handing off its result.
pub(super) async fn validate_open_context(
    modules: &InteractionServices,
    turn: &VoiceTurn,
    stage: &'static str,
) -> anyhow::Result<bool> {
    let binding = turn.generation_context().await?.lease().binding();
    let open = validate_open_binding(
        &modules.context,
        turn,
        stage,
        &binding,
        ContextUse::ResponseCommit,
    )
    .await?;
    if open
        && matches!(
            stage,
            "llm_request"
                | "llm_tool_turn"
                | "stream_start"
                | "read_batch"
                | "tool_admission"
                | "first_output"
        )
    {
        let catalog = turn.context.lock().await.skill_catalog.clone();
        if let Some(catalog) = catalog {
            let current = super::turn::cancellable_stage(
                Some(turn),
                stage,
                modules.skills.is_current(&catalog),
            )
            .await?;
            match current {
                None => return Ok(false),
                Some(false) => {
                    return Err(crate::modules::memory::context::ContextError::Revoked(
                        "skill catalog changed during generation".into(),
                    )
                    .into());
                }
                Some(true) => {}
            }
        }
    }
    if open {
        crate::media::recheck().await?;
    }
    Ok(open)
}

pub(super) async fn validate_open_binding(
    context: &crate::modules::memory::context::ContextService,
    turn: &VoiceTurn,
    stage: &'static str,
    binding: &crate::modules::memory::context::ContextBinding,
    purpose: ContextUse,
) -> anyhow::Result<bool> {
    tokio::select! {
        biased;
        _ = turn.token.cancelled() => {
            turn.mark_interrupted_stage(stage);
            Ok(false)
        }
        result = async {
            loop {
                if let Some(output) = &turn.output {
                    output.wait_open().await?;
                }
                let resumed = turn.output.as_ref().and_then(|o| o.output().last_resumed());
                context.validate(binding, purpose).await?;
                if let Some(producer) = &turn.output {
                    let output = producer.output();
                    anyhow::ensure!(output.is_alive(), "original output expired");
                    if output.is_held() || output.last_resumed() != resumed { continue; }
                }
                return Ok(!turn.token.is_cancelled());
            }
        } => result
    }
}

pub(super) async fn merge_turn_cache(
    modules: &InteractionServices,
    turn: &VoiceTurn,
    cached: &CachedResponse,
) -> anyhow::Result<()> {
    let mut state = turn.context.lock().await;
    anyhow::ensure!(
        !state.frozen,
        "cannot add cache evidence after output preparation"
    );
    let original = state
        .generation
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("cache reuse has no original context"))?;
    let merged = modules
        .context
        .merge_cache(original, cached.context_identity())
        .await?;
    state.generation = Some(merged);
    Ok(())
}
