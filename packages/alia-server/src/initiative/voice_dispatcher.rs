use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::time::timeout;
use uuid::Uuid;

use crate::channels::ChannelRegistry;
use crate::channels::adapter::{
    AudioFormat, AudioPayload, ChannelAction, ChannelAdapter, ChannelTarget,
};
use crate::module::lifecycle::ModuleHealth;
use crate::providers::adapter::{TtsAdapter, TtsRequest};

const EMBEDDED_CHANNEL_TYPE: &str = "embedded";
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(3);
const TTS_TIMEOUT: Duration = Duration::from_secs(20);
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(30);

/// A previously persisted initiative opening that may be delivered by voice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitiativeVoiceRequest {
    pub user_id: Uuid,
    pub utterance: String,
    pub master_mute: bool,
    pub quiet_hours: bool,
}

/// Best-effort result for one initiative voice delivery attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitiativeVoiceDeliveryOutcome {
    Completed {
        target_channel_id: String,
    },
    Skipped {
        target_channel_id: Option<String>,
        reason_code: String,
    },
    Failed {
        target_channel_id: Option<String>,
        reason_code: String,
    },
}

/// Narrow interface between initiative persistence and channel voice output.
#[async_trait]
pub trait InitiativeVoiceDispatcher: Send + Sync {
    async fn deliver(&self, request: InitiativeVoiceRequest) -> InitiativeVoiceDeliveryOutcome;
}

/// Server implementation backed by the configured channel and TTS registries.
pub struct ServerInitiativeVoiceDispatcher {
    channels: Arc<ChannelRegistry>,
    tts: Arc<dyn TtsAdapter>,
}

impl ServerInitiativeVoiceDispatcher {
    pub fn new(channels: Arc<ChannelRegistry>, tts: Arc<dyn TtsAdapter>) -> Self {
        Self { channels, tts }
    }

    async fn select_channel(
        &self,
    ) -> Result<Arc<dyn ChannelAdapter>, InitiativeVoiceDeliveryOutcome> {
        let mut candidates = self
            .channels
            .list()
            .await
            .into_iter()
            .filter(|channel| {
                channel.channel_type() == EMBEDDED_CHANNEL_TYPE
                    && channel.capabilities().voice_output
            })
            .collect::<Vec<_>>();

        match candidates.len() {
            1 => Ok(candidates.pop().expect("candidate count checked")),
            count if count > 1 => Err(skipped(None, "channel_ambiguous")),
            _ => {
                let disabled = self
                    .channels
                    .disabled()
                    .await
                    .into_iter()
                    .filter(|channel| channel.channel_type == EMBEDDED_CHANNEL_TYPE)
                    .collect::<Vec<_>>();
                if disabled.is_empty() {
                    Err(skipped(None, "channel_not_configured"))
                } else {
                    let target_channel_id = (disabled.len() == 1).then(|| disabled[0].id.clone());
                    Err(skipped(target_channel_id, "channel_disabled"))
                }
            }
        }
    }

    async fn preflight(
        &self,
        channel: &dyn ChannelAdapter,
    ) -> Result<(), InitiativeVoiceDeliveryOutcome> {
        let target_channel_id = channel.channel_id().to_string();
        let health = match timeout(PREFLIGHT_TIMEOUT, channel.health_check()).await {
            Ok(health) => health,
            Err(error) => {
                tracing::warn!(
                    channel_id = %target_channel_id,
                    error = %error,
                    "initiative voice channel health check timed out"
                );
                return Err(failed(Some(target_channel_id), "channel_health_timeout"));
            }
        };
        match health {
            ModuleHealth::Healthy => {}
            ModuleHealth::Degraded(_) => {
                return Err(skipped(Some(target_channel_id), "channel_degraded"));
            }
            ModuleHealth::Unhealthy(_) => {
                return Err(skipped(Some(target_channel_id), "channel_unhealthy"));
            }
        }

        let binding_status = self
            .execute_preflight_action(channel, "binding_status", "binding_status")
            .await?;
        let Some(is_bound) = binding_status
            .get("is_bound")
            .and_then(serde_json::Value::as_bool)
        else {
            tracing::warn!(
                channel_id = %target_channel_id,
                "initiative voice binding status omitted is_bound"
            );
            return Err(failed(Some(target_channel_id), "binding_status_invalid"));
        };
        if !is_bound {
            return Err(skipped(Some(target_channel_id), "device_unbound"));
        }

        let volume = self
            .execute_preflight_action(channel, "get_volume", "playback_volume")
            .await?;
        let Some(playback_volume) = volume
            .get("playback_volume")
            .and_then(serde_json::Value::as_f64)
        else {
            tracing::warn!(
                channel_id = %target_channel_id,
                "initiative voice volume status omitted playback_volume"
            );
            return Err(failed(Some(target_channel_id), "playback_volume_invalid"));
        };
        if playback_volume <= 0.0 {
            return Err(skipped(Some(target_channel_id), "playback_muted"));
        }

        Ok(())
    }

    async fn execute_preflight_action(
        &self,
        channel: &dyn ChannelAdapter,
        action_name: &'static str,
        reason_prefix: &'static str,
    ) -> Result<serde_json::Value, InitiativeVoiceDeliveryOutcome> {
        let target_channel_id = channel.channel_id().to_string();
        let action = channel.execute_action(ChannelAction {
            name: action_name.to_string(),
            params: json!({}),
        });
        match timeout(PREFLIGHT_TIMEOUT, action).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => {
                tracing::warn!(
                    channel_id = %target_channel_id,
                    action = action_name,
                    error = %error,
                    "initiative voice preflight action failed"
                );
                Err(failed(
                    Some(target_channel_id),
                    format!("{reason_prefix}_failed"),
                ))
            }
            Err(error) => {
                tracing::warn!(
                    channel_id = %target_channel_id,
                    action = action_name,
                    error = %error,
                    "initiative voice preflight action timed out"
                );
                Err(failed(
                    Some(target_channel_id),
                    format!("{reason_prefix}_timeout"),
                ))
            }
        }
    }
}

#[async_trait]
impl InitiativeVoiceDispatcher for ServerInitiativeVoiceDispatcher {
    async fn deliver(&self, request: InitiativeVoiceRequest) -> InitiativeVoiceDeliveryOutcome {
        if request.master_mute {
            return skipped(None, "policy_master_mute");
        }
        if request.quiet_hours {
            return skipped(None, "policy_quiet_hours");
        }
        if request.utterance.trim().is_empty() {
            return skipped(None, "utterance_empty");
        }

        let channel = match self.select_channel().await {
            Ok(channel) => channel,
            Err(outcome) => return outcome,
        };
        let target_channel_id = channel.channel_id().to_string();
        if let Err(outcome) = self.preflight(channel.as_ref()).await {
            return outcome;
        }

        let tts_request = TtsRequest::plain(request.utterance);
        let audio_bytes =
            match timeout(TTS_TIMEOUT, self.tts.synthesize_request(&tts_request)).await {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(error)) => {
                    tracing::warn!(
                        channel_id = %target_channel_id,
                        error = %error,
                        "initiative voice TTS synthesis failed"
                    );
                    return failed(Some(target_channel_id), "tts_synthesis_failed");
                }
                Err(error) => {
                    tracing::warn!(
                        channel_id = %target_channel_id,
                        error = %error,
                        "initiative voice TTS synthesis timed out"
                    );
                    return failed(Some(target_channel_id), "tts_synthesis_timeout");
                }
            };
        if audio_bytes.is_empty() {
            return skipped(Some(target_channel_id), "tts_empty");
        }

        let target = ChannelTarget {
            user_id: request.user_id.to_string(),
        };
        let audio = AudioPayload {
            data: audio_bytes,
            sample_rate: 24_000,
            channels: 1,
            format: AudioFormat::Wav,
        };
        match timeout(DELIVERY_TIMEOUT, channel.send_audio(&target, audio)).await {
            Ok(Ok(())) => InitiativeVoiceDeliveryOutcome::Completed { target_channel_id },
            Ok(Err(error)) => {
                tracing::warn!(
                    channel_id = %target_channel_id,
                    error = %error,
                    "initiative voice channel delivery failed"
                );
                failed(Some(target_channel_id), "channel_delivery_failed")
            }
            Err(error) => {
                tracing::warn!(
                    channel_id = %target_channel_id,
                    error = %error,
                    "initiative voice channel delivery timed out"
                );
                failed(Some(target_channel_id), "channel_delivery_timeout")
            }
        }
    }
}

fn skipped(
    target_channel_id: Option<String>,
    reason_code: impl Into<String>,
) -> InitiativeVoiceDeliveryOutcome {
    InitiativeVoiceDeliveryOutcome::Skipped {
        target_channel_id,
        reason_code: reason_code.into(),
    }
}

fn failed(
    target_channel_id: Option<String>,
    reason_code: impl Into<String>,
) -> InitiativeVoiceDeliveryOutcome {
    InitiativeVoiceDeliveryOutcome::Failed {
        target_channel_id,
        reason_code: reason_code.into(),
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::sync::Mutex;

    use anyhow::anyhow;
    use futures::{Stream, stream};

    use super::*;
    use crate::channels::adapter::ChannelCapabilities;
    use crate::module::lifecycle::ModuleLifecycle;

    struct TestTts {
        requests: Mutex<Vec<TtsRequest>>,
        result: TestTtsResult,
    }

    enum TestTtsResult {
        Audio(Vec<u8>),
        Failed,
    }

    impl TestTts {
        fn with_audio(audio: &[u8]) -> Self {
            Self {
                requests: Mutex::new(Vec::new()),
                result: TestTtsResult::Audio(audio.to_vec()),
            }
        }

        fn failing() -> Self {
            Self {
                requests: Mutex::new(Vec::new()),
                result: TestTtsResult::Failed,
            }
        }

        fn requests(&self) -> Vec<TtsRequest> {
            self.requests.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl ModuleLifecycle for TestTts {
        fn name(&self) -> &'static str {
            "test-tts"
        }
    }

    #[async_trait]
    impl TtsAdapter for TestTts {
        async fn synthesize(&self, text: &str) -> anyhow::Result<Vec<u8>> {
            self.requests.lock().unwrap().push(TtsRequest::plain(text));
            match &self.result {
                TestTtsResult::Audio(audio) => Ok(audio.clone()),
                TestTtsResult::Failed => Err(anyhow!("private tts failure")),
            }
        }

        async fn synthesize_request(&self, request: &TtsRequest) -> anyhow::Result<Vec<u8>> {
            self.requests.lock().unwrap().push(request.clone());
            match &self.result {
                TestTtsResult::Audio(audio) => Ok(audio.clone()),
                TestTtsResult::Failed => Err(anyhow!("private tts failure")),
            }
        }

        async fn synthesize_stream(
            &self,
            _text: &str,
        ) -> anyhow::Result<Pin<Box<dyn Stream<Item = anyhow::Result<Vec<u8>>> + Send>>> {
            Ok(Box::pin(stream::empty()))
        }
    }

    struct TestChannel {
        id: String,
        health: TestHealth,
        bound: bool,
        playback_volume: f64,
        fail_send: bool,
        sent: Mutex<Vec<(ChannelTarget, AudioPayload)>>,
    }

    #[derive(Clone, Copy)]
    enum TestHealth {
        Healthy,
        Unhealthy,
    }

    impl TestChannel {
        fn healthy(id: &str) -> Self {
            Self {
                id: id.to_string(),
                health: TestHealth::Healthy,
                bound: true,
                playback_volume: 0.5,
                fail_send: false,
                sent: Mutex::new(Vec::new()),
            }
        }

        fn sent(&self) -> Vec<(ChannelTarget, AudioPayload)> {
            self.sent.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl ModuleLifecycle for TestChannel {
        fn name(&self) -> &'static str {
            "test-embedded-channel"
        }

        async fn health_check(&self) -> ModuleHealth {
            match self.health {
                TestHealth::Healthy => ModuleHealth::Healthy,
                TestHealth::Unhealthy => ModuleHealth::Unhealthy("private detail".to_string()),
            }
        }
    }

    #[async_trait]
    impl ChannelAdapter for TestChannel {
        fn channel_type(&self) -> &'static str {
            EMBEDDED_CHANNEL_TYPE
        }

        fn channel_id(&self) -> &str {
            &self.id
        }

        fn capabilities(&self) -> ChannelCapabilities {
            ChannelCapabilities {
                voice_output: true,
                ..ChannelCapabilities::default()
            }
        }

        async fn send_message(&self, _target: &ChannelTarget, _msg: &str) -> anyhow::Result<()> {
            Ok(())
        }

        async fn send_audio(
            &self,
            target: &ChannelTarget,
            audio: AudioPayload,
        ) -> anyhow::Result<()> {
            if self.fail_send {
                return Err(anyhow!("private channel failure"));
            }
            self.sent.lock().unwrap().push((target.clone(), audio));
            Ok(())
        }

        async fn execute_action(&self, action: ChannelAction) -> anyhow::Result<serde_json::Value> {
            match action.name.as_str() {
                "binding_status" => Ok(json!({ "is_bound": self.bound })),
                "get_volume" => Ok(json!({ "playback_volume": self.playback_volume })),
                _ => Err(anyhow!("unsupported test action")),
            }
        }
    }

    fn request() -> InitiativeVoiceRequest {
        InitiativeVoiceRequest {
            user_id: Uuid::new_v4(),
            utterance: "  你好，今天辛苦了。  ".to_string(),
            master_mute: false,
            quiet_hours: false,
        }
    }

    async fn dispatcher(
        channels: Vec<Arc<TestChannel>>,
        tts: Arc<TestTts>,
    ) -> (ServerInitiativeVoiceDispatcher, Arc<ChannelRegistry>) {
        let registry = Arc::new(ChannelRegistry::new());
        for channel in channels {
            registry.register(channel).await.unwrap();
        }
        (
            ServerInitiativeVoiceDispatcher::new(registry.clone(), tts),
            registry,
        )
    }

    #[tokio::test]
    async fn delivers_the_exact_persisted_text_as_wav() {
        let channel = Arc::new(TestChannel::healthy("living-room"));
        let tts = Arc::new(TestTts::with_audio(b"wav bytes"));
        let (dispatcher, _) = dispatcher(vec![channel.clone()], tts.clone()).await;
        let request = request();

        let outcome = dispatcher.deliver(request.clone()).await;

        assert_eq!(
            outcome,
            InitiativeVoiceDeliveryOutcome::Completed {
                target_channel_id: "living-room".to_string(),
            }
        );
        let requests = tts.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].text, request.utterance);
        assert_eq!(requests[0].style, None);
        assert_eq!(requests[0].intensity, 0.0);
        assert_eq!(requests[0].voice_profile, None);

        let sent = channel.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0.user_id, request.user_id.to_string());
        assert_eq!(sent[0].1.data, b"wav bytes");
        assert_eq!(sent[0].1.sample_rate, 24_000);
        assert_eq!(sent[0].1.channels, 1);
        assert_eq!(sent[0].1.format, AudioFormat::Wav);
    }

    #[tokio::test]
    async fn skips_master_mute_before_channel_or_tts_work() {
        let tts = Arc::new(TestTts::with_audio(b"wav"));
        let (dispatcher, _) = dispatcher(Vec::new(), tts.clone()).await;
        let mut request = request();
        request.master_mute = true;

        let outcome = dispatcher.deliver(request).await;

        assert_eq!(outcome, skipped(None, "policy_master_mute"));
        assert!(tts.requests().is_empty());
    }

    #[tokio::test]
    async fn skips_quiet_hours_before_channel_or_tts_work() {
        let tts = Arc::new(TestTts::with_audio(b"wav"));
        let (dispatcher, _) = dispatcher(Vec::new(), tts.clone()).await;
        let mut request = request();
        request.quiet_hours = true;

        let outcome = dispatcher.deliver(request).await;

        assert_eq!(outcome, skipped(None, "policy_quiet_hours"));
        assert!(tts.requests().is_empty());
    }

    #[tokio::test]
    async fn distinguishes_disabled_from_not_configured_channel() {
        let tts = Arc::new(TestTts::with_audio(b"wav"));
        let (dispatcher, registry) = dispatcher(Vec::new(), tts).await;

        assert_eq!(
            dispatcher.deliver(request()).await,
            skipped(None, "channel_not_configured")
        );

        registry
            .mark_disabled("bedroom", EMBEDDED_CHANNEL_TYPE, "private failure")
            .await;
        assert_eq!(
            dispatcher.deliver(request()).await,
            skipped(Some("bedroom".to_string()), "channel_disabled")
        );
    }

    #[tokio::test]
    async fn skips_ambiguous_active_embedded_channels() {
        let first = Arc::new(TestChannel::healthy("living-room"));
        let second = Arc::new(TestChannel::healthy("bedroom"));
        let tts = Arc::new(TestTts::with_audio(b"wav"));
        let (dispatcher, _) = dispatcher(vec![first, second], tts.clone()).await;

        let outcome = dispatcher.deliver(request()).await;

        assert_eq!(outcome, skipped(None, "channel_ambiguous"));
        assert!(tts.requests().is_empty());
    }

    #[tokio::test]
    async fn skips_unhealthy_channel() {
        let channel = Arc::new(TestChannel {
            health: TestHealth::Unhealthy,
            ..TestChannel::healthy("living-room")
        });
        let tts = Arc::new(TestTts::with_audio(b"wav"));
        let (dispatcher, _) = dispatcher(vec![channel], tts.clone()).await;

        let outcome = dispatcher.deliver(request()).await;

        assert_eq!(
            outcome,
            skipped(Some("living-room".to_string()), "channel_unhealthy")
        );
        assert!(tts.requests().is_empty());
    }

    #[tokio::test]
    async fn skips_unbound_device() {
        let channel = Arc::new(TestChannel {
            bound: false,
            ..TestChannel::healthy("living-room")
        });
        let tts = Arc::new(TestTts::with_audio(b"wav"));
        let (dispatcher, _) = dispatcher(vec![channel], tts.clone()).await;

        let outcome = dispatcher.deliver(request()).await;

        assert_eq!(
            outcome,
            skipped(Some("living-room".to_string()), "device_unbound")
        );
        assert!(tts.requests().is_empty());
    }

    #[tokio::test]
    async fn skips_muted_playback() {
        let channel = Arc::new(TestChannel {
            playback_volume: 0.0,
            ..TestChannel::healthy("living-room")
        });
        let tts = Arc::new(TestTts::with_audio(b"wav"));
        let (dispatcher, _) = dispatcher(vec![channel], tts.clone()).await;

        let outcome = dispatcher.deliver(request()).await;

        assert_eq!(
            outcome,
            skipped(Some("living-room".to_string()), "playback_muted")
        );
        assert!(tts.requests().is_empty());
    }

    #[tokio::test]
    async fn reports_tts_failure_without_sending_audio() {
        let channel = Arc::new(TestChannel::healthy("living-room"));
        let tts = Arc::new(TestTts::failing());
        let (dispatcher, _) = dispatcher(vec![channel.clone()], tts).await;

        let outcome = dispatcher.deliver(request()).await;

        assert_eq!(
            outcome,
            failed(Some("living-room".to_string()), "tts_synthesis_failed")
        );
        assert!(channel.sent().is_empty());
    }

    #[tokio::test]
    async fn reports_channel_delivery_failure() {
        let channel = Arc::new(TestChannel {
            fail_send: true,
            ..TestChannel::healthy("living-room")
        });
        let tts = Arc::new(TestTts::with_audio(b"wav"));
        let (dispatcher, _) = dispatcher(vec![channel], tts).await;

        let outcome = dispatcher.deliver(request()).await;

        assert_eq!(
            outcome,
            failed(Some("living-room".to_string()), "channel_delivery_failed")
        );
    }
}
