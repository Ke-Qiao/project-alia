use crate::modules::delivery::transport::{AudioFormat, AudioPayload, AudioSource, DeliveryTarget};
use serde::Serialize;
use uuid::Uuid;

use super::InteractionServices;
use super::debug::{debug_component_json, log_channel_delivery_failure};
use super::turn::{VoiceTurn, cancellable_stage, turn_is_interrupted};
use crate::channels::adapter::ChannelAdapter;
use crate::modules::memory::context::{ContextSource, SourceNotice};
use crate::{
    modules::interaction::conversation::ConversationEventEntry, providers::adapter::TtsRequest,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum InteractionErrorStage {
    Llm,
    Tts,
    Delivery,
    Unknown,
}

impl InteractionErrorStage {
    pub(super) fn code(self) -> &'static str {
        match self {
            InteractionErrorStage::Llm => "llm",
            InteractionErrorStage::Tts => "tts",
            InteractionErrorStage::Delivery => "delivery",
            InteractionErrorStage::Unknown => "unknown",
        }
    }

    fn zh_summary(self) -> &'static str {
        match self {
            InteractionErrorStage::Llm => "生成回复时出错了",
            InteractionErrorStage::Tts => "语音合成没有完成",
            InteractionErrorStage::Delivery => "回复发送没有完成",
            InteractionErrorStage::Unknown => "处理请求时出错了",
        }
    }

    fn en_summary(self) -> &'static str {
        match self {
            InteractionErrorStage::Llm => "generating the reply failed",
            InteractionErrorStage::Tts => "speech synthesis did not complete",
            InteractionErrorStage::Delivery => "delivering the reply did not complete",
            InteractionErrorStage::Unknown => "processing the request failed",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct InteractionErrorNotice {
    pub error_id: String,
    pub stage: InteractionErrorStage,
    pub safe_summary: String,
    pub user_text: String,
    pub tts_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum InteractionErrorDelivery {
    Text,
    Tts,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct InteractionErrorNotification {
    pub notice: InteractionErrorNotice,
    pub delivery: InteractionErrorDelivery,
}

pub(super) async fn notify_interaction_error(
    modules: &InteractionServices,
    channel: &dyn ChannelAdapter,
    target: &DeliveryTarget,
    channel_id: &str,
    user_id: &str,
    stage: InteractionErrorStage,
    user_input: Option<&str>,
    raw_error: Option<&anyhow::Error>,
    debug_output: bool,
    prefer_voice: bool,
    turn: Option<&VoiceTurn>,
) -> InteractionErrorNotification {
    if let Some(error) = raw_error {
        tracing::error!(
            channel_type = channel.channel_type(),
            channel_id,
            user_id,
            stage = stage.code(),
            error = %error,
            "pipeline stage failed; notifying user with safe summary"
        );
        tracing::debug!(
            channel_type = channel.channel_type(),
            channel_id,
            user_id,
            stage = stage.code(),
            error = ?error,
            "pipeline stage failure details"
        );
    }

    let notice = build_interaction_error_notice(stage, user_input);
    let Some(original_turn) = turn else {
        return InteractionErrorNotification {
            notice,
            delivery: InteractionErrorDelivery::Failed,
        };
    };
    if turn_is_interrupted(turn)
        || original_turn
            .output
            .as_ref()
            .is_some_and(|producer| producer.dialogue_lookup.is_some())
        || raw_error
            .and_then(|error| error.downcast_ref::<crate::modules::memory::context::ContextError>())
            .is_some()
    {
        // A revoked context or a failed receipt must never obtain a new
        // notice lease. The original execution remains available for audit.
        if let Ok(owner) = Uuid::parse_str(user_id) {
            super::delivery::interrupt_response(modules, original_turn, owner).await;
        }
        return InteractionErrorNotification {
            notice,
            delivery: InteractionErrorDelivery::Cancelled,
        };
    }
    if original_turn.output.is_some() && original_turn.response_id.get().is_some() {
        // Preparing the canonical Response fixes this voice generation's
        // identity before Register ACK. A failure cancels that owner; a spoken
        // replacement requires a new admitted generation.
        if let Ok(owner) = Uuid::parse_str(user_id) {
            super::delivery::interrupt_response(modules, original_turn, owner).await;
        }
        return InteractionErrorNotification {
            notice,
            delivery: InteractionErrorDelivery::Failed,
        };
    }
    let notice_turn = async {
        let owner = Uuid::parse_str(user_id)?;
        super::delivery::interrupt_response(modules, original_turn, owner).await;
        let existing = original_turn.context.lock().await.generation.clone();
        let source = if let Some(context) = existing {
            context.source().clone()
        } else {
            let event = original_turn.source_event_id.get().copied();
            ContextSource {
                owner_id: owner,
                request_id: original_turn.id,
                channel_id: channel_id.into(),
                conversation_id: if event.is_some() {
                    Some(
                        modules
                            .conversation
                            .get_or_create_active_session(channel_id, user_id)
                            .await?,
                    )
                } else {
                    None
                },
                source_event_id: event,
                source_received_at: original_turn.received_at,
                source_privacy_epoch: original_turn
                    .source_privacy_epoch
                    .ok_or_else(|| anyhow::anyhow!("notice has no original source epoch"))?,
            }
        };
        let kind = if user_input.map(contains_cjk).unwrap_or(true) {
            SourceNotice::ProcessingFailedZh
        } else {
            SourceNotice::ProcessingFailedEn
        };
        let lease = modules.context.source_notice_for(source, kind).await?;
        Ok::<_, anyhow::Error>(original_turn.for_notice(lease))
    }
    .await;
    let notice_turn = match notice_turn {
        Ok(turn) => turn,
        Err(error) => {
            tracing::warn!(%error, "trusted error notice was not admitted");
            return InteractionErrorNotification {
                notice,
                delivery: InteractionErrorDelivery::Failed,
            };
        }
    };
    let turn = Some(&notice_turn);
    if !turn_is_interrupted(turn)
        && super::delivery::prepare_response(
            modules,
            turn,
            channel_id,
            user_id,
            None,
            "error_notice",
        )
        .await
        .is_err()
    {
        return InteractionErrorNotification {
            notice,
            delivery: InteractionErrorDelivery::Failed,
        };
    }
    debug_component_json(
        debug_output,
        "pipeline_error",
        "notice",
        &serde_json::json!({
            "error_id": notice.error_id,
            "stage": stage.code(),
            "summary": notice.safe_summary,
            "prefer_voice": prefer_voice,
        }),
        Some((channel_id, user_id)),
    );

    let delivery = if turn_is_interrupted(turn) {
        InteractionErrorDelivery::Cancelled
    } else if prefer_voice && channel.capabilities().voice_output {
        deliver_voice_error_notice(
            modules,
            channel,
            target,
            channel_id,
            user_id,
            &notice,
            debug_output,
            turn,
        )
        .await
    } else {
        deliver_text_error_notice(
            modules,
            channel,
            target,
            channel_id,
            user_id,
            &notice,
            debug_output,
            turn,
        )
        .await
    };

    record_interaction_error_event(modules, channel_id, user_id, &notice, delivery, user_input)
        .await;
    if let (Some(turn), Ok(owner)) = (turn, Uuid::parse_str(user_id)) {
        super::delivery::interrupt_response(modules, turn, owner).await;
    }

    InteractionErrorNotification { notice, delivery }
}

pub(super) async fn record_interaction_error_event(
    modules: &InteractionServices,
    channel_id: &str,
    user_id: &str,
    notice: &InteractionErrorNotice,
    delivery: InteractionErrorDelivery,
    user_input: Option<&str>,
) {
    let session_id = match modules
        .conversation
        .get_or_create_active_session(channel_id, user_id)
        .await
    {
        Ok(session_id) => session_id,
        Err(error) => {
            tracing::debug!(error = ?error, "failed to create session for pipeline error event");
            return;
        }
    };

    let event = ConversationEventEntry {
        turn_id: Uuid::new_v4(),
        sequence: 0,
        event_type: "pipeline_error_notified".to_string(),
        actor: "pipeline".to_string(),
        summary: Some(notice.safe_summary.clone()),
        payload: serde_json::json!({
            "error_id": notice.error_id,
            "stage": notice.stage.code(),
            "safe_summary": notice.safe_summary,
            "delivery": delivery,
            "user_input_chars": user_input.map(|input| input.chars().count()),
        }),
    };
    if let Err(error) = modules.conversation.append_event(session_id, event).await {
        tracing::debug!(error = ?error, "failed to append pipeline error event");
    }
}

fn build_interaction_error_notice(
    stage: InteractionErrorStage,
    user_input: Option<&str>,
) -> InteractionErrorNotice {
    let error_id = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect::<String>();
    let chinese = user_input.map(contains_cjk).unwrap_or(true);
    let safe_summary = if chinese {
        stage.zh_summary().to_string()
    } else {
        stage.en_summary().to_string()
    };
    let literal = if chinese {
        SourceNotice::ProcessingFailedZh
    } else {
        SourceNotice::ProcessingFailedEn
    }
    .text();
    let user_text = literal.to_string();
    let tts_text = literal.to_string();

    InteractionErrorNotice {
        error_id,
        stage,
        safe_summary,
        user_text,
        tts_text,
    }
}

async fn deliver_text_error_notice(
    modules: &InteractionServices,
    channel: &dyn ChannelAdapter,
    target: &DeliveryTarget,
    channel_id: &str,
    user_id: &str,
    notice: &InteractionErrorNotice,
    debug_output: bool,
    turn: Option<&VoiceTurn>,
) -> InteractionErrorDelivery {
    if turn_is_interrupted(turn) {
        return InteractionErrorDelivery::Cancelled;
    }
    if !channel.capabilities().text {
        return InteractionErrorDelivery::Failed;
    }
    debug_component_json(
        debug_output,
        "pipeline_error",
        "send_text",
        &serde_json::json!({
            "error_id": notice.error_id,
            "stage": notice.stage.code(),
        }),
        Some((channel_id, user_id)),
    );
    match cancellable_stage(
        turn,
        "error_text",
        super::delivery::text(
            modules,
            target,
            turn,
            &format!("text:error:{}", notice.error_id),
            &notice.user_text,
        ),
    )
    .await
    {
        Ok(None) => InteractionErrorDelivery::Cancelled,
        Ok(Some(record))
            if record.status == crate::modules::delivery::types::DeliveryStatus::Submitted =>
        {
            InteractionErrorDelivery::Text
        }
        Ok(Some(_)) => InteractionErrorDelivery::Failed,
        Err(error) => {
            log_channel_delivery_failure(channel, error).await;
            InteractionErrorDelivery::Failed
        }
    }
}

async fn deliver_voice_error_notice(
    modules: &InteractionServices,
    channel: &dyn ChannelAdapter,
    target: &DeliveryTarget,
    channel_id: &str,
    user_id: &str,
    notice: &InteractionErrorNotice,
    debug_output: bool,
    turn: Option<&VoiceTurn>,
) -> InteractionErrorDelivery {
    if turn_is_interrupted(turn) {
        return InteractionErrorDelivery::Cancelled;
    }
    if notice.stage == InteractionErrorStage::Tts || !modules.tts.enabled() {
        return InteractionErrorDelivery::Failed;
    }

    debug_component_json(
        debug_output,
        "pipeline_error",
        "tts_call",
        &serde_json::json!({
            "error_id": notice.error_id,
            "stage": notice.stage.code(),
        }),
        Some((channel_id, user_id)),
    );
    let budget =
        match super::streaming::prepare_audio_budget(modules, target, channel_id, turn).await {
            Ok(budget) => budget,
            Err(error) => {
                tracing::warn!(error=%error, "error TTS has no admitted Response budget");
                return InteractionErrorDelivery::Failed;
            }
        };
    let audio_bytes = match cancellable_stage(
        turn,
        "error_tts",
        modules
            .tts
            .synthesize_request(&TtsRequest::plain(&notice.tts_text), budget),
    )
    .await
    {
        Ok(None) => return InteractionErrorDelivery::Cancelled,
        Ok(Some(audio_bytes)) => audio_bytes,
        Err(error) => {
            tracing::warn!(
                channel_type = channel.channel_type(),
                channel_id = channel.channel_id(),
                error = %error,
                "TTS error notice failed"
            );
            tracing::debug!(error = ?error, "TTS error notice failure details");
            return if turn_is_interrupted(turn) {
                InteractionErrorDelivery::Cancelled
            } else {
                InteractionErrorDelivery::Failed
            };
        }
    };

    let audio_out = AudioPayload {
        source: AudioSource::Tts,
        data: audio_bytes.into_buffer(),
        sample_rate: 24000,
        channels: 1,
        format: AudioFormat::Wav,
    };
    match cancellable_stage(
        turn,
        "error_audio",
        super::delivery::audio(
            modules,
            target,
            turn,
            &format!("error:{}", notice.stage.code()),
            &notice.tts_text,
            Box::pin(futures::stream::iter([Ok(audio_out)])),
        ),
    )
    .await
    {
        Ok(None) => InteractionErrorDelivery::Cancelled,
        Ok(Some(record)) => match record.status {
            crate::modules::delivery::types::DeliveryStatus::Completed
            | crate::modules::delivery::types::DeliveryStatus::Submitted => {
                InteractionErrorDelivery::Tts
            }
            crate::modules::delivery::types::DeliveryStatus::Cancelled => {
                InteractionErrorDelivery::Cancelled
            }
            _ => InteractionErrorDelivery::Failed,
        },
        Err(error) => {
            log_channel_delivery_failure(channel, error).await;
            if turn_is_interrupted(turn) {
                InteractionErrorDelivery::Cancelled
            } else {
                InteractionErrorDelivery::Failed
            }
        }
    }
}

fn contains_cjk(input: &str) -> bool {
    input.chars().any(|ch| {
        matches!(
            ch as u32,
            0x3400..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xF900..=0xFAFF
                | 0x3040..=0x30FF
                | 0xAC00..=0xD7AF
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::adapter::ChannelAction;

    #[test]
    fn builds_chinese_notice_without_raw_error() {
        let notice =
            build_interaction_error_notice(InteractionErrorStage::Llm, Some("介绍一下终末地"));

        assert_eq!(notice.user_text, SourceNotice::ProcessingFailedZh.text());
        assert_eq!(notice.tts_text, SourceNotice::ProcessingFailedZh.text());
        assert!(!notice.user_text.contains("connection refused"));
        assert_eq!(notice.error_id.len(), 8);
    }

    #[test]
    fn builds_english_notice_for_non_cjk_input() {
        let notice = build_interaction_error_notice(InteractionErrorStage::Llm, Some("hello"));

        assert_eq!(notice.user_text, SourceNotice::ProcessingFailedEn.text());
        assert!(notice.safe_summary.contains("generating the reply"));
    }
    #[derive(Default)]
    struct RecordingChannel {
        effects: std::sync::atomic::AtomicUsize,
    }
    impl crate::modules::platform::lifecycle::ModuleLifecycle for RecordingChannel {
        fn name(&self) -> &'static str {
            "recording_channel"
        }
    }
    #[async_trait::async_trait]
    impl crate::modules::delivery::transport::DeliveryTransport for RecordingChannel {
        fn channel_id(&self) -> &str {
            "test"
        }
        fn reserve_text(
            &self,
            _: &DeliveryTarget,
            _: Uuid,
        ) -> anyhow::Result<alia_core::text_delivery::TextIdentity> {
            self.effects
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            anyhow::bail!("unexpected text reservation")
        }
        fn reserve_playback(
            &self,
            _: &DeliveryTarget,
            _: Uuid,
        ) -> anyhow::Result<alia_core::delivery::PlaybackIdentity> {
            self.effects
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            anyhow::bail!("unexpected playback reservation")
        }
    }

    #[async_trait::async_trait]
    impl ChannelAdapter for RecordingChannel {
        fn channel_type(&self) -> &'static str {
            "test"
        }
        fn capabilities(&self) -> crate::channels::adapter::ChannelCapabilities {
            crate::channels::adapter::ChannelCapabilities {
                voice_output: true,
                ..Default::default()
            }
        }
        async fn execute_action(&self, _: ChannelAction) -> anyhow::Result<serde_json::Value> {
            self.effects
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(serde_json::json!({"played": true}))
        }
    }
    struct CancellingTts {
        cancel: tokio_util::sync::CancellationToken,
        fails: bool,
    }
    impl crate::modules::platform::lifecycle::ModuleLifecycle for CancellingTts {
        fn name(&self) -> &'static str {
            "cancelling_tts"
        }
    }
    #[async_trait::async_trait]
    impl crate::providers::adapter::TtsAdapter for CancellingTts {
        async fn synthesize_request(
            &self,
            _: &crate::providers::adapter::TtsRequest,
            budget: crate::modules::delivery::audio::ResponseAudioBudget,
        ) -> anyhow::Result<crate::modules::delivery::audio::EncodedAudio> {
            self.cancel.cancel();
            if self.fails {
                anyhow::bail!("test synthesis error");
            }
            budget.copy_from_slice(&[1, 2]).await
        }
        async fn synthesize_stream_request(
            &self,
            _: &crate::providers::adapter::TtsRequest,
            _: crate::modules::delivery::audio::ResponseAudioBudget,
        ) -> anyhow::Result<crate::providers::adapter::TtsAudioStream> {
            unreachable!("fixture expects buffered synthesis")
        }
    }

    #[tokio::test]
    async fn unadmitted_error_notice_never_starts_tts_or_side_effects() {
        for fails in [false, true] {
            let turn = VoiceTurn::request(tokio_util::sync::CancellationToken::new());
            let channel = RecordingChannel::default();
            let tts = CancellingTts {
                cancel: turn.token.clone(),
                fails,
            };
            let target = DeliveryTarget {
                voice: None,
                user_id: "user".into(),
            };
            let notice = build_interaction_error_notice(InteractionErrorStage::Llm, Some("hello"));
            let mut fixture = super::super::integration_tests::Fixture::new(false).await;
            std::sync::Arc::get_mut(&mut fixture.modules).unwrap().tts = std::sync::Arc::new(tts);
            let delivery = deliver_voice_error_notice(
                &fixture.modules,
                &channel,
                &target,
                "test",
                "user",
                &notice,
                false,
                Some(&turn),
            )
            .await;
            assert_eq!(delivery, InteractionErrorDelivery::Failed);
            assert!(
                !turn.token.is_cancelled(),
                "TTS must not run before Response preparation"
            );
            assert_eq!(channel.effects.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn cancelled_error_does_not_dispatch_voice_or_text() {
        let fixture = super::super::integration_tests::Fixture::new(false).await;
        let turn = VoiceTurn::request(tokio_util::sync::CancellationToken::new());
        turn.token.cancel();
        let channel = RecordingChannel::default();
        let target = DeliveryTarget {
            voice: None,
            user_id: "user".into(),
        };
        let notice = build_interaction_error_notice(InteractionErrorStage::Tts, None);
        assert_eq!(
            deliver_voice_error_notice(
                &fixture.modules,
                &channel,
                &target,
                "test",
                "user",
                &notice,
                false,
                Some(&turn),
            )
            .await,
            InteractionErrorDelivery::Cancelled
        );
        assert_eq!(
            deliver_text_error_notice(
                &fixture.modules,
                &channel,
                &target,
                "test",
                "user",
                &notice,
                false,
                Some(&turn)
            )
            .await,
            InteractionErrorDelivery::Cancelled
        );
        assert_eq!(channel.effects.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}
