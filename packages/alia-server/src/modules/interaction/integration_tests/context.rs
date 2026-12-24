use super::*;
use crate::modules::platform::lifecycle::ModuleLifecycle;
use sea_orm::ConnectionTrait;

fn owned_turn(fixture: &Fixture, epoch: i64) -> VoiceTurn {
    let mut turn = VoiceTurn::request(CancellationToken::new());
    turn.deployment = Some(fixture.modules.deployment.snapshot().unwrap());
    turn.output_channel = Some(fixture.output.clone());
    turn.source_privacy_epoch = Some(epoch);
    turn.source_relationship_epoch = Some(0);
    turn
}

pub(super) async fn generate(
    fixture: &Fixture,
    turn: &VoiceTurn,
    text: &str,
) -> anyhow::Result<TextResult> {
    let user = Uuid::from_u128(42).to_string();
    process_text(
        text,
        &user,
        &fixture.modules,
        fixture.output.as_ref(),
        &DeliveryTarget {
            user_id: user.clone(),
            voice: turn.voice_scope,
        },
        "test",
        &EventBus::new(8),
        false,
        false,
        true,
        &fixture.policy.conversation,
        &fixture.policy.tools,
        &fixture.policy.cache,
        &fixture.policy.cache_policy,
        &fixture.policy.memory,
        Some(turn),
        false,
    )
    .await
}

#[tokio::test]
async fn corrected_transcript_keeps_the_single_persisted_raw_source_and_lease() {
    with_linked_fixture(|mut fixture| async move {
        let turn = owned_turn(&fixture, 41);
        let raw = "turn on teh light";
        let user = Uuid::from_u128(42).to_string();
        let initial = ensure_turn_context(
            &fixture.modules,
            &turn,
            "test",
            &user,
            raw,
            Default::default(),
        )
        .await
        .unwrap();
        let result = generate(&fixture, &turn, "turn on the light")
            .await
            .unwrap();
        assert_eq!(result.text, "recognized reply");
        assert_eq!(fixture.started.try_recv().unwrap(), "turn on the light");
        let state = turn.context.lock().await;
        assert!(state.frozen);
        assert_eq!(state.lease().unwrap().source(), initial.source());
        assert!(
            initial.lease().dependencies().iter().all(|root| state
                .lease()
                .unwrap()
                .dependencies()
                .contains(root))
        );
        assert!(state.generation.as_ref().unwrap().affect().is_some());
        drop(state);
        let messages = fixture.conversation.messages.lock().unwrap();
        let users: Vec<_> = messages
            .iter()
            .filter(|message| message.role == "user")
            .collect();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].content, raw);
        assert_eq!(fixture.conversation.source_times.lock().unwrap().len(), 1);
        assert!(turn.response_id.get().is_some());
    })
    .await;
}

struct DelayedLlm {
    entered: Arc<tokio::sync::Semaphore>,
    release: Arc<tokio::sync::Semaphore>,
    block_once: AtomicBool,
    prompts: Mutex<Vec<Vec<ChatMessage>>>,
}
impl ModuleLifecycle for DelayedLlm {
    fn name(&self) -> &'static str {
        "context_barrier_llm"
    }
}
impl DelayedLlm {
    fn service(self: &Arc<Self>) -> Arc<LlmService> {
        let fixture = self.clone();
        Arc::new(LlmService::test_text("DelayedLlm", move |messages| {
            let fixture = fixture.clone();
            async move {
                fixture.prompts.lock().unwrap().push(messages.to_vec());
                if fixture.block_once.swap(false, Ordering::SeqCst) {
                    fixture.entered.add_permits(1);
                    fixture.release.acquire().await.unwrap().forget();
                }
                Ok("A generated reply from this context.".into())
            }
        }))
    }
}

#[tokio::test]
async fn clear_or_policy_change_during_model_call_rejects_old_output_and_allows_a_new_turn() {
    for clear in [true, false] {
        with_linked_fixture(move |mut fixture| async move {
            let llm = Arc::new(DelayedLlm {
                entered: Arc::new(tokio::sync::Semaphore::new(0)),
                release: Arc::new(tokio::sync::Semaphore::new(0)),
                block_once: AtomicBool::new(true),
                prompts: Mutex::default(),
            });
            let modules = Arc::get_mut(&mut fixture.modules).unwrap();
            modules.deployment = injected(llm.service());
            let turn = owned_turn(&fixture, 41);
            let generation = generate(&fixture, &turn, "This old source must not be reintroduced.");
            let revoke = async {
                llm.entered.acquire().await.unwrap().forget();
                if clear {
                    let memory = crate::modules::memory::MemoryService::new();
                    memory
                        .attach_runtime_for_test(
                            fixture.conversation.db.as_ref().unwrap().clone(),
                            None,
                            Default::default(),
                        )
                        .await
                        .unwrap();
                    memory.clear(Uuid::from_u128(42)).await.unwrap();
                } else {
                    let store = fixture.modules.context.policy_store();
                    let mut current = store.current().await.unwrap();
                    current.policy.max_memory_chars += 1;
                    store
                        .replace(current.version, current.policy)
                        .await
                        .unwrap();
                }
                llm.release.add_permits(1);
            };
            let (old, ()) = tokio::join!(generation, revoke);
            assert!(old.is_err(), "late model output reused revoked context");
            assert!(turn.response_id.get().is_none());
            assert!(fixture.output.texts.lock().unwrap().is_empty());
            assert!(
                !fixture
                    .conversation
                    .persisted_history()
                    .await
                    .iter()
                    .any(|message| message.role == "assistant")
            );
            let next = owned_turn(&fixture, if clear { 42 } else { 41 });
            let new = generate(&fixture, &next, "This is a new source.")
                .await
                .unwrap();
            assert_eq!(new.text, "A generated reply from this context.");
            if clear {
                let prompts = llm.prompts.lock().unwrap();
                assert!(
                    !prompts
                        .last()
                        .unwrap()
                        .iter()
                        .any(|message| message.content.contains("old source"))
                );
            }
            let db = fixture.conversation.db.as_ref().unwrap();
            let count: i64 = db
                .query_one(sea_orm::Statement::from_string(
                    sea_orm::DatabaseBackend::Postgres,
                    "SELECT count(*) AS count FROM delivery_responses WHERE status='committed'",
                ))
                .await
                .unwrap()
                .unwrap()
                .try_get("", "count")
                .unwrap();
            assert_eq!(count, 1);
        })
        .await;
    }
}

#[tokio::test]
async fn working_focus_duplex_revision_keeps_input_even_with_an_explicit_reset() {
    with_linked_fixture(|mut f| async move {
        f.policy.conversation.focus_enabled = true;
        let owner = Uuid::from_u128(42);
        let old = "上一版说错了时间";
        let session = f
            .conversation
            .get_or_create_active_session("test", &owner.to_string())
            .await
            .unwrap();
        f.conversation
            .append_sourced_message(
                owner,
                session,
                ChatMessage::new("user", old),
                chrono::Utc::now() - chrono::Duration::minutes(15),
                41,
                0,
            )
            .await
            .unwrap();
        let mut turn = owned_turn(&f, 41);
        let scope = VoiceSessionScope {
            session_id: Uuid::new_v4(),
            device_boot_id: Uuid::new_v4(),
            generation_epoch: 1,
        };
        turn.voice_scope = Some(scope);
        let mut producer = f
            .modules
            .delivery
            .begin_voice_output(
                owner,
                turn.id,
                scope,
                f.output.clone(),
                turn.token.clone(),
                None,
            )
            .unwrap();
        Arc::get_mut(&mut producer).unwrap().dialogue_task = Some((Uuid::new_v4(), 2));
        turn.output = Some(producer);
        let result = generate(&f, &turn, "换个话题，改成三点").await.unwrap();
        assert_eq!(result.text, "recognized reply");
        assert_eq!(
            turn.generation_context().await.unwrap().history()[0]
                .message()
                .content,
            old
        );
        assert!(
            f.conversation
                .events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e.event_type == "turn_started" && e.payload["focus"] == "continue")
        );
    })
    .await;
}
