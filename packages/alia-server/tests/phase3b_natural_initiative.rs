mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use alia_server::affective_shadow::{
    AffectiveShadowService, ContextualObservationInput, InitiativeOpportunityInput,
};
use alia_server::cognition::{
    ContextualActivity, ContextualObservation, ContextualObservationKind, ObservationAddressee,
    SocialOpportunity, SocialOpportunityKind, ThoughtInitiativeKind,
};
use alia_server::entity::{
    chat_message, chat_session, cognitive_event_affect_inference, cognitive_thought,
    cognitive_user_state, conversation_event, initiative_decision, initiative_delivery,
    initiative_opening_generation,
};
use alia_server::initiative::{
    INITIATIVE_OPENING_PROMPT_VERSION, INITIATIVE_OPENING_SCHEMA_VERSION, InitiativeContext,
    InitiativeOpeningDialogueAct, InitiativeOpeningGenerationFailureCode,
    InitiativeOpeningGenerationMetadata, InitiativeOpeningGenerationOutcome,
    InitiativeOpeningGenerationStatus, InitiativeOpeningGenerator, InitiativeOpeningRequest,
};
use async_trait::async_trait;
use chrono::{Duration, Utc};
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
use serde_json::Value;
use support::postgres::with_isolated_postgres;
use uuid::Uuid;

const GENERATED_OPENING: &str = "刚才那件让你没头绪的事，要不要和我一起理一理？";
const GENERATED_SOCIAL_CHECK_IN: &str = "好久没见到你啦，最近还好吗？";

struct FakeOpeningGenerator {
    calls: AtomicUsize,
    requests: Mutex<Vec<InitiativeOpeningRequest>>,
    status: InitiativeOpeningGenerationStatus,
}

impl FakeOpeningGenerator {
    fn new(status: InitiativeOpeningGenerationStatus) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
            status,
        }
    }

    fn generated() -> Self {
        Self::new(InitiativeOpeningGenerationStatus::Generated)
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn requests(&self) -> Vec<InitiativeOpeningRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl InitiativeOpeningGenerator for FakeOpeningGenerator {
    async fn generate(
        &self,
        request: InitiativeOpeningRequest,
    ) -> InitiativeOpeningGenerationOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().unwrap().push(request.clone());
        let metadata = InitiativeOpeningGenerationMetadata {
            schema_version: INITIATIVE_OPENING_SCHEMA_VERSION.to_string(),
            prompt_version: INITIATIVE_OPENING_PROMPT_VERSION.to_string(),
            generator: "phase3b_fake_opening_generator".to_string(),
            profile: "initiative_opening_test".to_string(),
            provider: "fake_replaceable_provider".to_string(),
            model: Some("fake-opening-model".to_string()),
            latency_ms: 3,
        };
        if self.status == InitiativeOpeningGenerationStatus::Generated {
            let (utterance, dialogue_act) = match request.initiative_kind {
                ThoughtInitiativeKind::SocialCheckIn => (
                    GENERATED_SOCIAL_CHECK_IN,
                    InitiativeOpeningDialogueAct::SocialCheckIn,
                ),
                _ => (
                    GENERATED_OPENING,
                    InitiativeOpeningDialogueAct::GentleQuestion,
                ),
            };
            InitiativeOpeningGenerationOutcome {
                status: self.status,
                failure_code: None,
                utterance: Some(utterance.to_string()),
                dialogue_act: Some(dialogue_act),
                question_count: 1,
                grounding_refs: request
                    .grounding_facts
                    .iter()
                    .map(|fact| fact.reference.clone())
                    .collect(),
                metadata,
            }
        } else {
            InitiativeOpeningGenerationOutcome {
                status: self.status,
                failure_code: (self.status == InitiativeOpeningGenerationStatus::InvalidOutput)
                    .then_some(InitiativeOpeningGenerationFailureCode::OutputTruncated),
                utterance: None,
                dialogue_act: None,
                question_count: 0,
                grounding_refs: Vec::new(),
                metadata,
            }
        }
    }
}

fn context(now: chrono::DateTime<Utc>) -> InitiativeContext {
    let mut context = InitiativeContext::available(now);
    context.active_web_session = true;
    context.relationship_fit = 1.0;
    context
}

fn gaming_in_dim_light() -> ContextualObservation {
    ContextualObservation {
        kind: ContextualObservationKind::ActivityEnvironment,
        activity: Some(ContextualActivity::Gaming),
        ambient_light_lux: Some(12.0),
        topic_summary: None,
        addressee: None,
        contact_gap_seconds: None,
    }
}

fn contact_gap(seconds: i64) -> ContextualObservation {
    ContextualObservation {
        kind: ContextualObservationKind::ContactGap,
        activity: None,
        ambient_light_lux: None,
        topic_summary: None,
        addressee: None,
        contact_gap_seconds: Some(seconds),
    }
}

fn overheard() -> ContextualObservation {
    ContextualObservation {
        kind: ContextualObservationKind::OverheardConversation,
        activity: None,
        ambient_light_lux: None,
        topic_summary: Some("用户觉得一个复杂问题暂时没有头绪".to_string()),
        addressee: Some(ObservationAddressee::Other),
        contact_gap_seconds: None,
    }
}

fn opportunity(kind: SocialOpportunityKind) -> SocialOpportunity {
    SocialOpportunity { kind }
}

async fn enqueue_context(
    service: &AffectiveShadowService,
    user_id: Uuid,
    key: &str,
    observation: ContextualObservation,
    at: chrono::DateTime<Utc>,
) -> i64 {
    service
        .enqueue_contextual_observation(ContextualObservationInput {
            user_id,
            idempotency_key: key.to_string(),
            observation,
            occurred_at: at,
            context: context(at),
        })
        .await
        .unwrap()
        .event_seq
}

async fn enqueue_opportunity(
    service: &AffectiveShadowService,
    user_id: Uuid,
    key: &str,
    decision_context: InitiativeContext,
    at: chrono::DateTime<Utc>,
) -> i64 {
    enqueue_opportunity_kind(
        service,
        user_id,
        key,
        SocialOpportunityKind::WebSessionActive,
        decision_context,
        at,
    )
    .await
}

async fn enqueue_opportunity_kind(
    service: &AffectiveShadowService,
    user_id: Uuid,
    key: &str,
    opportunity_kind: SocialOpportunityKind,
    mut decision_context: InitiativeContext,
    at: chrono::DateTime<Utc>,
) -> i64 {
    decision_context.now = at;
    service
        .enqueue_initiative_opportunity(InitiativeOpportunityInput {
            user_id,
            idempotency_key: key.to_string(),
            opportunity: opportunity(opportunity_kind),
            occurred_at: at,
            context: decision_context,
        })
        .await
        .unwrap()
        .event_seq
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_context_observation_is_held_and_recovery_never_invents_an_opportunity() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let generator = Arc::new(FakeOpeningGenerator::generated());
        let service = AffectiveShadowService::with_generators(
            db.clone(),
            Arc::new(super_fake_semantic_inference()),
            generator.clone(),
        );
        let event_seq = enqueue_context(
            &service,
            user_id,
            "held-context-only",
            gaming_in_dim_light(),
            Utc::now(),
        )
        .await;

        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        assert_eq!(generator.call_count(), 0);
        let thought = cognitive_thought::Entity::find()
            .filter(cognitive_thought::Column::UserId.eq(user_id))
            .one(&db)
            .await
            .unwrap()
            .expect("context observation should persist a Thought");
        assert_eq!(thought.status, "held");
        assert_eq!(thought.source_event_seq, event_seq);
        assert!(
            thought.snapshot["source_estimate_ids"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let outcome = service
            .observation_outcome(user_id, event_seq)
            .await
            .unwrap()
            .unwrap();
        let decision = outcome.decision.unwrap();
        assert_eq!(decision.runtime_mode, "active_observation_driven");
        assert_eq!(decision.reason_code, "restraint:awaiting_opportunity");
        assert_eq!(
            initiative_opening_generation::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            initiative_delivery::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            0
        );
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 0);

        assert_eq!(service.recover_pending().await.unwrap(), 0);
        assert_eq!(generator.call_count(), 0);
        assert_eq!(
            initiative_opening_generation::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            initiative_delivery::Entity::find()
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
async fn postgres_overheard_expression_then_conversation_end_generates_once_and_replay_is_terminal()
{
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let generator = Arc::new(FakeOpeningGenerator::generated());
        let service = AffectiveShadowService::with_generators(
            db.clone(),
            Arc::new(super_fake_semantic_inference()),
            generator.clone(),
        );
        let observed_at = Utc::now() - Duration::minutes(20);
        enqueue_context(
            &service,
            user_id,
            "overheard-evidence",
            overheard(),
            observed_at,
        )
        .await;
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        assert_eq!(generator.call_count(), 0);
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 0);

        let opportunity_at = Utc::now();
        let opportunity_context = context(opportunity_at);
        let opportunity_seq = enqueue_opportunity_kind(
            &service,
            user_id,
            "later-social-opening",
            SocialOpportunityKind::ConversationEnded,
            opportunity_context.clone(),
            opportunity_at,
        )
        .await;
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        assert_eq!(generator.call_count(), 1);

        let outcome = service
            .observation_outcome(user_id, opportunity_seq)
            .await
            .unwrap()
            .expect("selected contextual opportunity remains inspectable");
        let public_decision = outcome.decision.expect("selected decision view");
        assert_eq!(public_decision.runtime_mode, "active_observation_driven");
        assert_eq!(public_decision.outcome, "selected");
        assert_eq!(public_decision.delivery_status, "web_chat_persisted");

        let generation = initiative_opening_generation::Entity::find()
            .filter(initiative_opening_generation::Column::UserId.eq(user_id))
            .one(&db)
            .await
            .unwrap()
            .expect("authorized opportunity should have one generation");
        assert_eq!(generation.source_event_seq, opportunity_seq);
        assert_eq!(generation.status, "generated");
        assert_eq!(generation.failure_code, None);
        assert_eq!(
            generation.provider_id.as_deref(),
            Some("fake_replaceable_provider")
        );
        assert_eq!(
            generation
                .normalized_generation
                .as_ref()
                .and_then(|value| value.get("utterance"))
                .and_then(Value::as_str),
            Some(GENERATED_OPENING)
        );
        let decision = initiative_decision::Entity::find_by_id((user_id, opportunity_seq))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(decision.generation_id, Some(generation.generation_id));
        assert_eq!(decision.delivery_status, "web_chat_persisted");
        let delivery = initiative_delivery::Entity::find()
            .filter(initiative_delivery::Column::UserId.eq(user_id))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(delivery.generation_id, Some(generation.generation_id));
        let message = chat_message::Entity::find_by_id(delivery.message_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.content, GENERATED_OPENING);
        let trace = conversation_event::Entity::find_by_id(delivery.conversation_event_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            trace.payload["generation"]["generation_id"],
            generation.generation_id.to_string()
        );
        assert_eq!(trace.payload["expression"]["utterance"], GENERATED_OPENING);
        assert_eq!(trace.payload["tools"], false);
        assert_eq!(trace.payload["memory_write"], false);
        assert_eq!(chat_session::Entity::find().count(&db).await.unwrap(), 1);
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 1);
        assert_eq!(
            initiative_delivery::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            1
        );

        let replay = service
            .enqueue_initiative_opportunity(InitiativeOpportunityInput {
                user_id,
                idempotency_key: "later-social-opening".to_string(),
                opportunity: opportunity(SocialOpportunityKind::ConversationEnded),
                occurred_at: opportunity_at,
                context: opportunity_context,
            })
            .await
            .unwrap();
        assert!(replay.reused);
        assert_eq!(replay.event_seq, opportunity_seq);
        assert_eq!(service.process_user(user_id).await.unwrap(), 0);
        assert_eq!(generator.call_count(), 1);
        assert_eq!(
            initiative_opening_generation::Entity::find()
                .filter(initiative_opening_generation::Column::UserId.eq(user_id))
                .count(&db)
                .await
                .unwrap(),
            1
        );

        let request = generator.requests().pop().unwrap();
        assert_eq!(request.opportunity_kind, "conversation_ended");
        assert_eq!(request.grounding_facts.len(), 2);
        assert!(
            request
                .grounding_facts
                .iter()
                .any(|fact| fact.summary.contains("在观察发生时不适合插话"))
        );
        assert!(
            request
                .grounding_facts
                .iter()
                .any(|fact| fact.summary.contains("真人对话已结束"))
        );
        assert!(
            request
                .grounding_facts
                .iter()
                .any(|fact| fact.summary.contains("现在主动开口不会打断用户"))
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_generation_failures_and_abstention_are_terminal_silence_without_fallback() {
    with_isolated_postgres(|db| async move {
        for (index, status) in [
            InitiativeOpeningGenerationStatus::Unavailable,
            InitiativeOpeningGenerationStatus::InvalidOutput,
            InitiativeOpeningGenerationStatus::Abstained,
        ]
        .into_iter()
        .enumerate()
        {
            let user_id = Uuid::new_v4();
            let generator = Arc::new(FakeOpeningGenerator::new(status));
            let service = AffectiveShadowService::with_generators(
                db.clone(),
                Arc::new(super_fake_semantic_inference()),
                generator.clone(),
            );
            let now = Utc::now();
            enqueue_context(
                &service,
                user_id,
                &format!("silent-context-{index}"),
                gaming_in_dim_light(),
                now,
            )
            .await;
            assert_eq!(service.process_user(user_id).await.unwrap(), 1);
            let opportunity_seq = enqueue_opportunity(
                &service,
                user_id,
                &format!("silent-opportunity-{index}"),
                context(now),
                now + Duration::seconds(1),
            )
            .await;
            assert_eq!(service.process_user(user_id).await.unwrap(), 1);
            assert_eq!(generator.call_count(), 1);

            let generation = initiative_opening_generation::Entity::find()
                .filter(initiative_opening_generation::Column::UserId.eq(user_id))
                .one(&db)
                .await
                .unwrap()
                .unwrap();
            let expected = match status {
                InitiativeOpeningGenerationStatus::Unavailable => "unavailable",
                InitiativeOpeningGenerationStatus::InvalidOutput => "invalid_output",
                InitiativeOpeningGenerationStatus::Abstained => "abstained",
                _ => unreachable!(),
            };
            assert_eq!(generation.status, expected);
            let expected_failure_code = (status
                == InitiativeOpeningGenerationStatus::InvalidOutput)
                .then_some("output_truncated");
            assert_eq!(generation.failure_code.as_deref(), expected_failure_code);
            let generation_view = service
                .observation_outcome(user_id, opportunity_seq)
                .await
                .unwrap()
                .unwrap()
                .decision
                .unwrap()
                .generation
                .unwrap();
            assert_eq!(
                generation_view.failure_code.as_deref(),
                expected_failure_code
            );
            let decision = initiative_decision::Entity::find_by_id((user_id, opportunity_seq))
                .one(&db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(decision.generation_id, Some(generation.generation_id));
            assert_eq!(decision.delivery_status, format!("generation_{expected}"));
            assert!(!decision.delivery_attempted);
            assert_eq!(
                initiative_delivery::Entity::find()
                    .filter(initiative_delivery::Column::UserId.eq(user_id))
                    .count(&db)
                    .await
                    .unwrap(),
                0
            );
            assert_eq!(
                chat_message::Entity::find()
                    .filter(chat_message::Column::SessionId.is_not_null())
                    .count(&db)
                    .await
                    .unwrap(),
                0
            );
        }
        assert_eq!(chat_session::Entity::find().count(&db).await.unwrap(), 0);
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 0);
        assert_eq!(
            conversation_event::Entity::find().count(&db).await.unwrap(),
            0
        );
        assert_eq!(
            initiative_delivery::Entity::find()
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
async fn postgres_replayed_or_concurrent_opportunity_calls_generator_at_most_once() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let generator = Arc::new(FakeOpeningGenerator::generated());
        let service = AffectiveShadowService::with_generators(
            db.clone(),
            Arc::new(super_fake_semantic_inference()),
            generator.clone(),
        );
        let now = Utc::now();
        enqueue_context(
            &service,
            user_id,
            "concurrent-context",
            gaming_in_dim_light(),
            now,
        )
        .await;
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        let first = service
            .enqueue_initiative_opportunity(InitiativeOpportunityInput {
                user_id,
                idempotency_key: "same-opportunity".to_string(),
                opportunity: opportunity(SocialOpportunityKind::WebSessionActive),
                occurred_at: now + Duration::seconds(1),
                context: context(now + Duration::seconds(1)),
            })
            .await
            .unwrap();
        let replay = service
            .enqueue_initiative_opportunity(InitiativeOpportunityInput {
                user_id,
                idempotency_key: "same-opportunity".to_string(),
                opportunity: opportunity(SocialOpportunityKind::WebSessionActive),
                occurred_at: now + Duration::minutes(1),
                context: context(now + Duration::minutes(1)),
            })
            .await
            .unwrap();
        assert!(replay.reused);
        assert_eq!(replay.event_seq, first.event_seq);

        let left = service.clone();
        let right = service.clone();
        let (left_result, right_result) =
            tokio::join!(left.process_user(user_id), right.process_user(user_id));
        assert_eq!(left_result.unwrap() + right_result.unwrap(), 1);
        assert_eq!(generator.call_count(), 1);
        assert_eq!(
            initiative_opening_generation::Entity::find()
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

        assert_eq!(service.process_user(user_id).await.unwrap(), 0);
        assert_eq!(service.recover_pending().await.unwrap(), 0);
        assert_eq!(generator.call_count(), 1);
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_contact_gap_never_fabricates_negative_affect() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let generator = Arc::new(FakeOpeningGenerator::generated());
        let service = AffectiveShadowService::with_generators(
            db.clone(),
            Arc::new(super_fake_semantic_inference()),
            generator.clone(),
        );
        let now = Utc::now();
        enqueue_context(
            &service,
            user_id,
            "contact-gap-fact",
            contact_gap(6 * 60 * 60),
            now,
        )
        .await;
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        assert_eq!(generator.call_count(), 0);
        assert_eq!(
            cognitive_event_affect_inference::Entity::find()
                .filter(cognitive_event_affect_inference::Column::UserId.eq(user_id))
                .count(&db)
                .await
                .unwrap(),
            0
        );
        let thought = cognitive_thought::Entity::find()
            .filter(cognitive_thought::Column::UserId.eq(user_id))
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert!(thought.content.contains("不代表负面情绪"));
        assert!(
            thought.snapshot["source_estimate_ids"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let state = cognitive_user_state::Entity::find_by_id(user_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert!(state.latest_user_affect_estimate.is_none());
        assert!(
            state
                .runtime_snapshot
                .get("estimates")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_contact_gap_then_user_became_available_generates_social_check_in_once() {
    with_isolated_postgres(|db| async move {
        let user_id = Uuid::new_v4();
        let generator = Arc::new(FakeOpeningGenerator::generated());
        let service = AffectiveShadowService::with_generators(
            db.clone(),
            Arc::new(super_fake_semantic_inference()),
            generator.clone(),
        );
        let opportunity_at = Utc::now();
        let observed_at = opportunity_at - Duration::seconds(1);
        let contact_event_seq = enqueue_context(
            &service,
            user_id,
            "social-check-in-contact-gap",
            contact_gap(18 * 60 * 60),
            observed_at,
        )
        .await;

        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        assert_eq!(generator.call_count(), 0);
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 0);
        let held_outcome = service
            .observation_outcome(user_id, contact_event_seq)
            .await
            .unwrap()
            .expect("contact gap remains inspectable while awaiting an opportunity");
        let held_decision = held_outcome.decision.expect("held decision view");
        assert_eq!(held_decision.runtime_mode, "active_observation_driven");
        assert_eq!(held_decision.chosen_action, "remain_silent");
        assert_eq!(held_decision.outcome, "silent");
        assert_eq!(held_decision.reason_code, "restraint:awaiting_opportunity");
        assert!(!held_decision.delivery_attempted);
        assert_eq!(held_decision.delivery_status, "not_attempted");

        let opportunity_context = context(opportunity_at);
        let opportunity_seq = enqueue_opportunity_kind(
            &service,
            user_id,
            "social-check-in-user-available",
            SocialOpportunityKind::UserBecameAvailable,
            opportunity_context.clone(),
            opportunity_at,
        )
        .await;
        assert_eq!(service.process_user(user_id).await.unwrap(), 1);
        assert_eq!(generator.call_count(), 1);

        let outcome = service
            .observation_outcome(user_id, opportunity_seq)
            .await
            .unwrap()
            .expect("selected social check-in remains inspectable");
        let public_delivery = outcome.delivery.expect("completed delivery view");
        let public_decision = outcome.decision.expect("selected decision view");
        assert_eq!(public_decision.runtime_mode, "active_observation_driven");
        assert_eq!(public_decision.chosen_action, "gentle_question");
        assert_eq!(public_decision.outcome, "selected");
        assert_eq!(public_decision.reason_code, "selected:social_check_in");
        assert!(public_decision.delivery_attempted);
        assert_eq!(public_decision.delivery_status, "web_chat_persisted");

        let generation = initiative_opening_generation::Entity::find()
            .filter(initiative_opening_generation::Column::UserId.eq(user_id))
            .filter(initiative_opening_generation::Column::SourceEventSeq.eq(opportunity_seq))
            .one(&db)
            .await
            .unwrap()
            .expect("authorized social check-in should have one generation");
        assert_eq!(generation.status, "generated");
        assert_eq!(generation.failure_code, None);
        assert_eq!(
            generation
                .normalized_generation
                .as_ref()
                .and_then(|value| value.get("utterance"))
                .and_then(Value::as_str),
            Some(GENERATED_SOCIAL_CHECK_IN)
        );
        assert_eq!(
            generation
                .normalized_generation
                .as_ref()
                .and_then(|value| value.get("dialogue_act"))
                .and_then(Value::as_str),
            Some("social_check_in")
        );

        let decision = initiative_decision::Entity::find_by_id((user_id, opportunity_seq))
            .one(&db)
            .await
            .unwrap()
            .expect("social check-in decision should be durable");
        assert_eq!(decision.chosen_action, "gentle_question");
        assert_eq!(decision.outcome, "selected");
        assert_eq!(decision.reason_code, "selected:social_check_in");
        assert_eq!(decision.generation_id, Some(generation.generation_id));
        assert!(decision.delivery_attempted);
        assert_eq!(decision.delivery_status, "web_chat_persisted");

        let delivery = initiative_delivery::Entity::find()
            .filter(initiative_delivery::Column::UserId.eq(user_id))
            .filter(initiative_delivery::Column::SourceEventSeq.eq(opportunity_seq))
            .one(&db)
            .await
            .unwrap()
            .expect("social check-in should persist one Web delivery");
        assert_eq!(delivery.delivery_id, public_delivery.id);
        assert_eq!(delivery.decision_id, decision.decision_id);
        assert_eq!(delivery.generation_id, Some(generation.generation_id));
        assert_eq!(delivery.action, "gentle_question");
        assert_eq!(delivery.channel, "web");
        assert_eq!(delivery.status, "completed");

        let message = chat_message::Entity::find_by_id(delivery.message_id)
            .one(&db)
            .await
            .unwrap()
            .expect("delivery should point at a durable assistant message");
        assert_eq!(message.session_id, delivery.conversation_id);
        assert_eq!(message.role, "assistant");
        assert_eq!(message.content, GENERATED_SOCIAL_CHECK_IN);
        assert_eq!(message.id, public_delivery.message_id);

        let trace = conversation_event::Entity::find_by_id(delivery.conversation_event_id)
            .one(&db)
            .await
            .unwrap()
            .expect("delivery should point at a durable conversation trace");
        assert_eq!(trace.session_id, delivery.conversation_id);
        assert_eq!(
            trace.payload["delivery_id"],
            delivery.delivery_id.to_string()
        );
        assert_eq!(
            trace.payload["generation"]["generation_id"],
            generation.generation_id.to_string()
        );
        assert_eq!(
            trace.payload["expression"]["utterance"],
            GENERATED_SOCIAL_CHECK_IN
        );
        assert_eq!(
            trace.payload["expression"]["dialogue_act"],
            "social_check_in"
        );
        assert_eq!(
            trace.payload["source"]["cognitive_event_seq"],
            opportunity_seq
        );

        let request = generator.requests().pop().unwrap();
        assert_eq!(
            request.initiative_kind,
            ThoughtInitiativeKind::SocialCheckIn
        );
        assert_eq!(request.opportunity_kind, "user_became_available");
        assert_eq!(request.grounding_facts.len(), 2);
        assert!(
            request
                .grounding_facts
                .iter()
                .any(|fact| fact.summary.contains("不代表负面情绪"))
        );
        assert!(
            request
                .grounding_facts
                .iter()
                .any(|fact| fact.summary.contains("用户现在重新可达"))
        );

        let replay = service
            .enqueue_initiative_opportunity(InitiativeOpportunityInput {
                user_id,
                idempotency_key: "social-check-in-user-available".to_string(),
                opportunity: opportunity(SocialOpportunityKind::UserBecameAvailable),
                occurred_at: opportunity_at,
                context: opportunity_context,
            })
            .await
            .unwrap();
        assert!(replay.reused);
        assert_eq!(replay.event_seq, opportunity_seq);
        assert_eq!(service.process_user(user_id).await.unwrap(), 0);
        assert_eq!(service.recover_pending().await.unwrap(), 0);
        assert_eq!(generator.call_count(), 1);
        assert_eq!(
            initiative_opening_generation::Entity::find()
                .filter(initiative_opening_generation::Column::UserId.eq(user_id))
                .count(&db)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            initiative_delivery::Entity::find()
                .filter(initiative_delivery::Column::UserId.eq(user_id))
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
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_active_turn_or_unreachable_recipient_blocks_before_generation() {
    with_isolated_postgres(|db| async move {
        let generator = Arc::new(FakeOpeningGenerator::generated());
        for (index, mutate, expected_reason) in [
            (0, "active_turn", "hard_stop:active_real_turn"),
            (1, "unreachable", "restraint:recipient_unavailable"),
        ] {
            let user_id = Uuid::new_v4();
            let service = AffectiveShadowService::with_generators(
                db.clone(),
                Arc::new(super_fake_semantic_inference()),
                generator.clone(),
            );
            let now = Utc::now();
            enqueue_context(
                &service,
                user_id,
                &format!("blocked-context-{index}"),
                gaming_in_dim_light(),
                now,
            )
            .await;
            assert_eq!(service.process_user(user_id).await.unwrap(), 1);
            let mut decision_context = context(now + Duration::seconds(1));
            if mutate == "active_turn" {
                decision_context.active_real_turn = true;
            } else {
                decision_context.active_web_session = false;
                decision_context.fresh_presence = false;
            }
            let opportunity_seq = enqueue_opportunity(
                &service,
                user_id,
                &format!("blocked-opportunity-{index}"),
                decision_context,
                now + Duration::seconds(1),
            )
            .await;
            assert_eq!(service.process_user(user_id).await.unwrap(), 1);
            let decision = initiative_decision::Entity::find_by_id((user_id, opportunity_seq))
                .one(&db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(decision.reason_code, expected_reason);
            assert!(!decision.delivery_attempted);
            assert_eq!(decision.generation_id, None);
        }
        assert_eq!(generator.call_count(), 0);
        assert_eq!(
            initiative_opening_generation::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            initiative_delivery::Entity::find()
                .count(&db)
                .await
                .unwrap(),
            0
        );
        assert_eq!(chat_message::Entity::find().count(&db).await.unwrap(), 0);
    })
    .await;
}

fn super_fake_semantic_inference() -> impl alia_server::text_affect_inference::TextAffectInference {
    UnusedSemanticInference
}

struct UnusedSemanticInference;

#[async_trait]
impl alia_server::text_affect_inference::TextAffectInference for UnusedSemanticInference {
    async fn infer(
        &self,
        _request: alia_server::text_affect_inference::TextAffectInferenceRequest,
    ) -> alia_server::text_affect_inference::TextAffectInferenceOutcome {
        panic!("contextual Phase 3B tests must never call semantic user-text inference")
    }
}
