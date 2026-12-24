use crate::modules::delivery::audio::AudioBuffer;
use crate::modules::delivery::transport::{AudioFormat, AudioPayload, AudioSource, DeliveryTarget};
use crate::providers::llm::TextStream;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use serde_json::json;
use tokio::sync::mpsc;

use super::InteractionServices;
use super::debug::{
    debug_component_audio, debug_component_json, debug_component_stream_chunk,
    debug_component_text, log_channel_delivery_failure,
};
use super::speech::SpeechOutput;
use super::turn::{VoiceTurn, cancellable_stage, turn_is_interrupted};
use crate::channels::adapter::ChannelAdapter;
use crate::event::{EventBus, ServerEvent};
use crate::expression::orchestrator::{
    ExpressionExecutionPhase, execute_expression_plan_phase_with_response,
};
use crate::expression::{
    ExpressionConstraints, ExpressionConversationContext, ExpressionDeviceContext, ExpressionInput,
    ExpressionPlan, ExpressionSafetyContext, ExpressionUserState, SpeechExpression,
};
use crate::modules::delivery::audio::{MAX_PCM_PAYLOAD_BYTES, ResponseAudioBudget};
use crate::modules::memory::MemoryContextPack;
use crate::modules::memory::context::{ContextBinding, ContextService, ContextUse};
use crate::{
    modules::interaction::conversation::{ConversationEventEntry, ConversationStore},
    providers::adapter::{TtsAdapter, TtsCapabilities, TtsRequest},
};
use uuid::Uuid;

use super::error_notice::InteractionErrorStage;
use super::trace::AgentTrace;

const TTS_SENTENCE_MAX_CHARS: usize = 80;
const TTS_SENTENCE_GAP_MS: u32 = 80;

#[derive(Clone)]
pub(super) struct TtsTraceContext {
    session_id: Uuid,
    turn_id: Uuid,
    sequence: Arc<AtomicI32>,
    conversation: Arc<dyn ConversationStore>,
}

impl TtsTraceContext {
    pub(super) fn from_agent_trace(modules: &InteractionServices, trace: &AgentTrace) -> Self {
        Self {
            session_id: trace.session_id,
            turn_id: trace.turn_id,
            sequence: trace.tts_sequence.clone(),
            conversation: modules.conversation.clone(),
        }
    }

    pub(super) async fn record(
        &self,
        event_type: impl Into<String>,
        actor: impl Into<String>,
        summary: Option<String>,
        payload: serde_json::Value,
    ) {
        let event = ConversationEventEntry {
            turn_id: self.turn_id,
            sequence: self.sequence.fetch_add(1, Ordering::Relaxed),
            event_type: event_type.into(),
            actor: actor.into(),
            summary,
            payload,
        };
        if let Err(error) = self.conversation.append_event(self.session_id, event).await {
            tracing::debug!(error = ?error, "failed to append TTS trace event");
        }
    }

    // Start accounting in the same poll as the provider invocation. Never
    // count a planned answer or its individual network chunks as TTS calls.
    async fn call<T>(&self, mode: &'static str, work: impl Future<Output = T>) -> T {
        let (result, ()) = tokio::join!(
            biased;
            work,
            self.record("tts_call", "tts", None, json!({"source": "tts", "mode": mode}))
        );
        result
    }
}

#[derive(Debug, Clone)]
pub(super) struct SentenceSpeechContext {
    pub generation: crate::modules::memory::context::GenerationContext,
    pub route: Option<String>,
    pub channel_id: String,
    pub user_id: String,
    pub dialogue_act: String,
    pub content_tone: String,
    pub user_state: ExpressionUserState,
    pub device_context: ExpressionDeviceContext,
    pub safety_context: ExpressionSafetyContext,
    pub conversation_context: ExpressionConversationContext,
    pub constraints: ExpressionConstraints,
    pub memory_context: Option<MemoryContextPack>,
    pub tts_capabilities: Option<TtsCapabilities>,
}

impl SentenceSpeechContext {
    fn input_for_sentence(&self, sentence: &str) -> ExpressionInput {
        ExpressionInput {
            response_text: sentence.to_string(),
            route: self.route.clone(),
            channel_id: self.channel_id.clone(),
            user_id: self.user_id.clone(),
            dialogue_act: self.dialogue_act.clone(),
            content_tone: self.content_tone.clone(),
            user_state: self.user_state.clone(),
            device_context: self.device_context.clone(),
            safety_context: self.safety_context.clone(),
            conversation_context: ExpressionConversationContext {
                turn_kind: "streaming_sentence_tts".to_string(),
                ..self.conversation_context.clone()
            },
            constraints: self.constraints.clone(),
            memory_context: self.memory_context.clone(),
            voice_output: true,
            hardware_control: false,
            tts_capabilities: self.tts_capabilities.clone(),
            expression_capabilities: None,
        }
    }
}

pub(super) async fn deliver_tts_audio(
    modules: &InteractionServices,
    channel: &dyn ChannelAdapter,
    target: &DeliveryTarget,
    channel_id: &str,
    user_id: &str,
    text: &str,
    speech: Option<&SpeechExpression>,
    expression_plan: Option<&ExpressionPlan>,
    debug_output: bool,
    turn: Option<&VoiceTurn>,
    trace: Option<&TtsTraceContext>,
) -> TtsDeliveryOutcome {
    let Some(trace) = trace else {
        return TtsDeliveryOutcome::Skipped;
    };
    cancellable_stage(turn, "tts_output", async {
        Ok(deliver_tts_audio_inner(
            modules,
            channel,
            target,
            channel_id,
            user_id,
            text,
            speech,
            expression_plan,
            debug_output,
            turn,
            trace,
        )
        .await)
    })
    .await
    .ok()
    .flatten()
    .unwrap_or(TtsDeliveryOutcome::Skipped)
}

pub(super) async fn prepare_audio_budget(
    modules: &InteractionServices,
    target: &DeliveryTarget,
    channel_id: &str,
    turn: Option<&VoiceTurn>,
) -> anyhow::Result<ResponseAudioBudget> {
    let response_id = super::delivery::prepare_response(
        modules,
        turn,
        channel_id,
        &target.user_id,
        None,
        "speech",
    )
    .await?;
    ResponseAudioBudget::for_response(response_id)
}

async fn deliver_tts_audio_inner(
    modules: &InteractionServices,
    channel: &dyn ChannelAdapter,
    target: &DeliveryTarget,
    channel_id: &str,
    user_id: &str,
    text: &str,
    speech: Option<&SpeechExpression>,
    expression_plan: Option<&ExpressionPlan>,
    debug_output: bool,
    turn: Option<&VoiceTurn>,
    trace: &TtsTraceContext,
) -> TtsDeliveryOutcome {
    if turn_is_interrupted(turn)
        || !turn
            .and_then(|turn| turn.speech.as_deref())
            .is_some_and(|p| p.output == SpeechOutput::Synthesize)
    {
        return TtsDeliveryOutcome::Skipped;
    }
    if text.trim().is_empty() {
        tracing::warn!(
            channel_type = channel.channel_type(),
            channel_id = channel.channel_id(),
            "skipping TTS for empty response text"
        );
        return TtsDeliveryOutcome::Skipped;
    }

    let budget = match prepare_audio_budget(modules, target, channel_id, turn).await {
        Ok(budget) => budget,
        Err(error) => {
            tracing::warn!(error=%error, "TTS has no admitted Response budget");
            return TtsDeliveryOutcome::Failed(InteractionErrorStage::Delivery);
        }
    };

    if !modules.tts.enabled() {
        tracing::debug!("speech synthesis skipped: disabled");
        return TtsDeliveryOutcome::Skipped;
    }
    let mut tts_request = speech
        .map(|s| TtsRequest::with_speech(text, s))
        .unwrap_or_else(|| TtsRequest::plain(text));
    if let Some(voice) = turn
        .and_then(|turn| turn.deployment.as_ref())
        .and_then(|d| d.requested_voice())
    {
        tts_request.voice_profile = Some(voice.to_owned());
    }
    trace_tts_provider_adjustments(modules, debug_output, channel_id, user_id, &tts_request).await;
    let Some(admitted) = turn else {
        return TtsDeliveryOutcome::Skipped;
    };
    let check = || async {
        let binding = admitted.context_binding().await?;
        let open = super::context::validate_open_binding(
            &modules.context,
            admitted,
            "tts_request",
            &binding,
            ContextUse::OutputAdmission,
        )
        .await?;
        admitted.model()?;
        Ok::<_, anyhow::Error>(open)
    };

    if channel.audio_streaming() {
        debug_component_text(
            debug_output,
            "tts",
            "stream_call",
            text,
            Some((channel_id, user_id)),
        );
        if !matches!(check().await, Ok(true)) {
            return TtsDeliveryOutcome::Skipped;
        }
        match cancellable_stage(
            turn,
            "tts_stream_start",
            trace.call(
                "stream",
                modules
                    .tts
                    .synthesize_stream_request(&tts_request, budget.clone()),
            ),
        )
        .await
        {
            Ok(Some(tts_stream)) => {
                let audio_stream = tts_stream.map(move |chunk| {
                    chunk.map(|data| AudioPayload {
                        source: AudioSource::Tts,
                        data: data.into_buffer(),
                        sample_rate: 24000,
                        channels: 1,
                        format: AudioFormat::Wav,
                    })
                });

                let cancel_token = turn.map(|turn| turn.token.clone());
                execute_speech_start_expression(
                    modules.expression.orchestrator(),
                    channel,
                    target,
                    expression_plan,
                    debug_output,
                    channel_id,
                    user_id,
                    turn,
                )
                .await;
                let delivery = super::delivery::audio(
                    modules,
                    target,
                    turn,
                    "speech:full",
                    text,
                    Box::pin(audio_stream),
                );
                let delivery_result = if let Some(cancel_token) = cancel_token {
                    tokio::select! {
                    biased;
                            _ = cancel_token.cancelled() => return TtsDeliveryOutcome::Skipped,
                            result = delivery => result,
                        }
                } else {
                    delivery.await
                };

                return match delivery_result {
                    Ok(record) => TtsDeliveryOutcome::Observed(record.status),
                    Err(error) => {
                        log_channel_delivery_failure(channel, error).await;
                        TtsDeliveryOutcome::Failed(InteractionErrorStage::Delivery)
                    }
                };
            }
            Ok(None) => return TtsDeliveryOutcome::Skipped,
            Err(_) => {
                tracing::warn!(
                    channel_type = channel.channel_type(),
                    channel_id = channel.channel_id(),
                    "streaming TTS failed; synthesis was not replayed"
                );
                return TtsDeliveryOutcome::Failed(InteractionErrorStage::Tts);
            }
        }
    }

    debug_component_text(
        debug_output,
        "tts",
        "call",
        text,
        Some((channel_id, user_id)),
    );
    if !matches!(check().await, Ok(true)) {
        return TtsDeliveryOutcome::Skipped;
    }
    let audio_bytes = match cancellable_stage(
        turn,
        "tts",
        trace.call(
            "buffered",
            modules.tts.synthesize_request(&tts_request, budget.clone()),
        ),
    )
    .await
    {
        Ok(Some(audio_bytes)) => audio_bytes,
        Ok(None) => return TtsDeliveryOutcome::Skipped,
        Err(error) => {
            tracing::error!(
                channel_type = channel.channel_type(),
                channel_id = channel.channel_id(),
                error = %error,
                "TTS synthesis failed; keeping channel enabled"
            );
            tracing::debug!(error = ?error, "TTS synthesis failure details");
            return TtsDeliveryOutcome::Failed(InteractionErrorStage::Tts);
        }
    };
    if turn_is_interrupted(turn) {
        return TtsDeliveryOutcome::Skipped;
    }
    debug_component_audio(
        debug_output,
        "tts",
        "result",
        audio_bytes.len(),
        Some((channel_id, user_id)),
    );

    let audio_out = match tts_bytes_to_pcm_payload(audio_bytes.into_buffer()) {
        Ok(payload) => payload,
        Err(_) => return TtsDeliveryOutcome::Failed(InteractionErrorStage::Tts),
    };

    execute_speech_start_expression(
        modules.expression.orchestrator(),
        channel,
        target,
        expression_plan,
        debug_output,
        channel_id,
        user_id,
        turn,
    )
    .await;

    debug_component_audio(
        debug_output,
        "channel",
        "send_audio",
        audio_out.data.len(),
        Some((channel_id, user_id)),
    );
    let stream = Box::pin(futures::stream::iter([Ok(audio_out)]));
    match super::delivery::audio(modules, target, turn, "speech:full", text, stream).await {
        Ok(record) => TtsDeliveryOutcome::Observed(record.status),
        Err(error) => {
            log_channel_delivery_failure(channel, error).await;
            TtsDeliveryOutcome::Failed(InteractionErrorStage::Delivery)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TtsDeliveryOutcome {
    Observed(crate::modules::delivery::types::DeliveryStatus),
    Skipped,
    Failed(InteractionErrorStage),
}

async fn trace_tts_provider_adjustments(
    modules: &InteractionServices,
    debug_output: bool,
    channel_id: &str,
    user_id: &str,
    request: &TtsRequest,
) {
    let adjustments = modules.tts.provider_adjustments(request).await;
    if adjustments.is_empty() {
        return;
    }
    debug_component_text(
        debug_output,
        "tts",
        "provider_adjustments",
        &serde_json::to_string(&adjustments).unwrap_or_else(|_| "[]".to_string()),
        Some((channel_id, user_id)),
    );
}

async fn execute_speech_start_expression(
    orchestrator: &crate::expression::orchestrator::ExpressionOrchestrator,
    channel: &dyn ChannelAdapter,
    target: &DeliveryTarget,
    plan: Option<&ExpressionPlan>,
    debug_output: bool,
    channel_id: &str,
    user_id: &str,
    turn: Option<&VoiceTurn>,
) {
    let Some(plan) = plan else {
        return;
    };
    let execution = cancellable_stage(turn, "speech_start_expression", async {
        Ok(execute_expression_plan_phase_with_response(
            orchestrator,
            channel,
            target,
            plan,
            ExpressionExecutionPhase::SpeechStart,
            turn.and_then(|turn| turn.response_id.get().copied()),
        )
        .await)
    })
    .await
    .ok()
    .flatten();
    debug_component_json(
        debug_output,
        "expression",
        ExpressionExecutionPhase::SpeechStart.label(),
        &json!({
            "plan_id": plan.id,
            "timeline_actions": plan.timeline.len(),
            "execution": execution,
        }),
        Some((channel_id, user_id)),
    );
}

#[derive(Clone)]
struct StreamContext {
    context: Arc<ContextService>,
    turn: VoiceTurn,
    binding: ContextBinding,
    purpose: ContextUse,
    last_resume: Option<Uuid>,
}

impl StreamContext {
    async fn check(&mut self, force: bool) -> anyhow::Result<()> {
        anyhow::ensure!(!self.turn.token.is_cancelled(), "generation cancelled");
        let output = self.turn.output.as_ref().map(|p| p.output());
        if let Some(output) = &output {
            output.wait_open().await?;
        }
        let resumed = output.as_ref().and_then(|o| o.last_resumed());
        if force || resumed != self.last_resume {
            let open = super::context::validate_open_binding(
                &self.context,
                &self.turn,
                "stream_generation",
                &self.binding,
                self.purpose,
            )
            .await?;
            anyhow::ensure!(open, "generation cancelled");
            self.last_resume = resumed;
        }
        self.turn.model()?;
        Ok(())
    }
}

/// Do not allocate a Response or open an output for a clean, silent model
/// completion. Provider errors (including an incomplete protocol) still fail.
/// Preserve the first bytes exactly, including leading spaces and newlines.
async fn start_response(
    modules: &InteractionServices,
    turn: &VoiceTurn,
    channel_id: &str,
    user_id: &str,
    mut tokens: TextStream,
) -> anyhow::Result<Option<TextStream>> {
    anyhow::ensure!(
        super::context::validate_open_context(modules, turn, "stream_start").await?,
        "stream start cancelled"
    );
    let mut prefix = String::new();
    while let Some(chunk) = tokens.next().await {
        let chunk = chunk?;
        anyhow::ensure!(
            prefix.len().saturating_add(chunk.len())
                <= alia_core::text_delivery::MAX_TEXT_BYTES as usize,
            "generated text exceeds 256 KiB"
        );
        prefix.push_str(&chunk);
        if chunk.trim().is_empty() {
            continue;
        }
        anyhow::ensure!(
            super::context::validate_open_context(modules, turn, "first_output").await?,
            "stream output cancelled"
        );
        super::delivery::prepare_response(
            modules,
            Some(turn),
            channel_id,
            user_id,
            None,
            "assistant_response",
        )
        .await?;
        return Ok(Some(Box::pin(
            futures::stream::once(async move { Ok(prefix) }).chain(tokens),
        )));
    }
    Ok(None)
}

pub(super) async fn stream_llm_response_with_sentence_tts(
    modules: &InteractionServices,
    channel: &dyn ChannelAdapter,
    target: &DeliveryTarget,
    channel_id: &str,
    user_id: &str,
    event_bus: &EventBus,
    tokens: TextStream,
    speech_context: Option<SentenceSpeechContext>,
    debug_output: bool,
    turn: Option<&VoiceTurn>,
    trace: TtsTraceContext,
) -> anyhow::Result<(String, bool)> {
    let admitted = turn.ok_or_else(|| anyhow::anyhow!("sentence stream has no admitted turn"))?;
    anyhow::ensure!(
        admitted
            .speech
            .as_ref()
            .is_some_and(|p| p.output == SpeechOutput::Synthesize),
        "sentence synthesis was not requested"
    );
    let Some(tokens) = start_response(modules, admitted, channel_id, user_id, tokens).await? else {
        return Ok((String::new(), false));
    };
    let frozen = admitted.context_binding().await?;
    anyhow::ensure!(
        speech_context
            .as_ref()
            .is_some_and(|speech| speech.generation.lease().id() == frozen.context_id),
        "sentence stream changed frozen context"
    );
    let budget = prepare_audio_budget(modules, target, channel_id, turn).await?;
    let (sentence_tx, sentence_rx) = mpsc::channel::<String>(4);
    let (audio_tx, mut audio_rx) = mpsc::channel::<SentenceAudio>(2);
    let audio_started = Arc::new(AtomicBool::new(false));
    let mut audio_context = StreamContext {
        context: modules.context.clone(),
        turn: admitted.clone(),
        binding: frozen,
        purpose: ContextUse::OutputAdmission,
        last_resume: None,
    };
    let tts_worker = stream_tts_sentences(
        audio_context.clone(),
        modules.tts.clone(),
        budget,
        modules.expression.clone(),
        sentence_rx,
        audio_tx,
        audio_started.clone(),
        speech_context,
        debug_output,
        channel_id.to_string(),
        user_id.to_string(),
        trace,
    );

    let audio_delivery = async move {
        let mut index = 0usize;
        while let Some(fragment) = audio_rx.recv().await {
            if turn_is_interrupted(turn) {
                break;
            }
            audio_context.check(true).await?;
            let mut admission = audio_context.clone();
            let stream = Box::pin(async_stream::try_stream! {
                for payload in [fragment.payload, fragment.silence] {
                    admission.check(false).await?;
                    yield payload;
                }
            });
            let record = super::delivery::audio(
                modules,
                target,
                turn,
                &format!("speech_sentence:{index}"),
                &fragment.sentence,
                stream,
            )
            .await?;
            index += 1;
            if !matches!(
                record.status,
                crate::modules::delivery::types::DeliveryStatus::Submitted
                    | crate::modules::delivery::types::DeliveryStatus::Completed
            ) {
                anyhow::bail!(
                    "sentence delivery ended with {:?}; remaining fragments will not be replayed",
                    record.status
                );
            }
        }
        Ok::<_, anyhow::Error>(())
    };

    let llm_delivery = stream_generated_text(
        modules,
        channel,
        target,
        channel_id,
        user_id,
        event_bus,
        tokens,
        debug_output,
        turn,
        Some(sentence_tx),
    );

    // An upstream/body/decoder failure is not successful EOF. End the local
    // producer futures and propagate it; never start a second synthesis after
    // an audio representation may already have been offered.
    let (text, (), ()) = futures::try_join!(llm_delivery, audio_delivery, tts_worker)?;
    let audio_streamed = audio_started.load(Ordering::Relaxed);
    Ok((text, audio_streamed))
}

struct SentenceAudio {
    sentence: String,
    payload: AudioPayload,
    silence: AudioPayload,
}

async fn stream_tts_sentences(
    mut admission: StreamContext,
    tts: Arc<dyn TtsAdapter>,
    budget: ResponseAudioBudget,
    expression: Arc<crate::expression::ExpressionRuntime>,
    mut sentence_rx: mpsc::Receiver<String>,
    audio_tx: mpsc::Sender<SentenceAudio>,
    audio_started: Arc<AtomicBool>,
    speech_context: Option<SentenceSpeechContext>,
    debug_output: bool,
    channel_id: String,
    user_id: String,
    trace: TtsTraceContext,
) -> anyhow::Result<()> {
    loop {
        let sentence = tokio::select! {
            biased;
            _ = admission.turn.token.cancelled() => return Ok(()),
            sentence = sentence_rx.recv() => sentence,
        };
        let Some(sentence) = sentence else {
            break;
        };
        let sentence = sentence.trim();
        if sentence.is_empty() {
            continue;
        }

        admission.check(false).await?;
        debug_component_text(
            debug_output,
            "tts",
            "sentence_call",
            sentence,
            Some((&channel_id, &user_id)),
        );
        let speech_context = speech_context
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("sentence synthesis has no frozen generation"))?;
        let expression_input = speech_context.input_for_sentence(sentence);
        let speech = expression
            .speech_for_context(
                &admission.context,
                &speech_context.generation,
                expression_input,
                true,
            )
            .await?;
        let request = TtsRequest::with_speech(sentence, &speech);
        let adjustments = tts.provider_adjustments(&request).await;
        if !adjustments.is_empty() {
            debug_component_text(
                debug_output,
                "tts",
                "provider_adjustments",
                &serde_json::to_string(&adjustments).unwrap_or_else(|_| "[]".to_string()),
                Some((&channel_id, &user_id)),
            );
        }
        admission.check(true).await?;
        let audio_bytes = tokio::select! {
            biased;
            _ = admission.turn.token.cancelled() => return Ok(()),
            bytes = trace.call("sentence", tts.synthesize_request(&request, budget.clone())) => bytes?,
        };
        admission.check(false).await?;
        let payload = tts_bytes_to_pcm_payload(audio_bytes.into_buffer())?;

        let silence =
            pcm16_silence_payload(payload.sample_rate, payload.channels, TTS_SENTENCE_GAP_MS)?;
        if audio_tx
            .send(SentenceAudio {
                sentence: sentence.into(),
                payload,
                silence,
            })
            .await
            .is_err()
        {
            return Ok(());
        }
        audio_started.store(true, Ordering::Relaxed);
    }

    Ok(())
}

pub fn tts_bytes_to_pcm_payload(bytes: AudioBuffer) -> anyhow::Result<AudioPayload> {
    let (data, sample_rate, channels) = crate::modules::delivery::audio::pcm16_wav(&bytes)?;
    Ok(AudioPayload {
        source: AudioSource::Tts,
        data: bytes.slice(data),
        sample_rate,
        channels,
        format: AudioFormat::Pcm16,
    })
}

pub fn pcm16_silence_payload(
    sample_rate: u32,
    channels: u16,
    duration_ms: u32,
) -> anyhow::Result<AudioPayload> {
    let sample_count = sample_rate
        .saturating_mul(u32::from(channels.max(1)))
        .saturating_mul(duration_ms)
        .saturating_div(1_000) as usize;
    let bytes = sample_count
        .checked_mul(2)
        .ok_or_else(|| anyhow::anyhow!("PCM silence size overflow"))?;
    anyhow::ensure!(bytes <= MAX_PCM_PAYLOAD_BYTES, "PCM silence exceeds 2 MiB");
    Ok(AudioPayload {
        source: AudioSource::Tts,
        data: AudioBuffer::input(vec![0u8; bytes]),
        sample_rate,
        channels: channels.max(1),
        format: AudioFormat::Pcm16,
    })
}

fn drain_speakable_segment(buffer: &mut String, final_flush: bool) -> Option<String> {
    let sentence_boundary = buffer
        .char_indices()
        .find(|(_, ch)| matches!(ch, '.' | '!' | '?' | '。' | '！' | '？' | '\n'))
        .map(|(idx, ch)| idx + ch.len_utf8());

    let boundary = sentence_boundary.or_else(|| {
        if final_flush {
            return Some(buffer.len());
        }
        if buffer.chars().count() < TTS_SENTENCE_MAX_CHARS {
            return None;
        }

        let max_byte = buffer
            .char_indices()
            .nth(TTS_SENTENCE_MAX_CHARS)
            .map(|(idx, _)| idx)
            .unwrap_or(buffer.len());
        buffer[..max_byte]
            .char_indices()
            .rev()
            .find(|(_, ch)| matches!(ch, ',' | ';' | ':' | '，' | '；' | '：' | ' '))
            .map(|(idx, ch)| idx + ch.len_utf8())
            .or(Some(max_byte))
    })?;

    let segment = buffer[..boundary].trim().to_string();
    let rest = buffer[boundary..].to_string();
    *buffer = rest;

    if segment.is_empty() {
        None
    } else {
        Some(segment)
    }
}

pub(super) async fn stream_llm_response(
    modules: &InteractionServices,
    channel: &dyn ChannelAdapter,
    target: &DeliveryTarget,
    channel_id: &str,
    user_id: &str,
    event_bus: &EventBus,
    tokens: TextStream,
    debug_output: bool,
    turn: Option<&VoiceTurn>,
) -> anyhow::Result<String> {
    let admitted = turn.ok_or_else(|| anyhow::anyhow!("text stream has no admitted turn"))?;
    let Some(tokens) = start_response(modules, admitted, channel_id, user_id, tokens).await? else {
        return Ok(String::new());
    };
    stream_generated_text(
        modules,
        channel,
        target,
        channel_id,
        user_id,
        event_bus,
        tokens,
        debug_output,
        turn,
        None,
    )
    .await
}

#[derive(Default)]
struct GeneratedText {
    body: String,
    complete: bool,
    error: Option<String>,
}

/// The delivery supervisor owns this generator after admission, including the
/// model stream and bounded TTS queue. A caller dropping its reply cannot detach
/// the original writer or start another dispatch for the same representation.
async fn stream_generated_text(
    modules: &InteractionServices,
    channel: &dyn ChannelAdapter,
    target: &DeliveryTarget,
    channel_id: &str,
    user_id: &str,
    event_bus: &EventBus,
    tokens: TextStream,
    debug_output: bool,
    turn: Option<&VoiceTurn>,
    sentence_tx: Option<mpsc::Sender<String>>,
) -> anyhow::Result<String> {
    use alia_core::text_delivery::{
        MAX_TEXT_BYTES, MAX_TEXT_CHUNK_BYTES, MAX_TEXT_CHUNKS, TextChunk, TextFrame,
    };
    let turn = turn.ok_or_else(|| anyhow::anyhow!("model stream has no admitted turn"))?;
    let binding = turn.generation_context().await?.lease().binding();
    let context = modules.context.clone();
    let mut tokens = tokens;
    let generated = Arc::new(Mutex::new(GeneratedText::default()));
    let state = generated.clone();
    let stream_channel = channel_id.to_owned();
    let stream_user = user_id.to_owned();
    let bus = event_bus.clone();
    let mut admission = StreamContext {
        context,
        turn: turn.clone(),
        binding,
        purpose: ContextUse::ResponseCommit,
        last_resume: None,
    };
    let text = async_stream::try_stream! {
        let mut first = true;
        let mut pending = String::new();
        let mut sentence_buffer = String::new();
        let mut sentence_tx = sentence_tx;
        let mut sequence = 0;
        let mut offset = 0;
        let mut ended = false;
        loop {
            admission.check(first).await?;
            let next = if ended || pending.len() >= 512 {
                None
            } else if pending.is_empty() {
                Some(tokens.next().await)
            } else {
                tokio::time::timeout(Duration::from_millis(40), tokens.next()).await.ok()
            };
            admission.check(first).await?;
            first = false;
            let timed_flush = next.is_none();
            match next {
                Some(Some(Ok(chunk))) => {
                    if state.lock().unwrap().body.len().saturating_add(chunk.len()) > MAX_TEXT_BYTES as usize {
                        state.lock().unwrap().error = Some("generated text exceeds 256 KiB".into());
                        ended = true;
                    } else {
                        state.lock().unwrap().body.push_str(&chunk);
                        pending.push_str(&chunk);
                        sentence_buffer.push_str(&chunk);
                        debug_component_stream_chunk(debug_output, &chunk, Some((&stream_channel, &stream_user)));
                    }
                }
                Some(Some(Err(error))) => {
                    state.lock().unwrap().error = Some(error.to_string());
                    ended = true;
                }
                Some(None) => ended = true,
                None => {}
            }
            while let Some(segment) = drain_speakable_segment(&mut sentence_buffer, ended) {
                if let Some(sender) = &sentence_tx {
                    if sender.send(segment).await.is_err() { sentence_tx = None; }
                }
            }
            if !pending.is_empty() && (ended || pending.len() >= 512 || timed_flush) {
                let mut boundary = pending.len().min(MAX_TEXT_CHUNK_BYTES);
                while !pending.is_char_boundary(boundary) { boundary -= 1; }
                if sequence >= MAX_TEXT_CHUNKS {
                    state.lock().unwrap().error = Some("generated text exceeds 1024 chunks".into());
                    Err(anyhow::anyhow!("generated text exceeds 1024 chunks"))?;
                }
                let chunk = pending[..boundary].to_owned();
                pending.drain(..boundary);
                admission.check(true).await?;
                yield TextFrame::Chunk(TextChunk { sequence, utf8_offset: offset, text: chunk.clone() });
                // The adapter requested the next frame only after durable offer
                // and its previous write attempt. This event is not read evidence.
                admission.check(false).await?;
                bus.publish(ServerEvent::StreamChunk { channel_id: stream_channel.clone(), user_id: stream_user.clone(), chunk: chunk.clone() });
                sequence += 1;
                offset += chunk.len() as u64;
            }
            if ended && pending.is_empty() {
                drop(sentence_tx);
                let error = state.lock().unwrap().error.clone();
                if let Some(error) = error { Err(anyhow::anyhow!(error))?; }
                admission.check(true).await?;
                state.lock().unwrap().complete = true;
                yield TextFrame::End { chunks: sequence, utf8_bytes: offset };
                break;
            }
        }
    };
    if channel.capabilities().text {
        let record = super::delivery::text_stream(
            modules,
            target,
            Some(turn),
            "text:response",
            json!({"representation":"plain_utf8","source":"model_stream"}),
            Box::pin(text),
        )
        .await?;
        if record.status != crate::modules::delivery::types::DeliveryStatus::Submitted {
            tracing::warn!(delivery_id=%record.delivery_id,status=?record.status,"text delivery ended without complete stdout write evidence");
        }
    } else {
        futures::pin_mut!(text);
        while let Some(frame) = text.next().await {
            frame?;
        }
    }
    let mut state = generated.lock().unwrap();
    anyhow::ensure!(
        state.complete,
        "model stream did not complete: {}",
        state
            .error
            .as_deref()
            .unwrap_or("delivery admission or observation ended early")
    );
    event_bus.publish(ServerEvent::StreamEnd {
        channel_id: channel_id.into(),
        user_id: user_id.into(),
    });
    Ok(std::mem::take(&mut state.body))
}
