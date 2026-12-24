mod support;

use std::future::Future;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use alia_server::affective_shadow::{
    AffectiveObservationInput, AffectiveShadowService, ShadowFeedbackInput, ShadowUserTurnInput,
    enqueue_user_turn,
};
use alia_server::api::{affective_lab, cognition};
use alia_server::cognition::{ThoughtInitiativeKind, UserAffectLabel};
use alia_server::config::ServerConfig;
use alia_server::entity::{
    chat_message, chat_session, cognitive_event, cognitive_event_affect_inference,
    cognitive_thought, cognitive_user_state, cognitive_user_stream, conversation_event,
    expression_appraisal_event, initiative_candidate, initiative_decision, initiative_delivery,
    initiative_feedback, initiative_voice_delivery, proactive_attempt, user,
};
use alia_server::event::EventBus;
use alia_server::initiative::{
    INITIATIVE_OPENING_PROMPT_VERSION, INITIATIVE_OPENING_SCHEMA_VERSION, InitiativeAction,
    InitiativeOpeningDialogueAct, InitiativeOpeningGenerationMetadata,
    InitiativeOpeningGenerationOutcome, InitiativeOpeningGenerationStatus,
    InitiativeOpeningGenerator, InitiativeOpeningRequest, InitiativeVoiceDeliveryOutcome,
    InitiativeVoiceDispatcher, InitiativeVoiceRequest,
};
use alia_server::module::{ModuleLifecycle, ServerBuilder};
use alia_server::providers::adapter::{ChatMessage, LlmAdapter, LlmCapabilities};
use alia_server::state::AppState;
use alia_server::text_affect_inference::{
    TEXT_AFFECT_INFERENCE_PROMPT_VERSION, TEXT_AFFECT_INFERENCE_SCHEMA_VERSION, TextAffectClaim,
    TextAffectClaimAuthority, TextAffectClaimPolarity, TextAffectInference,
    TextAffectInferenceMetadata, TextAffectInferenceOutcome, TextAffectInferenceRequest,
    TextAffectInferenceStatus, TextAffectReasonCode, TextAffectSpeechAct, TextAffectSubject,
};
use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use chrono::{Duration, Utc};
use futures::{FutureExt, Stream, stream};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseBackend, EntityTrait,
    IntoActiveModel, PaginatorTrait, QueryFilter, Statement,
};
use serde_json::{Value, json};
use support::postgres::with_isolated_postgres;
use tokio::sync::{Barrier, Notify};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Default)]
struct FakeSemanticInference {
    calls: AtomicUsize,
    requests: Mutex<Vec<TextAffectInferenceRequest>>,
}

impl FakeSemanticInference {
    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<TextAffectInferenceRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl TextAffectInference for FakeSemanticInference {
    async fn infer(&self, request: TextAffectInferenceRequest) -> TextAffectInferenceOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().unwrap().push(request.clone());
        let no_evidence = matches!(
            request.user_text.as_str(),
            "你好" | "普通的下一句话" | "再说一句普通的话"
        );
        let inferred_label = if request.user_text == "心里像压了一块石头。" {
            UserAffectLabel::Sadness
        } else {
            UserAffectLabel::Frustration
        };
        TextAffectInferenceOutcome {
            status: if no_evidence {
                TextAffectInferenceStatus::NoEvidence
            } else {
                TextAffectInferenceStatus::Inferred
            },
            subject: if no_evidence {
                TextAffectSubject::Unclear
            } else {
                TextAffectSubject::CurrentUser
            },
            speech_act: if no_evidence {
                TextAffectSpeechAct::NoAffect
            } else {
                TextAffectSpeechAct::ImplicitSignal
            },
            candidates: if no_evidence {
                Vec::new()
            } else {
                vec![TextAffectClaim {
                    subject: TextAffectSubject::CurrentUser,
                    label: inferred_label,
                    polarity: TextAffectClaimPolarity::Affirmed,
                    authority: TextAffectClaimAuthority::ImplicitInference,
                    raw_probability: 0.93,
                    source_cap: 0.80,
                }]
            },
            uncertainty: if no_evidence { 1.0 } else { 0.18 },
            reason_codes: vec![if no_evidence {
                TextAffectReasonCode::NoAffectLanguage
            } else {
                TextAffectReasonCode::ImplicitFailureOrHelplessness
            }],
            evidence_spans: if no_evidence {
                Vec::new()
            } else {
                vec![request.user_text]
            },
            metadata: TextAffectInferenceMetadata {
                schema_version: TEXT_AFFECT_INFERENCE_SCHEMA_VERSION.to_string(),
                prompt_version: TEXT_AFFECT_INFERENCE_PROMPT_VERSION.to_string(),
                evaluator: "fake_semantic_inference".to_string(),
                profile: "affect_inference_test".to_string(),
                provider: "fake_provider".to_string(),
                model: Some("fake_semantic_model".to_string()),
                latency_ms: 4,
            },
        }
    }
}

struct FakeOpeningGenerator;

#[async_trait]
impl InitiativeOpeningGenerator for FakeOpeningGenerator {
    async fn generate(
        &self,
        request: InitiativeOpeningRequest,
    ) -> InitiativeOpeningGenerationOutcome {
        let (utterance, dialogue_act, question_count) =
            if request.initiative_kind == ThoughtInitiativeKind::SocialCheckIn {
                (
                    "最近还好吗？".to_string(),
                    InitiativeOpeningDialogueAct::SocialCheckIn,
                    1,
                )
            } else if request.action == InitiativeAction::ComfortStatement {
                (
                    "听起来不太轻松。我在。".to_string(),
                    InitiativeOpeningDialogueAct::ComfortStatement,
                    0,
                )
            } else {
                (
                    "想聊聊刚才的事吗？".to_string(),
                    InitiativeOpeningDialogueAct::GentleQuestion,
                    1,
                )
            };
        InitiativeOpeningGenerationOutcome {
            status: InitiativeOpeningGenerationStatus::Generated,
            failure_code: None,
            utterance: Some(utterance),
            dialogue_act: Some(dialogue_act),
            question_count,
            grounding_refs: vec![request.grounding_facts[0].reference.clone()],
            metadata: InitiativeOpeningGenerationMetadata {
                schema_version: INITIATIVE_OPENING_SCHEMA_VERSION.to_string(),
                prompt_version: INITIATIVE_OPENING_PROMPT_VERSION.to_string(),
                generator: "affective-shadow-test-generator".to_string(),
                profile: "initiative_opening_test".to_string(),
                provider: "fake_replaceable_provider".to_string(),
                model: Some("fake-opening-model".to_string()),
                latency_ms: 2,
            },
        }
    }
}

struct FakeVoiceDispatcher {
    calls: AtomicUsize,
    requests: Mutex<Vec<InitiativeVoiceRequest>>,
    outcome: InitiativeVoiceDeliveryOutcome,
}

impl FakeVoiceDispatcher {
    fn new(outcome: InitiativeVoiceDeliveryOutcome) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
            outcome,
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<InitiativeVoiceRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl InitiativeVoiceDispatcher for FakeVoiceDispatcher {
    async fn deliver(&self, request: InitiativeVoiceRequest) -> InitiativeVoiceDeliveryOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().unwrap().push(request);
        self.outcome.clone()
    }
}

fn service_with_inference<T>(
    db: sea_orm::DatabaseConnection,
    inference: Arc<T>,
) -> AffectiveShadowService
where
    T: TextAffectInference + 'static,
{
    AffectiveShadowService::with_generators(db, inference, Arc::new(FakeOpeningGenerator))
}

fn service_with_voice<T>(
    db: sea_orm::DatabaseConnection,
    inference: Arc<T>,
    dispatcher: Arc<dyn InitiativeVoiceDispatcher>,
) -> AffectiveShadowService
where
    T: TextAffectInference + 'static,
{
    AffectiveShadowService::with_generators_and_voice_dispatcher(
        db,
        inference,
        Arc::new(FakeOpeningGenerator),
        dispatcher,
    )
}

struct StaticAffectLlm;

#[async_trait]
impl ModuleLifecycle for StaticAffectLlm {
    fn name(&self) -> &'static str {
        "static_affect_llm"
    }
}

#[async_trait]
impl LlmAdapter for StaticAffectLlm {
    async fn llm_capabilities(&self) -> LlmCapabilities {
        let mut capabilities = LlmCapabilities::minimal("fake_provider");
        capabilities
            .provider_specific
            .insert("model".to_string(), json!("fake_semantic_model"));
        capabilities
    }

    async fn chat(&self, _messages: &[ChatMessage]) -> anyhow::Result<String> {
        Ok(json!({
            "schema_version": TEXT_AFFECT_INFERENCE_SCHEMA_VERSION,
            "status": "inferred",
            "subject": "current_user",
            "speech_act": "implicit_signal",
            "candidates": [{
                "subject": "current_user",
                "label": "frustration",
                "polarity": "affirmed",
                "authority": "implicit_inference",
                "raw_probability": 0.93
            }],
            "uncertainty": 0.18,
            "reason_codes": ["implicit_failure_or_helplessness"],
            "evidence_spans": ["什么都学不会了。"]
        })
        .to_string())
    }

    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
    ) -> anyhow::Result<Pin<Box<dyn Stream<Item = anyhow::Result<String>> + Send>>> {
        Ok(Box::pin(stream::empty()))
    }
}

struct StaticOpeningLlm;

#[async_trait]
impl ModuleLifecycle for StaticOpeningLlm {
    fn name(&self) -> &'static str {
        "static_opening_llm"
    }
}

#[async_trait]
impl LlmAdapter for StaticOpeningLlm {
    async fn llm_capabilities(&self) -> LlmCapabilities {
        let mut capabilities = LlmCapabilities::minimal("fake_replaceable_provider");
        capabilities
            .provider_specific
            .insert("model".to_string(), json!("fake-opening-model"));
        capabilities
    }

    async fn chat(&self, messages: &[ChatMessage]) -> anyhow::Result<String> {
        let request: Value = serde_json::from_str(
            messages
                .last()
                .map(|message| message.content.as_str())
                .expect("opening generator request message"),
        )?;
        let reference = request["grounding_facts"][0]["reference"]
            .as_str()
            .expect("grounding reference");
        let (utterance, dialogue_act, question_count) =
            if request["initiative_kind"] == "social_check_in" {
                ("最近还好吗？", "social_check_in", 1)
            } else if request["action"] == "comfort_statement" {
                ("听起来不太轻松。我在。", "comfort_statement", 0)
            } else {
                ("想聊聊刚才的事吗？", "gentle_question", 1)
            };
        Ok(json!({
            "schema_version": INITIATIVE_OPENING_SCHEMA_VERSION,
            "status": "generated",
            "utterance": utterance,
            "dialogue_act": dialogue_act,
            "question_count": question_count,
            "grounding_refs": [reference],
        })
        .to_string())
    }

    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
    ) -> anyhow::Result<Pin<Box<dyn Stream<Item = anyhow::Result<String>> + Send>>> {
        Ok(Box::pin(stream::empty()))
    }
}

struct BlockingOpeningLlm {
    entered: Arc<Barrier>,
    release: Arc<Notify>,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl ModuleLifecycle for BlockingOpeningLlm {
    fn name(&self) -> &'static str {
        "blocking_opening_llm"
    }
}

#[async_trait]
impl LlmAdapter for BlockingOpeningLlm {
    async fn llm_capabilities(&self) -> LlmCapabilities {
        StaticOpeningLlm.llm_capabilities().await
    }

    async fn chat(&self, messages: &[ChatMessage]) -> anyhow::Result<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.wait().await;
        self.release.notified().await;
        StaticOpeningLlm.chat(messages).await
    }

    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
    ) -> anyhow::Result<Pin<Box<dyn Stream<Item = anyhow::Result<String>> + Send>>> {
        Ok(Box::pin(stream::empty()))
    }
}

async fn with_affective_lab_state<F, Fut>(db: sea_orm::DatabaseConnection, test: F)
where
    F: FnOnce(AppState) -> Fut,
    Fut: Future<Output = ()>,
{
    with_affective_lab_state_and_opening_llm(db, StaticOpeningLlm, test).await;
}

async fn with_affective_lab_state_and_opening_llm<F, Fut, L>(
    db: sea_orm::DatabaseConnection,
    opening_llm: L,
    test: F,
) where
    F: FnOnce(AppState) -> Fut,
    Fut: Future<Output = ()>,
    L: LlmAdapter + 'static,
{
    let config = Arc::new(affective_lab_test_config());
    let cancel_token = CancellationToken::new();
    let state = ServerBuilder::new(config, db, EventBus::new(32), cancel_token)
        .with_affect_inference_llm(StaticAffectLlm)
        .with_initiative_opening_llm(opening_llm)
        .build()
        .await
        .expect("isolated affective-lab test server should build");

    let outcome = AssertUnwindSafe(test(state.clone())).catch_unwind().await;
    state.cancel_token.cancel();
    state.channels.shutdown().await;
    state.modules.shutdown().await;

    if let Err(payload) = outcome {
        resume_unwind(payload);
    }
}

fn affective_lab_test_config() -> ServerConfig {
    let mut config: ServerConfig = toml::from_str(
        r#"
[server]
host = "127.0.0.1"
port = 0
log_level = "error"

[database]
url = "postgres://test.invalid/isolated"
max_connections = 1
min_connections = 0

[auth]
jwt_secret = "affective-lab-test-secret"
server_keypair_path = "server.key"
jwt_expiry_hours = 1
refresh_expiry_days = 1
argon2_memory_kib = 8
argon2_iterations = 1
argon2_parallelism = 1

[modules]
stt = "noop"
tts = "noop"

[llm.roles]
minor = "noop"
major = "noop"
default = "noop"
embedding = "noop"
affect_inference = "affect_inference_test"
"#,
    )
    .expect("static affective-lab test config should deserialize");
    config.config_dir = std::env::temp_dir().join(format!(
        "alia-affective-lab-test-{}",
        Uuid::new_v4().simple()
    ));
    config
}

async fn authenticated_affective_lab_user(state: &AppState) -> String {
    authenticated_affective_lab_user_with_id(state).await.1
}

async fn authenticated_affective_lab_user_with_id(state: &AppState) -> (Uuid, String) {
    let id = Uuid::new_v4();
    let email = format!("affective-lab-{id}@example.invalid");
    let now = Utc::now();
    user::ActiveModel {
        id: Set(id),
        email: Set(email.clone()),
        name: Set("Affective Lab Tester".to_string()),
        password_hash: Set("not-used-by-route-test".to_string()),
        role: Set("admin".to_string()),
        status: Set("active".to_string()),
        last_login_at: Set(None),
        created_at: Set(now.into()),
        updated_at: Set(now.into()),
    }
    .insert(&state.db)
    .await
    .expect("route test user should insert");

    let token = state
        .jwt_keys
        .encode(id, &email, "Affective Lab Tester", "admin", 1)
        .expect("route test token should encode");
    (id, token)
}

async fn post_affective_lab(
    state: &AppState,
    token: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let response = affective_lab::routes()
        .with_state(state.clone())
        .oneshot(
            Request::post(path)
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(
                    serde_json::to_vec(&body).expect("request body should serialize"),
                ))
                .expect("request should build"),
        )
        .await
        .expect("affective-lab route should respond");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let body = serde_json::from_slice(&bytes).expect("response should be JSON");
    (status, body)
}

async fn post_cognition(
    state: &AppState,
    token: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let response = cognition::routes()
        .with_state(state.clone())
        .oneshot(
            Request::post(path)
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(
                    serde_json::to_vec(&body).expect("request body should serialize"),
                ))
                .expect("request should build"),
        )
        .await
        .expect("cognition route should respond");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    let body = serde_json::from_slice(&bytes).expect("response should be JSON");
    (status, body)
}

fn at() -> chrono::DateTime<Utc> {
    Utc::now()
}

fn turn(user_id: Uuid, session_id: Uuid, turn_id: Uuid, text: &str) -> ShadowUserTurnInput {
    ShadowUserTurnInput {
        user_id,
        session_id,
        turn_id,
        channel_id: "web".to_string(),
        text: text.to_string(),
        occurred_at: at(),
    }
}

#[test]
fn semantic_inference_migration_is_event_unique_and_does_not_store_raw_responses() {
    let sql =
        include_str!("../migrations/m20260723_000001_create_cognitive_event_affect_inferences.sql");
    assert!(sql.contains("PRIMARY KEY (user_id, event_seq)"));
    assert!(sql.contains("normalized_inference JSONB"));
    assert!(sql.contains("context_fingerprint TEXT NOT NULL"));
    assert!(sql.contains("'interrupted'"));
    assert!(!sql.contains("raw_response JSONB"));
    assert!(!sql.contains("user_text TEXT"));
}

#[test]
fn automatic_delivery_migration_enforces_unique_identity_and_completed_receipts() {
    let sql = include_str!("../migrations/m20260727_000001_create_initiative_deliveries.sql");
    assert!(sql.contains("CREATE TABLE IF NOT EXISTS initiative_deliveries"));
    assert!(sql.contains("UNIQUE (user_id, source_event_seq)"));
    assert!(sql.contains("UNIQUE (user_id, decision_id)"));
    assert!(sql.contains("UNIQUE (user_id, episode_id, channel)"));
    assert!(sql.contains("delivery_kind = 'affective_automatic'"));
    assert!(sql.contains("observation_provenance = 'operator_simulation'"));
    assert!(sql.contains("status = 'completed'"));
    assert!(!sql.contains("scheduled_at"));
    assert!(!sql.contains("next_attempt_at"));
}

#[test]
fn voice_delivery_migration_is_additive_channel_scoped_and_at_most_once() {
    let sql = include_str!("../migrations/m20260801_000001_create_initiative_voice_deliveries.sql");
    assert!(sql.contains("CREATE TABLE IF NOT EXISTS initiative_voice_deliveries"));
    assert!(sql.contains("delivery_id UUID NOT NULL UNIQUE"));
    assert!(sql.contains("channel TEXT NOT NULL CHECK (channel = 'embedded')"));
    assert!(
        sql.contains("'pending', 'in_progress', 'completed', 'skipped', 'failed', 'interrupted'")
    );
    assert!(sql.contains("UNIQUE (user_id, source_event_seq)"));
    assert!(sql.contains("UNIQUE (user_id, decision_id)"));
    assert!(sql.contains("UNIQUE (user_id, episode_id)"));
    assert!(sql.contains("initiative_opening_generations"));
    assert!(sql.contains("status = 'pending'"));
    assert!(sql.contains("status = 'in_progress'"));
    assert!(!sql.contains("ALTER TABLE initiative_deliveries"));
}

#[test]
fn expressed_at_repair_migration_is_receipt_grounded_and_idempotent_dml() {
    let sql =
        include_str!("../migrations/m20260729_000001_repair_affective_thought_expressed_at.sql");
    assert!(sql.contains("MIN(delivery.completed_at)"));
    assert!(sql.contains("delivery.status = 'completed'"));
    assert!(sql.contains("linked_thought.source_event_seq = delivery.source_event_seq"));
    assert!(sql.contains("linked_thought.episode_id IS NOT DISTINCT FROM decision.episode_id"));
    assert!(sql.contains("thought.expressed_at IS DISTINCT FROM earliest.first_completed_at"));
    assert!(!sql.to_ascii_lowercase().contains("delete from"));
    assert!(!sql.to_ascii_lowercase().contains("alter table"));
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_observation_delivery_is_atomic_event_driven_and_exactly_once() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let inference = Arc::new(FakeSemanticInference::default());
        let service = service_with_inference(db.clone(), inference.clone());
        let input = AffectiveObservationInput {
            user_id,
            idempotency_key: "phase3a-observation-1".to_string(),
            text: "什么都学不会了。".to_string(),
            occurred_at: at(),
        };

        let enqueued = service
            .enqueue_web_observation(input.clone())
            .await
            .expect("observation should enqueue");
        assert!(!enqueued.reused);
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        assert_eq!(inference.call_count(), 1);

        let outcome = service
            .observation_outcome(user_id, enqueued.event_seq)
            .await
            .unwrap()
            .expect("observation outcome");
        assert_eq!(outcome.event.processing_status, "processed");
        let decision = outcome.decision.expect("observation decision");
        assert_eq!(decision.runtime_mode, "active_observation_driven");
        assert_eq!(decision.outcome, "selected");
        assert!(decision.delivery_attempted);
        assert_eq!(decision.delivery_status, "web_chat_persisted");
        let delivery = outcome.delivery.expect("completed delivery receipt");
        assert_eq!(delivery.delivery_kind, "affective_automatic");
        assert_eq!(delivery.observation_provenance, "operator_simulation");
        assert_eq!(delivery.channel, "web");
        assert_eq!(delivery.status, "completed");
        assert_eq!(decision.delivery.as_ref(), Some(&delivery));
        let voice_delivery = outcome
            .voice_delivery
            .expect("voice delivery should reach a terminal skip without a dispatcher");
        assert_ne!(voice_delivery.id, delivery.id);
        assert_eq!(voice_delivery.channel, "embedded");
        assert_eq!(voice_delivery.status, "skipped");
        assert_eq!(
            voice_delivery.reason_code.as_deref(),
            Some("dispatcher_unconfigured")
        );
        assert_eq!(decision.voice_delivery.as_ref(), Some(&voice_delivery));

        let event = cognitive_event::Entity::find_by_id((user_id, enqueued.event_seq))
            .one(&db)
            .await
            .unwrap()
            .expect("durable observation event");
        assert_eq!(event.source_id.as_deref(), Some("personality_lab_web"));
        assert_eq!(event.session_id, None);
        assert_eq!(event.turn_id, None);
        assert_eq!(
            event
                .payload
                .pointer("/observation/observation_provenance")
                .and_then(Value::as_str),
            Some("operator_simulation")
        );
        assert_eq!(event.payload["semantic_context"]["refs"], json!([]));

        let session = chat_session::Entity::find_by_id(delivery.conversation_id)
            .one(&db)
            .await
            .unwrap()
            .expect("fixed proactive conversation");
        assert_eq!(session.name.as_deref(), Some("Alia 主动陪伴"));
        assert_eq!(
            session.creator_id.as_deref(),
            Some(user_id.to_string().as_str())
        );
        let message = chat_message::Entity::find_by_id(delivery.message_id)
            .one(&db)
            .await
            .unwrap()
            .expect("assistant message");
        assert_eq!(message.session_id, delivery.conversation_id);
        assert_eq!(message.role, "assistant");
        assert!(!message.content.trim().is_empty());
        let persisted_voice = initiative_voice_delivery::Entity::find_by_id(voice_delivery.id)
            .one(&db)
            .await
            .unwrap()
            .expect("durable voice receipt");
        let persisted_web = initiative_delivery::Entity::find_by_id(delivery.id)
            .one(&db)
            .await
            .unwrap()
            .expect("durable Web receipt");
        assert_eq!(persisted_voice.delivery_id, persisted_web.delivery_id);
        assert_eq!(
            persisted_voice.content_fingerprint,
            persisted_web.content_fingerprint
        );
        let conversation_trace =
            conversation_event::Entity::find_by_id(delivery.conversation_event_id)
                .one(&db)
                .await
                .unwrap()
                .expect("automatic conversation trace");
        assert_eq!(conversation_trace.event_type, "affective_automatic_opening");
        assert_eq!(conversation_trace.payload["automatic_trigger"], true);
        assert_eq!(
            conversation_trace.payload["message_id"],
            delivery.message_id.to_string()
        );
        assert_eq!(
            conversation_trace.payload["delivery_id"],
            delivery.id.to_string()
        );
        assert_eq!(conversation_trace.payload["tts"], false);

        let retried = service
            .enqueue_web_observation(AffectiveObservationInput {
                occurred_at: input.occurred_at + Duration::minutes(5),
                ..input.clone()
            })
            .await
            .expect("same request should be reusable");
        assert!(retried.reused);
        assert_eq!(retried.event_seq, enqueued.event_seq);
        assert_eq!(service.process_user(user_id).await.unwrap(), 0);
        assert_eq!(inference.call_count(), 1);
        assert_eq!(
            initiative_delivery::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(chat_session::Entity::find().count(&db).await.unwrap(), 1);
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 1);
        assert_eq!(
            conversation_event::Entity::find().count(&db).await.unwrap(),
            1
        );

        let conflict = service
            .enqueue_web_observation(AffectiveObservationInput {
                text: "同一个 key 的另一条内容".to_string(),
                ..input.clone()
            })
            .await
            .expect_err("same key with different content must conflict");
        assert!(
            conflict
                .to_string()
                .contains("idempotency key was reused with different content")
        );

        let silent_observation = service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id,
                idempotency_key: "phase3a-observation-no-evidence".to_string(),
                text: "你好".to_string(),
                occurred_at: at() + Duration::seconds(1),
            })
            .await
            .unwrap();
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        let silent_outcome = service
            .observation_outcome(user_id, silent_observation.event_seq)
            .await
            .unwrap()
            .expect("silent observation remains inspectable");
        let silent_decision = silent_outcome.decision.expect("silent decision");
        assert_eq!(silent_decision.runtime_mode, "active_observation_driven");
        assert!(!silent_decision.delivery_attempted);
        assert_eq!(silent_decision.delivery_status, "not_attempted");
        assert!(silent_decision.delivery.is_none());
        assert!(silent_outcome.delivery.is_none());

        // A normal Conversation user turn remains shadow-only and cannot append a second reply.
        let chat_turn = enqueue_user_turn(
            &db,
            turn(user_id, Uuid::new_v4(), Uuid::new_v4(), "今天什么都不想做"),
        )
        .await
        .unwrap();
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        let chat_decision = initiative_decision::Entity::find_by_id((user_id, chat_turn.event_seq))
            .one(&db)
            .await
            .unwrap()
            .expect("chat shadow decision");
        assert_eq!(
            chat_decision.reason_code,
            "hard_stop:episode_already_addressed"
        );
        assert!(!chat_decision.delivery_attempted);
        assert_eq!(
            initiative_delivery::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_voice_delivery_claims_once_recovers_and_never_rolls_back_web() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let inference = Arc::new(FakeSemanticInference::default());
        let seed_service = service_with_inference(db.clone(), inference.clone());
        let event = seed_service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id,
                idempotency_key: "voice-concurrent-claim".to_string(),
                text: "什么都学不会了。".to_string(),
                occurred_at: at(),
            })
            .await
            .unwrap();
        assert_eq!(seed_service.process_user(user_id).await.unwrap(), 1);

        let row = initiative_voice_delivery::Entity::find()
            .filter(initiative_voice_delivery::Column::UserId.eq(user_id))
            .one(&db)
            .await
            .unwrap()
            .expect("seeded voice receipt");
        let mut pending = row.into_active_model();
        pending.status = Set("pending".to_string());
        pending.target_channel_id = Set(None);
        pending.reason_code = Set(None);
        pending.attempted_at = Set(None);
        pending.completed_at = Set(None);
        pending.updated_at = Set(Utc::now().into());
        pending.update(&db).await.unwrap();

        let dispatcher = Arc::new(FakeVoiceDispatcher::new(
            InitiativeVoiceDeliveryOutcome::Completed {
                target_channel_id: "embedded-main".to_string(),
            },
        ));
        let service = service_with_voice(db.clone(), inference, dispatcher.clone());
        let (left, right) = tokio::join!(service.process_user(user_id), service.recover_pending());
        left.unwrap();
        right.unwrap();
        assert_eq!(dispatcher.call_count(), 1);

        let outcome = service
            .observation_outcome(user_id, event.event_seq)
            .await
            .unwrap()
            .unwrap();
        let decision = outcome.decision.unwrap();
        let web = outcome.delivery.expect("Web delivery remains durable");
        let voice = outcome
            .voice_delivery
            .expect("voice delivery is inspectable");
        assert_eq!(decision.delivery_status, "web_chat_persisted");
        assert_eq!(web.status, "completed");
        assert_eq!(voice.status, "completed");
        assert_eq!(voice.target_channel_id.as_deref(), Some("embedded-main"));
        assert_ne!(voice.id, web.id);
        let message = chat_message::Entity::find_by_id(web.message_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let request = dispatcher.requests().pop().expect("voice request");
        assert_eq!(request.utterance, message.content);
        assert!(!request.master_mute);
        assert!(!request.quiet_hours);

        let persisted = initiative_voice_delivery::Entity::find_by_id(voice.id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let mut stale = persisted.into_active_model();
        stale.status = Set("in_progress".to_string());
        stale.target_channel_id = Set(None);
        stale.reason_code = Set(None);
        stale.accepted_at = Set((Utc::now() - Duration::minutes(4)).into());
        stale.attempted_at = Set(Some((Utc::now() - Duration::minutes(3)).into()));
        stale.completed_at = Set(None);
        stale.updated_at = Set((Utc::now() - Duration::minutes(3)).into());
        stale.update(&db).await.unwrap();
        assert_eq!(service.recover_pending().await.unwrap(), 0);
        assert_eq!(dispatcher.call_count(), 1, "stale delivery must not replay");
        let interrupted = service
            .voice_delivery_for_decision(user_id, &decision.decision_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(interrupted.status, "failed");
        assert_eq!(
            interrupted.reason_code.as_deref(),
            Some("worker_interrupted")
        );

        let failed_user_id = Uuid::new_v4();
        let failed_dispatcher = Arc::new(FakeVoiceDispatcher::new(
            InitiativeVoiceDeliveryOutcome::Failed {
                target_channel_id: Some("embedded-main".to_string()),
                reason_code: "channel_delivery_failed".to_string(),
            },
        ));
        let failed_service = service_with_voice(
            db.clone(),
            Arc::new(FakeSemanticInference::default()),
            failed_dispatcher.clone(),
        );
        let failed_event = failed_service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id: failed_user_id,
                idempotency_key: "voice-failure-keeps-web".to_string(),
                text: "什么都学不会了。".to_string(),
                occurred_at: at(),
            })
            .await
            .unwrap();
        assert_eq!(
            failed_service.process_user(failed_user_id).await.unwrap(),
            1
        );
        let failed = failed_service
            .observation_outcome(failed_user_id, failed_event.event_seq)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            failed.decision.unwrap().delivery_status,
            "web_chat_persisted"
        );
        assert_eq!(failed.delivery.unwrap().status, "completed");
        let failed_voice = failed.voice_delivery.unwrap();
        assert_eq!(failed_voice.status, "failed");
        assert_eq!(
            failed_voice.reason_code.as_deref(),
            Some("channel_delivery_failed")
        );
        assert_eq!(failed_service.recover_pending().await.unwrap(), 0);
        assert_eq!(failed_dispatcher.call_count(), 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_recent_affective_care_is_terminal_auditable_and_uses_source_received_time() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let service =
            service_with_inference(db.clone(), Arc::new(FakeSemanticInference::default()));
        let first = service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id,
                idempotency_key: "phase3a-repetition-first".to_string(),
                text: "什么都学不会了。".to_string(),
                occurred_at: at(),
            })
            .await
            .unwrap();
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        let first_event = cognitive_event::Entity::find_by_id((user_id, first.event_seq))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let first_decision = initiative_decision::Entity::find_by_id((user_id, first.event_seq))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            first_decision.evaluator_version,
            "affective-observation-v2-semantic"
        );
        let first_delivery = initiative_delivery::Entity::find()
            .filter(initiative_delivery::Column::UserId.eq(user_id))
            .filter(initiative_delivery::Column::SourceEventSeq.eq(first.event_seq))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let first_thought_id = first_decision.thought_id.clone().unwrap();
        let first_thought =
            cognitive_thought::Entity::find_by_id((user_id, first_thought_id.clone()))
                .one(&db)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(first_thought.status, "expressed");
        assert_eq!(
            first_thought.expressed_at,
            Some(first_delivery.completed_at)
        );

        let second = service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id,
                idempotency_key: "phase3a-repetition-second".to_string(),
                text: "心里像压了一块石头。".to_string(),
                occurred_at: at(),
            })
            .await
            .unwrap();
        let second_received_at =
            first_event.received_at.with_timezone(&Utc) + Duration::seconds(7_199);
        let second_event = cognitive_event::Entity::find_by_id((user_id, second.event_seq))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let mut second_event = second_event.into_active_model();
        second_event.received_at = Set(second_received_at.into());
        second_event.update(&db).await.unwrap();

        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        let second_outcome = service
            .observation_outcome(user_id, second.event_seq)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second_outcome.event.processing_status, "processed");
        assert!(second_outcome.delivery.is_none());
        let second_decision = second_outcome.decision.unwrap();
        assert_eq!(second_decision.chosen_action, "remain_silent");
        assert_eq!(second_decision.outcome, "blocked");
        assert_eq!(
            second_decision.reason_code,
            "hard_stop:recent_affective_care"
        );
        assert!(!second_decision.delivery_attempted);
        assert_eq!(second_decision.delivery_status, "not_attempted");
        assert_eq!(
            second_decision.decision["record"]["user_affect_label"],
            "sadness"
        );
        assert_eq!(second_decision.context["recent_affective_care"], true);
        assert_eq!(second_decision.context["repetition"], 1.0);
        let basis = &second_decision.context["repetition_basis"];
        assert_eq!(basis["policy_version"], "recent-affective-care-v1");
        assert_eq!(basis["window_seconds"], 7_200);
        assert_eq!(basis["care_family"], "inferred_negative_affective_support");
        assert_eq!(
            basis["matched_delivery_id"],
            first_delivery.delivery_id.to_string()
        );
        assert_eq!(basis["matched_source_event_seq"], first.event_seq);
        assert_eq!(basis["matched_decision_id"], first_delivery.decision_id);
        assert_eq!(basis["matched_thought_id"], first_thought_id);
        assert_eq!(
            basis["matched_message_id"],
            first_delivery.message_id.to_string()
        );
        assert_eq!(
            basis["prior_source_event_received_at"],
            serde_json::to_value(first_event.received_at.with_timezone(&Utc)).unwrap()
        );
        assert_eq!(
            basis["current_event_received_at"],
            serde_json::to_value(second_received_at).unwrap()
        );
        assert_eq!(basis["age_seconds"], 7_199);
        assert_eq!(basis["same_care_family"], true);
        assert_eq!(basis["same_content"], false);
        assert_eq!(basis["deferred_delivery"], false);

        let second_thought_id = second_decision.thought_id.unwrap();
        let second_thought =
            cognitive_thought::Entity::find_by_id((user_id, second_thought_id.clone()))
                .one(&db)
                .await
                .unwrap()
                .unwrap();
        assert_ne!(second_thought.status, "expressed");
        assert_eq!(second_thought.expressed_at, None);
        assert_eq!(
            initiative_delivery::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 1);
        assert_eq!(
            conversation_event::Entity::find().count(&db).await.unwrap(),
            1
        );
        assert_eq!(service.process_user(user_id).await.unwrap(), 0);
        assert_eq!(
            initiative_delivery::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );
        let restarted =
            service_with_inference(db.clone(), Arc::new(FakeSemanticInference::default()));
        assert_eq!(restarted.recover_pending().await.unwrap(), 0);
        assert_eq!(
            initiative_delivery::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );

        let boundary = service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id,
                idempotency_key: "phase3a-repetition-boundary".to_string(),
                text: "还是一点头绪都没有。".to_string(),
                occurred_at: at(),
            })
            .await
            .unwrap();
        let boundary_event = cognitive_event::Entity::find_by_id((user_id, boundary.event_seq))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let mut boundary_event = boundary_event.into_active_model();
        boundary_event.received_at =
            Set((first_event.received_at.with_timezone(&Utc) + Duration::seconds(7_200)).into());
        boundary_event.update(&db).await.unwrap();
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        let boundary_outcome = service
            .observation_outcome(user_id, boundary.event_seq)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(boundary_outcome.decision.unwrap().outcome, "selected");
        assert!(boundary_outcome.delivery.is_some());
        assert_eq!(
            initiative_delivery::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            2
        );
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 2);

        let first_thought_after =
            cognitive_thought::Entity::find_by_id((user_id, first_thought_id.clone()))
                .one(&db)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(
            first_thought_after.expressed_at,
            Some(first_delivery.completed_at),
            "later events must not overwrite the first expression timestamp"
        );

        let mut missing_audit_time = first_thought_after.into_active_model();
        missing_audit_time.expressed_at = Set(None);
        missing_audit_time.update(&db).await.unwrap();
        service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id,
                idempotency_key: "phase3a-unrelated-after-missing-audit".to_string(),
                text: "你好".to_string(),
                occurred_at: at(),
            })
            .await
            .unwrap();
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        let still_missing =
            cognitive_thought::Entity::find_by_id((user_id, first_thought_id.clone()))
                .one(&db)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(
            still_missing.expressed_at, None,
            "an unrelated transaction must not backfill expressed_at"
        );

        let repair_sql = include_str!(
            "../migrations/m20260729_000001_repair_affective_thought_expressed_at.sql"
        );
        for _ in 0..2 {
            db.execute(Statement::from_string(
                DatabaseBackend::Postgres,
                repair_sql.to_string(),
            ))
            .await
            .unwrap();
        }
        let repaired = cognitive_thought::Entity::find_by_id((user_id, first_thought_id))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(repaired.expressed_at, Some(first_delivery.completed_at));
        let never_delivered = cognitive_thought::Entity::find_by_id((user_id, second_thought_id))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            never_delivered.expressed_at, None,
            "the DML must not modify a Thought without a completed receipt"
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_concurrent_negative_age_observations_complete_at_most_one_delivery() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let inference = Arc::new(FakeSemanticInference::default());
        let service = service_with_inference(db.clone(), inference);
        let first = service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id,
                idempotency_key: "phase3a-concurrent-first".to_string(),
                text: "什么都学不会了。".to_string(),
                occurred_at: at(),
            })
            .await
            .unwrap();
        let second = service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id,
                idempotency_key: "phase3a-concurrent-second".to_string(),
                text: "心里像压了一块石头。".to_string(),
                occurred_at: at(),
            })
            .await
            .unwrap();

        let first_event = cognitive_event::Entity::find_by_id((user_id, first.event_seq))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let first_received_at = first_event.received_at.with_timezone(&Utc);
        for (event_seq, received_at) in [
            (first.event_seq, first_received_at),
            (second.event_seq, first_received_at - Duration::seconds(1)),
        ] {
            let event = cognitive_event::Entity::find_by_id((user_id, event_seq))
                .one(&db)
                .await
                .unwrap()
                .unwrap();
            let mut context = event.initiative_context.clone();
            context["quiet_hours"] = json!(true);
            context["user_awake"] = json!(true);
            context["awake_evidence_at"] = json!(received_at);
            let mut event = event.into_active_model();
            event.received_at = Set(received_at.into());
            event.initiative_context = Set(context);
            event.update(&db).await.unwrap();
        }

        let left = service.clone();
        let right = service.clone();
        let (left_result, right_result) =
            tokio::join!(left.process_user(user_id), right.process_user(user_id));
        let processed = left_result.unwrap() + right_result.unwrap();
        assert_eq!(processed, 2);
        assert_eq!(
            initiative_delivery::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 1);
        assert_eq!(
            conversation_event::Entity::find().count(&db).await.unwrap(),
            1
        );

        let restrained = service
            .observation_outcome(user_id, second.event_seq)
            .await
            .unwrap()
            .unwrap()
            .decision
            .unwrap();
        assert_eq!(restrained.reason_code, "hard_stop:recent_affective_care");
        assert_eq!(
            restrained.decision["record"]["user_affect_label"],
            "sadness"
        );
        assert_eq!(restrained.context["repetition_basis"]["age_seconds"], 0);
        assert_eq!(
            restrained.context["repetition_basis"]["same_care_family"],
            true
        );
        assert_eq!(
            restrained.context["repetition_basis"]["same_content"],
            false
        );
        assert_eq!(
            restrained.context["repetition_basis"]["deferred_delivery"],
            false
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_recent_affective_care_trace_corruption_fails_closed() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let service =
            service_with_inference(db.clone(), Arc::new(FakeSemanticInference::default()));
        let first = service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id,
                idempotency_key: "phase3a-corrupt-first".to_string(),
                text: "什么都学不会了。".to_string(),
                occurred_at: at(),
            })
            .await
            .unwrap();
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        let first_decision = initiative_decision::Entity::find_by_id((user_id, first.event_seq))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let thought_id = first_decision.thought_id.unwrap();
        let thought = cognitive_thought::Entity::find_by_id((user_id, thought_id))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let mut thought = thought.into_active_model();
        thought.episode_id = Set(Some("tampered-episode".to_string()));
        thought.update(&db).await.unwrap();

        let second = service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id,
                idempotency_key: "phase3a-corrupt-second".to_string(),
                text: "心里像压了一块石头。".to_string(),
                occurred_at: at(),
            })
            .await
            .unwrap();
        assert!(service.process_user(user_id).await.is_err());
        let pending = cognitive_event::Entity::find_by_id((user_id, second.event_seq))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pending.status, "pending");
        assert_eq!(
            initiative_candidate::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            initiative_decision::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            initiative_delivery::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_observation_delivery_failure_preserves_generation_and_recovers_atomically() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let service = service_with_inference(
            db.clone(),
            Arc::new(FakeSemanticInference::default()),
        );
        let enqueued = service
            .enqueue_web_observation(AffectiveObservationInput {
                user_id,
                idempotency_key: "phase3a-rollback".to_string(),
                text: "什么都学不会了。".to_string(),
                occurred_at: at(),
            })
            .await
            .unwrap();
        db.execute(Statement::from_string(
            DatabaseBackend::Postgres,
            "CREATE FUNCTION fail_automatic_delivery() RETURNS TRIGGER AS $$ BEGIN RAISE EXCEPTION 'forced automatic delivery failure'; END; $$ LANGUAGE plpgsql".to_string(),
        ))
        .await
        .unwrap();
        db.execute(Statement::from_string(
            DatabaseBackend::Postgres,
            "CREATE TRIGGER fail_automatic_delivery BEFORE INSERT ON initiative_deliveries FOR EACH ROW EXECUTE FUNCTION fail_automatic_delivery()".to_string(),
        ))
        .await
        .unwrap();

        assert!(service.process_user(user_id).await.is_err());
        let event = cognitive_event::Entity::find_by_id((user_id, enqueued.event_seq))
            .one(&db)
            .await
            .unwrap()
            .expect("evaluated observation remains durable");
        assert_eq!(event.status, "processed");
        assert_eq!(initiative_candidate::Entity::find().count(&db).await.unwrap(), 1);
        assert_eq!(initiative_decision::Entity::find().count(&db).await.unwrap(), 1);
        let generation = alia_server::entity::initiative_opening_generation::Entity::find()
            .one(&db)
            .await
            .unwrap()
            .expect("validated opening is frozen before delivery");
        assert_eq!(generation.status, "generated");
        let decision = initiative_decision::Entity::find_by_id((user_id, enqueued.event_seq))
            .one(&db)
            .await
            .unwrap()
            .expect("selected decision remains recoverable");
        assert_eq!(decision.delivery_status, "not_attempted");
        assert_eq!(decision.generation_id, None);
        assert_eq!(initiative_delivery::Entity::find().count(&db).await.unwrap(), 0);
        assert_eq!(chat_session::Entity::find().count(&db).await.unwrap(), 0);
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 0);
        assert_eq!(conversation_event::Entity::find().count(&db).await.unwrap(), 0);
        assert!(cognitive_user_state::Entity::find_by_id(user_id)
            .one(&db)
            .await
            .unwrap()
            .is_some());

        db.execute(Statement::from_string(
            DatabaseBackend::Postgres,
            "DROP TRIGGER fail_automatic_delivery ON initiative_deliveries".to_string(),
        ))
        .await
        .unwrap();
        assert_eq!(service.process_user(user_id).await.unwrap(), 0);
        let recovered = service
            .observation_outcome(user_id, enqueued.event_seq)
            .await
            .unwrap()
            .expect("recovered outcome");
        assert_eq!(
            recovered.delivery.expect("recovered receipt").status,
            "completed"
        );
        assert_eq!(initiative_delivery::Entity::find().count(&db).await.unwrap(), 1);
        assert_eq!(chat_session::Entity::find().count(&db).await.unwrap(), 1);
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 1);
        assert_eq!(conversation_event::Entity::find().count(&db).await.unwrap(), 1);
        let recovered_decision =
            initiative_decision::Entity::find_by_id((user_id, enqueued.event_seq))
                .one(&db)
                .await
                .unwrap()
                .expect("recovered decision");
        assert_eq!(recovered_decision.generation_id, Some(generation.generation_id));
        assert_eq!(recovered_decision.delivery_status, "web_chat_persisted");
        assert_eq!(
            alia_server::entity::initiative_opening_generation::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );

    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_cognition_observation_api_returns_only_a_completed_delivery_receipt() {
    with_isolated_postgres(|db| async move {
        with_affective_lab_state(db, |state| async move {
            let token = authenticated_affective_lab_user(&state).await;
            let request = json!({
                "text": "什么都学不会了。",
                "idempotency_key": "phase3a-route-observation-1"
            });
            let (status, body) =
                post_cognition(&state, &token, "/cognition/observations", request.clone()).await;

            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["reused"], false);
            assert_eq!(body["observation_provenance"], "operator_simulation");
            assert_eq!(body["delivery_trigger"], "affective_automatic");
            assert_eq!(
                body["delivery_status"], "web_chat_persisted",
                "unexpected cognition response: {body:#}"
            );
            assert_eq!(
                body["decision"]["runtime_mode"],
                "active_observation_driven"
            );
            assert_eq!(body["decision"]["delivery_attempted"], true);
            assert_eq!(body["decision"]["recent_affective_care"], false);
            assert_eq!(body["decision"]["repetition"], 0.0);
            assert_eq!(body["decision"]["repetition_basis"], Value::Null);
            assert_eq!(body["generation"]["status"], "generated");
            assert_eq!(body["generation"]["failure_code"], Value::Null);
            assert_eq!(body["delivery"]["status"], "completed");
            assert_eq!(body["delivery"]["delivery_kind"], "affective_automatic");
            assert_eq!(
                body["delivery"]["observation_provenance"],
                "operator_simulation"
            );
            assert_eq!(body["delivery"]["channel"], "web");
            assert!(body["delivery"]["conversation_id"].as_str().is_some());
            assert!(body["delivery"]["message_id"].as_str().is_some());
            assert_eq!(body["voice_delivery"]["channel"], "embedded");
            assert_eq!(body["voice_delivery"]["status"], "skipped");
            assert_eq!(
                body["voice_delivery"]["reason_code"],
                "channel_not_configured"
            );
            assert_ne!(body["voice_delivery"]["id"], body["delivery"]["id"]);
            assert!(body["event"].get("payload").is_none());
            assert!(body["event"].get("text").is_none());

            let first_event_sequence = body["event_sequence"].clone();
            let first_delivery_id = body["delivery"]["id"].clone();
            let first_voice_delivery_id = body["voice_delivery"]["id"].clone();
            let (retry_status, retry) =
                post_cognition(&state, &token, "/cognition/observations", request).await;
            assert_eq!(retry_status, StatusCode::OK);
            assert_eq!(retry["reused"], true);
            assert_eq!(retry["event_sequence"], first_event_sequence);
            assert_eq!(retry["delivery"]["id"], first_delivery_id);
            assert_eq!(retry["voice_delivery"]["id"], first_voice_delivery_id);

            let (restrained_status, restrained) = post_cognition(
                &state,
                &token,
                "/cognition/observations",
                json!({
                    "text": "什么都学不会了。真的一点办法也没有。",
                    "idempotency_key": "phase3a-route-observation-2"
                }),
            )
            .await;
            assert_eq!(restrained_status, StatusCode::OK);
            assert_eq!(restrained["decision"]["action"], "remain_silent");
            assert_eq!(restrained["decision"]["outcome"], "blocked");
            assert_eq!(
                restrained["decision"]["reason_code"],
                "hard_stop:recent_affective_care"
            );
            assert_eq!(restrained["decision"]["delivery_attempted"], false);
            assert_eq!(restrained["decision"]["delivery_status"], "not_attempted");
            assert_eq!(restrained["decision"]["recent_affective_care"], true);
            assert_eq!(restrained["decision"]["repetition"], 1.0);
            assert_eq!(restrained["delivery"], Value::Null);
            assert_eq!(restrained["voice_delivery"], Value::Null);
            let basis = &restrained["decision"]["repetition_basis"];
            assert_eq!(basis["matched_delivery_id"], first_delivery_id);
            assert!(basis["prior_source_event_received_at"].as_str().is_some());
            assert!(basis["current_event_received_at"].as_str().is_some());
            assert_eq!(basis["deferred_delivery"], false);
        })
        .await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_cognition_observation_api_returns_processing_while_opening_is_in_progress() {
    with_isolated_postgres(|db| async move {
        let opening_entered = Arc::new(Barrier::new(2));
        let opening_release = Arc::new(Notify::new());
        let opening_calls = Arc::new(AtomicUsize::new(0));
        let opening_llm = BlockingOpeningLlm {
            entered: opening_entered.clone(),
            release: opening_release.clone(),
            calls: opening_calls.clone(),
        };
        with_affective_lab_state_and_opening_llm(db, opening_llm, |state| async move {
            let token = authenticated_affective_lab_user(&state).await;
            let request = json!({
                "text": "什么都学不会了。",
                "idempotency_key": "phase3a-route-in-progress-opening"
            });

            let first_state = state.clone();
            let first_token = token.clone();
            let first_request = request.clone();
            let first = tokio::spawn(async move {
                post_cognition(
                    &first_state,
                    &first_token,
                    "/cognition/observations",
                    first_request,
                )
                .await
            });

            opening_entered.wait().await;
            let (processing_status, processing) =
                post_cognition(&state, &token, "/cognition/observations", request.clone()).await;
            opening_release.notify_one();

            assert_eq!(processing_status, StatusCode::CONFLICT);
            assert_eq!(processing["error"]["code"], "PROCESSING");
            assert!(
                processing["error"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("same idempotency_key"))
            );

            let (first_status, first_response) = first.await.expect("first request should join");
            assert_eq!(first_status, StatusCode::OK);
            assert_eq!(first_response["delivery_status"], "web_chat_persisted");
            assert_eq!(first_response["decision"]["delivery_attempted"], true);
            assert_eq!(first_response["delivery"]["status"], "completed");

            let (retry_status, retry) =
                post_cognition(&state, &token, "/cognition/observations", request).await;
            assert_eq!(retry_status, StatusCode::OK);
            assert_eq!(retry["reused"], true);
            assert_eq!(retry["delivery_status"], "web_chat_persisted");
            assert_eq!(retry["decision"]["delivery_attempted"], true);
            assert_eq!(retry["delivery"]["status"], "completed");
            assert_eq!(retry["delivery"]["id"], first_response["delivery"]["id"]);
            assert_eq!(opening_calls.load(Ordering::SeqCst), 1);
        })
        .await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_cognition_observation_api_returns_processing_until_its_exact_event_is_decided() {
    with_isolated_postgres(|db| async move {
        with_affective_lab_state(db, |state| async move {
            let (user_id, token) = authenticated_affective_lab_user_with_id(&state).await;
            let earlier = state
                .affective_shadow
                .enqueue_user_turn(turn(
                    user_id,
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    "更早的语义判断仍在处理中",
                ))
                .await
                .unwrap();
            let earlier_event = cognitive_event::Entity::find_by_id((user_id, earlier.event_seq))
                .one(&state.db)
                .await
                .unwrap()
                .expect("earlier event");
            let descriptor = &earlier_event.payload["semantic_context"];
            let reservation_started_at = Utc::now();
            cognitive_event_affect_inference::ActiveModel {
                user_id: Set(user_id),
                event_seq: Set(earlier.event_seq),
                status: Set("in_progress".to_string()),
                normalized_inference: Set(None),
                schema_version: Set(TEXT_AFFECT_INFERENCE_SCHEMA_VERSION.to_string()),
                prompt_version: Set(TEXT_AFFECT_INFERENCE_PROMPT_VERSION.to_string()),
                profile_id: Set("affect_inference".to_string()),
                provider_id: Set(None),
                model_version: Set(None),
                evaluator_version: Set("text_affect_inference".to_string()),
                latency_ms: Set(None),
                context_refs: Set(descriptor["refs"].clone()),
                context_fingerprint: Set(
                    descriptor["fingerprint"]
                        .as_str()
                        .expect("context fingerprint")
                        .to_string(),
                ),
                started_at: Set(reservation_started_at.into()),
                completed_at: Set(None),
                created_at: Set(reservation_started_at.into()),
            }
            .insert(&state.db)
            .await
            .unwrap();

            let request = json!({
                "text": "什么都学不会了。",
                "idempotency_key": "phase3a-route-processing-retry"
            });
            let (processing_status, processing) =
                post_cognition(&state, &token, "/cognition/observations", request.clone()).await;
            assert_eq!(processing_status, StatusCode::CONFLICT);
            assert_eq!(processing["error"]["code"], "PROCESSING");
            assert!(processing["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("same idempotency_key")));
            assert_eq!(cognitive_event::Entity::find().count(&state.db).await.unwrap(), 2);
            assert_eq!(initiative_decision::Entity::find().count(&state.db).await.unwrap(), 0);
            assert_eq!(initiative_delivery::Entity::find().count(&state.db).await.unwrap(), 0);
            assert_eq!(chat_session::Entity::find().count(&state.db).await.unwrap(), 0);
            assert_eq!(chat_message::Entity::find().count(&state.db).await.unwrap(), 0);

            state
                .db
                .execute(Statement::from_sql_and_values(
                    DatabaseBackend::Postgres,
                    "UPDATE cognitive_event_affect_inferences SET started_at = NOW() - INTERVAL '10 seconds' WHERE user_id = $1::uuid AND event_seq = $2",
                    vec![user_id.to_string().into(), earlier.event_seq.into()],
                ))
                .await
                .unwrap();

            let (retry_status, retry) =
                post_cognition(&state, &token, "/cognition/observations", request).await;
            assert_eq!(retry_status, StatusCode::OK);
            assert_eq!(retry["reused"], true);
            assert_eq!(retry["event_sequence"], 2);
            assert_eq!(retry["event"]["processing_status"], "processed");
            assert!(retry["decision"]["id"].as_str().is_some());
            assert_eq!(retry["delivery"]["status"], "completed");
            assert_eq!(cognitive_event::Entity::find().count(&state.db).await.unwrap(), 2);
            assert_eq!(initiative_decision::Entity::find().count(&state.db).await.unwrap(), 2);
            assert_eq!(
                initiative_decision::Entity::find()
                    .filter(initiative_decision::Column::SourceEventSeq.eq(2_i64))
                    .count(&state.db)
                    .await
                    .unwrap(),
                1
            );
            assert_eq!(initiative_delivery::Entity::find().count(&state.db).await.unwrap(), 1);
            assert_eq!(chat_session::Entity::find().count(&state.db).await.unwrap(), 1);
            assert_eq!(chat_message::Entity::find().count(&state.db).await.unwrap(), 1);
            assert_eq!(conversation_event::Entity::find().count(&state.db).await.unwrap(), 1);
        })
        .await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_affective_lab_formal_chat_gate_survives_preview_and_recovery_paths() {
    with_isolated_postgres(|db| async move {
        with_affective_lab_state(db, |state| async move {
            let token = authenticated_affective_lab_user(&state).await;
            let legacy_preview_request = json!({
                "signal": {
                    "kind": "user_text",
                    "text": "什么都学不会了。"
                },
                "context": {
                    "active_web_session": true,
                    "relationship_fit": 0.6
                }
            });
            let (status, legacy_preview) = post_affective_lab(
                &state,
                &token,
                "/affective-lab/simulate",
                legacy_preview_request.clone(),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                legacy_preview["semantic_inference"]["engine"],
                "legacy_lexical_v1"
            );
            let legacy_simulation_id = legacy_preview["simulation_id"]
                .as_str()
                .expect("legacy preview should remain reviewable");

            let semantic_preview_request = json!({
                "signal": {
                    "kind": "user_utterance",
                    "user_utterance": {
                        "utterance_id": "formal-chat-route-gate",
                        "text": "什么都学不会了。",
                        "origin": "operator_simulation",
                        "channel": "web",
                        "occurred_at": "2026-07-21T09:29:30Z",
                        "received_at": "2026-07-21T09:30:00Z"
                    }
                },
                "context": {
                    "active_web_session": true,
                    "relationship_fit": 0.6
                }
            });
            let (status, semantic_preview) = post_affective_lab(
                &state,
                &token,
                "/affective-lab/simulate",
                semantic_preview_request.clone(),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                semantic_preview["semantic_inference"]["engine"],
                "llm_text_affect_inference"
            );
            assert_eq!(semantic_preview["delivery"], "mock_preview");
            assert!(semantic_preview["opening_message"].is_object());

            let semantic_simulation_id = semantic_preview["simulation_id"]
                .as_str()
                .expect("semantic preview should have an id");
            let idempotency_key = "formal-chat-route-gate-key";
            let mut semantic_start_request = semantic_preview_request.clone();
            semantic_start_request["simulation_id"] = json!(semantic_simulation_id);
            semantic_start_request["idempotency_key"] = json!(idempotency_key);

            let (status, started) = post_affective_lab(
                &state,
                &token,
                "/affective-lab/start-chat",
                semantic_start_request.clone(),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(started["formal_chat_started"], true);
            assert_eq!(started["delivery"], "web_chat_persisted");
            let conversation_id = Uuid::parse_str(
                started["conversation_id"]
                    .as_str()
                    .expect("formal Chat should return a conversation id"),
            )
            .expect("conversation id should be a UUID");

            let (status, recovered) = post_affective_lab(
                &state,
                &token,
                "/affective-lab/start-chat",
                semantic_start_request.clone(),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(recovered["conversation_id"], conversation_id.to_string());
            assert_eq!(recovered["semantic_inference"]["engine"], "llm_text_affect_inference");
            assert_eq!(
                chat_session::Entity::find_by_id(conversation_id)
                    .count(&state.db)
                    .await
                    .expect("formal chat session should count"),
                1
            );
            assert_eq!(
                chat_message::Entity::find()
                    .filter(chat_message::Column::SessionId.eq(conversation_id))
                    .count(&state.db)
                    .await
                    .expect("formal chat opening should count"),
                1
            );

            let mut raw_start_request = legacy_preview_request;
            raw_start_request["simulation_id"] = json!(legacy_simulation_id);
            raw_start_request["idempotency_key"] = json!(idempotency_key);
            let (status, raw_rejection) = post_affective_lab(
                &state,
                &token,
                "/affective-lab/start-chat",
                raw_start_request,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(
                raw_rejection["error"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("signal.kind=user_text")),
                "raw user_text must be rejected before the existing idempotency record can produce a fingerprint mismatch: {raw_rejection}"
            );

            let event = conversation_event::Entity::find()
                .filter(conversation_event::Column::SessionId.eq(conversation_id))
                .one(&state.db)
                .await
                .expect("formal chat event should query")
                .expect("formal chat event should exist");
            let mut payload = event.payload.clone();
            *payload
                .pointer_mut("/lab_evaluation/semantic_inference/engine")
                .expect("persisted evaluation should expose its semantic engine") =
                json!("legacy_lexical_v1");
            let mut event: conversation_event::ActiveModel = event.into();
            event.payload = Set(payload);
            event
                .update(&state.db)
                .await
                .expect("test should rewrite only the persisted engine marker");

            let (status, legacy_recovery_rejection) = post_affective_lab(
                &state,
                &token,
                "/affective-lab/start-chat",
                semantic_start_request,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(
                legacy_recovery_rejection["error"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains(
                        "semantic_inference.engine=legacy_lexical_v1"
                    )),
                "a recoverable formal-chat record must still pass the semantic-engine gate: {legacy_recovery_rejection}"
            );
        })
        .await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_shadow_enqueue_is_idempotent_concurrent_and_never_delivers() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let session_id = Uuid::new_v4();
        let turn_id = Uuid::new_v4();
        let barrier = Arc::new(Barrier::new(21));
        let mut tasks = Vec::new();
        for _ in 0..20 {
            let db = db.clone();
            let barrier = barrier.clone();
            let input = turn(user_id, session_id, turn_id, "今天什么都不想做");
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                enqueue_user_turn(&db, input).await
            }));
        }
        barrier.wait().await;
        let mut first_writes = 0;
        for task in tasks {
            let event = task
                .await
                .expect("enqueue task should not panic")
                .expect("same turn should enqueue or reuse");
            assert_eq!(event.event_seq, 1);
            first_writes += usize::from(!event.reused);
        }
        assert_eq!(first_writes, 1);
        assert_eq!(
            cognitive_event::Entity::find()
                .filter(cognitive_event::Column::UserId.eq(user_id))
                .count(&db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            cognitive_user_stream::Entity::find_by_id(user_id)
                .one(&db)
                .await
                .unwrap()
                .expect("stream")
                .next_event_seq,
            2
        );

        let conflict = enqueue_user_turn(
            &db,
            turn(
                user_id,
                session_id,
                turn_id,
                "同一个 turn 不能换成另一段文本",
            ),
        )
        .await
        .expect_err("same idempotency key with different text must conflict");
        assert!(conflict.to_string().contains("idempotency key"));
        let second = enqueue_user_turn(&db, turn(user_id, session_id, Uuid::new_v4(), "你好"))
            .await
            .expect("next distinct turn should enqueue without a sequence gap");
        assert_eq!(second.event_seq, 2);

        let inference = Arc::new(FakeSemanticInference::default());
        let service = service_with_inference(db.clone(), inference.clone());
        let mut processing_tasks = Vec::new();
        for _ in 0..20 {
            let service = service.clone();
            processing_tasks.push(tokio::spawn(
                async move { service.process_user(user_id).await },
            ));
        }
        let mut processed = 0;
        for task in processing_tasks {
            processed += task
                .await
                .expect("processing task should not panic")
                .expect("concurrent processing should serialize per user");
        }
        assert_eq!(processed, 2);
        assert_eq!(inference.call_count(), 2);
        assert_eq!(
            cognitive_event_affect_inference::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            initiative_candidate::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            initiative_decision::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            2
        );
        let strong = initiative_decision::Entity::find_by_id((user_id, 1))
            .one(&db)
            .await
            .unwrap()
            .expect("strong shadow decision");
        assert!(!strong.delivery_attempted);
        assert_eq!(strong.delivery_status, "shadow_not_delivered");
        assert_eq!(strong.reason_code, "hard_stop:episode_already_addressed");
        assert!(strong.decision_snapshot["would_expression"].is_null());
        assert!(
            strong
                .candidates_snapshot
                .as_array()
                .is_some_and(|items| !items.is_empty())
        );
        assert_eq!(strong.model_version.as_deref(), Some("fake_semantic_model"));
        assert_eq!(
            strong.prompt_version.as_deref(),
            Some(TEXT_AFFECT_INFERENCE_PROMPT_VERSION)
        );
        let silent = initiative_decision::Entity::find_by_id((user_id, 2))
            .one(&db)
            .await
            .unwrap()
            .expect("no-evidence event still has a decision");
        assert_eq!(silent.reason_code, "shadow:no_affect_estimate");
        assert_eq!(silent.outcome, "silent");

        let state = cognitive_user_state::Entity::find_by_id(user_id)
            .one(&db)
            .await
            .unwrap()
            .expect("state");
        assert_eq!(state.version, 2);
        assert_eq!(state.last_processed_event_seq, 2);
        assert_ne!(state.runtime_snapshot, serde_json::json!({}));

        let persisted = cognitive_event_affect_inference::Entity::find_by_id((user_id, 1))
            .one(&db)
            .await
            .unwrap()
            .expect("semantic inference");
        assert_eq!(persisted.status, "inferred");
        assert_eq!(persisted.profile_id, "affect_inference_test");
        assert_eq!(persisted.provider_id.as_deref(), Some("fake_provider"));
        assert_eq!(
            persisted.model_version.as_deref(),
            Some("fake_semantic_model")
        );
        assert_eq!(
            persisted.normalized_inference.as_ref().unwrap()["evidence_spans"],
            serde_json::json!([])
        );
        assert!(
            !persisted
                .normalized_inference
                .as_ref()
                .unwrap()
                .to_string()
                .contains("今天什么都不想做")
        );
        let event_page = service.events(user_id, None, Some(10)).await.unwrap();
        let semantic_view = event_page
            .items
            .iter()
            .find(|event| event.sequence == 1)
            .and_then(|event| event.semantic_inference.as_ref())
            .expect("cognition inspector semantic inference view");
        assert_eq!(semantic_view.status, "inferred");
        assert_eq!(semantic_view.subject.as_deref(), Some("current_user"));
        assert_eq!(semantic_view.claims[0].label, "frustration");
        assert!((semantic_view.claims[0].final_confidence - 0.80).abs() < 0.0001);

        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 0);
        assert_eq!(
            proactive_attempt::Entity::find().count(&db).await.unwrap(),
            0
        );
        assert_eq!(
            expression_appraisal_event::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            0
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_shadow_restart_uses_snapshot_and_feedback_is_atomic() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let session_id = Uuid::new_v4();
        let first = enqueue_user_turn(
            &db,
            turn(
                user_id,
                session_id,
                Uuid::new_v4(),
                "今天什么都不想做",
            ),
        )
        .await
        .unwrap();
        let inference = Arc::new(FakeSemanticInference::default());
        let first_service = service_with_inference(
            db.clone(),
            inference.clone(),
        );
        first_service.process_user(user_id).await.unwrap();
        assert_eq!(inference.call_count(), 1);
        let first_decision = first_service
            .decision(
                user_id,
                &initiative_decision::Entity::find_by_id((user_id, first.event_seq))
                    .one(&db)
                    .await
                    .unwrap()
                    .expect("first decision")
                    .decision_id,
            )
            .await
            .unwrap()
            .expect("decision view");
        let estimate_id = first_decision.estimate_id.clone().expect("estimate id");
        let episode_id = first_decision.episode_id.clone().expect("episode id");
        let estimate_fingerprint = first_decision
            .estimate_fingerprint
            .clone()
            .expect("estimate fingerprint");

        // An incompatible snapshot must trigger a deterministic replay of the durable stream.
        db.execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE cognitive_user_state SET runtime_snapshot = '{\"schema_version\":\"incompatible\"}'::jsonb WHERE user_id = $1::uuid",
            vec![user_id.to_string().into()],
        ))
        .await
        .unwrap();
        enqueue_user_turn(
            &db,
            turn(user_id, session_id, Uuid::new_v4(), "普通的下一句话"),
        )
        .await
        .unwrap();
        let replayed = service_with_inference(
            db.clone(),
            inference.clone(),
        );
        replayed.process_user(user_id).await.unwrap();
        assert_eq!(inference.call_count(), 2);
        let replayed_state = replayed.state(user_id).await.unwrap().expect("replayed state");
        assert_eq!(replayed_state.version, 2);
        assert_eq!(
            replayed_state
                .latest_user_affect_estimate
                .as_ref()
                .and_then(|estimate| estimate.get("id"))
                .and_then(serde_json::Value::as_str),
            Some(estimate_id.as_str())
        );

        // If processing incorrectly replays the whole stream, this deliberate corruption would
        // erase the prior estimate. A fresh service must instead restore the durable snapshot.
        db.execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE cognitive_events SET payload = '{}'::jsonb WHERE user_id = $1::uuid AND event_seq = 1",
            vec![user_id.to_string().into()],
        ))
        .await
        .unwrap();
        enqueue_user_turn(
            &db,
            turn(user_id, session_id, Uuid::new_v4(), "再说一句普通的话"),
        )
        .await
        .unwrap();
        let restarted = service_with_inference(
            db.clone(),
            inference.clone(),
        );
        restarted.process_user(user_id).await.unwrap();
        assert_eq!(inference.call_count(), 3);
        let state = restarted.state(user_id).await.unwrap().expect("restored state");
        assert_eq!(state.version, 3);
        assert_eq!(
            state
                .latest_user_affect_estimate
                .as_ref()
                .and_then(|estimate| estimate.get("id"))
                .and_then(serde_json::Value::as_str),
            Some(estimate_id.as_str())
        );

        let feedback_input = ShadowFeedbackInput {
            user_id,
            idempotency_key: "feedback-retry-key".to_string(),
            estimate_id,
            episode_id,
            estimate_fingerprint,
            recorded_at: at() + Duration::minutes(1),
        };
        let feedback = restarted
            .record_feedback(feedback_input.clone())
            .await
            .expect("exact feedback should persist");
        assert_eq!(feedback.reliability_delta, -0.05);
        assert_eq!(feedback.trust_delta, 0.0);
        assert_eq!(
            feedback.decision_id.as_deref(),
            Some(first_decision.decision_id.as_str())
        );
        assert!(!feedback.affected_sources.as_array().unwrap().is_empty());
        let repeated = restarted
            .record_feedback(feedback_input)
            .await
            .expect("feedback retry should be idempotent");
        assert_eq!(repeated.id, feedback.id);
        assert_eq!(initiative_feedback::Entity::find().count(&db).await.unwrap(), 1);

        let correction = initiative_decision::Entity::find()
            .filter(initiative_decision::Column::UserId.eq(user_id))
            .filter(initiative_decision::Column::SourceEventSeq.eq(4_i64))
            .one(&db)
            .await
            .unwrap()
            .expect("feedback shadow decision");
        assert_eq!(correction.reason_code, "hard_stop:invalid_or_expired_evidence");
        assert_eq!(correction.outcome, "blocked");
        assert!(!correction.delivery_attempted);
        let thought = cognitive_thought::Entity::find()
            .filter(cognitive_thought::Column::UserId.eq(user_id))
            .one(&db)
            .await
            .unwrap()
            .expect("source thought remains auditable");
        assert_eq!(thought.status, "discarded");
        let final_state = cognitive_user_state::Entity::find_by_id(user_id)
            .one(&db)
            .await
            .unwrap()
            .expect("feedback state");
        assert_eq!(final_state.version, 4);
        assert_eq!(final_state.relationship_trust, 0.55);
        assert_eq!(
            final_state.runtime_snapshot["reliability_adjustments"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_shadow_processing_failure_rolls_back_cursor_and_audit_rows() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let session_id = Uuid::new_v4();
        enqueue_user_turn(
            &db,
            turn(user_id, session_id, Uuid::new_v4(), "今天什么都不想做"),
        )
        .await
        .unwrap();
        enqueue_user_turn(
            &db,
            turn(user_id, session_id, Uuid::new_v4(), "你好"),
        )
        .await
        .unwrap();
        db.execute(Statement::from_string(
            DatabaseBackend::Postgres,
            "CREATE FUNCTION fail_shadow_decision_seq_two() RETURNS TRIGGER AS $$ BEGIN IF NEW.source_event_seq = 2 THEN RAISE EXCEPTION 'forced shadow decision failure'; END IF; RETURN NEW; END; $$ LANGUAGE plpgsql".to_string(),
        ))
        .await
        .unwrap();
        db.execute(Statement::from_string(
            DatabaseBackend::Postgres,
            "CREATE TRIGGER fail_shadow_decision_seq_two BEFORE INSERT ON initiative_decisions FOR EACH ROW EXECUTE FUNCTION fail_shadow_decision_seq_two()".to_string(),
        ))
        .await
        .unwrap();

        let inference = Arc::new(FakeSemanticInference::default());
        let service = service_with_inference(
            db.clone(),
            inference.clone(),
        );
        assert!(service.process_user(user_id).await.is_err());
        assert_eq!(inference.call_count(), 2);
        let event = cognitive_event::Entity::find_by_id((user_id, 1))
            .one(&db)
            .await
            .unwrap()
            .expect("event");
        assert_eq!(event.status, "processed");
        let failed_event = cognitive_event::Entity::find_by_id((user_id, 2))
            .one(&db)
            .await
            .unwrap()
            .expect("failed event");
        assert_eq!(failed_event.status, "pending");
        assert_eq!(
            initiative_candidate::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(initiative_decision::Entity::find().count(&db).await.unwrap(), 1);
        assert_eq!(cognitive_thought::Entity::find().count(&db).await.unwrap(), 1);
        let state = cognitive_user_state::Entity::find_by_id(user_id)
            .one(&db)
            .await
            .unwrap()
            .expect("first event state must remain committed");
        assert_eq!(state.version, 1);
        assert_eq!(state.last_processed_event_seq, 1);
        assert_eq!(
            cognitive_event_affect_inference::Entity::find_by_id((user_id, 2))
                .one(&db)
                .await
                .unwrap()
                .expect("failed reducer event keeps terminal semantic evidence")
                .status,
            "no_evidence"
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_shadow_poison_event_is_rejected_and_advances_the_cursor() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        enqueue_user_turn(
            &db,
            turn(
                user_id,
                Uuid::new_v4(),
                Uuid::new_v4(),
                "这条事件的上下文会被测试故意破坏",
            ),
        )
        .await
        .unwrap();
        db.execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE cognitive_events SET initiative_context = '{}'::jsonb WHERE user_id = $1::uuid AND event_seq = 1",
            vec![user_id.to_string().into()],
        ))
        .await
        .unwrap();

        let inference = Arc::new(FakeSemanticInference::default());
        let service = service_with_inference(db.clone(), inference);
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);

        let event = cognitive_event::Entity::find_by_id((user_id, 1))
            .one(&db)
            .await
            .unwrap()
            .expect("poison event");
        assert_eq!(event.status, "rejected");
        assert_eq!(
            event.rejection_reason.as_deref(),
            Some("invalid_initiative_context")
        );
        let state = cognitive_user_state::Entity::find_by_id(user_id)
            .one(&db)
            .await
            .unwrap()
            .expect("cursor state");
        assert_eq!(state.version, 1);
        assert_eq!(state.last_processed_event_seq, 1);
        assert_eq!(initiative_candidate::Entity::find().count(&db).await.unwrap(), 0);
        assert_eq!(initiative_decision::Entity::find().count(&db).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_shadow_context_is_bounded_and_excludes_current_assistant_reply() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let session_id = Uuid::new_v4();
        let base = Utc::now() - Duration::minutes(2);
        chat_session::ActiveModel {
            id: Set(session_id),
            channel_id: Set("web".to_string()),
            creator_id: Set(Some(user_id.to_string())),
            name: Set(None),
            created_at: Set(base.into()),
            updated_at: Set(base.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        let mut historical_ids = Vec::new();
        for index in 0..8 {
            let id = Uuid::new_v4();
            historical_ids.push(id);
            chat_message::ActiveModel {
                id: Set(id),
                session_id: Set(session_id),
                user_id: Set((index % 2 == 0).then(|| user_id.to_string())),
                role: Set(if index % 2 == 0 { "user" } else { "assistant" }.to_string()),
                content: Set(format!("history-{index}")),
                created_at: Set((base + Duration::seconds(index)).into()),
            }
            .insert(&db)
            .await
            .unwrap();
        }
        let current_text = "什么都学不会了";
        let occurred_at = base + Duration::seconds(20);
        let current_user_id = Uuid::new_v4();
        chat_message::ActiveModel {
            id: Set(current_user_id),
            session_id: Set(session_id),
            user_id: Set(Some(user_id.to_string())),
            role: Set("user".to_string()),
            content: Set(current_text.to_string()),
            created_at: Set((occurred_at + Duration::seconds(1)).into()),
        }
        .insert(&db)
        .await
        .unwrap();
        let current_assistant_id = Uuid::new_v4();
        chat_message::ActiveModel {
            id: Set(current_assistant_id),
            session_id: Set(session_id),
            user_id: Set(None),
            role: Set("assistant".to_string()),
            content: Set("这是当前正式 Chat 已经给出的回复，不能反向成为判断证据".to_string()),
            created_at: Set((occurred_at + Duration::seconds(2)).into()),
        }
        .insert(&db)
        .await
        .unwrap();

        enqueue_user_turn(
            &db,
            ShadowUserTurnInput {
                user_id,
                session_id,
                turn_id: Uuid::new_v4(),
                channel_id: "web".to_string(),
                text: current_text.to_string(),
                occurred_at,
            },
        )
        .await
        .unwrap();
        let event = cognitive_event::Entity::find_by_id((user_id, 1))
            .one(&db)
            .await
            .unwrap()
            .expect("event");
        let refs = event.payload["semantic_context"]["refs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_string())
            .collect::<Vec<_>>();
        let expected = historical_ids[2..]
            .iter()
            .map(|id| format!("chat_message:{id}"))
            .collect::<Vec<_>>();
        assert_eq!(refs, expected);
        assert!(!refs.contains(&format!("chat_message:{current_assistant_id}")));

        let inference = Arc::new(FakeSemanticInference::default());
        let service = service_with_inference(db.clone(), inference.clone());
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        let requests = inference.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].recent_turns.len(), 6);
        assert_eq!(requests[0].recent_turns[0].text, "history-2");
        assert_eq!(requests[0].recent_turns[5].text, "history-7");
        assert!(
            requests[0]
                .recent_turns
                .iter()
                .all(|turn| !turn.text.contains("当前正式 Chat"))
        );

        // If the current user append failed, an older duplicate phrase must not be mistaken for
        // the source turn merely because a new assistant row is now at the tail.
        let missing_user_session = Uuid::new_v4();
        chat_session::ActiveModel {
            id: Set(missing_user_session),
            channel_id: Set("web".to_string()),
            creator_id: Set(Some(user_id.to_string())),
            name: Set(None),
            created_at: Set(base.into()),
            updated_at: Set(base.into()),
        }
        .insert(&db)
        .await
        .unwrap();
        for (offset, role, content) in [
            (0, "user", current_text),
            (1, "assistant", "历史回复"),
            (40, "assistant", "当前回复，但当前 user row 缺失"),
        ] {
            chat_message::ActiveModel {
                id: Set(Uuid::new_v4()),
                session_id: Set(missing_user_session),
                user_id: Set((role == "user").then(|| user_id.to_string())),
                role: Set(role.to_string()),
                content: Set(content.to_string()),
                created_at: Set((base + Duration::seconds(offset)).into()),
            }
            .insert(&db)
            .await
            .unwrap();
        }
        enqueue_user_turn(
            &db,
            ShadowUserTurnInput {
                user_id,
                session_id: missing_user_session,
                turn_id: Uuid::new_v4(),
                channel_id: "web".to_string(),
                text: current_text.to_string(),
                occurred_at: base + Duration::seconds(39),
            },
        )
        .await
        .unwrap();
        let fallback_event = cognitive_event::Entity::find_by_id((user_id, 2))
            .one(&db)
            .await
            .unwrap()
            .expect("current-only fallback event");
        assert_eq!(
            fallback_event.payload["semantic_context"]["refs"],
            serde_json::json!([])
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_shadow_abandoned_inference_is_interrupted_without_model_recall() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let enqueued = enqueue_user_turn(
            &db,
            turn(
                user_id,
                Uuid::new_v4(),
                Uuid::new_v4(),
                "模型调用前进程退出",
            ),
        )
        .await
        .unwrap();
        let event = cognitive_event::Entity::find_by_id((user_id, enqueued.event_seq))
            .one(&db)
            .await
            .unwrap()
            .expect("event");
        let descriptor = &event.payload["semantic_context"];
        let started_at = Utc::now() - Duration::seconds(10);
        cognitive_event_affect_inference::ActiveModel {
            user_id: Set(user_id),
            event_seq: Set(enqueued.event_seq),
            status: Set("in_progress".to_string()),
            normalized_inference: Set(None),
            schema_version: Set(TEXT_AFFECT_INFERENCE_SCHEMA_VERSION.to_string()),
            prompt_version: Set(TEXT_AFFECT_INFERENCE_PROMPT_VERSION.to_string()),
            profile_id: Set("affect_inference".to_string()),
            provider_id: Set(None),
            model_version: Set(None),
            evaluator_version: Set("text_affect_inference".to_string()),
            latency_ms: Set(None),
            context_refs: Set(descriptor["refs"].clone()),
            context_fingerprint: Set(descriptor["fingerprint"].as_str().unwrap().to_string()),
            started_at: Set(started_at.into()),
            completed_at: Set(None),
            created_at: Set(started_at.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        let inference = Arc::new(FakeSemanticInference::default());
        let service = service_with_inference(db.clone(), inference.clone());
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        assert_eq!(inference.call_count(), 0);
        let inference_row = cognitive_event_affect_inference::Entity::find_by_id((user_id, 1))
            .one(&db)
            .await
            .unwrap()
            .expect("terminal inference");
        assert_eq!(inference_row.status, "interrupted");
        assert!(inference_row.completed_at.is_some());
        let event = cognitive_event::Entity::find_by_id((user_id, 1))
            .one(&db)
            .await
            .unwrap()
            .expect("processed event");
        assert_eq!(event.status, "processed");
        let decision = initiative_decision::Entity::find_by_id((user_id, 1))
            .one(&db)
            .await
            .unwrap()
            .expect("silent decision");
        assert_eq!(decision.reason_code, "shadow:no_affect_estimate");
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_shadow_mismatched_live_reservation_fails_closed_and_advances_cursor() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        enqueue_user_turn(
            &db,
            turn(user_id, Uuid::new_v4(), Uuid::new_v4(), "上下文指纹被篡改"),
        )
        .await
        .unwrap();
        let now = Utc::now();
        cognitive_event_affect_inference::ActiveModel {
            user_id: Set(user_id),
            event_seq: Set(1),
            status: Set("in_progress".to_string()),
            normalized_inference: Set(None),
            schema_version: Set(TEXT_AFFECT_INFERENCE_SCHEMA_VERSION.to_string()),
            prompt_version: Set(TEXT_AFFECT_INFERENCE_PROMPT_VERSION.to_string()),
            profile_id: Set("affect_inference".to_string()),
            provider_id: Set(None),
            model_version: Set(None),
            evaluator_version: Set("text_affect_inference".to_string()),
            latency_ms: Set(None),
            context_refs: Set(serde_json::json!([])),
            context_fingerprint: Set("0".repeat(64)),
            started_at: Set(now.into()),
            completed_at: Set(None),
            created_at: Set(now.into()),
        }
        .insert(&db)
        .await
        .unwrap();

        let inference = Arc::new(FakeSemanticInference::default());
        let service = service_with_inference(db.clone(), inference.clone());
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        assert_eq!(inference.call_count(), 0);
        assert_eq!(
            cognitive_event_affect_inference::Entity::find_by_id((user_id, 1))
                .one(&db)
                .await
                .unwrap()
                .expect("terminal inference")
                .status,
            "invalid_context"
        );
        assert_eq!(
            cognitive_event::Entity::find_by_id((user_id, 1))
                .one(&db)
                .await
                .unwrap()
                .expect("event")
                .status,
            "processed"
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_shadow_unavailable_semantic_provider_never_falls_back_to_keywords() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        enqueue_user_turn(&db, turn(user_id, Uuid::new_v4(), Uuid::new_v4(), "烦死了"))
            .await
            .unwrap();

        let service = AffectiveShadowService::new(db.clone());
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        let inference = cognitive_event_affect_inference::Entity::find_by_id((user_id, 1))
            .one(&db)
            .await
            .unwrap()
            .expect("unavailable inference audit");
        assert_eq!(inference.status, "unavailable");
        assert!(inference.normalized_inference.is_none());
        let decision = initiative_decision::Entity::find_by_id((user_id, 1))
            .one(&db)
            .await
            .unwrap()
            .expect("silent decision");
        assert_eq!(decision.reason_code, "shadow:no_affect_estimate");
        assert!(decision.estimate_snapshot.is_none());
        assert_eq!(decision.outcome, "silent");
    })
    .await;
}
