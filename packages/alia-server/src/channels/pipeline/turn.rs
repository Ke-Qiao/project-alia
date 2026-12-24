use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;

use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::channels::adapter::ChannelInterruptConfig;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct VoiceTurnKey {
    channel_id: String,
    user_id: String,
}

#[derive(Debug, Clone)]
pub(super) struct VoiceTurn {
    pub(super) id: Uuid,
    pub(super) token: CancellationToken,
    pub(super) interrupt_config: ChannelInterruptConfig,
    pub(super) timing: VoiceTurnTiming,
    interrupt_state: Arc<StdMutex<VoiceTurnInterruptState>>,
    key: VoiceTurnKey,
}

#[derive(Debug)]
struct ActiveVoiceTurn {
    id: Uuid,
    token: CancellationToken,
    interrupt_state: Arc<StdMutex<VoiceTurnInterruptState>>,
    timing: VoiceTurnTiming,
}

/// Server-local timings begin after captured audio reaches the pipeline. Audio
/// readiness records software payload availability, never acoustic playback.
#[derive(Debug, Clone)]
pub(super) struct VoiceTurnTiming {
    turn_id: Uuid,
    started_at: Instant,
    first_llm_chunk: Arc<AtomicBool>,
    first_audio: Arc<AtomicBool>,
}

impl VoiceTurnTiming {
    fn new(turn_id: Uuid) -> Self {
        Self {
            turn_id,
            started_at: Instant::now(),
            first_llm_chunk: Arc::new(AtomicBool::new(false)),
            first_audio: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(super) fn record(&self, stage: &'static str, event: &'static str) {
        tracing::debug!(
            target: "alia_server::voice_timing",
            voice_turn_id = %self.turn_id,
            stage,
            event,
            elapsed_us = self.started_at.elapsed().as_micros().min(u64::MAX as u128) as u64,
            "voice timing"
        );
    }

    pub(super) fn observe_llm_chunk(&self, bytes: usize) {
        if bytes > 0 && !self.first_llm_chunk.swap(true, Ordering::Relaxed) {
            self.record("llm", "first_nonempty_chunk");
        }
    }

    pub(super) fn observe_audio(&self, bytes: usize) {
        if bytes > 0 && !self.first_audio.swap(true, Ordering::Relaxed) {
            self.record("tts", "first_audio_ready");
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct VoiceTurnRegistry {
    active: Mutex<HashMap<VoiceTurnKey, ActiveVoiceTurn>>,
}

#[derive(Debug, Default)]
struct VoiceTurnInterruptState {
    reason: Option<String>,
    stage: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct VoiceTurnInterruption {
    pub(super) reason: String,
    pub(super) stage: &'static str,
}

impl VoiceTurnRegistry {
    pub(super) async fn begin(
        &self,
        channel_id: String,
        user_id: String,
        interrupt_config: ChannelInterruptConfig,
    ) -> VoiceTurn {
        let key = VoiceTurnKey {
            channel_id,
            user_id,
        };
        let id = Uuid::new_v4();
        let turn = VoiceTurn {
            id,
            key: key.clone(),
            token: CancellationToken::new(),
            interrupt_config,
            timing: VoiceTurnTiming::new(id),
            interrupt_state: Arc::new(StdMutex::new(VoiceTurnInterruptState::default())),
        };
        turn.timing.record("audio_input", "accepted");

        if turn.interrupt_config.enabled {
            let mut active = self.active.lock().await;
            if let Some(previous) = active.insert(
                key,
                ActiveVoiceTurn {
                    id: turn.id,
                    token: turn.token.clone(),
                    interrupt_state: turn.interrupt_state.clone(),
                    timing: turn.timing.clone(),
                },
            ) {
                set_interrupt_reason(
                    &previous.interrupt_state,
                    "superseded_by_new_voice_turn".to_string(),
                );
                previous.timing.record("turn", "interrupt_requested");
                previous.token.cancel();
            }
        }

        turn
    }

    pub(super) async fn interrupt(&self, channel_id: &str, user_id: &str, reason: &str) -> bool {
        let key = VoiceTurnKey {
            channel_id: channel_id.to_string(),
            user_id: user_id.to_string(),
        };
        let Some((token, interrupt_state, timing)) =
            self.active.lock().await.get(&key).map(|turn| {
                (
                    turn.token.clone(),
                    turn.interrupt_state.clone(),
                    turn.timing.clone(),
                )
            })
        else {
            return false;
        };
        set_interrupt_reason(&interrupt_state, reason.to_string());
        timing.record("turn", "interrupt_requested");
        token.cancel();
        true
    }

    pub(super) async fn finish(&self, turn: &VoiceTurn) {
        if !turn.interrupt_config.enabled {
            return;
        }
        let mut active = self.active.lock().await;
        if active
            .get(&turn.key)
            .map(|active| active.id == turn.id)
            .unwrap_or(false)
        {
            active.remove(&turn.key);
        }
    }
}

impl VoiceTurn {
    pub(super) fn interruption(&self) -> VoiceTurnInterruption {
        let state = self
            .interrupt_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        VoiceTurnInterruption {
            reason: state
                .reason
                .clone()
                .unwrap_or_else(|| "interrupted".to_string()),
            stage: state.stage.unwrap_or("unknown"),
        }
    }

    pub(super) fn mark_interrupted_stage(&self, stage: &'static str) {
        let mut state = self
            .interrupt_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.stage.is_none() {
            state.stage = Some(stage);
            self.timing.record(stage, "interrupt_observed");
        }
    }
}

pub(super) fn turn_is_interrupted(turn: Option<&VoiceTurn>) -> bool {
    turn.is_some_and(|turn| turn.interrupt_config.enabled && turn.token.is_cancelled())
}

pub(super) async fn cancellable_stage<T, F>(
    turn: Option<&VoiceTurn>,
    stage: &'static str,
    fut: F,
) -> anyhow::Result<Option<T>>
where
    F: Future<Output = anyhow::Result<T>>,
{
    if let Some(turn) = turn {
        turn.timing.record(stage, "started");
    }
    let result = if let Some(turn) = turn.filter(|turn| turn.interrupt_config.enabled) {
        tokio::select! {
            _ = turn.token.cancelled() => {
                turn.mark_interrupted_stage(stage);
                tracing::info!(
                    channel_id = %turn.key.channel_id,
                    user_id = %turn.key.user_id,
                    stage,
                    "voice turn interrupted"
                );
                Ok(None)
            }
            result = fut => result.map(Some),
        }
    } else {
        fut.await.map(Some)
    };
    if let Some(turn) = turn {
        turn.timing.record(
            stage,
            match &result {
                Ok(Some(_)) => "completed",
                Ok(None) => "cancelled",
                Err(_) => "failed",
            },
        );
    }
    result
}

fn set_interrupt_reason(state: &Arc<StdMutex<VoiceTurnInterruptState>>, reason: String) {
    let mut state = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.reason.is_none() {
        state.reason = Some(reason);
    }
}

#[cfg(test)]
pub(super) mod timing_test_support {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use tracing_subscriber::{Layer, Registry};

    pub(crate) type Events = Arc<Mutex<Vec<BTreeMap<String, String>>>>;

    #[derive(Default)]
    struct Fields(BTreeMap<String, String>);

    impl Visit for Fields {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0
                .insert(field.name().to_string(), format!("{value:?}"));
        }

        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.insert(field.name().to_string(), value.to_string());
        }

        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.insert(field.name().to_string(), value.to_string());
        }
    }

    struct Capture(Events);

    impl Layer<Registry> for Capture {
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, Registry>) {
            if event.metadata().target() == "alia_server::voice_timing" {
                let mut fields = Fields::default();
                event.record(&mut fields);
                self.0.lock().unwrap().push(fields.0);
            }
        }
    }

    pub(crate) fn capture() -> (tracing::subscriber::DefaultGuard, Events) {
        let events = Events::default();
        let subscriber = Registry::default().with(Capture(events.clone()));
        (tracing::subscriber::set_default(subscriber), events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interrupt_config() -> ChannelInterruptConfig {
        ChannelInterruptConfig {
            enabled: true,
            cancel_streaming_tts_on_interrupt: true,
            discard_interrupted_turn_history: true,
        }
    }

    #[tokio::test]
    async fn timing_is_content_free_and_measures_success_failure_and_cancellation() {
        let (_guard, events) = timing_test_support::capture();
        let registry = VoiceTurnRegistry::default();
        let turn = registry
            .begin(
                "private-channel".to_string(),
                "private-user".to_string(),
                interrupt_config(),
            )
            .await;
        assert_eq!(
            cancellable_stage(Some(&turn), "stt", async {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                Ok("private transcript")
            })
            .await
            .unwrap(),
            Some("private transcript")
        );
        assert!(
            cancellable_stage(Some(&turn), "router", async {
                Err::<(), _>(anyhow::anyhow!("private provider error"))
            })
            .await
            .is_err()
        );
        turn.token.cancel();
        assert!(
            cancellable_stage(
                Some(&turn),
                "llm_stream_start",
                std::future::pending::<anyhow::Result<()>>(),
            )
            .await
            .unwrap()
            .is_none()
        );

        let events = events.lock().unwrap();
        for event in events.iter() {
            assert_eq!(
                event.keys().map(String::as_str).collect::<Vec<_>>(),
                ["elapsed_us", "event", "message", "stage", "voice_turn_id"]
            );
            assert_eq!(event["voice_turn_id"], turn.id.to_string());
            assert!(!format!("{event:?}").contains("private"));
        }
        let stages = events
            .iter()
            .map(|event| (event["stage"].as_str(), event["event"].as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            stages,
            [
                ("audio_input", "accepted"),
                ("stt", "started"),
                ("stt", "completed"),
                ("router", "started"),
                ("router", "failed"),
                ("llm_stream_start", "started"),
                ("llm_stream_start", "interrupt_observed"),
                ("llm_stream_start", "cancelled"),
            ]
        );
        let elapsed = events
            .iter()
            .map(|event| event["elapsed_us"].parse::<u64>().unwrap())
            .collect::<Vec<_>>();
        assert!(elapsed.windows(2).all(|times| times[0] <= times[1]));
        assert!(elapsed[2] - elapsed[1] >= 2_000);
    }

    #[tokio::test]
    async fn timing_preserves_disabled_interrupt_and_absent_turn_behavior() {
        let (_guard, events) = timing_test_support::capture();
        let registry = VoiceTurnRegistry::default();
        let turn = registry
            .begin(
                "embedded".to_string(),
                "embedded-user".to_string(),
                ChannelInterruptConfig {
                    enabled: false,
                    ..interrupt_config()
                },
            )
            .await;
        turn.token.cancel();
        assert_eq!(
            cancellable_stage(Some(&turn), "stt", async { Ok(42) })
                .await
                .unwrap(),
            Some(42)
        );
        assert_eq!(events.lock().unwrap().last().unwrap()["event"], "completed");
        let count = events.lock().unwrap().len();
        assert_eq!(
            cancellable_stage(None, "stt", async { Ok(43) })
                .await
                .unwrap(),
            Some(43)
        );
        assert_eq!(events.lock().unwrap().len(), count);
    }

    #[test]
    fn timing_first_markers_skip_empty_payloads_and_are_shared_between_workers() {
        let (_guard, events) = timing_test_support::capture();
        let timing = VoiceTurnTiming::new(Uuid::new_v4());
        let worker = timing.clone();
        timing.observe_llm_chunk(0);
        timing.observe_audio(0);
        assert!(events.lock().unwrap().is_empty());

        timing.observe_llm_chunk(1);
        worker.observe_llm_chunk(20);
        worker.observe_audio(10);
        timing.observe_audio(20);

        let events = events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["event"], "first_nonempty_chunk");
        assert_eq!(events[1]["event"], "first_audio_ready");
        assert_eq!(events[0]["voice_turn_id"], events[1]["voice_turn_id"]);
    }

    #[tokio::test]
    async fn explicit_interrupt_records_reason_and_stage() {
        let registry = VoiceTurnRegistry::default();
        let turn = registry
            .begin(
                "embedded".to_string(),
                "embedded-user".to_string(),
                interrupt_config(),
            )
            .await;

        assert!(
            registry
                .interrupt("embedded", "embedded-user", "wakeword_during_thinking")
                .await
        );
        turn.mark_interrupted_stage("llm");

        assert_eq!(
            turn.interruption(),
            VoiceTurnInterruption {
                reason: "wakeword_during_thinking".to_string(),
                stage: "llm",
            }
        );
    }

    #[tokio::test]
    async fn beginning_new_turn_cancels_previous_with_superseded_reason() {
        let registry = VoiceTurnRegistry::default();
        let first = registry
            .begin(
                "embedded".to_string(),
                "embedded-user".to_string(),
                interrupt_config(),
            )
            .await;
        let _second = registry
            .begin(
                "embedded".to_string(),
                "embedded-user".to_string(),
                interrupt_config(),
            )
            .await;

        assert!(first.token.is_cancelled());
        assert_eq!(first.interruption().reason, "superseded_by_new_voice_turn");
    }

    #[tokio::test]
    async fn cancellable_skill_stage_records_interruption_stage() {
        let registry = VoiceTurnRegistry::default();
        let turn = registry
            .begin(
                "embedded".to_string(),
                "embedded-user".to_string(),
                interrupt_config(),
            )
            .await;
        turn.token.cancel();

        let result = cancellable_stage(
            Some(&turn),
            "skills",
            std::future::pending::<anyhow::Result<()>>(),
        )
        .await
        .unwrap();

        assert!(result.is_none());
        assert_eq!(turn.interruption().stage, "skills");
    }
}
