use super::debug::{debug_component_text, log_channel_delivery_failure};
use super::delivery;
use super::error_notice::{InteractionErrorStage, notify_interaction_error};
use super::expression::execute_expression_and_trace;
use super::generation::process_text;
use super::persistence::{persist_interrupted_user_context, persist_text_interaction};
use super::policy::InteractionPolicies;
use super::runtime::resolve_event_channel;
use super::services::InteractionServices;
use super::speech::SpeechOutput;
use super::streaming::{TtsDeliveryOutcome, deliver_tts_audio};
use super::turn::{
    VoiceSessionScope, VoiceTurn, VoiceTurnRegistry, cancellable_stage, turn_is_interrupted,
};
use super::voice_input::RecognizedVoiceInput;
use crate::channels::ChannelRegistry;
use crate::channels::adapter::{ChannelAdapter, ChannelEvent};
use crate::config::{
    CachePolicyResourceSection, CacheSection, ConversationSection, MemorySection, ToolsSection,
};
use crate::event::EventBus;
use crate::expression::orchestrator::ExpressionExecutionPhase;
use crate::modules::delivery::{
    transport::DeliveryTarget,
    types::{DeliveryMedium, DeliveryStatus, PlaybackEvidence},
};
use uuid::Uuid;

pub(super) enum InteractionInput {
    ChannelEvent(
        ChannelEvent,
        Option<std::sync::Arc<crate::deployment::DeploymentSnapshot>>,
    ),
    Recognized(RecognizedVoiceInput),
    Web(super::web::WebInput),
}

pub(super) async fn process_recognized_voice(
    input: RecognizedVoiceInput,
    modules: &InteractionServices,
    channels: &ChannelRegistry,
    event_bus: &EventBus,
    voice_turns: &VoiceTurnRegistry,
    debug_output: bool,
    policy: &InteractionPolicies,
) -> anyhow::Result<()> {
    if input.cancel.is_cancelled()
        || (input.audio.is_none() && input.live.is_none() && input.transcript.trim().is_empty())
    {
        return Ok(());
    }
    let deployment = input
        .deployment
        .clone()
        .ok_or_else(|| anyhow::anyhow!("voice input not admitted to a deployment"))?;
    let (channel_id, channel) = resolve_event_channel(channels, &input.channel_id).await?;
    let channel = if let Some(binding) = &input.output {
        let output = &binding.producer;
        let transport: std::sync::Arc<dyn crate::modules::delivery::transport::DeliveryTransport> =
            binding.channel.clone();
        anyhow::ensure!(
            ((input.audio.is_none() && input.live.is_none())
                || std::sync::Arc::ptr_eq(&channel, &binding.channel))
                && output.request_id() == input.request_id
                && output.owner().to_string() == input.user_id
                && output.scope()
                    == VoiceSessionScope {
                        session_id: input.session_id,
                        device_boot_id: input.device_boot_id,
                        generation_epoch: input.generation_epoch,
                    }
                && output.channel().channel_id() == channel_id
                && std::sync::Arc::ptr_eq(&output.channel(), &transport),
            "recognized input differs from its original output owner"
        );
        binding.channel.clone()
    } else {
        channel
    };
    if input.cancel.is_cancelled() {
        return Ok(());
    }
    let producer = input.output.as_ref().map(|o| o.producer.as_ref());
    let original = deployment.conversation.generation;
    let (deployment, converters, session) =
        if input.live.is_some() || producer.is_some_and(|p| p.dialogue_notice.is_some()) {
            (deployment, Default::default(), None)
        } else if let Some(frozen) = producer.and_then(|p| p.dialogue_binding.get()) {
            frozen.deployment.check_authority()?;
            (
                frozen.deployment.clone(),
                frozen.converters.clone(),
                frozen.session,
            )
        } else {
            if let Some(clip) = &input.audio {
                clip.validate(&input)?;
            }
            super::admission::channel(
                modules,
                &deployment,
                crate::modules::memory::context::ContextSource {
                    owner_id: Uuid::parse_str(&input.user_id)?,
                    request_id: input.request_id,
                    channel_id: channel_id.clone(),
                    conversation_id: None,
                    source_event_id: None,
                    source_received_at: input.source_received_at,
                    source_privacy_epoch: input.source_privacy_epoch,
                },
                &policy.conversation,
                if input.audio.is_some() {
                    ""
                } else {
                    &input.transcript
                },
                input.audio.as_ref().map(|audio| audio.wav_bytes()),
                true,
                producer
                    .and_then(|p| p.dialogue_task)
                    .is_some_and(|(_, rev)| rev > 1),
            )
            .await?
        };
    let admission = super::speech::admit(
        &input,
        &deployment,
        &converters,
        channel.as_ref(),
        modules.tts.enabled(),
    )
    .await?;
    if input.live.is_none()
        && deployment.decision.is_some()
        && let Some(producer) = producer.filter(|p| p.dialogue_notice.is_none())
    {
        super::admission::VoiceAdmission {
            deployment: deployment.clone(),
            converters: converters.clone(),
            session,
        }
        .pin(producer, original)
        .await?;
    }
    let target = DeliveryTarget {
        voice: Some(VoiceSessionScope {
            session_id: input.session_id,
            device_boot_id: input.device_boot_id,
            generation_epoch: input.generation_epoch,
        }),
        user_id: input.user_id.clone(),
    };
    let mut turn = voice_turns
        .register(
            channel_id.clone(),
            input.user_id.clone(),
            input.request_id,
            input.cancel,
        )
        .await;
    turn.deployment = Some(deployment);
    turn.converters = converters;
    turn.selected_session = session;
    turn.live = input.live;
    turn.speech = Some(admission.plan);
    turn.voice_scope = Some(VoiceSessionScope {
        session_id: input.session_id,
        device_boot_id: input.device_boot_id,
        generation_epoch: input.generation_epoch,
    });
    turn.output_channel = Some(channel.clone());
    turn.output = input.output.map(|binding| binding.producer);
    turn.received_at = input.source_received_at;
    turn.source_privacy_epoch = Some(input.source_privacy_epoch);
    turn.source_relationship_epoch = Some(input.source_relationship_epoch);
    tracing::debug!(session_id = %input.session_id, device_boot_id = %input.device_boot_id,
        generation_epoch = input.generation_epoch, "processing recognized voice input");
    let result = process_voice_response(
        &admission.text,
        admission.parts,
        &input.user_id,
        modules,
        channel.as_ref(),
        &target,
        &channel_id,
        event_bus,
        debug_output && turn.live.is_none(),
        &policy.conversation,
        &policy.tools,
        &policy.cache,
        &policy.cache_policy,
        &policy.memory,
        &turn,
    )
    .await;
    voice_turns.finish(&turn).await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn process_voice_response(
    text: &str,
    parts: std::sync::Arc<[crate::media::NativePart]>,
    user_id: &str,
    modules: &InteractionServices,
    channel: &dyn ChannelAdapter,
    target: &DeliveryTarget,
    channel_id: &str,
    event_bus: &EventBus,
    debug_output: bool,
    conversation_config: &ConversationSection,
    tools_config: &ToolsSection,
    cache_config: &CacheSection,
    cache_policy: &CachePolicyResourceSection,
    memory_config: &MemorySection,
    turn: &VoiceTurn,
) -> anyhow::Result<()> {
    let plan = turn.speech.as_ref().expect("admitted speech plan");
    let synthesize = plan.output == SpeechOutput::Synthesize;
    let result = match crate::media::with_parts(
        parts,
        process_text(
            text,
            user_id,
            modules,
            channel,
            target,
            channel_id,
            event_bus,
            debug_output,
            synthesize && channel.audio_streaming(),
            false,
            conversation_config,
            tools_config,
            cache_config,
            cache_policy,
            memory_config,
            Some(turn),
            true,
        ),
    )
    .await
    {
        Ok(result) => result,
        Err(error) => {
            if plan.input_facts.is_some() || plan.output.native() {
                delivery::interrupt_response(modules, turn, Uuid::parse_str(user_id)?).await;
                return Err(error);
            }
            notify_interaction_error(
                modules,
                channel,
                target,
                channel_id,
                user_id,
                InteractionErrorStage::Llm,
                Some(text),
                Some(&error),
                debug_output,
                synthesize,
                Some(turn),
            )
            .await;
            return Ok(());
        }
    };

    if result.silent || result.interrupted || turn_is_interrupted(Some(turn)) {
        return Ok(());
    }

    // Text delivery: only if not already streamed
    if !result.streamed && !result.text.is_empty() && channel.capabilities().text {
        debug_component_text(
            debug_output,
            "channel",
            "send_message",
            &result.text,
            Some((channel_id, user_id)),
        );
        if let Err(error) = cancellable_stage(
            Some(turn),
            "text_delivery",
            delivery::text(modules, target, Some(turn), "text:response", &result.text),
        )
        .await
        {
            if plan.input_facts.is_some() {
                return Err(error);
            }
            log_channel_delivery_failure(channel, error).await;
            return Ok(());
        }
    }

    if let Some(plan) = &result.expression_plan {
        execute_expression_and_trace(
            modules.expression.orchestrator(),
            channel,
            target,
            plan,
            Some(ExpressionExecutionPhase::PreSpeech),
            debug_output,
            channel_id,
            user_id,
            Some(turn),
        )
        .await;
    }

    if plan.output.native() {
        let reply = turn
            .native_reply
            .get()
            .ok_or_else(|| anyhow::anyhow!("missing native speech terminal"))?;
        if !super::context::validate_open_context(modules, turn, "first_output").await? {
            return Ok(());
        }
        match delivery::native_audio(modules, target, turn, reply.audio.clone()).await {
            Ok(record) if record.status == DeliveryStatus::Cancelled => {
                turn.mark_interrupted_stage("playback_cancelled");
                turn.token.cancel();
            }
            Err(error) => {
                delivery::interrupt_response(modules, turn, Uuid::parse_str(user_id)?).await;
                return Err(error);
            }
            Ok(_) => {}
        }
    } else if synthesize && !result.audio_streamed {
        let tts_delivery = deliver_tts_audio(
            modules,
            channel,
            target,
            channel_id,
            user_id,
            &result.text,
            result
                .expression_plan
                .as_ref()
                .and_then(|plan| plan.speech.as_ref()),
            result.expression_plan.as_ref(),
            debug_output,
            Some(turn),
            result.tts_trace.as_ref(),
        )
        .await;
        // A device may report an interruption before the input actor
        // receives a cancellation. The submitted tail is not a heard answer.
        if matches!(
            tts_delivery,
            TtsDeliveryOutcome::Observed(DeliveryStatus::Cancelled)
        ) {
            turn.mark_interrupted_stage("playback_cancelled");
            turn.token.cancel();
        }
        if let TtsDeliveryOutcome::Failed(stage) = tts_delivery
            && !turn_is_interrupted(Some(turn))
        {
            notify_interaction_error(
                modules,
                channel,
                target,
                channel_id,
                user_id,
                stage,
                Some(text),
                None,
                debug_output,
                true,
                Some(turn),
            )
            .await;
        }
    }

    let owner = Uuid::parse_str(user_id)?;
    let mut presented_finished = false;
    if let (Some(&response), Some(scope)) = (turn.response_id.get(), turn.voice_scope) {
        let records = modules.delivery.list_deliveries(owner, response).await?;
        presented_finished = PlaybackEvidence {
            owner,
            response,
            scope,
            records: &records,
        }
        .completed();
        let incomplete = records.iter().find(|d| {
            d.media_kind == DeliveryMedium::Audio
                && (d.cancel_requested
                    || !matches!(
                        d.status,
                        DeliveryStatus::Submitted | DeliveryStatus::Completed
                    ))
        });
        if let Some(failed) = incomplete {
            if let Some(trace) = &result.tts_trace {
                trace
                    .record(
                        "playback_incomplete",
                        "delivery",
                        None,
                        serde_json::json!({
                            "status": failed.status, "accepted":failed.accepted_frames,
                            "submitted":failed.submitted_frames,"presented":failed.presented_frames
                        }),
                    )
                    .await;
            }
            turn.mark_interrupted_stage("playback_incomplete");
            turn.token.cancel();
            delivery::interrupt_response(modules, turn, owner).await;
        }
    }
    if !presented_finished && result.expression_plan.is_some() {
        if let Some(trace) = &result.tts_trace {
            trace
                .record(
                    "post_speech_skipped",
                    "delivery",
                    Some("Device presentation completion was not proven".into()),
                    serde_json::json!({"reason":"unsupported_evidence"}),
                )
                .await;
        }
    }
    if let Some(plan) = &result.expression_plan
        && presented_finished
        && super::context::validate_open_context(modules, turn, "post_speech").await?
    {
        execute_expression_and_trace(
            modules.expression.orchestrator(),
            channel,
            target,
            plan,
            Some(ExpressionExecutionPhase::PostSpeech),
            debug_output,
            channel_id,
            user_id,
            Some(turn),
        )
        .await;
    }

    if turn_is_interrupted(Some(turn)) {
        turn.mark_interrupted_stage("post_speech_delivery");
        if let Some(pending) = result.pending_persistence.as_ref() {
            persist_interrupted_user_context(modules, pending, turn, debug_output).await;
        }
        return Ok(());
    }

    if let Some(pending) = result.pending_persistence {
        let saved =
            persist_text_interaction(modules, turn, pending, memory_config, event_bus, None).await;
        if plan.input_facts.is_some() {
            anyhow::ensure!(saved.is_some(), "speech history unavailable");
        }
    }

    Ok(())
}
