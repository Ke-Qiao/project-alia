use super::memory_search::with_search_fixture;
use super::*;
use crate::modules::delivery::audio::{EncodedAudio, ResponseAudioBudget};
use crate::providers::adapter::{TtsAdapter, TtsAudioStream, TtsRequest};
use rig_core::{
    completion::FinishReason,
    operation::Finish,
    test_utils::{MockCompletionModel, MockStreamEvent},
};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

#[derive(Default)]
pub(super) struct Speech(Mutex<Vec<String>>, Mutex<Vec<Option<String>>>);
impl Speech {
    pub(super) fn voices(&self) -> Vec<Option<String>> {
        self.1.lock().unwrap().clone()
    }

    pub(super) fn texts(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }

    pub(super) fn calls(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}
impl ModuleLifecycle for Speech {
    fn name(&self) -> &'static str {
        "runner-voice-speech"
    }
}
#[async_trait]
impl TtsAdapter for Speech {
    async fn synthesize_request(
        &self,
        request: &TtsRequest,
        budget: ResponseAudioBudget,
    ) -> anyhow::Result<EncodedAudio> {
        self.0.lock().unwrap().push(request.text.clone());
        self.1.lock().unwrap().push(request.voice_profile.clone());
        budget
            .copy_from_slice(&super::speech::wave(24_000, &[0; 200]))
            .await
    }
    async fn synthesize_stream_request(
        &self,
        request: &TtsRequest,
        budget: ResponseAudioBudget,
    ) -> anyhow::Result<TtsAudioStream> {
        let audio = self.synthesize_request(request, budget).await?;
        Ok(Box::pin(futures::stream::once(async { Ok(audio) })))
    }
}

#[derive(Clone, Copy, Debug)]
enum VoiceCase {
    Noop,
    TextOnly,
    ProfileNone,
    AutoMultiRound,
    Specific,
    SpecificUnavailable,
    DepthZero,
    LimitZero,
    Executed,
    Rejected,
}

#[tokio::test]
async fn voice_respects_runner_and_model_capability_with_a_nonempty_catalog() {
    for case in [
        VoiceCase::Noop,
        #[cfg(feature = "harness-rig")]
        VoiceCase::TextOnly,
        #[cfg(all(feature = "harness-rig", feature = "llm-openai"))]
        VoiceCase::ProfileNone,
        #[cfg(all(feature = "harness-rig", feature = "llm-openai"))]
        VoiceCase::AutoMultiRound,
        #[cfg(all(feature = "harness-rig", feature = "llm-openai"))]
        VoiceCase::Specific,
        #[cfg(all(feature = "harness-rig", feature = "llm-openai"))]
        VoiceCase::SpecificUnavailable,
        #[cfg(feature = "harness-rig")]
        VoiceCase::DepthZero,
        #[cfg(feature = "harness-rig")]
        VoiceCase::LimitZero,
        #[cfg(feature = "harness-rig")]
        VoiceCase::Executed,
        #[cfg(feature = "harness-rig")]
        VoiceCase::Rejected,
    ] {
        with_search_fixture(move |fixture, _| run_case(case, fixture)).await;
    }
}

async fn run_case(case: VoiceCase, mut fixture: Fixture) {
    let owner = Uuid::from_u128(42);
    let available = fixture.modules.tools.list_tools_for(owner).await.unwrap();
    assert_eq!(available.len(), 1);
    let model_tools = !matches!(case, VoiceCase::TextOnly);
    let attempt = matches!(
        case,
        VoiceCase::Executed | VoiceCase::Rejected | VoiceCase::Specific | VoiceCase::AutoMultiRound
    );
    let rejected = matches!(case, VoiceCase::Rejected);
    let finish = |reason| {
        MockStreamEvent::FinalResponse(Finish {
            reason: Some(reason),
            ..Default::default()
        })
    };
    let mut replies = Vec::new();
    if attempt {
        let args = if rejected {
            serde_json::json!({"max_results":1})
        } else {
            serde_json::json!({"query":"fruit","max_results":1,"layers":["core"]})
        };
        replies.push(vec![
            MockStreamEvent::tool_call("voice-memory", "memory_search", args),
            finish(FinishReason::ToolCalls),
        ]);
    }
    if matches!(case, VoiceCase::AutoMultiRound) {
        replies.push(vec![
            MockStreamEvent::tool_call(
                "second-search",
                "memory_search",
                serde_json::json!({"query":"strawberry", "max_results":1, "layers":["core"]}),
            ),
            finish(FinishReason::ToolCalls),
        ]);
    }
    let answer = if rejected {
        "I could not search memory because the query was missing."
    } else {
        "Voice reply."
    };
    replies.push(vec![
        MockStreamEvent::text(answer),
        finish(FinishReason::Stop),
    ]);
    let mock = MockCompletionModel::from_stream_turns(replies);
    let configured = match case {
        VoiceCase::ProfileNone => Some("none"),
        VoiceCase::AutoMultiRound => Some("auto"),
        VoiceCase::Specific => Some("memory_search"),
        VoiceCase::SpecificUnavailable => Some("missing_tool"),
        _ => None,
    };
    let llm = if let Some(choice) = configured {
        use crate::config::{LlmProfileSection, LlmProviderProfileRef, OpenAiProviderSection};
        let profile: LlmProfileSection = toml::from_str(&format!(
            "provider='openai'\nmodel='voice-profile'\nrequest.tool_choice='{choice}'"
        ))
        .unwrap();
        let provider = OpenAiProviderSection {
            base_url: "http://127.0.0.1:1".into(),
            ..Default::default()
        };
        LlmService::from_profile(
            "voice-profile",
            &profile,
            LlmProviderProfileRef::OpenAi(&provider),
        )
        .unwrap()
        .with_test_model(mock.clone())
    } else {
        LlmService::from_model("voice-model", mock.clone()).with_tool_calling(model_tools)
    };
    let llm = Arc::new(llm);
    match case {
        VoiceCase::DepthZero => fixture.policy.tools.max_tool_call_depth = 0,
        VoiceCase::LimitZero => fixture.policy.tools.max_tools_per_turn = 0,
        _ => {}
    }
    let speech = Arc::new(Speech::default());
    let modules = Arc::get_mut(&mut fixture.modules).unwrap();
    if matches!(case, VoiceCase::Noop) {
        modules.runner = Arc::new(crate::agent_runner::NoopAgentRunner);
    }
    modules.deployment = injected(llm);
    modules.tts = speech.clone();
    let output = Arc::new(OutputChannel {
        owner: Some(owner),
        streaming: true,
        ..Default::default()
    });
    let channels = ChannelRegistry::new();
    channels.register(output.clone()).await.unwrap();
    let mut recognized = input(
        if matches!(case, VoiceCase::Specific | VoiceCase::SpecificUnavailable) {
            "Blueberry?"
        } else {
            "Search memory for my favorite fruit."
        },
    );
    recognized.user_id = owner.to_string();
    recognized.source_received_at = chrono::Utc::now();
    attach_output(&fixture.modules, output.clone(), &mut recognized);
    let db = fixture.conversation.db.as_ref().unwrap();
    let task_id = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO voice_todos(id,owner_id,channel,privacy,relationship,received,revision,ordinal,attempt,attempt_usage)
         VALUES($1,$2,'test',41,0,$3,1,-1,$4,jsonb_build_object($4::uuid::text, '{}'::jsonb))",
        vec![task_id.into(), owner.into(), recognized.source_received_at.into(), recognized.request_id.into()],
    )).await.unwrap();
    let producer = Arc::get_mut(&mut recognized.output.as_mut().unwrap().producer).unwrap();
    producer.dialogue_db = Some(db.clone());
    producer.dialogue_task = Some((task_id, 1));

    voice::process_recognized_voice(
        recognized,
        &fixture.modules,
        &channels,
        &EventBus::new(8),
        &VoiceTurnRegistry::default(),
        false,
        &fixture.policy,
    )
    .await
    .unwrap();

    let events = fixture.conversation.events.lock().unwrap();
    let selected = events
        .iter()
        .filter(|event| event.event_type == "tool_selection")
        .count();
    let stages: Vec<_> = events
        .iter()
        .map(|event| event.event_type.clone())
        .collect();
    drop(events);
    assert_eq!(
        *speech.0.lock().unwrap(),
        [answer],
        "{case:?} turn events {stages:?}"
    );
    let packets = output.audio.lock().unwrap().len();
    assert!(packets > 0, "voice channel received no audio");

    let row = db.query_one(Statement::from_string(DatabaseBackend::Postgres,
        "SELECT count(*) AS total, count(*) FILTER (WHERE status='succeeded') AS succeeded FROM execution_effects"))
        .await.unwrap().unwrap();
    let effects = row.try_get::<i64>("", "total").unwrap();
    let succeeded = row.try_get::<i64>("", "succeeded").unwrap();
    let expected_effects = match case {
        VoiceCase::AutoMultiRound => 2,
        VoiceCase::Executed | VoiceCase::Specific => 1,
        _ => 0,
    };
    assert_eq!(effects, expected_effects);
    assert_eq!(succeeded, effects);
    let task = db
        .query_one(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT external_started, admission_rejections ->> admission_key AS admission_rejection FROM voice_todos WHERE id=$1",
            [task_id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        task.try_get::<bool>("", "external_started").unwrap(),
        attempt && !rejected
    );
    let refusal = task
        .try_get::<Option<String>>("", "admission_rejection")
        .unwrap();
    assert!(
        refusal.is_none(),
        "invalid proposals must never claim a voice execution"
    );
    if rejected {
        assert!(
            fixture
                .conversation
                .events
                .lock()
                .unwrap()
                .iter()
                .any(|event| event.event_type == "tool_batch_rejected"
                    && event.payload["dispatched"] == 0)
        );
    }
    let requests = mock.requests();
    assert_eq!(
        requests.len(),
        1 + usize::from(attempt) + usize::from(matches!(case, VoiceCase::AutoMultiRound))
    );
    if matches!(case, VoiceCase::AutoMultiRound) {
        assert_eq!(
            requests[1].tool_choice,
            Some(rig_core::message::ToolChoice::Auto)
        );
        assert!(!requests[1].tools.is_empty());
    }
    assert_eq!(!requests[0].tools.is_empty(), attempt);
    assert_eq!(
        selected,
        usize::from(attempt || matches!(case, VoiceCase::SpecificUnavailable))
    );
    if matches!(case, VoiceCase::Specific) {
        assert_eq!(requests[0].tools[0].name.as_str(), "memory_search");
        assert!(matches!(
            requests[0].tool_choice,
            Some(rig_core::message::ToolChoice::Specific { .. })
        ));
        assert_eq!(
            requests[1].tool_choice,
            Some(rig_core::message::ToolChoice::None)
        );
    }
    if rejected {
        use rig_core::message::{Message, UserContent};
        let receipt = requests[1]
            .chat_history
            .iter()
            .filter_map(|message| match message {
                Message::User { content } => Some(content),
                _ => None,
            })
            .flatten()
            .find_map(|content| match content {
                UserContent::ToolResult(receipt) => Some(receipt),
                _ => None,
            })
            .expect("the model must see the refusal before its spoken reply");
        assert!(receipt.is_error);
        let reason = receipt.content[0].as_json().unwrap();
        assert_eq!(reason["error"], "invalid_input");
        assert!(
            reason["message"].as_str().unwrap().contains("query"),
            "{reason}"
        );
    }
    println!(
        "case={case:?} runner={} model_tools={model_tools} advertised={} model_requests={} effects={effects} succeeded={succeeded} refusal={refusal:?} audio_packets={packets}",
        fixture.modules.runner.name(),
        requests[0].tools.len(),
        requests.len()
    );
}

#[derive(Default)]
struct HeldSpeech {
    hold_in_flight: bool,
    entered: CancellationToken,
    release: CancellationToken,
    returned: CancellationToken,
    calls: std::sync::atomic::AtomicUsize,
}

impl ModuleLifecycle for HeldSpeech {
    fn name(&self) -> &'static str {
        "held-sentence-provider"
    }
}

#[async_trait]
impl TtsAdapter for HeldSpeech {
    async fn provider_adjustments(
        &self,
        _: &TtsRequest,
    ) -> Vec<crate::providers::adapter::TtsProviderAdjustment> {
        if !self.hold_in_flight {
            self.entered.cancel();
            self.release.cancelled().await;
            self.returned.cancel();
        }
        Vec::new()
    }

    async fn synthesize_request(
        &self,
        _: &TtsRequest,
        budget: ResponseAudioBudget,
    ) -> anyhow::Result<EncodedAudio> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let audio = budget
            .copy_from_slice(&super::speech::wave(24_000, &[0; 200]))
            .await?;
        if self.hold_in_flight {
            self.entered.cancel();
            self.release.cancelled().await;
            self.returned.cancel();
        }
        Ok(audio)
    }

    async fn synthesize_stream_request(
        &self,
        _: &TtsRequest,
        _: ResponseAudioBudget,
    ) -> anyhow::Result<TtsAudioStream> {
        panic!("a revoked sentence cannot start replacement speech")
    }
}

#[tokio::test]
async fn held_sentence_rechecks_context_before_synthesis_and_audio_release() {
    for hold_in_flight in [false, true] {
        with_linked_fixture(move |fixture| held_sentence(fixture, hold_in_flight)).await;
    }
}

async fn held_sentence(mut fixture: Fixture, hold_in_flight: bool) {
    use crate::modules::delivery::types::ResponseStatus;
    use alia_core::playback_control::{ResumeAuthorization, ResumeKind};

    let speech = Arc::new(HeldSpeech {
        hold_in_flight,
        ..Default::default()
    });
    let model = Arc::new(LlmService::test_text("one-sentence", |_| async {
        Ok("Private sentence.".to_owned())
    }));
    let modules = Arc::get_mut(&mut fixture.modules).unwrap();
    modules.deployment = injected(model);
    modules.tts = speech.clone();
    let owner = Uuid::from_u128(42);
    let output = Arc::new(OutputChannel {
        owner: Some(owner),
        streaming: true,
        ..Default::default()
    });
    let channels = ChannelRegistry::new();
    channels.register(output.clone()).await.unwrap();
    let mut recognized = input("Read aloud.");
    recognized.user_id = owner.to_string();
    recognized.source_received_at = chrono::Utc::now();
    attach_output(&fixture.modules, output.clone(), &mut recognized);
    let original = recognized.output.as_ref().unwrap();
    let control = original.producer.output();
    let scope = original.producer.scope();
    let bus = EventBus::new(32);
    let mut events = bus.subscribe();
    let turns = VoiceTurnRegistry::default();
    let mut work = std::pin::pin!(voice::process_recognized_voice(
        recognized,
        &fixture.modules,
        &channels,
        &bus,
        &turns,
        false,
        &fixture.policy
    ));
    tokio::select! {
        result = &mut work => panic!("TTS checkpoint missed: {result:?}"),
        _ = async {
            speech.entered.cancelled().await;
            // Finish text delivery before revocation so only the TTS path can block this audio.
            while !matches!(events.recv().await.unwrap(), crate::event::ServerEvent::StreamEnd { .. }) {}
        } => {}
    }
    let response_id = control.response_id().unwrap();
    output
        .controls
        .lock()
        .unwrap()
        .get_mut(&scope)
        .unwrap()
        .observe_capture(0, true, 0)
        .unwrap();
    assert!(control.explicit_wait(Uuid::new_v4(), 0).unwrap());
    while output.control_sequence.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    let policies = fixture.modules.context.policy_store();
    let mut policy = policies.current().await.unwrap();
    policy.policy.max_memory_chars += 1;
    policies
        .replace(policy.version, policy.policy)
        .await
        .unwrap();
    speech.release.cancel();
    tokio::select! {
        result = &mut work => panic!("held output ended before resume: {result:?}"),
        _ = speech.returned.cancelled() => {}
    }
    assert!(output.audio.lock().unwrap().is_empty());
    assert!(
        !control
            .request_resume(ResumeAuthorization {
                kind: ResumeKind::ExplicitContinue,
                detection_id: Uuid::new_v4(),
                through_sequence: 0,
            })
            .unwrap()
    );
    output
        .controls
        .lock()
        .unwrap()
        .get_mut(&scope)
        .unwrap()
        .observe_capture(1, true, 1)
        .unwrap();
    assert!(
        control
            .request_resume(ResumeAuthorization {
                kind: ResumeKind::ExplicitContinue,
                detection_id: Uuid::new_v4(),
                through_sequence: 1,
            })
            .unwrap()
    );
    work.await.unwrap();
    let calls = speech.calls.load(Ordering::SeqCst);
    let packets = output.audio.lock().unwrap().len();
    assert_eq!(
        calls,
        usize::from(hold_in_flight),
        "revoked audio triggered synthesis"
    );
    assert_eq!(packets, 0, "revoked audio reached the original channel");
    let final_response = fixture
        .modules
        .delivery
        .get_response(owner, response_id)
        .await
        .unwrap();
    assert_ne!(final_response.status, ResponseStatus::Committed);
    assert!(final_response.final_content.is_none());
    println!(
        "tts_in_flight={hold_in_flight} text_stream_finished=true synthesize_requests={calls} audio_packets={packets} committed=false"
    );
}

#[tokio::test]
async fn working_focus_voice_first_audio_after_an_idle_gap() {
    let mut samples = [Vec::new(), Vec::new()];
    // Alternate order, with one warm-up per mode. Each run gets the same untouched history.
    for enabled in [false, true, true, false, false, true, true, false] {
        let times = &mut samples[usize::from(enabled)];
        with_linked_fixture(|mut f| async move {
            let owner = Uuid::from_u128(42);
            let session = f
                .conversation
                .get_or_create_active_session("test", &owner.to_string())
                .await
                .unwrap();
            let past = chrono::Utc::now() - chrono::Duration::minutes(15);
            for i in 0..10 {
                f.conversation
                    .append_sourced_message(
                        owner,
                        session,
                        ChatMessage::new("user", format!("旧话题 {i}")),
                        past + chrono::Duration::seconds(i),
                        41,
                        0,
                    )
                    .await
                    .unwrap();
            }
            let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = calls.clone();
            let modules = Arc::get_mut(&mut f.modules).unwrap();
            modules.deployment = injected(Arc::new(LlmService::test_text(
                "focus-answer",
                move |messages| {
                    count.fetch_add(1, Ordering::SeqCst);
                    async move {
                        assert_eq!(
                            messages
                                .iter()
                                .filter(|m| m.role == "user")
                                .map(|m| m.content.matches("旧话题 ").count())
                                .sum::<usize>(),
                            if enabled { 0 } else { 10 },
                            "{messages:?}"
                        );
                        Ok("猫猫摇尾巴了。".into())
                    }
                },
            )));
            let speech = Arc::new(Speech::default());
            modules.tts = speech.clone();
            f.policy.conversation.focus_enabled = enabled;
            let mut recognized = input("看猫猫的尾巴");
            recognized.source_received_at = chrono::Utc::now();
            recognized.user_id = owner.to_string();
            let output = Arc::new(OutputChannel {
                owner: Some(owner),
                streaming: true,
                ..Default::default()
            });
            let channels = ChannelRegistry::new();
            channels.register(output.clone()).await.unwrap();
            attach_output(&f.modules, output.clone(), &mut recognized);
            let started = std::time::Instant::now();
            voice::process_recognized_voice(
                recognized,
                &f.modules,
                &channels,
                &EventBus::new(8),
                &VoiceTurnRegistry::default(),
                false,
                &f.policy,
            )
            .await
            .unwrap();
            assert_eq!(*speech.0.lock().unwrap(), ["猫猫摇尾巴了。"]);
            times.push(
                output
                    .first_audio_at
                    .get()
                    .expect("channel must receive a first audio packet")
                    .duration_since(started),
            );
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        })
        .await;
    }
    for (enabled, times) in [false, true].into_iter().zip(&mut samples) {
        times.remove(0);
        times.sort();
        eprintln!(
            "Recognized speech to first test-channel audio packet, focus={enabled}, median {:?}, samples {times:?}",
            times[1]
        );
    }
}
