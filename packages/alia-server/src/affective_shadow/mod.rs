use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, Utc};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseBackend,
    DatabaseConnection, DatabaseTransaction, EntityTrait, IntoActiveModel, QueryFilter, QueryOrder,
    QuerySelect, Statement, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio::time::{Duration as TokioDuration, interval};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::cognition::{
    AffectEstimateStatus, AliaAffectState, CognitiveActor, CognitiveEvent, CognitiveOrigin,
    CognitiveRuntime, CognitiveRuntimeSnapshot, CognitiveStep, ContextualObservation, FixedClock,
    PersonalityTraits, SocialOpportunity, SocialOpportunityKind, Thought, ThoughtInitiativeKind,
    ThoughtStatus, WRONG_INFERENCE_RELIABILITY_DECAY, WRONG_INFERENCE_RELIABILITY_DELTA,
    WrongInferenceFeedback,
};
use crate::entity::{
    chat_message, chat_session, cognitive_event, cognitive_event_affect_inference,
    cognitive_thought, cognitive_user_state, cognitive_user_stream, conversation_event,
    initiative_candidate, initiative_decision, initiative_delivery, initiative_feedback,
    initiative_opening_generation, initiative_voice_delivery,
};
use crate::event::{EventBus, ServerEvent, TurnOrigin};
use crate::initiative::{
    Candidate, DecisionOutcome, DecisionRecord, DeterministicExpression,
    INITIATIVE_OPENING_GENERATOR_VERSION, INITIATIVE_OPENING_PROMPT_VERSION,
    INITIATIVE_OPENING_SCHEMA_VERSION, InitiativeAction, InitiativeArbiter, InitiativeContext,
    InitiativeOpeningContext, InitiativeOpeningGenerationMetadata,
    InitiativeOpeningGenerationOutcome, InitiativeOpeningGenerationStatus,
    InitiativeOpeningGenerator, InitiativeOpeningGroundingFact, InitiativeOpeningRecipient,
    InitiativeOpeningRequest, InitiativeVoiceDeliveryOutcome, InitiativeVoiceDispatcher,
    InitiativeVoiceRequest, OpportunitySnapshot, RepetitionBasis, ScoreComponents, ScoreWeights,
    generate_affective_support_candidates, render_deterministic_expression, score_candidate,
};
use crate::text_affect_inference::{
    COGNITION_SEMANTIC_INPUT_VERSION, MAX_RECENT_TURNS, TEXT_AFFECT_INFERENCE_PROMPT_VERSION,
    TEXT_AFFECT_INFERENCE_SCHEMA_VERSION, TextAffectContextTurn, TextAffectInference,
    TextAffectInferenceOutcome, TextAffectInferenceRequest, TextAffectInferenceStatus,
    TextAffectTurnRole, semantic_affect_event, semantic_claim_confidence,
};

const LEGACY_COGNITION_CONFIG_VERSION: &str = "cognition-v1";
const SHADOW_EVALUATOR_VERSION: &str = "affective-shadow-v2-semantic";
const LEGACY_OBSERVATION_EVALUATOR_VERSION: &str = "affective-observation-v1-semantic";
const OBSERVATION_EVALUATOR_VERSION: &str = "affective-observation-v2-semantic";
const CONTEXTUAL_OPPORTUNITY_EVALUATOR_VERSION: &str = "contextual-opportunity-v1";
const PERSONALITY_LAB_SOURCE_ID: &str = "personality_lab_web";
const OPERATOR_SIMULATION_PROVENANCE: &str = "operator_simulation";
const AUTOMATIC_DELIVERY_KIND: &str = "affective_automatic";
const AUTOMATIC_CONVERSATION_TITLE: &str = "Alia 主动陪伴";
const WEB_CHANNEL_ID: &str = "web";
const EMBEDDED_CHANNEL_ID: &str = "embedded";
const CANDIDATE_LEASE_SECONDS: i64 = 30;
const INFERENCE_RESERVATION_STALE_SECONDS: i64 = 5;
const OPENING_GENERATION_RESERVATION_STALE_SECONDS: i64 = 30;
const VOICE_DELIVERY_RESERVATION_STALE_SECONDS: i64 = 120;
const RECONCILE_INTERVAL_SECONDS: u64 = 5;
const RECENT_AFFECTIVE_CARE_POLICY_VERSION: &str = "recent-affective-care-v1";
const RECENT_AFFECTIVE_CARE_FAMILY: &str = "inferred_negative_affective_support";
const RECENT_AFFECTIVE_CARE_WINDOW_SECONDS: i64 = 120 * 60;
const DEFAULT_PAGE_LIMIT: u64 = 50;
const MAX_PAGE_LIMIT: u64 = 200;

#[derive(Debug, Clone, PartialEq)]
pub struct ShadowUserTurnInput {
    pub user_id: Uuid,
    pub session_id: Uuid,
    pub turn_id: Uuid,
    pub channel_id: String,
    pub text: String,
    pub occurred_at: DateTime<Utc>,
}

/// Authenticated Personality Lab observation input.
///
/// Actor, origin, source, channel, confidence, and provenance are deliberately not caller
/// controlled. Phase 3A accepts only a simulated current-user utterance and must not impersonate
/// a physical sensor or a natural Conversation pipeline turn.
#[derive(Debug, Clone, PartialEq)]
pub struct AffectiveObservationInput {
    pub user_id: Uuid,
    pub idempotency_key: String,
    pub text: String,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextualObservationInput {
    pub user_id: Uuid,
    pub idempotency_key: String,
    pub observation: ContextualObservation,
    pub occurred_at: DateTime<Utc>,
    pub context: InitiativeContext,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InitiativeOpportunityInput {
    pub user_id: Uuid,
    pub idempotency_key: String,
    pub opportunity: SocialOpportunity,
    pub occurred_at: DateTime<Utc>,
    pub context: InitiativeContext,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SemanticContextDescriptor {
    refs: Vec<String>,
    fingerprint: String,
}

#[derive(Debug, Clone)]
struct SemanticContextMessage {
    reference: String,
    role: String,
    content: String,
}

#[derive(Debug, Clone)]
struct SemanticContextBundle {
    descriptor: SemanticContextDescriptor,
    messages: Vec<SemanticContextMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnqueuedCognitiveEvent {
    pub user_id: Uuid,
    pub event_seq: i64,
    pub event_id: String,
    pub idempotency_key: String,
    pub reused: bool,
    pub received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ShadowFeedbackInput {
    pub user_id: Uuid,
    pub idempotency_key: String,
    pub estimate_id: String,
    pub episode_id: String,
    pub estimate_fingerprint: String,
    pub recorded_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShadowDecision {
    pub id: String,
    pub chosen_action: String,
    pub outcome: String,
    pub reason: String,
    pub reason_code: String,
    pub confidence: f32,
    pub utility: f32,
    pub low_intensity: bool,
    pub score: Value,
    pub would_expression: Option<DeterministicExpression>,
    pub record: Option<DecisionRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShadowEvaluation {
    pub step: CognitiveStep,
    pub candidates: Vec<Candidate>,
    pub decision: ShadowDecision,
    pub context: InitiativeContext,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CursorPage<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CognitiveEventView {
    pub sequence: i64,
    pub id: String,
    pub idempotency_key: String,
    pub session_id: Option<Uuid>,
    pub turn_id: Option<Uuid>,
    pub channel_id: Option<String>,
    pub kind: String,
    pub actor: String,
    pub origin: String,
    pub occurred_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub confidence: f32,
    pub evidence_refs: Value,
    pub processing_status: String,
    pub processing_reason: Option<String>,
    pub config_version: String,
    pub semantic_inference: Option<CognitiveSemanticInferenceView>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CognitiveSemanticInferenceView {
    pub status: String,
    pub schema_version: String,
    pub prompt_version: String,
    pub profile_id: String,
    pub provider_id: Option<String>,
    pub model_version: Option<String>,
    pub evaluator_version: String,
    pub latency_ms: Option<i64>,
    pub subject: Option<String>,
    pub speech_act: Option<String>,
    pub uncertainty: Option<f32>,
    pub claims: Vec<CognitiveSemanticClaimView>,
    pub reason_codes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CognitiveSemanticClaimView {
    pub subject: String,
    pub label: String,
    pub polarity: String,
    pub authority: String,
    pub raw_probability: f32,
    pub source_cap: f32,
    pub uncertainty_cap: f32,
    pub final_confidence: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CognitiveStateView {
    pub user_id: Uuid,
    pub version: i64,
    pub last_processed_event_seq: i64,
    pub affect: Value,
    pub latest_user_affect_estimate: Option<Value>,
    pub relationship_trust: f32,
    pub config_version: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CognitiveThoughtView {
    pub user_id: Uuid,
    pub id: String,
    pub episode_id: Option<String>,
    pub kind: String,
    pub fact_status: String,
    pub status: String,
    pub content: String,
    pub confidence: f32,
    pub expression_motivation: f32,
    pub novelty: f32,
    pub urgency: f32,
    pub source_event_seq: i64,
    pub snapshot: Value,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub expressed_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InitiativeDecisionView {
    pub source_event_seq: i64,
    pub generation_id: Option<Uuid>,
    pub decision_id: String,
    pub candidate_set_id: String,
    pub estimate_id: Option<String>,
    pub estimate_fingerprint: Option<String>,
    pub episode_id: Option<String>,
    pub thought_id: Option<String>,
    pub chosen_action: String,
    pub outcome: String,
    pub reason: String,
    pub reason_code: String,
    pub confidence: f32,
    pub utility: f32,
    pub low_intensity: bool,
    pub score: Value,
    pub estimate: Option<Value>,
    pub affect: Value,
    pub thought: Option<Value>,
    pub context: Value,
    pub candidates: Value,
    pub decision: Value,
    pub runtime_mode: &'static str,
    pub delivery_attempted: bool,
    pub delivery_status: String,
    pub generation: Option<InitiativeOpeningGenerationView>,
    pub delivery: Option<InitiativeDeliveryView>,
    pub voice_delivery: Option<InitiativeVoiceDeliveryView>,
    pub config_version: String,
    pub evaluator_version: String,
    pub model_version: Option<String>,
    pub prompt_version: Option<String>,
    pub evaluated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InitiativeOpeningGenerationView {
    pub id: Uuid,
    pub source_event_seq: i64,
    pub decision_id: String,
    pub status: String,
    pub failure_code: Option<String>,
    pub utterance: Option<String>,
    pub dialogue_act: Option<String>,
    pub question_count: u8,
    pub grounding_refs: Vec<String>,
    pub request: Value,
    pub allowed_grounding_refs: Value,
    pub schema_version: String,
    pub prompt_version: String,
    pub profile_id: String,
    pub provider_id: Option<String>,
    pub model_version: Option<String>,
    pub generator_version: String,
    pub latency_ms: Option<i64>,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InitiativeDeliveryView {
    pub id: Uuid,
    pub source_event_seq: i64,
    pub generation_id: Option<Uuid>,
    pub decision_id: String,
    pub episode_id: String,
    pub action: String,
    pub delivery_kind: String,
    pub observation_provenance: String,
    pub channel: String,
    pub status: String,
    pub conversation_id: Uuid,
    pub message_id: Uuid,
    pub conversation_event_id: Uuid,
    pub turn_id: Uuid,
    pub accepted_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InitiativeVoiceDeliveryView {
    pub id: Uuid,
    pub source_event_seq: i64,
    pub generation_id: Uuid,
    pub decision_id: String,
    pub episode_id: String,
    pub action: String,
    pub delivery_kind: String,
    pub observation_provenance: String,
    pub channel: String,
    pub target_channel_id: Option<String>,
    pub status: String,
    pub reason_code: Option<String>,
    pub accepted_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AffectiveObservationOutcome {
    pub event: CognitiveEventView,
    pub decision: Option<InitiativeDecisionView>,
    pub delivery: Option<InitiativeDeliveryView>,
    pub voice_delivery: Option<InitiativeVoiceDeliveryView>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InitiativeFeedbackView {
    pub id: String,
    pub kind: String,
    pub estimate_id: String,
    pub episode_id: String,
    pub estimate_fingerprint: String,
    pub decision_id: Option<String>,
    pub affected_sources: Value,
    pub reliability_delta: f32,
    pub reliability_expires_at: DateTime<Utc>,
    pub trust_delta: f32,
    pub recorded_at: DateTime<Utc>,
    pub reliability_scope: &'static str,
}

#[derive(Clone)]
pub struct AffectiveShadowService {
    db: DatabaseConnection,
    text_affect_inference: Option<Arc<dyn TextAffectInference>>,
    initiative_opening_generator: Option<Arc<dyn InitiativeOpeningGenerator>>,
    initiative_voice_dispatcher: Option<Arc<dyn InitiativeVoiceDispatcher>>,
}

impl AffectiveShadowService {
    pub fn new(db: DatabaseConnection) -> Self {
        Self {
            db,
            text_affect_inference: None,
            initiative_opening_generator: None,
            initiative_voice_dispatcher: None,
        }
    }

    pub fn with_text_affect_inference(
        db: DatabaseConnection,
        text_affect_inference: Arc<dyn TextAffectInference>,
    ) -> Self {
        Self {
            db,
            text_affect_inference: Some(text_affect_inference),
            initiative_opening_generator: None,
            initiative_voice_dispatcher: None,
        }
    }

    pub fn with_generators(
        db: DatabaseConnection,
        text_affect_inference: Arc<dyn TextAffectInference>,
        initiative_opening_generator: Arc<dyn InitiativeOpeningGenerator>,
    ) -> Self {
        Self {
            db,
            text_affect_inference: Some(text_affect_inference),
            initiative_opening_generator: Some(initiative_opening_generator),
            initiative_voice_dispatcher: None,
        }
    }

    pub fn with_generators_and_voice_dispatcher(
        db: DatabaseConnection,
        text_affect_inference: Arc<dyn TextAffectInference>,
        initiative_opening_generator: Arc<dyn InitiativeOpeningGenerator>,
        initiative_voice_dispatcher: Arc<dyn InitiativeVoiceDispatcher>,
    ) -> Self {
        Self {
            db,
            text_affect_inference: Some(text_affect_inference),
            initiative_opening_generator: Some(initiative_opening_generator),
            initiative_voice_dispatcher: Some(initiative_voice_dispatcher),
        }
    }

    pub async fn enqueue_user_turn(
        &self,
        input: ShadowUserTurnInput,
    ) -> anyhow::Result<EnqueuedCognitiveEvent> {
        enqueue_user_turn(&self.db, input).await
    }

    pub async fn enqueue_web_observation(
        &self,
        input: AffectiveObservationInput,
    ) -> anyhow::Result<EnqueuedCognitiveEvent> {
        enqueue_web_observation(&self.db, input).await
    }

    pub async fn enqueue_contextual_observation(
        &self,
        input: ContextualObservationInput,
    ) -> anyhow::Result<EnqueuedCognitiveEvent> {
        enqueue_contextual_observation(&self.db, input).await
    }

    pub async fn enqueue_initiative_opportunity(
        &self,
        input: InitiativeOpportunityInput,
    ) -> anyhow::Result<EnqueuedCognitiveEvent> {
        enqueue_initiative_opportunity(&self.db, input).await
    }

    pub fn spawn(&self, event_bus: EventBus, cancel: CancellationToken) -> JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move {
            let mut receiver = event_bus.subscribe();
            if let Err(error) = service.recover_pending().await {
                tracing::warn!(error = ?error, "affective shadow startup recovery failed");
            }
            let mut reconcile = interval(TokioDuration::from_secs(RECONCILE_INTERVAL_SECONDS));
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = reconcile.tick() => {
                        if let Err(error) = service.recover_pending().await {
                            tracing::warn!(error = ?error, "affective shadow reconcile failed");
                        }
                    }
                    message = receiver.recv() => match message {
                        Ok(ServerEvent::ConversationTurnCompleted { user_uuid, origin: TurnOrigin::UserInput, .. }) => {
                            if let Err(error) = service.process_user(user_uuid).await {
                                tracing::warn!(user_id = %user_uuid, error = ?error, "affective shadow user processing failed");
                            }
                        }
                        Ok(_) => {}
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            if let Err(error) = service.recover_pending().await {
                                tracing::warn!(error = ?error, "affective shadow lag recovery failed");
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        })
    }

    pub async fn recover_pending(&self) -> anyhow::Result<usize> {
        let rows = cognitive_event::Entity::find()
            .filter(cognitive_event::Column::Status.eq("pending"))
            .all(&self.db)
            .await?;
        let mut users = rows
            .into_iter()
            .map(|row| row.user_id)
            .collect::<BTreeSet<_>>();
        users.extend(
            initiative_decision::Entity::find()
                .filter(initiative_decision::Column::Outcome.eq("selected"))
                .filter(
                    initiative_decision::Column::ChosenAction
                        .is_in(["comfort_statement", "gentle_question"]),
                )
                .filter(initiative_decision::Column::DeliveryStatus.eq("not_attempted"))
                .all(&self.db)
                .await?
                .into_iter()
                .map(|row| row.user_id),
        );
        users.extend(
            initiative_voice_delivery::Entity::find()
                .filter(initiative_voice_delivery::Column::Status.is_in(["pending", "in_progress"]))
                .all(&self.db)
                .await?
                .into_iter()
                .map(|row| row.user_id),
        );
        users.extend(
            initiative_opening_generation::Entity::find()
                .filter(initiative_opening_generation::Column::Status.eq("in_progress"))
                .all(&self.db)
                .await?
                .into_iter()
                .map(|row| row.user_id),
        );
        let mut processed = 0;
        for user_id in users {
            processed += self.process_user(user_id).await?;
        }
        Ok(processed)
    }

    pub async fn process_user(&self, user_id: Uuid) -> anyhow::Result<usize> {
        process_user_transaction(
            &self.db,
            self.text_affect_inference.as_ref(),
            self.initiative_opening_generator.as_ref(),
            self.initiative_voice_dispatcher.as_ref(),
            user_id,
        )
        .await
    }

    pub fn simulate(
        event: CognitiveEvent,
        mut context: InitiativeContext,
    ) -> anyhow::Result<ShadowEvaluation> {
        let clock = FixedClock::new(event.received_at);
        context.now = event.received_at;
        let mut runtime = CognitiveRuntime::new(clock);
        let step = runtime.process_event(&event);
        Ok(evaluate_shadow_step(
            &step,
            runtime.affect_state(),
            &runtime.personality(),
            context,
            &format!("simulation:{}", event.id),
        ))
    }

    pub async fn state(&self, user_id: Uuid) -> anyhow::Result<Option<CognitiveStateView>> {
        Ok(cognitive_user_state::Entity::find_by_id(user_id)
            .one(&self.db)
            .await?
            .map(state_view))
    }

    pub async fn events(
        &self,
        user_id: Uuid,
        cursor: Option<&str>,
        limit: Option<u64>,
    ) -> anyhow::Result<CursorPage<CognitiveEventView>> {
        let before = decode_cursor(cursor)?;
        let limit = limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, MAX_PAGE_LIMIT);
        let mut query = cognitive_event::Entity::find()
            .filter(cognitive_event::Column::UserId.eq(user_id))
            .order_by_desc(cognitive_event::Column::EventSeq);
        if let Some(before) = before {
            query = query.filter(cognitive_event::Column::EventSeq.lt(before));
        }
        let mut rows = query.limit(limit + 1).all(&self.db).await?;
        let has_more = rows.len() as u64 > limit;
        rows.truncate(limit as usize);
        let sequences = rows.iter().map(|row| row.event_seq).collect::<Vec<_>>();
        let inference_by_sequence = if sequences.is_empty() {
            BTreeMap::new()
        } else {
            cognitive_event_affect_inference::Entity::find()
                .filter(cognitive_event_affect_inference::Column::UserId.eq(user_id))
                .filter(cognitive_event_affect_inference::Column::EventSeq.is_in(sequences))
                .all(&self.db)
                .await?
                .into_iter()
                .map(|inference| (inference.event_seq, inference))
                .collect::<BTreeMap<_, _>>()
        };
        let next_cursor = has_more
            .then(|| rows.last().map(|row| encode_cursor(row.event_seq)))
            .flatten();
        Ok(CursorPage {
            items: rows
                .into_iter()
                .map(|event| {
                    let inference = inference_by_sequence.get(&event.event_seq);
                    event_view(event, inference)
                })
                .collect(),
            next_cursor,
            has_more,
        })
    }

    pub async fn thoughts(
        &self,
        user_id: Uuid,
        cursor: Option<&str>,
        limit: Option<u64>,
    ) -> anyhow::Result<CursorPage<CognitiveThoughtView>> {
        let before = decode_cursor(cursor)?;
        let limit = limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, MAX_PAGE_LIMIT);
        let mut query = cognitive_thought::Entity::find()
            .filter(cognitive_thought::Column::UserId.eq(user_id))
            .order_by_desc(cognitive_thought::Column::SourceEventSeq);
        if let Some(before) = before {
            query = query.filter(cognitive_thought::Column::SourceEventSeq.lt(before));
        }
        let mut rows = query.limit(limit + 1).all(&self.db).await?;
        let has_more = rows.len() as u64 > limit;
        rows.truncate(limit as usize);
        let next_cursor = has_more
            .then(|| rows.last().map(|row| encode_cursor(row.source_event_seq)))
            .flatten();
        Ok(CursorPage {
            items: rows.into_iter().map(thought_view).collect(),
            next_cursor,
            has_more,
        })
    }

    pub async fn decisions(
        &self,
        user_id: Uuid,
        cursor: Option<&str>,
        limit: Option<u64>,
    ) -> anyhow::Result<CursorPage<InitiativeDecisionView>> {
        let before = decode_cursor(cursor)?;
        let limit = limit.unwrap_or(DEFAULT_PAGE_LIMIT).clamp(1, MAX_PAGE_LIMIT);
        let mut query = initiative_decision::Entity::find()
            .filter(initiative_decision::Column::UserId.eq(user_id))
            .order_by_desc(initiative_decision::Column::SourceEventSeq);
        if let Some(before) = before {
            query = query.filter(initiative_decision::Column::SourceEventSeq.lt(before));
        }
        let mut rows = query.limit(limit + 1).all(&self.db).await?;
        let has_more = rows.len() as u64 > limit;
        rows.truncate(limit as usize);
        let next_cursor = has_more
            .then(|| rows.last().map(|row| encode_cursor(row.source_event_seq)))
            .flatten();
        let deliveries = deliveries_by_source_sequence(
            &self.db,
            user_id,
            rows.iter().map(|row| row.source_event_seq).collect(),
        )
        .await?;
        let generations = generations_by_source_sequence(
            &self.db,
            user_id,
            rows.iter().map(|row| row.source_event_seq).collect(),
        )
        .await?;
        let voice_deliveries = voice_deliveries_by_source_sequence(
            &self.db,
            user_id,
            rows.iter().map(|row| row.source_event_seq).collect(),
        )
        .await?;
        Ok(CursorPage {
            items: rows
                .into_iter()
                .map(|row| {
                    let delivery = deliveries.get(&row.source_event_seq).cloned();
                    let generation = generations.get(&row.source_event_seq).cloned();
                    let voice_delivery = voice_deliveries.get(&row.source_event_seq).cloned();
                    decision_view(row, generation, delivery, voice_delivery)
                })
                .collect(),
            next_cursor,
            has_more,
        })
    }

    pub async fn decision(
        &self,
        user_id: Uuid,
        decision_id: &str,
    ) -> anyhow::Result<Option<InitiativeDecisionView>> {
        let Some(row) = initiative_decision::Entity::find()
            .filter(initiative_decision::Column::UserId.eq(user_id))
            .filter(initiative_decision::Column::DecisionId.eq(decision_id))
            .one(&self.db)
            .await?
        else {
            return Ok(None);
        };
        let delivery = initiative_delivery::Entity::find()
            .filter(initiative_delivery::Column::UserId.eq(user_id))
            .filter(initiative_delivery::Column::DecisionId.eq(decision_id))
            .one(&self.db)
            .await?
            .map(delivery_view);
        let generation = initiative_opening_generation::Entity::find()
            .filter(initiative_opening_generation::Column::UserId.eq(user_id))
            .filter(initiative_opening_generation::Column::DecisionId.eq(decision_id))
            .one(&self.db)
            .await?
            .map(generation_view);
        let voice_delivery = initiative_voice_delivery::Entity::find()
            .filter(initiative_voice_delivery::Column::UserId.eq(user_id))
            .filter(initiative_voice_delivery::Column::DecisionId.eq(decision_id))
            .one(&self.db)
            .await?
            .map(voice_delivery_view);
        Ok(Some(decision_view(
            row,
            generation,
            delivery,
            voice_delivery,
        )))
    }

    pub async fn delivery_for_decision(
        &self,
        user_id: Uuid,
        decision_id: &str,
    ) -> anyhow::Result<Option<InitiativeDeliveryView>> {
        Ok(initiative_delivery::Entity::find()
            .filter(initiative_delivery::Column::UserId.eq(user_id))
            .filter(initiative_delivery::Column::DecisionId.eq(decision_id))
            .one(&self.db)
            .await?
            .map(delivery_view))
    }

    pub async fn voice_delivery_for_decision(
        &self,
        user_id: Uuid,
        decision_id: &str,
    ) -> anyhow::Result<Option<InitiativeVoiceDeliveryView>> {
        Ok(initiative_voice_delivery::Entity::find()
            .filter(initiative_voice_delivery::Column::UserId.eq(user_id))
            .filter(initiative_voice_delivery::Column::DecisionId.eq(decision_id))
            .one(&self.db)
            .await?
            .map(voice_delivery_view))
    }

    pub async fn observation_outcome(
        &self,
        user_id: Uuid,
        event_seq: i64,
    ) -> anyhow::Result<Option<AffectiveObservationOutcome>> {
        let Some(event) = cognitive_event::Entity::find_by_id((user_id, event_seq))
            .one(&self.db)
            .await?
        else {
            return Ok(None);
        };
        if !is_personality_lab_runtime_event(&event) {
            return Ok(None);
        }
        let inference = cognitive_event_affect_inference::Entity::find_by_id((user_id, event_seq))
            .one(&self.db)
            .await?;
        let decision = initiative_decision::Entity::find_by_id((user_id, event_seq))
            .one(&self.db)
            .await?;
        let generation = initiative_opening_generation::Entity::find()
            .filter(initiative_opening_generation::Column::UserId.eq(user_id))
            .filter(initiative_opening_generation::Column::SourceEventSeq.eq(event_seq))
            .one(&self.db)
            .await?
            .map(generation_view);
        let delivery = initiative_delivery::Entity::find()
            .filter(initiative_delivery::Column::UserId.eq(user_id))
            .filter(initiative_delivery::Column::SourceEventSeq.eq(event_seq))
            .one(&self.db)
            .await?
            .map(delivery_view);
        let voice_delivery = initiative_voice_delivery::Entity::find()
            .filter(initiative_voice_delivery::Column::UserId.eq(user_id))
            .filter(initiative_voice_delivery::Column::SourceEventSeq.eq(event_seq))
            .one(&self.db)
            .await?
            .map(voice_delivery_view);
        Ok(Some(AffectiveObservationOutcome {
            event: event_view(event, inference.as_ref()),
            decision: decision.map(|decision| {
                decision_view(
                    decision,
                    generation,
                    delivery.clone(),
                    voice_delivery.clone(),
                )
            }),
            delivery,
            voice_delivery,
        }))
    }

    pub async fn record_feedback(
        &self,
        input: ShadowFeedbackInput,
    ) -> anyhow::Result<InitiativeFeedbackView> {
        record_feedback(
            &self.db,
            self.text_affect_inference.as_ref(),
            self.initiative_opening_generator.as_ref(),
            self.initiative_voice_dispatcher.as_ref(),
            input,
        )
        .await
    }
}

pub async fn enqueue_user_turn(
    db: &DatabaseConnection,
    input: ShadowUserTurnInput,
) -> anyhow::Result<EnqueuedCognitiveEvent> {
    let text = input.text.trim();
    anyhow::ensure!(!text.is_empty(), "shadow user turn text cannot be empty");
    anyhow::ensure!(
        !input.channel_id.trim().is_empty(),
        "shadow user turn channel_id cannot be empty"
    );
    let idempotency_key = format!(
        "conversation_user_input:v1:{}:{}",
        input.session_id, input.turn_id
    );
    let event_id = idempotency_key.clone();
    let fingerprint = user_turn_fingerprint(&input, text, COGNITION_SEMANTIC_INPUT_VERSION);
    let received_at = Utc::now();
    let mut context = InitiativeContext::available(received_at);
    context.active_web_session = input.channel_id == "web";
    context.fresh_presence = true;
    // The formal Chat pipeline has already persisted and shown its assistant reply before the
    // shadow event is enqueued. Keep the semantic evidence and Thought inspectable, but never let
    // this asynchronous evaluation become a duplicate second reply.
    context.episode_already_addressed = true;
    let semantic_context =
        semantic_context_for_enqueued_turn(db, &input, text, received_at).await?;
    let payload = json!({
        "text": text,
        "session_id": input.session_id,
        "turn_id": input.turn_id,
        "semantic_context": semantic_context.descriptor,
    });
    enqueue_event(
        db,
        NewCognitiveEvent {
            user_id: input.user_id,
            event_id,
            idempotency_key,
            request_fingerprint: fingerprint,
            session_id: Some(input.session_id),
            turn_id: Some(input.turn_id),
            channel_id: Some(input.channel_id),
            kind: "dialogue.user_text".to_string(),
            actor: "user".to_string(),
            origin: "user_input".to_string(),
            source_id: Some("conversation_pipeline".to_string()),
            occurred_at: input.occurred_at,
            received_at,
            confidence: 1.0,
            payload,
            evidence_refs: json!([]),
            initiative_context: serde_json::to_value(context)?,
            config_version: COGNITION_SEMANTIC_INPUT_VERSION.to_string(),
            rule_visible: true,
        },
    )
    .await
}

pub async fn enqueue_web_observation(
    db: &DatabaseConnection,
    input: AffectiveObservationInput,
) -> anyhow::Result<EnqueuedCognitiveEvent> {
    let idempotency_key = input.idempotency_key.trim();
    let text = input.text.trim();
    anyhow::ensure!(
        !idempotency_key.is_empty(),
        "affective observation idempotency_key cannot be empty"
    );
    anyhow::ensure!(
        !text.is_empty(),
        "affective observation text cannot be empty"
    );

    let scoped_idempotency_key = format!("web_affective_observation:v1:{idempotency_key}");
    let event_identity = sha256_hex(
        format!(
            "project-alia:web-affective-observation:v1\0{}\0{}",
            input.user_id, idempotency_key
        )
        .as_bytes(),
    );
    let event_id = format!("web-affective-observation:{event_identity}");
    let request_fingerprint = sha256_hex(
        format!(
            "project-alia:web-affective-observation-request:v1\0{}\0{}\0{}\0{}",
            input.user_id, idempotency_key, text, COGNITION_SEMANTIC_INPUT_VERSION
        )
        .as_bytes(),
    );
    let semantic_context = SemanticContextDescriptor {
        refs: Vec::new(),
        fingerprint: observation_context_fingerprint(input.user_id, &event_id, text),
    };
    let received_at = Utc::now();
    let mut context = InitiativeContext::available(received_at);
    context.active_web_session = true;
    context.fresh_presence = true;
    // This is a new independent Lab observation, not a Conversation turn that already received
    // an assistant answer. It may therefore produce an immediate deterministic initiative.
    context.episode_already_addressed = false;
    let payload = json!({
        "text": text,
        "observation": {
            "kind": "current_user_utterance",
            "observation_provenance": OPERATOR_SIMULATION_PROVENANCE,
            "source_id": PERSONALITY_LAB_SOURCE_ID,
            "delivery_trigger": AUTOMATIC_DELIVERY_KIND,
        },
        "semantic_context": semantic_context,
    });
    enqueue_event(
        db,
        NewCognitiveEvent {
            user_id: input.user_id,
            event_id,
            idempotency_key: scoped_idempotency_key,
            request_fingerprint,
            session_id: None,
            turn_id: None,
            channel_id: Some(WEB_CHANNEL_ID.to_string()),
            kind: "dialogue.user_text".to_string(),
            // Actor/origin retain the semantic user-text contract. Fixed source and payload
            // provenance make it impossible to mistake this Lab simulation for a natural Chat
            // turn or a physical observation.
            actor: "user".to_string(),
            origin: "user_input".to_string(),
            source_id: Some(PERSONALITY_LAB_SOURCE_ID.to_string()),
            occurred_at: input.occurred_at,
            received_at,
            confidence: 1.0,
            payload,
            evidence_refs: json!([
                "provenance:operator_simulation",
                "source:personality_lab_web"
            ]),
            initiative_context: serde_json::to_value(context)?,
            config_version: COGNITION_SEMANTIC_INPUT_VERSION.to_string(),
            rule_visible: true,
        },
    )
    .await
}

pub async fn enqueue_contextual_observation(
    db: &DatabaseConnection,
    input: ContextualObservationInput,
) -> anyhow::Result<EnqueuedCognitiveEvent> {
    let idempotency_key = input.idempotency_key.trim();
    anyhow::ensure!(
        !idempotency_key.is_empty(),
        "contextual observation idempotency_key cannot be empty"
    );
    let observation_json = serde_json::to_string(&input.observation)?;
    let mut fingerprint_context = input.context.clone();
    fingerprint_context.now = DateTime::<Utc>::UNIX_EPOCH;
    fingerprint_context.opportunity = None;
    fingerprint_context.contact_gap = None;
    let scoped_idempotency_key = format!("web_contextual_observation:v1:{idempotency_key}");
    let identity = sha256_hex(
        format!(
            "project-alia:web-contextual-observation:v1\0{}\0{}",
            input.user_id, idempotency_key
        )
        .as_bytes(),
    );
    let event_id = format!("web-contextual-observation:{identity}");
    let request_fingerprint = sha256_hex(
        format!(
            "project-alia:web-contextual-observation-request:v1\0{}\0{}\0{}\0{}",
            input.user_id,
            idempotency_key,
            observation_json,
            serde_json::to_string(&fingerprint_context)?
        )
        .as_bytes(),
    );
    let received_at = Utc::now();
    let mut context = input.context;
    context.now = received_at;
    context.opportunity = None;
    if let Some(gap_seconds) = input.observation.contact_gap_seconds {
        context.contact_gap = Some(crate::initiative::ContactGapSnapshot {
            gap_seconds: gap_seconds.max(0),
            observed_at: input.occurred_at,
        });
    }
    let observation_kind = enum_string(&input.observation.kind);
    let payload = json!({
        "contextual_observation": input.observation,
        "observation": {
            "kind": observation_kind.clone(),
            "observation_provenance": OPERATOR_SIMULATION_PROVENANCE,
            "source_id": PERSONALITY_LAB_SOURCE_ID,
            "delivery_trigger": "held_until_opportunity",
        }
    });
    enqueue_event(
        db,
        NewCognitiveEvent {
            user_id: input.user_id,
            event_id,
            idempotency_key: scoped_idempotency_key,
            request_fingerprint,
            session_id: None,
            turn_id: None,
            channel_id: Some(WEB_CHANNEL_ID.to_string()),
            kind: "context.observed".to_string(),
            actor: "environment".to_string(),
            origin: "simulation".to_string(),
            source_id: Some(PERSONALITY_LAB_SOURCE_ID.to_string()),
            occurred_at: input.occurred_at,
            received_at,
            confidence: 1.0,
            payload,
            evidence_refs: json!([
                "provenance:operator_simulation",
                "source:personality_lab_web",
                format!("context:{observation_kind}")
            ]),
            initiative_context: serde_json::to_value(context)?,
            config_version: crate::cognition::COGNITION_CONTEXT_INPUT_VERSION.to_string(),
            rule_visible: true,
        },
    )
    .await
}

pub async fn enqueue_initiative_opportunity(
    db: &DatabaseConnection,
    input: InitiativeOpportunityInput,
) -> anyhow::Result<EnqueuedCognitiveEvent> {
    let idempotency_key = input.idempotency_key.trim();
    anyhow::ensure!(
        !idempotency_key.is_empty(),
        "initiative opportunity idempotency_key cannot be empty"
    );
    let opportunity_json = serde_json::to_string(&input.opportunity)?;
    let mut fingerprint_context = input.context.clone();
    fingerprint_context.now = DateTime::<Utc>::UNIX_EPOCH;
    fingerprint_context.opportunity = None;
    let scoped_idempotency_key = format!("web_initiative_opportunity:v1:{idempotency_key}");
    let identity = sha256_hex(
        format!(
            "project-alia:web-initiative-opportunity:v1\0{}\0{}",
            input.user_id, idempotency_key
        )
        .as_bytes(),
    );
    let event_id = format!("web-initiative-opportunity:{identity}");
    let request_fingerprint = sha256_hex(
        format!(
            "project-alia:web-initiative-opportunity-request:v1\0{}\0{}\0{}\0{}",
            input.user_id,
            idempotency_key,
            opportunity_json,
            serde_json::to_string(&fingerprint_context)?
        )
        .as_bytes(),
    );
    let received_at = Utc::now();
    let opportunity_kind = enum_string(&input.opportunity.kind);
    let mut context = input.context;
    context.now = received_at;
    context.opportunity = Some(crate::initiative::OpportunitySnapshot {
        kind: opportunity_kind.clone(),
        event_id: event_id.clone(),
        occurred_at: input.occurred_at,
    });
    let payload = json!({
        "social_opportunity": input.opportunity,
        "observation": {
            "kind": "social_opportunity",
            "observation_provenance": OPERATOR_SIMULATION_PROVENANCE,
            "source_id": PERSONALITY_LAB_SOURCE_ID,
            "delivery_trigger": AUTOMATIC_DELIVERY_KIND,
        }
    });
    enqueue_event(
        db,
        NewCognitiveEvent {
            user_id: input.user_id,
            event_id,
            idempotency_key: scoped_idempotency_key,
            request_fingerprint,
            session_id: None,
            turn_id: None,
            channel_id: Some(WEB_CHANNEL_ID.to_string()),
            kind: "social.opportunity".to_string(),
            actor: "environment".to_string(),
            origin: "simulation".to_string(),
            source_id: Some(PERSONALITY_LAB_SOURCE_ID.to_string()),
            occurred_at: input.occurred_at,
            received_at,
            confidence: 1.0,
            payload,
            evidence_refs: json!([
                "provenance:operator_simulation",
                "source:personality_lab_web",
                format!("opportunity:{opportunity_kind}")
            ]),
            initiative_context: serde_json::to_value(context)?,
            config_version: crate::cognition::COGNITION_CONTEXT_INPUT_VERSION.to_string(),
            rule_visible: true,
        },
    )
    .await
}

fn observation_context_fingerprint(user_id: Uuid, event_id: &str, text: &str) -> String {
    sha256_hex(
        format!(
            "affective-observation:semantic-context:v1\0{user_id}\0{event_id}\0{}",
            text.trim()
        )
        .as_bytes(),
    )
}

async fn semantic_context_for_enqueued_turn(
    db: &DatabaseConnection,
    input: &ShadowUserTurnInput,
    current_text: &str,
    received_at: DateTime<Utc>,
) -> anyhow::Result<SemanticContextBundle> {
    let mut messages = chat_message::Entity::find()
        .filter(chat_message::Column::SessionId.eq(input.session_id))
        .filter(chat_message::Column::CreatedAt.lte(received_at))
        .order_by_desc(chat_message::Column::CreatedAt)
        .order_by_desc(chat_message::Column::Id)
        .limit((MAX_RECENT_TURNS + 2) as u64)
        .all(db)
        .await?;
    messages.reverse();

    // `enqueue_user_turn` runs after the current user and assistant messages have been persisted.
    // Locate the current user message and take only the bounded history before it. The assistant
    // reply after that message must not become evidence for interpreting the message that caused
    // it. If a non-database ConversationBackend is active, no matching row is expected and the
    // semantic evaluator intentionally receives only the current utterance.
    let current_index = messages
        .iter()
        .enumerate()
        .rfind(|(index, message)| {
            let at_current_tail = *index + 1 == messages.len()
                || (*index + 2 == messages.len() && messages[*index + 1].role == "assistant");
            message.role == "user"
                && message.content.trim() == current_text
                && message.created_at.with_timezone(&Utc) >= input.occurred_at
                && at_current_tail
        })
        .map(|(index, _)| index);
    let selected = current_index
        .map(|index| {
            let start = index.saturating_sub(MAX_RECENT_TURNS);
            &messages[start..index]
        })
        .unwrap_or(&[]);
    let selected = selected
        .iter()
        .filter(|message| matches!(message.role.as_str(), "user" | "assistant"))
        .map(|message| SemanticContextMessage {
            reference: format!("chat_message:{}", message.id),
            role: message.role.clone(),
            content: message.content.clone(),
        })
        .collect::<Vec<_>>();
    let descriptor = SemanticContextDescriptor {
        refs: selected
            .iter()
            .map(|message| message.reference.clone())
            .collect(),
        fingerprint: semantic_context_fingerprint(input, current_text, &selected),
    };
    Ok(SemanticContextBundle {
        descriptor,
        messages: selected,
    })
}

fn semantic_context_fingerprint(
    input: &ShadowUserTurnInput,
    current_text: &str,
    messages: &[SemanticContextMessage],
) -> String {
    let mut input_bytes = format!(
        "affective-shadow:semantic-context:v1\0{}\0{}\0{}\0{}",
        input.user_id,
        input.session_id,
        input.turn_id,
        current_text.trim()
    )
    .into_bytes();
    for message in messages {
        input_bytes.extend_from_slice(b"\0");
        input_bytes.extend_from_slice(message.reference.as_bytes());
        input_bytes.extend_from_slice(b"\0");
        input_bytes.extend_from_slice(message.role.as_bytes());
        input_bytes.extend_from_slice(b"\0");
        input_bytes.extend_from_slice(message.content.as_bytes());
    }
    sha256_hex(&input_bytes)
}

async fn semantic_context_for_persisted_event<C>(
    db: &C,
    event: &cognitive_event::Model,
) -> anyhow::Result<SemanticContextBundle>
where
    C: ConnectionTrait,
{
    let descriptor = serde_json::from_value::<SemanticContextDescriptor>(
        event
            .payload
            .get("semantic_context")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("semantic context descriptor is missing"))?,
    )?;
    anyhow::ensure!(
        descriptor.fingerprint.len() == 64,
        "semantic context fingerprint is invalid"
    );
    let text = event
        .payload
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("semantic user text is missing"))?;
    if is_personality_lab_observation(event) {
        anyhow::ensure!(
            descriptor.refs.is_empty(),
            "affective observation semantic context must not contain conversation references"
        );
        let actual_fingerprint =
            observation_context_fingerprint(event.user_id, &event.event_id, text);
        anyhow::ensure!(
            actual_fingerprint == descriptor.fingerprint,
            "affective observation semantic context fingerprint does not match its immutable event"
        );
        return Ok(SemanticContextBundle {
            descriptor,
            messages: Vec::new(),
        });
    }
    let session_id = event
        .session_id
        .ok_or_else(|| anyhow::anyhow!("semantic user event session_id is missing"))?;
    let turn_id = event
        .turn_id
        .ok_or_else(|| anyhow::anyhow!("semantic user event turn_id is missing"))?;

    let mut ids = Vec::with_capacity(descriptor.refs.len());
    for reference in &descriptor.refs {
        let raw = reference
            .strip_prefix("chat_message:")
            .ok_or_else(|| anyhow::anyhow!("semantic context reference is invalid"))?;
        ids.push(
            Uuid::parse_str(raw)
                .map_err(|_| anyhow::anyhow!("semantic context reference is invalid"))?,
        );
    }
    anyhow::ensure!(
        ids.len() <= MAX_RECENT_TURNS,
        "semantic context exceeds the bounded message limit"
    );
    let rows = if ids.is_empty() {
        Vec::new()
    } else {
        chat_message::Entity::find()
            .filter(chat_message::Column::Id.is_in(ids.clone()))
            .filter(chat_message::Column::SessionId.eq(session_id))
            .all(db)
            .await?
    };
    let by_id = rows
        .into_iter()
        .map(|message| (message.id, message))
        .collect::<BTreeMap<_, _>>();
    let mut messages = Vec::with_capacity(ids.len());
    for (reference, id) in descriptor.refs.iter().zip(ids) {
        let message = by_id
            .get(&id)
            .ok_or_else(|| anyhow::anyhow!("semantic context message is unavailable"))?;
        anyhow::ensure!(
            matches!(message.role.as_str(), "user" | "assistant"),
            "semantic context message role is invalid"
        );
        messages.push(SemanticContextMessage {
            reference: reference.clone(),
            role: message.role.clone(),
            content: message.content.clone(),
        });
    }
    let input = ShadowUserTurnInput {
        user_id: event.user_id,
        session_id,
        turn_id,
        channel_id: event.channel_id.clone().unwrap_or_default(),
        text: text.to_string(),
        occurred_at: event.occurred_at.with_timezone(&Utc),
    };
    let actual_fingerprint = semantic_context_fingerprint(&input, text, &messages);
    anyhow::ensure!(
        actual_fingerprint == descriptor.fingerprint,
        "semantic context fingerprint does not match its immutable event descriptor"
    );
    Ok(SemanticContextBundle {
        descriptor,
        messages,
    })
}

struct NewCognitiveEvent {
    user_id: Uuid,
    event_id: String,
    idempotency_key: String,
    request_fingerprint: String,
    session_id: Option<Uuid>,
    turn_id: Option<Uuid>,
    channel_id: Option<String>,
    kind: String,
    actor: String,
    origin: String,
    source_id: Option<String>,
    occurred_at: DateTime<Utc>,
    received_at: DateTime<Utc>,
    confidence: f32,
    payload: Value,
    evidence_refs: Value,
    initiative_context: Value,
    config_version: String,
    rule_visible: bool,
}

async fn enqueue_event(
    db: &DatabaseConnection,
    event: NewCognitiveEvent,
) -> anyhow::Result<EnqueuedCognitiveEvent> {
    let transaction = db.begin().await?;
    ensure_and_lock_stream(&transaction, event.user_id).await?;
    if let Some(existing) = cognitive_event::Entity::find()
        .filter(cognitive_event::Column::UserId.eq(event.user_id))
        .filter(cognitive_event::Column::IdempotencyKey.eq(&event.idempotency_key))
        .one(&transaction)
        .await?
    {
        anyhow::ensure!(
            existing.request_fingerprint == event.request_fingerprint,
            "cognitive event idempotency key was reused with different content"
        );
        transaction.commit().await?;
        return Ok(EnqueuedCognitiveEvent {
            user_id: existing.user_id,
            event_seq: existing.event_seq,
            event_id: existing.event_id,
            idempotency_key: existing.idempotency_key,
            reused: true,
            received_at: existing.received_at.with_timezone(&Utc),
        });
    }

    let stream = cognitive_user_stream::Entity::find_by_id(event.user_id)
        .one(&transaction)
        .await?
        .ok_or_else(|| anyhow::anyhow!("cognitive user stream disappeared while locked"))?;
    let event_seq = stream.next_event_seq;
    let now = Utc::now();
    cognitive_event::ActiveModel {
        user_id: Set(event.user_id),
        event_seq: Set(event_seq),
        event_id: Set(event.event_id.clone()),
        idempotency_key: Set(event.idempotency_key.clone()),
        request_fingerprint: Set(event.request_fingerprint),
        session_id: Set(event.session_id),
        turn_id: Set(event.turn_id),
        channel_id: Set(event.channel_id),
        kind: Set(event.kind),
        actor: Set(event.actor),
        origin: Set(event.origin),
        source_id: Set(event.source_id),
        occurred_at: Set(event.occurred_at.into()),
        received_at: Set(event.received_at.into()),
        confidence: Set(event.confidence),
        payload: Set(event.payload),
        evidence_refs: Set(event.evidence_refs),
        initiative_context: Set(event.initiative_context),
        config_version: Set(event.config_version),
        rule_visible: Set(event.rule_visible),
        status: Set("pending".to_string()),
        rejection_reason: Set(None),
        created_at: Set(now.into()),
        processed_at: Set(None),
    }
    .insert(&transaction)
    .await?;
    let mut stream: cognitive_user_stream::ActiveModel = stream.into();
    stream.next_event_seq = Set(event_seq.saturating_add(1));
    stream.updated_at = Set(now.into());
    stream.update(&transaction).await?;
    transaction.commit().await?;
    Ok(EnqueuedCognitiveEvent {
        user_id: event.user_id,
        event_seq,
        event_id: event.event_id,
        idempotency_key: event.idempotency_key,
        reused: false,
        received_at: event.received_at,
    })
}

async fn ensure_and_lock_stream(
    transaction: &DatabaseTransaction,
    user_id: Uuid,
) -> anyhow::Result<()> {
    transaction
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO cognitive_user_streams (user_id) VALUES ($1::uuid) ON CONFLICT (user_id) DO NOTHING",
            vec![user_id.to_string().into()],
        ))
        .await?;
    transaction
        .query_one(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT next_event_seq FROM cognitive_user_streams WHERE user_id = $1::uuid FOR UPDATE",
            vec![user_id.to_string().into()],
        ))
        .await?
        .ok_or_else(|| anyhow::anyhow!("failed to lock cognitive user stream"))?;
    Ok(())
}

fn user_turn_fingerprint(
    input: &ShadowUserTurnInput,
    canonical_text: &str,
    config_version: &str,
) -> String {
    sha256_hex(
        format!(
            "affective-shadow:user-turn:v1\0{}\0{}\0{}\0{}\0{}\0{}",
            input.user_id,
            input.session_id,
            input.turn_id,
            input.channel_id.trim(),
            canonical_text,
            config_version
        )
        .as_bytes(),
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn process_user_transaction(
    db: &DatabaseConnection,
    text_affect_inference: Option<&Arc<dyn TextAffectInference>>,
    initiative_opening_generator: Option<&Arc<dyn InitiativeOpeningGenerator>>,
    initiative_voice_dispatcher: Option<&Arc<dyn InitiativeVoiceDispatcher>>,
    user_id: Uuid,
) -> anyhow::Result<usize> {
    let mut processed = 0;
    loop {
        let inference_ready =
            prepare_next_semantic_inference(db, text_affect_inference, user_id).await?;
        let processed_event = if inference_ready {
            process_next_user_event_transaction(db, user_id).await?
        } else {
            false
        };
        if processed_event {
            processed += 1;
        }
        let opening_progress =
            prepare_next_opening_generation(db, initiative_opening_generator, user_id).await?;
        let voice_progress =
            process_next_voice_delivery(db, initiative_voice_dispatcher, user_id).await?;
        if opening_progress == OpeningGenerationProgress::Busy
            || voice_progress == VoiceDeliveryProgress::Busy
        {
            break;
        }
        if !processed_event
            && opening_progress == OpeningGenerationProgress::None
            && voice_progress == VoiceDeliveryProgress::None
        {
            break;
        }
    }
    Ok(processed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpeningGenerationProgress {
    None,
    Busy,
    Completed,
}

struct ClaimedOpeningGeneration {
    generation_id: Uuid,
    user_id: Uuid,
    source_event_seq: i64,
    decision_id: String,
    request_fingerprint: String,
    request: InitiativeOpeningRequest,
}

/// Claims and resolves one already-authorized spoken opening.
///
/// The provider call happens only after the per-user transaction commits. A durable reservation
/// prevents replay, concurrent workers, or the reconcile loop from asking a provider twice for the
/// same decision. An abandoned reservation becomes terminal `interrupted` and is never retried.
async fn prepare_next_opening_generation(
    db: &DatabaseConnection,
    generator: Option<&Arc<dyn InitiativeOpeningGenerator>>,
    user_id: Uuid,
) -> anyhow::Result<OpeningGenerationProgress> {
    let transaction = db.begin().await?;
    ensure_and_lock_stream(&transaction, user_id).await?;
    let Some(decision) = initiative_decision::Entity::find()
        .filter(initiative_decision::Column::UserId.eq(user_id))
        .filter(initiative_decision::Column::Outcome.eq("selected"))
        .filter(
            initiative_decision::Column::ChosenAction
                .is_in(["comfort_statement", "gentle_question"]),
        )
        .filter(initiative_decision::Column::DeliveryStatus.eq("not_attempted"))
        .order_by_asc(initiative_decision::Column::SourceEventSeq)
        .one(&transaction)
        .await?
    else {
        transaction.commit().await?;
        return Ok(OpeningGenerationProgress::None);
    };
    let event = cognitive_event::Entity::find_by_id((user_id, decision.source_event_seq))
        .one(&transaction)
        .await?
        .ok_or_else(|| anyhow::anyhow!("initiative opening decision has no source event"))?;
    if !is_personality_lab_runtime_event(&event) {
        let mut active = decision.into_active_model();
        active.delivery_status = Set("shadow_not_delivered".to_string());
        active.update(&transaction).await?;
        transaction.commit().await?;
        return Ok(OpeningGenerationProgress::Completed);
    }

    if let Some(existing) = initiative_opening_generation::Entity::find()
        .filter(initiative_opening_generation::Column::UserId.eq(user_id))
        .filter(initiative_opening_generation::Column::SourceEventSeq.eq(decision.source_event_seq))
        .one(&transaction)
        .await?
    {
        anyhow::ensure!(
            existing.decision_id == decision.decision_id,
            "initiative opening reservation decision identity mismatch"
        );
        if existing.status == "in_progress" {
            let now = Utc::now();
            let stale_at = existing.started_at.with_timezone(&Utc)
                + Duration::seconds(OPENING_GENERATION_RESERVATION_STALE_SECONDS);
            if now < stale_at {
                transaction.commit().await?;
                return Ok(OpeningGenerationProgress::Busy);
            }
            let updated = initiative_opening_generation::Entity::update_many()
                .col_expr(
                    initiative_opening_generation::Column::Status,
                    Expr::value("interrupted"),
                )
                .col_expr(
                    initiative_opening_generation::Column::LatencyMs,
                    Expr::value(
                        (now - existing.started_at.with_timezone(&Utc))
                            .num_milliseconds()
                            .max(0),
                    ),
                )
                .col_expr(
                    initiative_opening_generation::Column::CompletedAt,
                    Expr::value(Some(now)),
                )
                .filter(
                    initiative_opening_generation::Column::GenerationId.eq(existing.generation_id),
                )
                .filter(initiative_opening_generation::Column::Status.eq("in_progress"))
                .exec(&transaction)
                .await?;
            if updated.rows_affected == 1 {
                tracing::warn!(
                    user_id = %user_id,
                    source_event_seq = decision.source_event_seq,
                    generation_id = %existing.generation_id,
                    "abandoned initiative opening generation marked interrupted; provider will not be called again"
                );
            }
        }
        transaction.commit().await?;
        resolve_terminal_opening_generation(db, user_id, decision.source_event_seq).await?;
        return Ok(OpeningGenerationProgress::Completed);
    }

    let generation_id = deterministic_uuid(
        "project-alia:initiative-opening-generation:v1",
        &format!(
            "{}\0{}\0{}",
            user_id, decision.source_event_seq, decision.decision_id
        ),
    );
    let request = match opening_request_from_decision(user_id, &event, &decision) {
        Ok(request) => request,
        Err(error) => {
            let now = Utc::now();
            initiative_opening_generation::ActiveModel {
                generation_id: Set(generation_id),
                user_id: Set(user_id),
                source_event_seq: Set(decision.source_event_seq),
                decision_id: Set(decision.decision_id.clone()),
                status: Set("invalid_output".to_string()),
                failure_code: Set(Some("request_build_failed".to_string())),
                normalized_generation: Set(None),
                schema_version: Set(INITIATIVE_OPENING_SCHEMA_VERSION.to_string()),
                prompt_version: Set(INITIATIVE_OPENING_PROMPT_VERSION.to_string()),
                profile_id: Set("initiative_opening".to_string()),
                provider_id: Set(None),
                model_version: Set(None),
                generator_version: Set("initiative_opening_request_builder".to_string()),
                latency_ms: Set(Some(0)),
                request_snapshot: Set(json!({
                    "schema_version": INITIATIVE_OPENING_SCHEMA_VERSION,
                    "valid": false,
                })),
                request_fingerprint: Set(sha256_hex(
                    format!(
                        "invalid-opening-request\0{}\0{}\0{}",
                        user_id, decision.source_event_seq, decision.decision_id
                    )
                    .as_bytes(),
                )),
                allowed_grounding_refs: Set(json!([])),
                started_at: Set(now.into()),
                completed_at: Set(Some(now.into())),
                created_at: Set(now.into()),
            }
            .insert(&transaction)
            .await?;
            tracing::warn!(
                user_id = %user_id,
                source_event_seq = decision.source_event_seq,
                error = ?error,
                "initiative opening request could not be built; failing silent"
            );
            transaction.commit().await?;
            resolve_terminal_opening_generation(db, user_id, decision.source_event_seq).await?;
            return Ok(OpeningGenerationProgress::Completed);
        }
    };
    let request_snapshot = serde_json::to_value(&request)?;
    let request_fingerprint = sha256_hex(
        serde_json::to_vec(&json!({
            "schema_version": INITIATIVE_OPENING_SCHEMA_VERSION,
            "prompt_version": INITIATIVE_OPENING_PROMPT_VERSION,
            "request": request_snapshot,
        }))?
        .as_slice(),
    );
    let allowed_grounding_refs = request
        .grounding_facts
        .iter()
        .map(|fact| fact.reference.clone())
        .collect::<Vec<_>>();
    let started_at = Utc::now();
    initiative_opening_generation::ActiveModel {
        generation_id: Set(generation_id),
        user_id: Set(user_id),
        source_event_seq: Set(decision.source_event_seq),
        decision_id: Set(decision.decision_id.clone()),
        status: Set("in_progress".to_string()),
        failure_code: Set(None),
        normalized_generation: Set(None),
        schema_version: Set(INITIATIVE_OPENING_SCHEMA_VERSION.to_string()),
        prompt_version: Set(INITIATIVE_OPENING_PROMPT_VERSION.to_string()),
        profile_id: Set("initiative_opening".to_string()),
        provider_id: Set(None),
        model_version: Set(None),
        generator_version: Set(INITIATIVE_OPENING_GENERATOR_VERSION.to_string()),
        latency_ms: Set(None),
        request_snapshot: Set(request_snapshot),
        request_fingerprint: Set(request_fingerprint.clone()),
        allowed_grounding_refs: Set(serde_json::to_value(allowed_grounding_refs)?),
        started_at: Set(started_at.into()),
        completed_at: Set(None),
        created_at: Set(started_at.into()),
    }
    .insert(&transaction)
    .await?;
    let claimed = ClaimedOpeningGeneration {
        generation_id,
        user_id,
        source_event_seq: decision.source_event_seq,
        decision_id: decision.decision_id,
        request_fingerprint,
        request,
    };
    transaction.commit().await?;

    let outcome = match generator {
        Some(generator) => generator.generate(claimed.request.clone()).await,
        None => unavailable_opening_generation_outcome(),
    };
    finalize_opening_generation(db, &claimed, &outcome).await?;
    resolve_terminal_opening_generation(db, user_id, claimed.source_event_seq).await?;
    Ok(OpeningGenerationProgress::Completed)
}

fn opening_request_from_decision(
    user_id: Uuid,
    event: &cognitive_event::Model,
    decision: &initiative_decision::Model,
) -> anyhow::Result<InitiativeOpeningRequest> {
    let thought: Thought = serde_json::from_value(
        decision
            .thought_snapshot
            .clone()
            .ok_or_else(|| anyhow::anyhow!("selected opening has no Thought snapshot"))?,
    )?;
    anyhow::ensure!(
        decision.thought_id.as_deref() == Some(thought.id.as_str()),
        "selected opening Thought identity mismatch"
    );
    let context: InitiativeContext = serde_json::from_value(decision.context_snapshot.clone())?;
    let action: InitiativeAction =
        serde_json::from_value(Value::String(decision.chosen_action.clone()))?;
    anyhow::ensure!(action.is_spoken(), "selected opening action is not spoken");
    let affect_label = decision
        .decision_snapshot
        .get("record")
        .filter(|record| !record.is_null())
        .cloned()
        .and_then(|record| serde_json::from_value::<DecisionRecord>(record).ok())
        .map(|record| record.user_affect_label);
    let opportunity_kind = context
        .opportunity
        .as_ref()
        .map(|opportunity| opportunity.kind.clone())
        .unwrap_or_else(|| {
            if is_personality_lab_observation(event) {
                "fresh_observation".to_string()
            } else {
                event.kind.clone()
            }
        });
    let mut grounding_facts = vec![InitiativeOpeningGroundingFact {
        // Thought identifiers intentionally carry a complete provenance path and can
        // exceed the bounded model-input token contract. Keep the durable Thought
        // identity on Decision/Generation, while exposing only a stable opaque ref
        // to the replaceable opening generator.
        reference: format!("thought_sha256:{}", sha256_hex(thought.id.as_bytes())),
        summary: thought.content.clone(),
        observed_at: thought.created_at,
        confidence: thought.confidence,
    }];
    if let Some(opportunity) = context.opportunity.as_ref() {
        grounding_facts.push(opportunity_grounding_fact(event, opportunity)?);
    }
    Ok(InitiativeOpeningRequest {
        user_id,
        action,
        initiative_kind: thought.initiative_kind,
        low_intensity: decision.low_intensity,
        thought_summary: thought.content.clone(),
        grounding_facts,
        opportunity_kind,
        recipient: InitiativeOpeningRecipient {
            reachable: context.speech_recipient_reachable(),
            present: context.fresh_presence,
            awake: context.has_fresh_awake_evidence(),
        },
        context: InitiativeOpeningContext {
            active_real_turn: context.active_real_turn,
            active_web_session: context.active_web_session,
            fresh_presence: context.fresh_presence,
            quiet_hours: context.quiet_hours,
        },
        max_questions: if action == InitiativeAction::ComfortStatement {
            0
        } else {
            1
        },
        affect_label,
    })
}

fn opportunity_grounding_fact(
    event: &cognitive_event::Model,
    snapshot: &OpportunitySnapshot,
) -> anyhow::Result<InitiativeOpeningGroundingFact> {
    anyhow::ensure!(
        event.kind == "social.opportunity",
        "opening opportunity snapshot is not backed by a social opportunity event"
    );
    anyhow::ensure!(
        snapshot.event_id == event.event_id,
        "opening opportunity event identity mismatch"
    );
    let observed_at = event.occurred_at.with_timezone(&Utc);
    anyhow::ensure!(
        snapshot.occurred_at == observed_at,
        "opening opportunity occurrence time mismatch"
    );
    let opportunity: SocialOpportunity = serde_json::from_value(
        event
            .payload
            .get("social_opportunity")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("social opportunity payload is missing"))?,
    )?;
    let kind = enum_string(&opportunity.kind);
    anyhow::ensure!(snapshot.kind == kind, "opening opportunity kind mismatch");
    let summary = match opportunity.kind {
        SocialOpportunityKind::ConversationEnded => "真人对话已结束，现在主动开口不会打断用户。",
        SocialOpportunityKind::UserBecameAvailable => {
            "用户现在重新可达，出现了低强度主动开口的机会。"
        }
        SocialOpportunityKind::WebSessionActive => {
            "用户的 Web 会话现在处于活跃状态，出现了低强度主动开口的机会。"
        }
        SocialOpportunityKind::ActivityTransition => {
            "用户的活动状态刚刚发生转换，出现了重新评估主动开口的机会。"
        }
    };
    Ok(InitiativeOpeningGroundingFact {
        reference: format!(
            "opportunity:{kind}:event_sha256:{}",
            sha256_hex(event.event_id.as_bytes())
        ),
        summary: summary.to_string(),
        observed_at,
        confidence: event.confidence,
    })
}

fn unavailable_opening_generation_outcome() -> InitiativeOpeningGenerationOutcome {
    InitiativeOpeningGenerationOutcome {
        status: InitiativeOpeningGenerationStatus::Unavailable,
        failure_code: None,
        utterance: None,
        dialogue_act: None,
        question_count: 0,
        grounding_refs: Vec::new(),
        metadata: InitiativeOpeningGenerationMetadata {
            schema_version: INITIATIVE_OPENING_SCHEMA_VERSION.to_string(),
            prompt_version: INITIATIVE_OPENING_PROMPT_VERSION.to_string(),
            generator: "unconfigured_initiative_opening_generator".to_string(),
            profile: "initiative_opening".to_string(),
            provider: "unconfigured".to_string(),
            model: None,
            latency_ms: 0,
        },
    }
}

fn opening_generation_status_code(status: InitiativeOpeningGenerationStatus) -> &'static str {
    match status {
        InitiativeOpeningGenerationStatus::Generated => "generated",
        InitiativeOpeningGenerationStatus::Abstained => "abstained",
        InitiativeOpeningGenerationStatus::TimedOut => "timed_out",
        InitiativeOpeningGenerationStatus::Unavailable => "unavailable",
        InitiativeOpeningGenerationStatus::InvalidOutput => "invalid_output",
    }
}

async fn finalize_opening_generation(
    db: &DatabaseConnection,
    claimed: &ClaimedOpeningGeneration,
    outcome: &InitiativeOpeningGenerationOutcome,
) -> anyhow::Result<()> {
    let failure_code = match outcome.status {
        InitiativeOpeningGenerationStatus::InvalidOutput => Some(
            outcome
                .failure_code
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "invalid initiative opening outcome is missing its typed failure code"
                    )
                })?
                .code()
                .to_string(),
        ),
        _ => {
            anyhow::ensure!(
                outcome.failure_code.is_none(),
                "non-invalid initiative opening outcome cannot carry a failure code"
            );
            None
        }
    };
    let normalized_generation = matches!(
        outcome.status,
        InitiativeOpeningGenerationStatus::Generated | InitiativeOpeningGenerationStatus::Abstained
    )
    .then(|| serde_json::to_value(outcome))
    .transpose()?;
    let completed_at = Utc::now();
    let updated = initiative_opening_generation::Entity::update_many()
        .col_expr(
            initiative_opening_generation::Column::Status,
            Expr::value(opening_generation_status_code(outcome.status)),
        )
        .col_expr(
            initiative_opening_generation::Column::FailureCode,
            Expr::value(failure_code),
        )
        .col_expr(
            initiative_opening_generation::Column::NormalizedGeneration,
            Expr::value(normalized_generation),
        )
        .col_expr(
            initiative_opening_generation::Column::SchemaVersion,
            Expr::value(outcome.metadata.schema_version.clone()),
        )
        .col_expr(
            initiative_opening_generation::Column::PromptVersion,
            Expr::value(outcome.metadata.prompt_version.clone()),
        )
        .col_expr(
            initiative_opening_generation::Column::ProfileId,
            Expr::value(outcome.metadata.profile.clone()),
        )
        .col_expr(
            initiative_opening_generation::Column::ProviderId,
            Expr::value(Some(outcome.metadata.provider.clone())),
        )
        .col_expr(
            initiative_opening_generation::Column::ModelVersion,
            Expr::value(outcome.metadata.model.clone()),
        )
        .col_expr(
            initiative_opening_generation::Column::GeneratorVersion,
            Expr::value(outcome.metadata.generator.clone()),
        )
        .col_expr(
            initiative_opening_generation::Column::LatencyMs,
            Expr::value(outcome.metadata.latency_ms.min(i64::MAX as u64) as i64),
        )
        .col_expr(
            initiative_opening_generation::Column::CompletedAt,
            Expr::value(Some(completed_at)),
        )
        .filter(initiative_opening_generation::Column::GenerationId.eq(claimed.generation_id))
        .filter(initiative_opening_generation::Column::UserId.eq(claimed.user_id))
        .filter(initiative_opening_generation::Column::SourceEventSeq.eq(claimed.source_event_seq))
        .filter(initiative_opening_generation::Column::DecisionId.eq(&claimed.decision_id))
        .filter(
            initiative_opening_generation::Column::RequestFingerprint
                .eq(&claimed.request_fingerprint),
        )
        .filter(initiative_opening_generation::Column::Status.eq("in_progress"))
        .exec(db)
        .await?;
    if updated.rows_affected == 0 {
        tracing::warn!(
            user_id = %claimed.user_id,
            source_event_seq = claimed.source_event_seq,
            generation_id = %claimed.generation_id,
            "initiative opening generation was already terminal; provider result was discarded"
        );
    }
    Ok(())
}

struct ClaimedSemanticInference {
    user_id: Uuid,
    event_seq: i64,
    context_fingerprint: String,
    request: TextAffectInferenceRequest,
}

/// Ensures the first pending v2 text event has a terminal, immutable semantic inference row.
///
/// Returns `false` only while another task owns a live reservation. Network I/O happens after the
/// per-user stream lock is committed, so no database transaction or cursor lock is held across the
/// provider call.
async fn prepare_next_semantic_inference(
    db: &DatabaseConnection,
    text_affect_inference: Option<&Arc<dyn TextAffectInference>>,
    user_id: Uuid,
) -> anyhow::Result<bool> {
    let transaction = db.begin().await?;
    ensure_and_lock_stream(&transaction, user_id).await?;
    let Some(event) = cognitive_event::Entity::find()
        .filter(cognitive_event::Column::UserId.eq(user_id))
        .filter(cognitive_event::Column::Status.eq("pending"))
        .order_by_asc(cognitive_event::Column::EventSeq)
        .one(&transaction)
        .await?
    else {
        transaction.commit().await?;
        return Ok(true);
    };

    if !event_requires_semantic_inference(&event) {
        if event.kind == "dialogue.user_text"
            && event.actor == "user"
            && event.origin == "user_input"
            && event.config_version == LEGACY_COGNITION_CONFIG_VERSION
        {
            tracing::warn!(
                user_id = %event.user_id,
                event_seq = event.event_seq,
                config_version = %event.config_version,
                "processing legacy pending cognitive text event with the frozen v1 compatibility reducer"
            );
        }
        transaction.commit().await?;
        return Ok(true);
    }

    let descriptor = event
        .payload
        .get("semantic_context")
        .cloned()
        .and_then(|value| serde_json::from_value::<SemanticContextDescriptor>(value).ok());
    let existing =
        cognitive_event_affect_inference::Entity::find_by_id((event.user_id, event.event_seq))
            .one(&transaction)
            .await?;
    if let Some(existing) = existing {
        let descriptor_matches = descriptor.as_ref().is_some_and(|descriptor| {
            descriptor.fingerprint == existing.context_fingerprint
                && serde_json::to_value(&descriptor.refs).ok().as_ref()
                    == Some(&existing.context_refs)
        });
        if !descriptor_matches {
            tracing::error!(
                user_id = %event.user_id,
                event_seq = event.event_seq,
                "semantic inference record does not match the immutable event context descriptor; failing closed"
            );
            if existing.status == "in_progress" {
                let now = Utc::now();
                cognitive_event_affect_inference::Entity::update_many()
                    .col_expr(
                        cognitive_event_affect_inference::Column::Status,
                        Expr::value("invalid_context"),
                    )
                    .col_expr(
                        cognitive_event_affect_inference::Column::LatencyMs,
                        Expr::value(
                            (now - existing.started_at.with_timezone(&Utc))
                                .num_milliseconds()
                                .max(0),
                        ),
                    )
                    .col_expr(
                        cognitive_event_affect_inference::Column::CompletedAt,
                        Expr::value(Some(now)),
                    )
                    .filter(cognitive_event_affect_inference::Column::UserId.eq(event.user_id))
                    .filter(cognitive_event_affect_inference::Column::EventSeq.eq(event.event_seq))
                    .filter(cognitive_event_affect_inference::Column::Status.eq("in_progress"))
                    .exec(&transaction)
                    .await?;
            }
            transaction.commit().await?;
            return Ok(true);
        }
        if existing.status != "in_progress" {
            transaction.commit().await?;
            return Ok(true);
        }
        let now = Utc::now();
        let stale_at = existing.started_at.with_timezone(&Utc)
            + Duration::seconds(INFERENCE_RESERVATION_STALE_SECONDS);
        if now < stale_at {
            transaction.commit().await?;
            return Ok(false);
        }
        let updated = cognitive_event_affect_inference::Entity::update_many()
            .col_expr(
                cognitive_event_affect_inference::Column::Status,
                Expr::value("interrupted"),
            )
            .col_expr(
                cognitive_event_affect_inference::Column::LatencyMs,
                Expr::value(
                    (now - existing.started_at.with_timezone(&Utc))
                        .num_milliseconds()
                        .max(0),
                ),
            )
            .col_expr(
                cognitive_event_affect_inference::Column::CompletedAt,
                Expr::value(Some(now)),
            )
            .filter(cognitive_event_affect_inference::Column::UserId.eq(event.user_id))
            .filter(cognitive_event_affect_inference::Column::EventSeq.eq(event.event_seq))
            .filter(cognitive_event_affect_inference::Column::Status.eq("in_progress"))
            .exec(&transaction)
            .await?;
        if updated.rows_affected == 1 {
            tracing::warn!(
                user_id = %event.user_id,
                event_seq = event.event_seq,
                "abandoned semantic inference reservation marked interrupted; model will not be called again"
            );
        }
        transaction.commit().await?;
        return Ok(true);
    }

    let context = match semantic_context_for_persisted_event(&transaction, &event).await {
        Ok(context) => context,
        Err(error) => {
            let now = Utc::now();
            let descriptor = descriptor.unwrap_or_else(|| SemanticContextDescriptor {
                refs: Vec::new(),
                fingerprint: event.request_fingerprint.clone(),
            });
            cognitive_event_affect_inference::ActiveModel {
                user_id: Set(event.user_id),
                event_seq: Set(event.event_seq),
                status: Set("invalid_context".to_string()),
                normalized_inference: Set(None),
                schema_version: Set(TEXT_AFFECT_INFERENCE_SCHEMA_VERSION.to_string()),
                prompt_version: Set(TEXT_AFFECT_INFERENCE_PROMPT_VERSION.to_string()),
                profile_id: Set("affect_inference".to_string()),
                provider_id: Set(None),
                model_version: Set(None),
                evaluator_version: Set("affective_shadow_context_loader".to_string()),
                latency_ms: Set(Some(0)),
                context_refs: Set(serde_json::to_value(descriptor.refs)?),
                context_fingerprint: Set(descriptor.fingerprint),
                started_at: Set(now.into()),
                completed_at: Set(Some(now.into())),
                created_at: Set(now.into()),
            }
            .insert(&transaction)
            .await?;
            tracing::warn!(
                user_id = %event.user_id,
                event_seq = event.event_seq,
                error = ?error,
                "semantic inference context could not be reconstructed; failing closed"
            );
            transaction.commit().await?;
            return Ok(true);
        }
    };
    let text = event
        .payload
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("semantic user text is missing"))?
        .to_string();
    let request = TextAffectInferenceRequest {
        user_text: text,
        recent_turns: context
            .messages
            .iter()
            .map(|message| TextAffectContextTurn {
                role: match message.role.as_str() {
                    "user" => TextAffectTurnRole::User,
                    "assistant" => TextAffectTurnRole::Assistant,
                    _ => unreachable!("semantic context roles were validated"),
                },
                text: message.content.clone(),
            })
            .collect(),
    };
    let now = Utc::now();
    cognitive_event_affect_inference::ActiveModel {
        user_id: Set(event.user_id),
        event_seq: Set(event.event_seq),
        status: Set("in_progress".to_string()),
        normalized_inference: Set(None),
        schema_version: Set(TEXT_AFFECT_INFERENCE_SCHEMA_VERSION.to_string()),
        prompt_version: Set(TEXT_AFFECT_INFERENCE_PROMPT_VERSION.to_string()),
        profile_id: Set("affect_inference".to_string()),
        provider_id: Set(None),
        model_version: Set(None),
        evaluator_version: Set("text_affect_inference".to_string()),
        latency_ms: Set(None),
        context_refs: Set(serde_json::to_value(&context.descriptor.refs)?),
        context_fingerprint: Set(context.descriptor.fingerprint.clone()),
        started_at: Set(now.into()),
        completed_at: Set(None),
        created_at: Set(now.into()),
    }
    .insert(&transaction)
    .await?;
    let claimed = ClaimedSemanticInference {
        user_id: event.user_id,
        event_seq: event.event_seq,
        context_fingerprint: context.descriptor.fingerprint,
        request,
    };
    transaction.commit().await?;

    let outcome = match text_affect_inference {
        Some(inference) => inference.infer(claimed.request.clone()).await,
        None => unavailable_inference_outcome(),
    };
    finalize_semantic_inference(db, &claimed, &outcome).await?;
    Ok(true)
}

fn unavailable_inference_outcome() -> TextAffectInferenceOutcome {
    TextAffectInferenceOutcome {
        status: TextAffectInferenceStatus::Unavailable,
        subject: crate::text_affect_inference::TextAffectSubject::Unclear,
        speech_act: crate::text_affect_inference::TextAffectSpeechAct::NoAffect,
        candidates: Vec::new(),
        uncertainty: 1.0,
        reason_codes: Vec::new(),
        evidence_spans: Vec::new(),
        metadata: crate::text_affect_inference::TextAffectInferenceMetadata {
            schema_version: TEXT_AFFECT_INFERENCE_SCHEMA_VERSION.to_string(),
            prompt_version: TEXT_AFFECT_INFERENCE_PROMPT_VERSION.to_string(),
            evaluator: "text_affect_inference".to_string(),
            profile: "affect_inference".to_string(),
            provider: "unconfigured".to_string(),
            model: None,
            latency_ms: 0,
        },
    }
}

async fn finalize_semantic_inference(
    db: &DatabaseConnection,
    claimed: &ClaimedSemanticInference,
    outcome: &TextAffectInferenceOutcome,
) -> anyhow::Result<()> {
    let status = match outcome.status {
        TextAffectInferenceStatus::Inferred => "inferred",
        TextAffectInferenceStatus::NoEvidence => "no_evidence",
        TextAffectInferenceStatus::TimedOut => "timed_out",
        TextAffectInferenceStatus::InvalidOutput => "invalid_output",
        TextAffectInferenceStatus::Unavailable => "unavailable",
    };
    let normalized = if outcome.status.is_completed() {
        // Exact evidence spans are useful in the immediate Lab response but duplicate source
        // conversation text. Durable replay needs only the validated claims and metadata.
        let mut durable_outcome = outcome.clone();
        durable_outcome.evidence_spans.clear();
        Some(serde_json::to_value(durable_outcome)?)
    } else {
        None
    };
    let completed_at = Utc::now();
    let latency_ms = outcome.metadata.latency_ms.min(i64::MAX as u64) as i64;
    let updated = cognitive_event_affect_inference::Entity::update_many()
        .col_expr(
            cognitive_event_affect_inference::Column::Status,
            Expr::value(status),
        )
        .col_expr(
            cognitive_event_affect_inference::Column::NormalizedInference,
            Expr::value(normalized),
        )
        .col_expr(
            cognitive_event_affect_inference::Column::SchemaVersion,
            Expr::value(outcome.metadata.schema_version.clone()),
        )
        .col_expr(
            cognitive_event_affect_inference::Column::PromptVersion,
            Expr::value(outcome.metadata.prompt_version.clone()),
        )
        .col_expr(
            cognitive_event_affect_inference::Column::ProfileId,
            Expr::value(outcome.metadata.profile.clone()),
        )
        .col_expr(
            cognitive_event_affect_inference::Column::ProviderId,
            Expr::value(Some(outcome.metadata.provider.clone())),
        )
        .col_expr(
            cognitive_event_affect_inference::Column::ModelVersion,
            Expr::value(outcome.metadata.model.clone()),
        )
        .col_expr(
            cognitive_event_affect_inference::Column::EvaluatorVersion,
            Expr::value(outcome.metadata.evaluator.clone()),
        )
        .col_expr(
            cognitive_event_affect_inference::Column::LatencyMs,
            Expr::value(latency_ms),
        )
        .col_expr(
            cognitive_event_affect_inference::Column::CompletedAt,
            Expr::value(Some(completed_at)),
        )
        .filter(cognitive_event_affect_inference::Column::UserId.eq(claimed.user_id))
        .filter(cognitive_event_affect_inference::Column::EventSeq.eq(claimed.event_seq))
        .filter(cognitive_event_affect_inference::Column::Status.eq("in_progress"))
        .filter(
            cognitive_event_affect_inference::Column::ContextFingerprint
                .eq(&claimed.context_fingerprint),
        )
        .exec(db)
        .await?;
    if updated.rows_affected == 0 {
        tracing::warn!(
            user_id = %claimed.user_id,
            event_seq = claimed.event_seq,
            "semantic inference reservation was already terminal; provider result discarded without overwriting replay evidence"
        );
    }
    Ok(())
}

fn event_requires_semantic_inference(event: &cognitive_event::Model) -> bool {
    event.kind == "dialogue.user_text"
        && event.actor == "user"
        && event.origin == "user_input"
        && event.config_version == COGNITION_SEMANTIC_INPUT_VERSION
}

fn is_personality_lab_observation(event: &cognitive_event::Model) -> bool {
    event.kind == "dialogue.user_text"
        && event.config_version == COGNITION_SEMANTIC_INPUT_VERSION
        && is_personality_lab_runtime_event(event)
        && event
            .payload
            .pointer("/observation/delivery_trigger")
            .and_then(Value::as_str)
            == Some(AUTOMATIC_DELIVERY_KIND)
}

fn is_personality_lab_runtime_event(event: &cognitive_event::Model) -> bool {
    event.source_id.as_deref() == Some(PERSONALITY_LAB_SOURCE_ID)
        && event.channel_id.as_deref() == Some(WEB_CHANNEL_ID)
        && event.session_id.is_none()
        && event.turn_id.is_none()
        && event
            .payload
            .pointer("/observation/observation_provenance")
            .and_then(Value::as_str)
            == Some(OPERATOR_SIMULATION_PROVENANCE)
        && matches!(
            event
                .payload
                .pointer("/observation/delivery_trigger")
                .and_then(Value::as_str),
            Some(AUTOMATIC_DELIVERY_KIND | "held_until_opportunity")
        )
}

fn is_observation_evaluator_version(version: &str) -> bool {
    matches!(
        version,
        LEGACY_OBSERVATION_EVALUATOR_VERSION | OBSERVATION_EVALUATOR_VERSION
    )
}

fn is_active_observation_driven_evaluator_version(version: &str) -> bool {
    is_observation_evaluator_version(version) || version == CONTEXTUAL_OPPORTUNITY_EVALUATOR_VERSION
}

fn validated_persisted_outcome(
    event: &cognitive_event::Model,
    inference: &cognitive_event_affect_inference::Model,
) -> Option<TextAffectInferenceOutcome> {
    if !matches!(inference.status.as_str(), "inferred" | "no_evidence") {
        return None;
    }
    let descriptor = event
        .payload
        .get("semantic_context")
        .cloned()
        .and_then(|value| serde_json::from_value::<SemanticContextDescriptor>(value).ok());
    let descriptor_matches = descriptor.as_ref().is_some_and(|descriptor| {
        descriptor.fingerprint == inference.context_fingerprint
            && serde_json::to_value(&descriptor.refs).ok().as_ref() == Some(&inference.context_refs)
    });
    let outcome = inference
        .normalized_inference
        .clone()
        .and_then(|value| serde_json::from_value::<TextAffectInferenceOutcome>(value).ok());
    let metadata_matches = outcome.as_ref().is_some_and(|outcome| {
        outcome.status.is_completed()
            && matches!(
                (inference.status.as_str(), outcome.status),
                ("inferred", TextAffectInferenceStatus::Inferred)
                    | ("no_evidence", TextAffectInferenceStatus::NoEvidence)
            )
            && outcome.metadata.schema_version == inference.schema_version
            && outcome.metadata.prompt_version == inference.prompt_version
            && outcome.metadata.profile == inference.profile_id
            && Some(outcome.metadata.provider.as_str()) == inference.provider_id.as_deref()
            && outcome.metadata.model == inference.model_version
            && outcome.metadata.evaluator == inference.evaluator_version
            && i64::try_from(outcome.metadata.latency_ms).ok() == inference.latency_ms
    });
    if !descriptor_matches || !metadata_matches {
        tracing::error!(
            user_id = %event.user_id,
            event_seq = event.event_seq,
            descriptor_matches,
            metadata_matches,
            "persisted semantic inference failed integrity validation; replay is fail-closed"
        );
        return None;
    }
    outcome
}

async fn process_next_user_event_transaction(
    db: &DatabaseConnection,
    user_id: Uuid,
) -> anyhow::Result<bool> {
    let transaction = db.begin().await?;
    ensure_and_lock_stream(&transaction, user_id).await?;
    let events = cognitive_event::Entity::find()
        .filter(cognitive_event::Column::UserId.eq(user_id))
        .order_by_asc(cognitive_event::Column::EventSeq)
        .all(&transaction)
        .await?;
    if !events.iter().any(|event| event.status == "pending") {
        transaction.commit().await?;
        return Ok(false);
    }
    let first_pending = events
        .iter()
        .find(|event| event.status == "pending")
        .expect("a pending event was just observed");
    if event_requires_semantic_inference(first_pending) {
        let inference = cognitive_event_affect_inference::Entity::find_by_id((
            first_pending.user_id,
            first_pending.event_seq,
        ))
        .one(&transaction)
        .await?;
        if inference
            .as_ref()
            .is_none_or(|inference| inference.status == "in_progress")
        {
            // A concurrent worker may have advanced the stream after this task prepared the prior
            // event. Never process a v2 text event until its own reservation is terminal.
            transaction.commit().await?;
            return Ok(false);
        }
    }

    let persisted_state = cognitive_user_state::Entity::find_by_id(user_id)
        .one(&transaction)
        .await?;
    let snapshot_time = persisted_state
        .as_ref()
        .map(|state| state.updated_at.with_timezone(&Utc))
        .or_else(|| {
            events
                .first()
                .map(|event| event.received_at.with_timezone(&Utc))
        })
        .unwrap_or_else(Utc::now);
    let clock = FixedClock::new(snapshot_time);
    let restored = persisted_state.as_ref().and_then(|state| {
        serde_json::from_value::<CognitiveRuntimeSnapshot>(state.runtime_snapshot.clone())
            .ok()
            .and_then(|snapshot| {
                CognitiveRuntime::from_snapshot(Arc::new(clock.clone()), snapshot).ok()
            })
            .map(|runtime| (runtime, state.last_processed_event_seq, state.version))
    });
    let using_snapshot = restored.is_some();
    let replay_time = events
        .first()
        .map(|event| event.received_at.with_timezone(&Utc))
        .unwrap_or(snapshot_time);
    let (mut runtime, prior_cursor, mut state_version, mut effective_time) =
        restored.map_or_else(
            || {
                if persisted_state.is_some() {
                    tracing::warn!(
                        user_id = %user_id,
                        "cognitive runtime snapshot is unavailable or incompatible; replaying durable stream"
                    );
                }
                clock.set(replay_time);
                (CognitiveRuntime::new(clock.clone()), 0, 0, replay_time)
            },
            |(runtime, cursor, version)| (runtime, cursor, version, snapshot_time),
        );
    let mut event_sequences = BTreeMap::new();
    for event in &events {
        event_sequences.insert(event.event_id.clone(), event.event_seq);
        if event_requires_semantic_inference(event) {
            // Derived semantic events are replayed from their write-once inference row but share
            // the source raw event's durable sequence and foreign-key identity.
            event_sequences.insert(
                format!("semantic-affect:{}", event.event_id),
                event.event_seq,
            );
        }
    }
    let mut last_processed_event_seq = prior_cursor;
    let mut processed_pending = false;
    let mut completed_expression: Option<(String, DateTime<Utc>)> = None;
    let mut state_config_version = persisted_state
        .as_ref()
        .map(|state| state.config_version.clone())
        .unwrap_or_else(|| LEGACY_COGNITION_CONFIG_VERSION.to_string());

    for persisted in &events {
        if using_snapshot && persisted.event_seq <= prior_cursor {
            continue;
        }
        let transition_version = state_version.saturating_add(1);
        last_processed_event_seq = persisted.event_seq;
        if persisted.status == "pending" {
            state_config_version = persisted.config_version.clone();
        }
        if persisted.status == "rejected" {
            state_version = transition_version;
            continue;
        }
        let received_at = persisted.received_at.with_timezone(&Utc);
        if received_at > effective_time {
            effective_time = received_at;
        }
        clock.set(effective_time);
        let pending_context = if persisted.status == "pending" {
            match serde_json::from_value::<InitiativeContext>(persisted.initiative_context.clone())
            {
                Ok(mut context) => {
                    context.now = effective_time;
                    Some(context)
                }
                Err(_) => {
                    reject_event(
                        &transaction,
                        persisted.clone(),
                        "invalid_initiative_context",
                        effective_time,
                    )
                    .await?;
                    state_version = transition_version;
                    processed_pending = true;
                    break;
                }
            }
        } else {
            None
        };
        let event = match cognitive_event_from_model(persisted) {
            Ok(event) => event,
            Err(_) if persisted.status == "pending" => {
                reject_event(
                    &transaction,
                    persisted.clone(),
                    "invalid_cognitive_event",
                    effective_time,
                )
                .await?;
                state_version = transition_version;
                processed_pending = true;
                break;
            }
            Err(error) => return Err(error),
        };
        let semantic_inference = if event_requires_semantic_inference(persisted) {
            cognitive_event_affect_inference::Entity::find_by_id((
                persisted.user_id,
                persisted.event_seq,
            ))
            .one(&transaction)
            .await?
        } else {
            None
        };
        let mut step = runtime.process_event(&event);
        if let Some(outcome) = semantic_inference
            .as_ref()
            .and_then(|inference| validated_persisted_outcome(persisted, inference))
            && let Some(semantic_event) = semantic_affect_event(&event, &outcome)
        {
            event_sequences.insert(semantic_event.id.clone(), persisted.event_seq);
            step = runtime.process_event(&semantic_event);
        }

        if event.social_opportunity_payload().is_some()
            && let Some(thought) = runtime
                .latest_held_contextual_thought(effective_time)
                .cloned()
        {
            step.thought = Some(thought);
            step.ignored_reason = None;
        }

        if persisted.status != "pending" {
            state_version = transition_version;
            continue;
        }
        if event.kind == "feedback.wrong_inference" && step.ignored_reason.is_some() {
            reject_event(
                &transaction,
                persisted.clone(),
                step.ignored_reason
                    .as_deref()
                    .unwrap_or("wrong_inference_rejected"),
                effective_time,
            )
            .await?;
            state_version = transition_version;
            processed_pending = true;
            break;
        }

        let evaluation_step = if event.kind == "feedback.wrong_inference" {
            let mut corrected = step.clone();
            if let Some(target) = event.wrong_inference_feedback() {
                corrected.thought = runtime
                    .thoughts()
                    .iter()
                    .find(|thought| thought.source_estimate_ids.contains(&target.estimate_id))
                    .cloned();
            }
            corrected
        } else {
            step.clone()
        };
        let mut context = pending_context.expect("pending event context was validated");
        if is_personality_lab_runtime_event(persisted)
            && let Some(episode_id) = evaluation_step
                .user_affect_estimate
                .as_ref()
                .map(|estimate| estimate.episode_id.as_str())
                .or_else(|| {
                    evaluation_step
                        .thought
                        .as_ref()
                        .and_then(|thought| thought.episode_id.as_deref())
                })
        {
            // Existing completed receipts are evidence for a hard duplicate stop. This query never
            // creates a candidate and therefore cannot turn passage of time into initiative.
            context.duplicate_episode = initiative_delivery::Entity::find()
                .filter(initiative_delivery::Column::UserId.eq(user_id))
                .filter(initiative_delivery::Column::EpisodeId.eq(episode_id))
                .filter(initiative_delivery::Column::Channel.eq(WEB_CHANNEL_ID))
                .one(&transaction)
                .await?
                .is_some();
        }
        let evaluation_identity = format!("{}:{}", user_id, persisted.event_seq);
        let mut evaluation = if event.contextual_observation_payload().is_some() {
            evaluate_held_contextual_step(
                &evaluation_step,
                runtime.affect_state(),
                context,
                &evaluation_identity,
            )
        } else if event.social_opportunity_payload().is_some() {
            evaluate_contextual_opportunity(
                &evaluation_step,
                runtime.affect_state(),
                context,
                &evaluation_identity,
            )
        } else {
            evaluate_shadow_step(
                &evaluation_step,
                runtime.affect_state(),
                &runtime.personality(),
                context,
                &evaluation_identity,
            )
        };
        if is_personality_lab_runtime_event(persisted)
            && evaluation.decision.record.as_ref().is_some_and(|record| {
                record.outcome == DecisionOutcome::Selected && record.chosen_action.is_spoken()
            })
            && let Some(repetition_basis) =
                recent_affective_care_basis(&transaction, user_id, persisted, &evaluation).await?
        {
            let mut restrained_context = evaluation.context.clone();
            restrained_context.recent_affective_care = true;
            restrained_context.repetition = 1.0;
            restrained_context.repetition_basis = Some(repetition_basis);
            evaluation = evaluate_shadow_step(
                &evaluation_step,
                runtime.affect_state(),
                &runtime.personality(),
                restrained_context,
                &evaluation_identity,
            );
            anyhow::ensure!(
                evaluation.decision.chosen_action == "remain_silent"
                    && evaluation.decision.outcome == "blocked"
                    && evaluation.decision.reason_code == "hard_stop:recent_affective_care",
                "recent affective care gate did not produce its terminal hard stop"
            );
        }
        if is_personality_lab_runtime_event(persisted) {
            // A deterministic expression remains available to pure preview/simulation callers,
            // but a formal runtime opening must be generated and frozen by the configured
            // provider-neutral opening generator after this transaction commits.
            evaluation.decision.would_expression = None;
        }
        let delivered_at = persist_candidate_and_decision(
            &transaction,
            user_id,
            persisted,
            transition_version,
            &evaluation,
            semantic_inference.as_ref(),
            effective_time,
        )
        .await?;
        if let Some(delivered_at) = delivered_at
            && let Some(thought) = evaluation_step.thought.as_ref()
        {
            anyhow::ensure!(
                runtime.mark_thought_expressed(&thought.id),
                "delivered initiative thought is missing from cognitive runtime"
            );
            completed_expression = Some((thought.id.clone(), delivered_at));
        }
        if event.kind == "feedback.wrong_inference" {
            persist_feedback(&transaction, persisted, &event, &runtime, effective_time).await?;
        }
        mark_event_processed(&transaction, persisted.clone(), effective_time).await?;
        state_version = transition_version;
        processed_pending = true;
        break;
    }

    anyhow::ensure!(
        processed_pending,
        "pending cognitive event is not reachable from the durable state cursor"
    );

    persist_thoughts(
        &transaction,
        user_id,
        runtime.thoughts(),
        &event_sequences,
        state_version,
        effective_time,
        completed_expression.as_ref(),
    )
    .await?;
    persist_runtime_state(
        &transaction,
        user_id,
        &runtime,
        state_version,
        last_processed_event_seq,
        &state_config_version,
        effective_time,
    )
    .await?;
    transaction.commit().await?;
    Ok(true)
}

fn evaluate_shadow_step(
    step: &CognitiveStep,
    affect: &AliaAffectState,
    personality: &PersonalityTraits,
    context: InitiativeContext,
    identity: &str,
) -> ShadowEvaluation {
    let (candidates, decision) = match (&step.user_affect_estimate, &step.thought) {
        (Some(estimate), Some(thought)) => {
            let candidates = generate_affective_support_candidates(thought, personality);
            let record = InitiativeArbiter.decide(estimate, affect, thought, &context, &candidates);
            let would_expression = (record.outcome == DecisionOutcome::Selected
                && record.chosen_action != InitiativeAction::RemainSilent)
                .then(|| render_deterministic_expression(&record));
            let decision = ShadowDecision {
                id: record.id.clone(),
                chosen_action: enum_string(&record.chosen_action),
                outcome: enum_string(&record.outcome),
                reason: enum_string(&record.reason),
                reason_code: record.reason_code.clone(),
                confidence: estimate
                    .top_candidate()
                    .map(|candidate| candidate.probability)
                    .unwrap_or(0.0),
                utility: record.score.utility,
                low_intensity: record.low_intensity,
                score: serde_json::to_value(record.score).unwrap_or_else(|_| json!({})),
                would_expression,
                record: Some(record),
            };
            (candidates, decision)
        }
        (Some(estimate), None) => (
            Vec::new(),
            explicit_silent_decision(
                identity,
                "no_grounded_thought",
                estimate
                    .top_candidate()
                    .map(|candidate| candidate.probability)
                    .unwrap_or(0.0),
            ),
        ),
        (None, _) => (
            Vec::new(),
            explicit_silent_decision(identity, "no_affect_estimate", 0.0),
        ),
    };
    ShadowEvaluation {
        step: step.clone(),
        candidates,
        decision,
        context,
    }
}

fn evaluate_held_contextual_step(
    step: &CognitiveStep,
    _affect: &AliaAffectState,
    context: InitiativeContext,
    identity: &str,
) -> ShadowEvaluation {
    let confidence = step
        .thought
        .as_ref()
        .map_or(0.0, |thought| thought.confidence);
    let reason_code = match step.ignored_reason.as_deref() {
        Some("direct_user_address_is_reactive") => "restraint:direct_user_address_is_reactive",
        Some("no_grounded_contextual_thought") => "restraint:no_grounded_contextual_thought",
        _ => "restraint:awaiting_opportunity",
    };
    let decision = contextual_terminal_decision(identity, reason_code, "silent", confidence);
    ShadowEvaluation {
        step: step.clone(),
        candidates: Vec::new(),
        decision,
        context,
    }
}

fn evaluate_contextual_opportunity(
    step: &CognitiveStep,
    affect: &AliaAffectState,
    context: InitiativeContext,
    identity: &str,
) -> ShadowEvaluation {
    let Some(thought) = step.thought.as_ref() else {
        return ShadowEvaluation {
            step: step.clone(),
            candidates: Vec::new(),
            decision: contextual_terminal_decision(
                identity,
                "restraint:no_held_thought",
                "silent",
                0.0,
            ),
            context,
        };
    };
    let episode_id = thought
        .episode_id
        .clone()
        .unwrap_or_else(|| format!("contextual-episode:{}", thought.id));
    let candidate = Candidate {
        id: format!("candidate:{identity}:gentle_question"),
        episode_id,
        thought_id: thought.id.clone(),
        action: InitiativeAction::GentleQuestion,
        motive_strength: thought.expression_motivation,
        source_numeric_inputs_valid: true,
    };
    let score = score_candidate(&candidate, thought.confidence, affect, thought, &context);
    let terminal = if context.explicit_boundary {
        Some(("hard_stop:explicit_boundary", "blocked"))
    } else if context.master_mute {
        Some(("hard_stop:master_mute", "blocked"))
    } else if context.active_real_turn {
        Some(("hard_stop:active_real_turn", "blocked"))
    } else if !context.evidence_valid
        || thought.status != crate::cognition::ThoughtStatus::Held
        || thought.expires_at < context.now
        || !thought.is_grounded()
    {
        Some(("hard_stop:invalid_or_expired_evidence", "blocked"))
    } else if context.duplicate_episode {
        Some(("hard_stop:duplicate_episode", "blocked"))
    } else if !context.channel_available {
        Some(("hard_stop:channel_unavailable", "blocked"))
    } else if !context.hardware_safe {
        Some(("hard_stop:hardware_unsafe", "blocked"))
    } else if context.quiet_hours && !context.has_fresh_awake_evidence() {
        Some(("restraint:quiet_hours_without_awake_evidence", "silent"))
    } else if !context.speech_recipient_reachable() {
        Some(("restraint:recipient_unavailable", "silent"))
    } else if score.utility < crate::initiative::SPOKEN_SUPPORT_UTILITY {
        Some(("restraint:utility_below_expression_threshold", "silent"))
    } else {
        None
    };
    let decision = if let Some((reason_code, outcome)) = terminal {
        let mut decision =
            contextual_terminal_decision(identity, reason_code, outcome, thought.confidence);
        decision.score = serde_json::to_value(score).unwrap_or_else(|_| json!({}));
        decision.utility = score.utility;
        decision
    } else {
        let reason_code = match thought.initiative_kind {
            ThoughtInitiativeKind::SocialCheckIn => "selected:social_check_in",
            ThoughtInitiativeKind::ContextualCare => "selected:contextual_care",
            ThoughtInitiativeKind::AffectiveSupport => "selected:contextual_support",
        };
        ShadowDecision {
            id: format!(
                "contextual-decision:{}",
                sha256_hex(format!("{identity}\0{}\0{reason_code}", thought.id).as_bytes())
            ),
            chosen_action: "gentle_question".to_string(),
            outcome: "selected".to_string(),
            reason: reason_code.to_string(),
            reason_code: reason_code.to_string(),
            confidence: thought.confidence,
            utility: score.utility,
            low_intensity: true,
            score: serde_json::to_value(score).unwrap_or_else(|_| json!({})),
            would_expression: None,
            record: None,
        }
    };
    ShadowEvaluation {
        step: step.clone(),
        candidates: vec![candidate],
        decision,
        context,
    }
}

fn contextual_terminal_decision(
    identity: &str,
    reason_code: &str,
    outcome: &str,
    confidence: f32,
) -> ShadowDecision {
    let mut decision = explicit_silent_decision(identity, reason_code, confidence);
    decision.outcome = outcome.to_string();
    decision.reason = reason_code.to_string();
    decision.reason_code = reason_code.to_string();
    decision
}

fn explicit_silent_decision(identity: &str, reason: &str, confidence: f32) -> ShadowDecision {
    let score = ScoreComponents {
        weights: ScoreWeights::default(),
        motive_strength: 0.0,
        hypothesis_confidence: confidence,
        care_drive: 0.0,
        urgency: 0.0,
        novelty: 0.0,
        social_opening: 0.0,
        relationship_fit: 0.0,
        interruption_risk: 0.0,
        repetition: 0.0,
        recent_correction: 0.0,
        interaction_load: 0.0,
        evidence_conflict: 0.0,
        modality_cost: 0.0,
        positive: 0.0,
        penalty: 0.0,
        utility: 0.0,
    };
    ShadowDecision {
        id: format!(
            "shadow-decision:{}",
            sha256_hex(format!("{identity}\0{reason}").as_bytes())
        ),
        chosen_action: "remain_silent".to_string(),
        outcome: "silent".to_string(),
        reason: reason.to_string(),
        reason_code: format!("shadow:{reason}"),
        confidence,
        utility: 0.0,
        low_intensity: false,
        score: serde_json::to_value(score).unwrap_or_else(|_| json!({})),
        would_expression: None,
        record: None,
    }
}

fn affective_care_family(label: crate::cognition::UserAffectLabel) -> Option<&'static str> {
    matches!(
        label,
        crate::cognition::UserAffectLabel::Sadness
            | crate::cognition::UserAffectLabel::Anxiety
            | crate::cognition::UserAffectLabel::Frustration
            | crate::cognition::UserAffectLabel::Fatigue
    )
    .then_some(RECENT_AFFECTIVE_CARE_FAMILY)
}

async fn recent_affective_care_basis(
    transaction: &DatabaseTransaction,
    user_id: Uuid,
    event: &cognitive_event::Model,
    tentative: &ShadowEvaluation,
) -> anyhow::Result<Option<RepetitionBasis>> {
    let current_record = tentative
        .decision
        .record
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("spoken observation decision has no decision record"))?;
    anyhow::ensure!(
        current_record.outcome == DecisionOutcome::Selected
            && current_record.chosen_action.is_spoken(),
        "recent affective care lookup requires an otherwise-spoken decision"
    );
    let current_care_family = affective_care_family(current_record.user_affect_label)
        .ok_or_else(|| anyhow::anyhow!("spoken affective support has no negative care family"))?;
    let current_received_at = event.received_at.with_timezone(&Utc);

    let prior_deliveries = initiative_delivery::Entity::find()
        .filter(initiative_delivery::Column::UserId.eq(user_id))
        .filter(initiative_delivery::Column::SourceEventSeq.lt(event.event_seq))
        .filter(initiative_delivery::Column::DeliveryKind.eq(AUTOMATIC_DELIVERY_KIND))
        .filter(initiative_delivery::Column::Channel.eq(WEB_CHANNEL_ID))
        .filter(initiative_delivery::Column::Status.eq("completed"))
        .order_by_desc(initiative_delivery::Column::SourceEventSeq)
        .all(transaction)
        .await?;

    for delivery in prior_deliveries {
        let prior_event = cognitive_event::Entity::find_by_id((user_id, delivery.source_event_seq))
            .one(transaction)
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "completed affective delivery {} has no source event",
                    delivery.delivery_id
                )
            })?;
        // Contextual/social openings share the completed Web receipt table but are not evidence
        // for the inferred-negative-care cadence family.
        if !is_personality_lab_observation(&prior_event) {
            continue;
        }
        anyhow::ensure!(
            prior_event.status == "processed"
                && prior_event.config_version == COGNITION_SEMANTIC_INPUT_VERSION,
            "completed affective delivery {} has an invalid source event",
            delivery.delivery_id
        );
        let raw_age = current_received_at
            .signed_duration_since(prior_event.received_at.with_timezone(&Utc))
            .num_seconds();
        let age_seconds = raw_age.max(0);
        if age_seconds >= RECENT_AFFECTIVE_CARE_WINDOW_SECONDS {
            continue;
        }

        let prior_decision =
            initiative_decision::Entity::find_by_id((user_id, delivery.source_event_seq))
                .one(transaction)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "completed affective delivery {} has no decision",
                        delivery.delivery_id
                    )
                })?;
        anyhow::ensure!(
            prior_decision.decision_id == delivery.decision_id
                && prior_decision.episode_id.as_deref() == Some(delivery.episode_id.as_str())
                && prior_decision.chosen_action == delivery.action
                && prior_decision.outcome == "selected"
                && prior_decision.delivery_attempted
                && prior_decision.delivery_status == "web_chat_persisted"
                && is_observation_evaluator_version(&prior_decision.evaluator_version),
            "completed affective delivery {} does not match its decision",
            delivery.delivery_id
        );
        let prior_record_value = prior_decision
            .decision_snapshot
            .get("record")
            .filter(|value| !value.is_null())
            .cloned()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "completed affective delivery {} has no decision record snapshot",
                    delivery.delivery_id
                )
            })?;
        let prior_record: DecisionRecord = serde_json::from_value(prior_record_value)?;
        anyhow::ensure!(
            prior_record.id == delivery.decision_id
                && prior_record.episode_id == delivery.episode_id
                && prior_record.outcome == DecisionOutcome::Selected
                && prior_record.chosen_action.is_spoken()
                && enum_string(&prior_record.chosen_action) == delivery.action
                && prior_decision.thought_id.as_deref() == Some(prior_record.thought_id.as_str()),
            "completed affective delivery {} has an inconsistent decision record",
            delivery.delivery_id
        );
        let prior_message = chat_message::Entity::find_by_id(delivery.message_id)
            .one(transaction)
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "completed affective delivery {} has no persisted message",
                    delivery.delivery_id
                )
            })?;
        anyhow::ensure!(
            prior_message.session_id == delivery.conversation_id
                && prior_message.role == "assistant"
                && sha256_hex(prior_message.content.as_bytes()) == delivery.content_fingerprint,
            "completed affective delivery {} has an inconsistent persisted message",
            delivery.delivery_id
        );
        let prior_thought =
            cognitive_thought::Entity::find_by_id((user_id, prior_record.thought_id.clone()))
                .one(transaction)
                .await?
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "completed affective delivery {} has no persisted thought",
                        delivery.delivery_id
                    )
                })?;
        let earliest_completed_at = earliest_completed_delivery_for_thought(
            transaction,
            user_id,
            &prior_thought.thought_id,
        )
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "completed affective delivery {} has no completed receipt for its thought",
                delivery.delivery_id
            )
        })?;
        anyhow::ensure!(
            prior_thought.source_event_seq == delivery.source_event_seq
                && prior_thought.episode_id.as_deref() == Some(prior_record.episode_id.as_str())
                && prior_thought.status == "expressed"
                && prior_thought
                    .expressed_at
                    .as_ref()
                    .is_some_and(|expressed_at| {
                        expressed_at.with_timezone(&Utc) == earliest_completed_at
                    }),
            "completed affective delivery {} has an inconsistent persisted thought",
            delivery.delivery_id
        );

        let same_care_family = affective_care_family(prior_record.user_affect_label)
            .is_some_and(|family| family == current_care_family);
        // Generated openings are intentionally variable. Cadence is decided before generation,
        // so it is grounded in the care family rather than a guessed/hard-coded future sentence.
        let same_content = false;
        if same_care_family {
            return Ok(Some(RepetitionBasis {
                policy_version: RECENT_AFFECTIVE_CARE_POLICY_VERSION.to_string(),
                window_seconds: RECENT_AFFECTIVE_CARE_WINDOW_SECONDS,
                care_family: current_care_family.to_string(),
                matched_delivery_id: delivery.delivery_id.to_string(),
                matched_source_event_seq: delivery.source_event_seq,
                matched_decision_id: delivery.decision_id,
                matched_thought_id: prior_thought.thought_id,
                matched_message_id: delivery.message_id.to_string(),
                prior_completed_at: delivery.completed_at.with_timezone(&Utc),
                prior_source_event_received_at: prior_event.received_at.with_timezone(&Utc),
                current_event_received_at: current_received_at,
                age_seconds,
                same_care_family,
                same_content,
                deferred_delivery: false,
            }));
        }
    }

    Ok(None)
}

async fn persist_candidate_and_decision(
    transaction: &DatabaseTransaction,
    user_id: Uuid,
    event: &cognitive_event::Model,
    state_version: i64,
    evaluation: &ShadowEvaluation,
    semantic_inference: Option<&cognitive_event_affect_inference::Model>,
    evaluated_at: DateTime<Utc>,
) -> anyhow::Result<Option<DateTime<Utc>>> {
    if initiative_candidate::Entity::find_by_id((user_id, event.event_seq))
        .one(transaction)
        .await?
        .is_some()
    {
        return Ok(initiative_delivery::Entity::find()
            .filter(initiative_delivery::Column::UserId.eq(user_id))
            .filter(initiative_delivery::Column::SourceEventSeq.eq(event.event_seq))
            .one(transaction)
            .await?
            .map(|delivery| delivery.completed_at.with_timezone(&Utc)));
    }
    let candidate_set_id = format!("candidate-set:{}:{}", user_id, event.event_seq);
    let dedupe_key = format!("shadow-evaluation:v2:{}:{}", user_id, event.event_seq);
    let estimate = evaluation.step.user_affect_estimate.as_ref();
    let thought = evaluation.step.thought.as_ref();
    let episode_id = estimate
        .map(|estimate| estimate.episode_id.clone())
        .or_else(|| thought.and_then(|thought| thought.episode_id.clone()));
    initiative_candidate::ActiveModel {
        user_id: Set(user_id),
        source_event_seq: Set(event.event_seq),
        candidate_set_id: Set(candidate_set_id.clone()),
        dedupe_key: Set(dedupe_key),
        estimate_id: Set(estimate.map(|estimate| estimate.id.clone())),
        episode_id: Set(episode_id.clone()),
        thought_id: Set(thought.map(|thought| thought.id.clone())),
        status: Set("decided".to_string()),
        candidates: Set(serde_json::to_value(&evaluation.candidates)?),
        context_snapshot: Set(serde_json::to_value(&evaluation.context)?),
        lease_owner: Set(format!("shadow-reducer:{}", event.event_seq)),
        lease_acquired_at: Set(evaluated_at.into()),
        lease_until: Set((evaluated_at + Duration::seconds(CANDIDATE_LEASE_SECONDS)).into()),
        expires_at: Set(thought.map(|thought| thought.expires_at.into())),
        config_version: Set(event.config_version.clone()),
        created_at: Set(evaluated_at.into()),
        decided_at: Set(evaluated_at.into()),
    }
    .insert(transaction)
    .await?;
    initiative_decision::ActiveModel {
        user_id: Set(user_id),
        source_event_seq: Set(event.event_seq),
        generation_id: Set(None),
        decision_id: Set(evaluation.decision.id.clone()),
        candidate_set_id: Set(candidate_set_id),
        estimate_id: Set(estimate.map(|estimate| estimate.id.clone())),
        estimate_fingerprint: Set(estimate.map(|estimate| estimate.estimate_fingerprint.clone())),
        episode_id: Set(episode_id),
        thought_id: Set(thought.map(|thought| thought.id.clone())),
        chosen_action: Set(evaluation.decision.chosen_action.clone()),
        outcome: Set(evaluation.decision.outcome.clone()),
        reason: Set(evaluation.decision.reason.clone()),
        reason_code: Set(evaluation.decision.reason_code.clone()),
        confidence: Set(evaluation.decision.confidence),
        utility: Set(evaluation.decision.utility),
        low_intensity: Set(evaluation.decision.low_intensity),
        score_snapshot: Set(evaluation.decision.score.clone()),
        estimate_snapshot: Set(estimate.map(serde_json::to_value).transpose()?),
        affect_snapshot: Set(serde_json::to_value(&evaluation.step.affect_state)?),
        thought_snapshot: Set(thought.map(serde_json::to_value).transpose()?),
        context_snapshot: Set(serde_json::to_value(&evaluation.context)?),
        candidates_snapshot: Set(serde_json::to_value(&evaluation.candidates)?),
        decision_snapshot: Set(serde_json::to_value(&evaluation.decision)?),
        delivery_attempted: Set(false),
        delivery_status: Set(if is_personality_lab_runtime_event(event) {
            "not_attempted".to_string()
        } else {
            "shadow_not_delivered".to_string()
        }),
        state_version: Set(state_version),
        config_version: Set(event.config_version.clone()),
        evaluator_version: Set(if event.config_version
            == crate::cognition::COGNITION_CONTEXT_INPUT_VERSION
        {
            CONTEXTUAL_OPPORTUNITY_EVALUATOR_VERSION.to_string()
        } else if is_personality_lab_observation(event) {
            OBSERVATION_EVALUATOR_VERSION.to_string()
        } else {
            SHADOW_EVALUATOR_VERSION.to_string()
        }),
        model_version: Set(semantic_inference.and_then(|inference| inference.model_version.clone())),
        prompt_version: Set(semantic_inference.map(|inference| inference.prompt_version.clone())),
        evaluated_at: Set(evaluated_at.into()),
        created_at: Set(evaluated_at.into()),
    }
    .insert(transaction)
    .await?;
    Ok(None)
}

async fn resolve_terminal_opening_generation(
    db: &DatabaseConnection,
    user_id: Uuid,
    source_event_seq: i64,
) -> anyhow::Result<()> {
    let transaction = db.begin().await?;
    ensure_and_lock_stream(&transaction, user_id).await?;
    let generation = initiative_opening_generation::Entity::find()
        .filter(initiative_opening_generation::Column::UserId.eq(user_id))
        .filter(initiative_opening_generation::Column::SourceEventSeq.eq(source_event_seq))
        .one(&transaction)
        .await?
        .ok_or_else(|| anyhow::anyhow!("initiative opening generation disappeared"))?;
    if generation.status == "in_progress" {
        transaction.commit().await?;
        return Ok(());
    }
    let decision = initiative_decision::Entity::find_by_id((user_id, source_event_seq))
        .one(&transaction)
        .await?
        .ok_or_else(|| anyhow::anyhow!("initiative opening generation has no decision"))?;
    anyhow::ensure!(
        generation.decision_id == decision.decision_id,
        "initiative opening generation does not match its decision"
    );
    if let Some(existing_delivery) = initiative_delivery::Entity::find()
        .filter(initiative_delivery::Column::UserId.eq(user_id))
        .filter(initiative_delivery::Column::SourceEventSeq.eq(source_event_seq))
        .one(&transaction)
        .await?
    {
        anyhow::ensure!(
            existing_delivery.generation_id == Some(generation.generation_id)
                && existing_delivery.decision_id == decision.decision_id,
            "completed initiative delivery does not match its frozen generation"
        );
        transaction.commit().await?;
        return Ok(());
    }

    if generation.status != "generated" {
        let mut active = decision.into_active_model();
        active.generation_id = Set(Some(generation.generation_id));
        active.delivery_attempted = Set(false);
        active.delivery_status = Set(format!("generation_{}", generation.status));
        active.update(&transaction).await?;
        transaction.commit().await?;
        return Ok(());
    }

    let Some(outcome) = validated_persisted_opening_generation(&generation) else {
        tracing::error!(
            user_id = %user_id,
            source_event_seq,
            generation_id = %generation.generation_id,
            "persisted initiative opening failed integrity validation; delivery suppressed"
        );
        let mut active = decision.into_active_model();
        active.generation_id = Set(Some(generation.generation_id));
        active.delivery_attempted = Set(false);
        active.delivery_status = Set("generation_integrity_failed".to_string());
        active.update(&transaction).await?;
        transaction.commit().await?;
        return Ok(());
    };
    let event = cognitive_event::Entity::find_by_id((user_id, source_event_seq))
        .one(&transaction)
        .await?
        .ok_or_else(|| anyhow::anyhow!("initiative opening generation has no source event"))?;
    let delivered_at = persist_generated_web_delivery(
        &transaction,
        user_id,
        &event,
        &decision,
        &generation,
        &outcome,
    )
    .await?;
    if let (Some(delivered_at), Some(thought_id)) = (delivered_at, decision.thought_id.as_deref()) {
        mark_persisted_thought_expressed(&transaction, user_id, thought_id, delivered_at).await?;
    }
    transaction.commit().await?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VoiceDeliveryProgress {
    None,
    Busy,
    Completed,
}

struct ClaimedVoiceDelivery {
    voice_delivery_id: Uuid,
    request: InitiativeVoiceRequest,
}

/// Claims and resolves one already-persisted Embedded voice side effect.
///
/// The durable `pending -> in_progress` transition commits before dispatch. A stale
/// `in_progress` claim is terminally interrupted rather than replayed because the server cannot
/// prove whether the device already accepted the audio.
async fn process_next_voice_delivery(
    db: &DatabaseConnection,
    dispatcher: Option<&Arc<dyn InitiativeVoiceDispatcher>>,
    user_id: Uuid,
) -> anyhow::Result<VoiceDeliveryProgress> {
    let transaction = db.begin().await?;
    ensure_and_lock_stream(&transaction, user_id).await?;

    if let Some(in_progress) = initiative_voice_delivery::Entity::find()
        .filter(initiative_voice_delivery::Column::UserId.eq(user_id))
        .filter(initiative_voice_delivery::Column::Status.eq("in_progress"))
        .order_by_asc(initiative_voice_delivery::Column::AcceptedAt)
        .one(&transaction)
        .await?
    {
        let attempted_at = in_progress
            .attempted_at
            .ok_or_else(|| anyhow::anyhow!("in-progress initiative voice delivery has no attempt"))?
            .with_timezone(&Utc);
        let now = Utc::now();
        if now < attempted_at + Duration::seconds(VOICE_DELIVERY_RESERVATION_STALE_SECONDS) {
            transaction.commit().await?;
            return Ok(VoiceDeliveryProgress::Busy);
        }
        let updated = initiative_voice_delivery::Entity::update_many()
            .col_expr(
                initiative_voice_delivery::Column::Status,
                Expr::value("interrupted"),
            )
            .col_expr(
                initiative_voice_delivery::Column::ReasonCode,
                Expr::value(Some("worker_interrupted".to_string())),
            )
            .col_expr(
                initiative_voice_delivery::Column::CompletedAt,
                Expr::value(Some(now)),
            )
            .col_expr(
                initiative_voice_delivery::Column::UpdatedAt,
                Expr::value(now),
            )
            .filter(
                initiative_voice_delivery::Column::VoiceDeliveryId
                    .eq(in_progress.voice_delivery_id),
            )
            .filter(initiative_voice_delivery::Column::Status.eq("in_progress"))
            .exec(&transaction)
            .await?;
        anyhow::ensure!(
            updated.rows_affected == 1,
            "stale initiative voice delivery was not interrupted exactly once"
        );
        transaction.commit().await?;
        return Ok(VoiceDeliveryProgress::Completed);
    }

    let Some(pending) = initiative_voice_delivery::Entity::find()
        .filter(initiative_voice_delivery::Column::UserId.eq(user_id))
        .filter(initiative_voice_delivery::Column::Status.eq("pending"))
        .order_by_asc(initiative_voice_delivery::Column::AcceptedAt)
        .one(&transaction)
        .await?
    else {
        transaction.commit().await?;
        return Ok(VoiceDeliveryProgress::None);
    };

    let web_delivery = initiative_delivery::Entity::find_by_id(pending.delivery_id)
        .one(&transaction)
        .await?
        .ok_or_else(|| anyhow::anyhow!("initiative voice delivery has no Web receipt"))?;
    anyhow::ensure!(
        web_delivery.user_id == pending.user_id
            && web_delivery.source_event_seq == pending.source_event_seq
            && web_delivery.generation_id == Some(pending.generation_id)
            && web_delivery.decision_id == pending.decision_id
            && web_delivery.episode_id == pending.episode_id
            && web_delivery.channel == WEB_CHANNEL_ID
            && web_delivery.status == "completed",
        "initiative voice delivery does not match its completed Web receipt"
    );
    let generation = initiative_opening_generation::Entity::find_by_id(pending.generation_id)
        .one(&transaction)
        .await?
        .ok_or_else(|| anyhow::anyhow!("initiative voice delivery has no frozen generation"))?;
    anyhow::ensure!(
        generation.user_id == user_id
            && generation.source_event_seq == pending.source_event_seq
            && generation.decision_id == pending.decision_id,
        "initiative voice delivery generation identity mismatch"
    );
    let outcome = validated_persisted_opening_generation(&generation)
        .ok_or_else(|| anyhow::anyhow!("initiative voice delivery generation is invalid"))?;
    let utterance = outcome
        .utterance
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("initiative voice delivery utterance is empty"))?
        .to_string();
    let content_fingerprint = sha256_hex(utterance.as_bytes());
    anyhow::ensure!(
        content_fingerprint == pending.content_fingerprint
            && content_fingerprint == web_delivery.content_fingerprint,
        "initiative voice and Web delivery content fingerprints differ"
    );
    let decision = initiative_decision::Entity::find_by_id((user_id, pending.source_event_seq))
        .one(&transaction)
        .await?
        .ok_or_else(|| anyhow::anyhow!("initiative voice delivery has no decision"))?;
    anyhow::ensure!(
        decision.decision_id == pending.decision_id
            && decision.delivery_attempted
            && decision.delivery_status == "web_chat_persisted",
        "initiative voice delivery decision is not Web-persisted"
    );
    let master_mute = decision
        .context_snapshot
        .get("master_mute")
        .and_then(Value::as_bool)
        .ok_or_else(|| anyhow::anyhow!("initiative voice context omitted master_mute"))?;
    let quiet_hours = decision
        .context_snapshot
        .get("quiet_hours")
        .and_then(Value::as_bool)
        .ok_or_else(|| anyhow::anyhow!("initiative voice context omitted quiet_hours"))?;

    let attempted_at = Utc::now();
    let updated = initiative_voice_delivery::Entity::update_many()
        .col_expr(
            initiative_voice_delivery::Column::Status,
            Expr::value("in_progress"),
        )
        .col_expr(
            initiative_voice_delivery::Column::AttemptedAt,
            Expr::value(Some(attempted_at)),
        )
        .col_expr(
            initiative_voice_delivery::Column::UpdatedAt,
            Expr::value(attempted_at),
        )
        .filter(initiative_voice_delivery::Column::VoiceDeliveryId.eq(pending.voice_delivery_id))
        .filter(initiative_voice_delivery::Column::Status.eq("pending"))
        .exec(&transaction)
        .await?;
    anyhow::ensure!(
        updated.rows_affected == 1,
        "initiative voice delivery was not claimed exactly once"
    );
    let claimed = ClaimedVoiceDelivery {
        voice_delivery_id: pending.voice_delivery_id,
        request: InitiativeVoiceRequest {
            user_id,
            utterance,
            master_mute,
            quiet_hours,
        },
    };
    transaction.commit().await?;

    let outcome = match dispatcher {
        Some(dispatcher) => dispatcher.deliver(claimed.request).await,
        None => InitiativeVoiceDeliveryOutcome::Skipped {
            target_channel_id: None,
            reason_code: "dispatcher_unconfigured".to_string(),
        },
    };
    finalize_voice_delivery(db, claimed.voice_delivery_id, outcome).await?;
    Ok(VoiceDeliveryProgress::Completed)
}

async fn finalize_voice_delivery(
    db: &DatabaseConnection,
    voice_delivery_id: Uuid,
    outcome: InitiativeVoiceDeliveryOutcome,
) -> anyhow::Result<()> {
    let (status, target_channel_id, reason_code) = match outcome {
        InitiativeVoiceDeliveryOutcome::Completed { target_channel_id } => {
            ("completed", Some(target_channel_id), None)
        }
        InitiativeVoiceDeliveryOutcome::Skipped {
            target_channel_id,
            reason_code,
        } => ("skipped", target_channel_id, Some(reason_code)),
        InitiativeVoiceDeliveryOutcome::Failed {
            target_channel_id,
            reason_code,
        } => ("failed", target_channel_id, Some(reason_code)),
    };
    if let Some(reason_code) = reason_code.as_deref() {
        anyhow::ensure!(
            !reason_code.trim().is_empty() && reason_code.len() <= 100,
            "initiative voice dispatcher returned an invalid reason code"
        );
    }
    if let Some(target_channel_id) = target_channel_id.as_deref() {
        anyhow::ensure!(
            !target_channel_id.trim().is_empty(),
            "initiative voice dispatcher returned an empty channel id"
        );
    }

    let completed_at = Utc::now();
    let updated = initiative_voice_delivery::Entity::update_many()
        .col_expr(
            initiative_voice_delivery::Column::Status,
            Expr::value(status),
        )
        .col_expr(
            initiative_voice_delivery::Column::TargetChannelId,
            Expr::value(target_channel_id),
        )
        .col_expr(
            initiative_voice_delivery::Column::ReasonCode,
            Expr::value(reason_code),
        )
        .col_expr(
            initiative_voice_delivery::Column::CompletedAt,
            Expr::value(Some(completed_at)),
        )
        .col_expr(
            initiative_voice_delivery::Column::UpdatedAt,
            Expr::value(completed_at),
        )
        .filter(initiative_voice_delivery::Column::VoiceDeliveryId.eq(voice_delivery_id))
        .filter(initiative_voice_delivery::Column::Status.eq("in_progress"))
        .exec(db)
        .await?;
    anyhow::ensure!(
        updated.rows_affected == 1,
        "initiative voice delivery was not finalized exactly once"
    );
    Ok(())
}

fn validated_persisted_opening_generation(
    model: &initiative_opening_generation::Model,
) -> Option<InitiativeOpeningGenerationOutcome> {
    let outcome = model.normalized_generation.clone().and_then(|value| {
        serde_json::from_value::<InitiativeOpeningGenerationOutcome>(value).ok()
    })?;
    let metadata_matches = outcome.status == InitiativeOpeningGenerationStatus::Generated
        && outcome.metadata.schema_version == model.schema_version
        && outcome.metadata.prompt_version == model.prompt_version
        && outcome.metadata.profile == model.profile_id
        && Some(outcome.metadata.provider.as_str()) == model.provider_id.as_deref()
        && outcome.metadata.model == model.model_version
        && outcome.metadata.generator == model.generator_version
        && i64::try_from(outcome.metadata.latency_ms).ok() == model.latency_ms;
    let allowed = model
        .allowed_grounding_refs
        .as_array()
        .map(|refs| {
            refs.iter()
                .filter_map(Value::as_str)
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    let refs_match = !outcome.grounding_refs.is_empty()
        && outcome
            .grounding_refs
            .iter()
            .all(|reference| allowed.contains(reference.as_str()));
    (metadata_matches && refs_match && outcome.utterance.is_some()).then_some(outcome)
}

async fn mark_persisted_thought_expressed(
    transaction: &DatabaseTransaction,
    user_id: Uuid,
    thought_id: &str,
    delivered_at: DateTime<Utc>,
) -> anyhow::Result<()> {
    if let Some(row) = cognitive_thought::Entity::find_by_id((user_id, thought_id.to_string()))
        .one(transaction)
        .await?
    {
        if row.status != "expressed" {
            let mut active = row.into_active_model();
            active.status = Set("expressed".to_string());
            active.expressed_at = Set(Some(delivered_at.into()));
            active.updated_at = Set(delivered_at.into());
            active.update(transaction).await?;
        }
    }
    if let Some(state) = cognitive_user_state::Entity::find_by_id(user_id)
        .one(transaction)
        .await?
    {
        let mut snapshot: CognitiveRuntimeSnapshot =
            serde_json::from_value(state.runtime_snapshot.clone())?;
        if let Some(thought) = snapshot
            .thoughts
            .iter_mut()
            .find(|thought| thought.id == thought_id)
        {
            thought.status = ThoughtStatus::Expressed;
            let mut active = state.into_active_model();
            active.runtime_snapshot = Set(serde_json::to_value(snapshot)?);
            active.updated_at = Set(delivered_at.into());
            active.update(transaction).await?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct AutomaticDeliveryIdentity {
    conversation_id: Uuid,
    message_id: Uuid,
    conversation_event_id: Uuid,
    turn_id: Uuid,
    delivery_id: Uuid,
    voice_delivery_id: Uuid,
}

impl AutomaticDeliveryIdentity {
    fn new(user_id: Uuid, source_event_seq: i64, decision_id: &str) -> Self {
        let scoped = format!("{user_id}\0{source_event_seq}\0{decision_id}");
        Self {
            conversation_id: deterministic_uuid(
                "project-alia:affective-automatic:v1:conversation",
                &user_id.to_string(),
            ),
            message_id: deterministic_uuid("project-alia:affective-automatic:v1:message", &scoped),
            conversation_event_id: deterministic_uuid(
                "project-alia:affective-automatic:v1:conversation-event",
                &scoped,
            ),
            turn_id: deterministic_uuid("project-alia:affective-automatic:v1:turn", &scoped),
            delivery_id: deterministic_uuid("project-alia:affective-automatic:v1:receipt", &scoped),
            voice_delivery_id: deterministic_uuid(
                "project-alia:affective-automatic:v1:voice-receipt",
                &scoped,
            ),
        }
    }
}

fn deterministic_uuid(namespace: &str, value: &str) -> Uuid {
    let digest = Sha256::digest(format!("{namespace}\0{value}").as_bytes());
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // RFC 9562 variant/version 8 custom UUID derived from an immutable delivery identity.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

async fn persist_generated_web_delivery(
    transaction: &DatabaseTransaction,
    user_id: Uuid,
    event: &cognitive_event::Model,
    decision: &initiative_decision::Model,
    generation: &initiative_opening_generation::Model,
    outcome: &InitiativeOpeningGenerationOutcome,
) -> anyhow::Result<Option<DateTime<Utc>>> {
    if !is_personality_lab_runtime_event(event) {
        return Ok(None);
    }
    let action: InitiativeAction =
        serde_json::from_value(Value::String(decision.chosen_action.clone()))?;
    if decision.outcome != "selected" || !action.is_spoken() {
        return Ok(None);
    }
    anyhow::ensure!(
        generation.status == "generated"
            && generation.user_id == user_id
            && generation.source_event_seq == event.event_seq
            && generation.decision_id == decision.decision_id,
        "initiative delivery generation identity mismatch"
    );
    let utterance = outcome
        .utterance
        .as_deref()
        .map(str::trim)
        .filter(|utterance| !utterance.is_empty())
        .ok_or_else(|| anyhow::anyhow!("generated initiative opening has no utterance"))?;
    let dialogue_act = outcome
        .dialogue_act
        .ok_or_else(|| anyhow::anyhow!("generated initiative opening has no dialogue act"))?;
    let episode_id = decision
        .episode_id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("generated initiative opening has no episode"))?;
    let thought_id = decision
        .thought_id
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("generated initiative opening has no Thought"))?;

    if let Some(delivery) = initiative_delivery::Entity::find()
        .filter(initiative_delivery::Column::UserId.eq(user_id))
        .filter(initiative_delivery::Column::SourceEventSeq.eq(event.event_seq))
        .one(transaction)
        .await?
    {
        anyhow::ensure!(
            delivery.generation_id == Some(generation.generation_id),
            "existing initiative delivery has a different generation"
        );
        return Ok(Some(delivery.completed_at.with_timezone(&Utc)));
    }
    anyhow::ensure!(
        initiative_delivery::Entity::find()
            .filter(initiative_delivery::Column::UserId.eq(user_id))
            .filter(initiative_delivery::Column::EpisodeId.eq(episode_id))
            .filter(initiative_delivery::Column::Channel.eq(WEB_CHANNEL_ID))
            .one(transaction)
            .await?
            .is_none(),
        "selected initiative episode already has a completed Web delivery"
    );

    let identity = AutomaticDeliveryIdentity::new(user_id, event.event_seq, &decision.decision_id);
    let delivered_at = Utc::now();
    let content_fingerprint = sha256_hex(utterance.as_bytes());
    if let Some(session) = chat_session::Entity::find_by_id(identity.conversation_id)
        .one(transaction)
        .await?
    {
        anyhow::ensure!(
            session.channel_id == WEB_CHANNEL_ID
                && session.creator_id.as_deref() == Some(user_id.to_string().as_str())
                && session.name.as_deref() == Some(AUTOMATIC_CONVERSATION_TITLE),
            "automatic affective conversation identity collision"
        );
        let mut active = session.into_active_model();
        active.updated_at = Set(delivered_at.into());
        active.update(transaction).await?;
    } else {
        chat_session::ActiveModel {
            id: Set(identity.conversation_id),
            channel_id: Set(WEB_CHANNEL_ID.to_string()),
            creator_id: Set(Some(user_id.to_string())),
            name: Set(Some(AUTOMATIC_CONVERSATION_TITLE.to_string())),
            created_at: Set(delivered_at.into()),
            updated_at: Set(delivered_at.into()),
        }
        .insert(transaction)
        .await?;
    }

    chat_message::ActiveModel {
        id: Set(identity.message_id),
        session_id: Set(identity.conversation_id),
        user_id: Set(None),
        role: Set("assistant".to_string()),
        content: Set(utterance.to_string()),
        created_at: Set(delivered_at.into()),
    }
    .insert(transaction)
    .await?;

    conversation_event::ActiveModel {
        id: Set(identity.conversation_event_id),
        session_id: Set(identity.conversation_id),
        turn_id: Set(identity.turn_id),
        sequence: Set(0),
        event_type: Set("affective_automatic_opening".to_string()),
        actor: Set("initiative".to_string()),
        summary: Set(Some(
            "Alia opened Web support from an operator-simulated observation".to_string(),
        )),
        payload: Set(json!({
            "turn_origin": "initiative",
            "cognitive_origin": "initiative_assistant",
            "delivery": "web_chat_persisted",
            "delivery_kind": AUTOMATIC_DELIVERY_KIND,
            "message_id": identity.message_id,
            "delivery_id": identity.delivery_id,
            "generation": {
                "generation_id": generation.generation_id,
                "schema_version": generation.schema_version,
                "prompt_version": generation.prompt_version,
                "profile": generation.profile_id,
                "provider": generation.provider_id,
                "model": generation.model_version,
                "generator": generation.generator_version,
                "grounding_refs": outcome.grounding_refs,
            },
            "automatic_trigger": true,
            "observation_provenance": OPERATOR_SIMULATION_PROVENANCE,
            "source": {
                "cognitive_event_seq": event.event_seq,
                "cognitive_event_id": event.event_id,
                "decision_id": decision.decision_id,
                "episode_id": episode_id,
                "thought_id": thought_id,
            },
            "expression": {
                "utterance": utterance,
                "dialogue_act": enum_string(&dialogue_act),
                "question_count": outcome.question_count,
            },
            "tts": false,
            "tools": false,
            "memory_write": false,
        })),
        created_at: Set(delivered_at.into()),
    }
    .insert(transaction)
    .await?;

    initiative_delivery::ActiveModel {
        delivery_id: Set(identity.delivery_id),
        user_id: Set(user_id),
        source_event_seq: Set(event.event_seq),
        generation_id: Set(Some(generation.generation_id)),
        decision_id: Set(decision.decision_id.clone()),
        episode_id: Set(episode_id.to_string()),
        action: Set(decision.chosen_action.clone()),
        delivery_kind: Set(AUTOMATIC_DELIVERY_KIND.to_string()),
        observation_provenance: Set(OPERATOR_SIMULATION_PROVENANCE.to_string()),
        channel: Set(WEB_CHANNEL_ID.to_string()),
        status: Set("completed".to_string()),
        conversation_id: Set(identity.conversation_id),
        message_id: Set(identity.message_id),
        conversation_event_id: Set(identity.conversation_event_id),
        turn_id: Set(identity.turn_id),
        content_fingerprint: Set(content_fingerprint.clone()),
        accepted_at: Set(delivered_at.into()),
        completed_at: Set(delivered_at.into()),
        created_at: Set(delivered_at.into()),
    }
    .insert(transaction)
    .await?;

    initiative_voice_delivery::ActiveModel {
        voice_delivery_id: Set(identity.voice_delivery_id),
        delivery_id: Set(identity.delivery_id),
        user_id: Set(user_id),
        source_event_seq: Set(event.event_seq),
        generation_id: Set(generation.generation_id),
        decision_id: Set(decision.decision_id.clone()),
        episode_id: Set(episode_id.to_string()),
        action: Set(decision.chosen_action.clone()),
        delivery_kind: Set(AUTOMATIC_DELIVERY_KIND.to_string()),
        observation_provenance: Set(OPERATOR_SIMULATION_PROVENANCE.to_string()),
        channel: Set(EMBEDDED_CHANNEL_ID.to_string()),
        target_channel_id: Set(None),
        status: Set("pending".to_string()),
        reason_code: Set(None),
        content_fingerprint: Set(content_fingerprint),
        accepted_at: Set(delivered_at.into()),
        attempted_at: Set(None),
        completed_at: Set(None),
        created_at: Set(delivered_at.into()),
        updated_at: Set(delivered_at.into()),
    }
    .insert(transaction)
    .await?;

    let updated = initiative_decision::Entity::update_many()
        .col_expr(
            initiative_decision::Column::DeliveryAttempted,
            Expr::value(true),
        )
        .col_expr(
            initiative_decision::Column::DeliveryStatus,
            Expr::value("web_chat_persisted"),
        )
        .col_expr(
            initiative_decision::Column::GenerationId,
            Expr::value(Some(generation.generation_id)),
        )
        .filter(initiative_decision::Column::UserId.eq(user_id))
        .filter(initiative_decision::Column::SourceEventSeq.eq(event.event_seq))
        .filter(initiative_decision::Column::DeliveryAttempted.eq(false))
        .exec(transaction)
        .await?;
    anyhow::ensure!(
        updated.rows_affected == 1,
        "automatic initiative decision delivery state was not updated exactly once"
    );
    Ok(Some(delivered_at))
}

async fn persist_runtime_state(
    transaction: &DatabaseTransaction,
    user_id: Uuid,
    runtime: &CognitiveRuntime,
    version: i64,
    cursor: i64,
    config_version: &str,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let snapshot = serde_json::to_value(runtime.snapshot())?;
    let affect = serde_json::to_value(runtime.affect_state())?;
    let latest = runtime
        .current_estimate(&user_id.to_string(), now)
        .map(serde_json::to_value)
        .transpose()?;
    if let Some(existing) = cognitive_user_state::Entity::find_by_id(user_id)
        .one(transaction)
        .await?
    {
        let mut active = existing.into_active_model();
        active.version = Set(version);
        active.last_processed_event_seq = Set(cursor);
        active.runtime_snapshot = Set(snapshot);
        active.affect_state = Set(affect);
        active.latest_user_affect_estimate = Set(latest);
        active.relationship_trust = Set(runtime.relationship_trust());
        active.config_version = Set(config_version.to_string());
        active.updated_at = Set(now.into());
        active.update(transaction).await?;
    } else {
        cognitive_user_state::ActiveModel {
            user_id: Set(user_id),
            version: Set(version),
            last_processed_event_seq: Set(cursor),
            runtime_snapshot: Set(snapshot),
            affect_state: Set(affect),
            latest_user_affect_estimate: Set(latest),
            relationship_trust: Set(runtime.relationship_trust()),
            config_version: Set(config_version.to_string()),
            created_at: Set(now.into()),
            updated_at: Set(now.into()),
        }
        .insert(transaction)
        .await?;
    }
    Ok(())
}

async fn persist_thoughts(
    transaction: &DatabaseTransaction,
    user_id: Uuid,
    thoughts: &[Thought],
    event_sequences: &BTreeMap<String, i64>,
    state_version: i64,
    now: DateTime<Utc>,
    completed_expression: Option<&(String, DateTime<Utc>)>,
) -> anyhow::Result<()> {
    for thought in thoughts {
        let source_event_seq = thought
            .source_event_ids
            .iter()
            .find_map(|event_id| event_sequences.get(event_id).copied())
            .ok_or_else(|| anyhow::anyhow!("thought source event is not in the durable stream"))?;
        let snapshot = serde_json::to_value(thought)?;
        let completed_at = completed_expression
            .filter(|(thought_id, _)| thought_id == &thought.id)
            .map(|(_, completed_at)| *completed_at);
        anyhow::ensure!(
            completed_at.is_none()
                || matches!(thought.status, crate::cognition::ThoughtStatus::Expressed),
            "completed delivery thought {} was not marked expressed",
            thought.id
        );
        if let Some(existing) = cognitive_thought::Entity::find_by_id((user_id, thought.id.clone()))
            .one(transaction)
            .await?
        {
            let existing_expressed_at = existing
                .expressed_at
                .as_ref()
                .map(|value| value.with_timezone(&Utc));
            let mut active = existing.into_active_model();
            active.status = Set(enum_string(&thought.status));
            if existing_expressed_at.is_none()
                && let Some(completed_at) = completed_at
            {
                active.expressed_at = Set(Some(completed_at.into()));
            }
            active.snapshot = Set(snapshot);
            active.state_version = Set(state_version);
            active.updated_at = Set(now.into());
            active.update(transaction).await?;
        } else {
            anyhow::ensure!(
                !matches!(thought.status, crate::cognition::ThoughtStatus::Expressed)
                    || completed_at.is_some(),
                "new expressed thought {} was not completed in this transaction",
                thought.id
            );
            cognitive_thought::ActiveModel {
                user_id: Set(user_id),
                thought_id: Set(thought.id.clone()),
                episode_id: Set(thought.episode_id.clone()),
                kind: Set(enum_string(&thought.kind)),
                fact_status: Set(enum_string(&thought.fact_status)),
                status: Set(enum_string(&thought.status)),
                content: Set(thought.content.clone()),
                confidence: Set(thought.confidence),
                expression_motivation: Set(thought.expression_motivation),
                novelty: Set(thought.novelty),
                urgency: Set(thought.urgency),
                source_event_seq: Set(source_event_seq),
                state_version: Set(state_version),
                snapshot: Set(snapshot),
                created_at: Set(thought.created_at.into()),
                expires_at: Set(thought.expires_at.into()),
                expressed_at: Set(completed_at.map(Into::into)),
                updated_at: Set(now.into()),
            }
            .insert(transaction)
            .await?;
        }
    }
    Ok(())
}

async fn earliest_completed_delivery_for_thought(
    transaction: &DatabaseTransaction,
    user_id: Uuid,
    thought_id: &str,
) -> anyhow::Result<Option<DateTime<Utc>>> {
    let source_sequences = initiative_decision::Entity::find()
        .select_only()
        .column(initiative_decision::Column::SourceEventSeq)
        .filter(initiative_decision::Column::UserId.eq(user_id))
        .filter(initiative_decision::Column::ThoughtId.eq(thought_id))
        .into_tuple::<i64>()
        .all(transaction)
        .await?;
    if source_sequences.is_empty() {
        return Ok(None);
    }
    Ok(initiative_delivery::Entity::find()
        .filter(initiative_delivery::Column::UserId.eq(user_id))
        .filter(initiative_delivery::Column::SourceEventSeq.is_in(source_sequences))
        .filter(initiative_delivery::Column::Status.eq("completed"))
        .order_by_asc(initiative_delivery::Column::CompletedAt)
        .one(transaction)
        .await?
        .map(|delivery| delivery.completed_at.with_timezone(&Utc)))
}

async fn mark_event_processed(
    transaction: &DatabaseTransaction,
    event: cognitive_event::Model,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let mut active = event.into_active_model();
    active.status = Set("processed".to_string());
    active.rejection_reason = Set(None);
    active.processed_at = Set(Some(now.into()));
    active.update(transaction).await?;
    Ok(())
}

async fn reject_event(
    transaction: &DatabaseTransaction,
    event: cognitive_event::Model,
    reason: &str,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let mut active = event.into_active_model();
    active.status = Set("rejected".to_string());
    active.rejection_reason = Set(Some(reason.to_string()));
    active.processed_at = Set(Some(now.into()));
    active.update(transaction).await?;
    Ok(())
}

fn cognitive_event_from_model(model: &cognitive_event::Model) -> anyhow::Result<CognitiveEvent> {
    Ok(CognitiveEvent {
        id: model.event_id.clone(),
        user_id: model.user_id.to_string(),
        channel_id: model.channel_id.clone(),
        kind: model.kind.clone(),
        actor: parse_actor(&model.actor)?,
        origin: parse_origin(&model.origin)?,
        source_id: model.source_id.clone(),
        occurred_at: model.occurred_at.with_timezone(&Utc),
        received_at: model.received_at.with_timezone(&Utc),
        confidence: model.confidence,
        payload: model.payload.clone(),
        evidence_refs: serde_json::from_value(model.evidence_refs.clone())?,
        idempotency_key: Some(model.idempotency_key.clone()),
        config_version: model.config_version.clone(),
        rule_visible: model.rule_visible,
    })
}

fn parse_actor(value: &str) -> anyhow::Result<CognitiveActor> {
    match value {
        "user" => Ok(CognitiveActor::User),
        "alia" => Ok(CognitiveActor::Alia),
        "environment" => Ok(CognitiveActor::Environment),
        "operator" => Ok(CognitiveActor::Operator),
        _ => anyhow::bail!("invalid cognitive actor"),
    }
}

fn parse_origin(value: &str) -> anyhow::Result<CognitiveOrigin> {
    match value {
        "user_input" => Ok(CognitiveOrigin::UserInput),
        "physical_sensor" => Ok(CognitiveOrigin::PhysicalSensor),
        "web_sensor" => Ok(CognitiveOrigin::WebSensor),
        "system_clock" => Ok(CognitiveOrigin::SystemClock),
        "memory" => Ok(CognitiveOrigin::Memory),
        "schedule" => Ok(CognitiveOrigin::Schedule),
        "assistant_action" => Ok(CognitiveOrigin::AssistantAction),
        "initiative_runtime" => Ok(CognitiveOrigin::InitiativeRuntime),
        "initiative_assistant" => Ok(CognitiveOrigin::InitiativeAssistant),
        "delivery" => Ok(CognitiveOrigin::Delivery),
        "feedback" => Ok(CognitiveOrigin::Feedback),
        "simulation" => Ok(CognitiveOrigin::Simulation),
        _ => anyhow::bail!("invalid cognitive origin"),
    }
}

async fn persist_feedback(
    transaction: &DatabaseTransaction,
    persisted: &cognitive_event::Model,
    event: &CognitiveEvent,
    runtime: &CognitiveRuntime,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let target = event
        .wrong_inference_feedback()
        .ok_or_else(|| anyhow::anyhow!("wrong inference feedback payload is invalid"))?;
    if initiative_feedback::Entity::find_by_id((persisted.user_id, persisted.event_id.clone()))
        .one(transaction)
        .await?
        .is_some()
    {
        return Ok(());
    }
    let estimate = runtime
        .estimates()
        .iter()
        .find(|estimate| estimate.id == target.estimate_id)
        .ok_or_else(|| anyhow::anyhow!("corrected estimate is missing after feedback reduction"))?;
    anyhow::ensure!(
        estimate.status == AffectEstimateStatus::Contradicted,
        "feedback did not contradict its exact estimate"
    );
    let decision_id = initiative_decision::Entity::find()
        .filter(initiative_decision::Column::UserId.eq(persisted.user_id))
        .filter(initiative_decision::Column::EstimateId.eq(&target.estimate_id))
        .filter(initiative_decision::Column::SourceEventSeq.lt(persisted.event_seq))
        .order_by_desc(initiative_decision::Column::SourceEventSeq)
        .one(transaction)
        .await?
        .map(|decision| decision.decision_id);
    let affected_sources = serde_json::to_value(&estimate.supporting_contributions)?;
    initiative_feedback::ActiveModel {
        user_id: Set(persisted.user_id),
        feedback_id: Set(persisted.event_id.clone()),
        idempotency_key: Set(persisted.idempotency_key.clone()),
        request_fingerprint: Set(persisted.request_fingerprint.clone()),
        cognitive_event_seq: Set(persisted.event_seq),
        kind: Set("wrong_inference".to_string()),
        estimate_id: Set(target.estimate_id),
        episode_id: Set(target.episode_id),
        estimate_fingerprint: Set(target.estimate_fingerprint),
        decision_id: Set(decision_id),
        affected_sources: Set(affected_sources),
        reliability_delta: Set(WRONG_INFERENCE_RELIABILITY_DELTA),
        reliability_expires_at: Set((now + WRONG_INFERENCE_RELIABILITY_DECAY).into()),
        trust_delta: Set(0.0),
        payload: Set(persisted.payload.clone()),
        recorded_at: Set(now.into()),
        created_at: Set(now.into()),
    }
    .insert(transaction)
    .await?;
    Ok(())
}

async fn record_feedback(
    db: &DatabaseConnection,
    text_affect_inference: Option<&Arc<dyn TextAffectInference>>,
    initiative_opening_generator: Option<&Arc<dyn InitiativeOpeningGenerator>>,
    initiative_voice_dispatcher: Option<&Arc<dyn InitiativeVoiceDispatcher>>,
    input: ShadowFeedbackInput,
) -> anyhow::Result<InitiativeFeedbackView> {
    for (name, value) in [
        ("idempotency_key", input.idempotency_key.as_str()),
        ("estimate_id", input.estimate_id.as_str()),
        ("episode_id", input.episode_id.as_str()),
        ("estimate_fingerprint", input.estimate_fingerprint.as_str()),
    ] {
        anyhow::ensure!(!value.trim().is_empty(), "{name} cannot be empty");
    }
    let request_fingerprint = sha256_hex(
        format!(
            "affective-shadow:wrong-inference:v1\0{}\0{}\0{}\0{}",
            input.user_id, input.estimate_id, input.episode_id, input.estimate_fingerprint
        )
        .as_bytes(),
    );
    let idempotency_key = format!("initiative_feedback:v1:{}", input.idempotency_key.trim());
    let event_id = format!("feedback:wrong_inference:{request_fingerprint}");
    let received_at = Utc::now();
    let feedback = WrongInferenceFeedback {
        estimate_id: input.estimate_id,
        episode_id: input.episode_id,
        estimate_fingerprint: input.estimate_fingerprint,
    };
    let mut context = InitiativeContext::available(received_at);
    context.fresh_presence = true;
    let enqueued = enqueue_event(
        db,
        NewCognitiveEvent {
            user_id: input.user_id,
            event_id: event_id.clone(),
            idempotency_key,
            request_fingerprint,
            session_id: None,
            turn_id: None,
            channel_id: None,
            kind: "feedback.wrong_inference".to_string(),
            actor: "user".to_string(),
            origin: "feedback".to_string(),
            source_id: Some("initiative_feedback_api".to_string()),
            occurred_at: input.recorded_at,
            received_at,
            confidence: 1.0,
            payload: json!({ "wrong_inference": feedback }),
            evidence_refs: json!([]),
            initiative_context: serde_json::to_value(context)?,
            config_version: COGNITION_SEMANTIC_INPUT_VERSION.to_string(),
            rule_visible: false,
        },
    )
    .await?;
    process_user_transaction(
        db,
        text_affect_inference,
        initiative_opening_generator,
        initiative_voice_dispatcher,
        input.user_id,
    )
    .await?;
    let event = cognitive_event::Entity::find_by_id((input.user_id, enqueued.event_seq))
        .one(db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("feedback event disappeared"))?;
    anyhow::ensure!(
        event.status == "processed",
        "wrong inference feedback target was rejected"
    );
    initiative_feedback::Entity::find_by_id((input.user_id, event_id))
        .one(db)
        .await?
        .map(feedback_view)
        .ok_or_else(|| anyhow::anyhow!("processed feedback audit record is missing"))
}

fn state_view(model: cognitive_user_state::Model) -> CognitiveStateView {
    CognitiveStateView {
        user_id: model.user_id,
        version: model.version,
        last_processed_event_seq: model.last_processed_event_seq,
        affect: model.affect_state,
        latest_user_affect_estimate: model.latest_user_affect_estimate,
        relationship_trust: model.relationship_trust,
        config_version: model.config_version,
        updated_at: model.updated_at.with_timezone(&Utc),
    }
}

fn event_view(
    model: cognitive_event::Model,
    inference: Option<&cognitive_event_affect_inference::Model>,
) -> CognitiveEventView {
    CognitiveEventView {
        sequence: model.event_seq,
        id: model.event_id,
        idempotency_key: model.idempotency_key,
        session_id: model.session_id,
        turn_id: model.turn_id,
        channel_id: model.channel_id,
        kind: model.kind,
        actor: model.actor,
        origin: model.origin,
        occurred_at: model.occurred_at.with_timezone(&Utc),
        received_at: model.received_at.with_timezone(&Utc),
        confidence: model.confidence,
        evidence_refs: model.evidence_refs,
        processing_status: model.status,
        processing_reason: model.rejection_reason,
        config_version: model.config_version,
        semantic_inference: inference.map(semantic_inference_view),
    }
}

fn semantic_inference_view(
    model: &cognitive_event_affect_inference::Model,
) -> CognitiveSemanticInferenceView {
    let normalized = model.normalized_inference.as_ref();
    let uncertainty = normalized
        .and_then(|value| value.get("uncertainty"))
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
        .map(|value| value as f32);
    let claims = uncertainty.map_or_else(Vec::new, |uncertainty| {
        normalized
            .and_then(|value| value.get("candidates"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|claim| semantic_claim_view(claim, uncertainty))
            .collect()
    });
    CognitiveSemanticInferenceView {
        status: model.status.clone(),
        schema_version: model.schema_version.clone(),
        prompt_version: model.prompt_version.clone(),
        profile_id: model.profile_id.clone(),
        provider_id: model.provider_id.clone(),
        model_version: model.model_version.clone(),
        evaluator_version: model.evaluator_version.clone(),
        latency_ms: model.latency_ms,
        subject: normalized
            .and_then(|value| value.get("subject"))
            .and_then(Value::as_str)
            .map(str::to_string),
        speech_act: normalized
            .and_then(|value| value.get("speech_act"))
            .and_then(Value::as_str)
            .map(str::to_string),
        uncertainty,
        claims,
        reason_codes: normalized
            .and_then(|value| value.get("reason_codes"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
    }
}

fn semantic_claim_view(claim: &Value, uncertainty: f32) -> Option<CognitiveSemanticClaimView> {
    let raw_probability = claim.get("raw_probability")?.as_f64()? as f32;
    let source_cap = claim.get("source_cap")?.as_f64()? as f32;
    if !raw_probability.is_finite() || !source_cap.is_finite() {
        return None;
    }
    let uncertainty_cap = (1.0 - uncertainty).clamp(0.0, 1.0);
    Some(CognitiveSemanticClaimView {
        subject: claim.get("subject")?.as_str()?.to_string(),
        label: claim.get("label")?.as_str()?.to_string(),
        polarity: claim.get("polarity")?.as_str()?.to_string(),
        authority: claim.get("authority")?.as_str()?.to_string(),
        raw_probability,
        source_cap,
        uncertainty_cap,
        final_confidence: semantic_claim_confidence(raw_probability, source_cap, uncertainty),
    })
}

fn thought_view(model: cognitive_thought::Model) -> CognitiveThoughtView {
    CognitiveThoughtView {
        user_id: model.user_id,
        id: model.thought_id,
        episode_id: model.episode_id,
        kind: model.kind,
        fact_status: model.fact_status,
        status: model.status,
        content: model.content,
        confidence: model.confidence,
        expression_motivation: model.expression_motivation,
        novelty: model.novelty,
        urgency: model.urgency,
        source_event_seq: model.source_event_seq,
        snapshot: model.snapshot,
        created_at: model.created_at.with_timezone(&Utc),
        expires_at: model.expires_at.with_timezone(&Utc),
        expressed_at: model.expressed_at.map(|value| value.with_timezone(&Utc)),
        updated_at: model.updated_at.with_timezone(&Utc),
    }
}

async fn deliveries_by_source_sequence<C>(
    db: &C,
    user_id: Uuid,
    source_sequences: Vec<i64>,
) -> anyhow::Result<BTreeMap<i64, InitiativeDeliveryView>>
where
    C: ConnectionTrait,
{
    if source_sequences.is_empty() {
        return Ok(BTreeMap::new());
    }
    Ok(initiative_delivery::Entity::find()
        .filter(initiative_delivery::Column::UserId.eq(user_id))
        .filter(initiative_delivery::Column::SourceEventSeq.is_in(source_sequences))
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.source_event_seq, delivery_view(row)))
        .collect())
}

async fn generations_by_source_sequence<C>(
    db: &C,
    user_id: Uuid,
    source_sequences: Vec<i64>,
) -> anyhow::Result<BTreeMap<i64, InitiativeOpeningGenerationView>>
where
    C: ConnectionTrait,
{
    if source_sequences.is_empty() {
        return Ok(BTreeMap::new());
    }
    Ok(initiative_opening_generation::Entity::find()
        .filter(initiative_opening_generation::Column::UserId.eq(user_id))
        .filter(initiative_opening_generation::Column::SourceEventSeq.is_in(source_sequences))
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.source_event_seq, generation_view(row)))
        .collect())
}

async fn voice_deliveries_by_source_sequence<C>(
    db: &C,
    user_id: Uuid,
    source_sequences: Vec<i64>,
) -> anyhow::Result<BTreeMap<i64, InitiativeVoiceDeliveryView>>
where
    C: ConnectionTrait,
{
    if source_sequences.is_empty() {
        return Ok(BTreeMap::new());
    }
    Ok(initiative_voice_delivery::Entity::find()
        .filter(initiative_voice_delivery::Column::UserId.eq(user_id))
        .filter(initiative_voice_delivery::Column::SourceEventSeq.is_in(source_sequences))
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.source_event_seq, voice_delivery_view(row)))
        .collect())
}

fn decision_view(
    model: initiative_decision::Model,
    generation: Option<InitiativeOpeningGenerationView>,
    delivery: Option<InitiativeDeliveryView>,
    voice_delivery: Option<InitiativeVoiceDeliveryView>,
) -> InitiativeDecisionView {
    let runtime_mode = if is_active_observation_driven_evaluator_version(&model.evaluator_version) {
        "active_observation_driven"
    } else {
        "shadow"
    };
    InitiativeDecisionView {
        source_event_seq: model.source_event_seq,
        generation_id: model.generation_id,
        decision_id: model.decision_id,
        candidate_set_id: model.candidate_set_id,
        estimate_id: model.estimate_id,
        estimate_fingerprint: model.estimate_fingerprint,
        episode_id: model.episode_id,
        thought_id: model.thought_id,
        chosen_action: model.chosen_action,
        outcome: model.outcome,
        reason: model.reason,
        reason_code: model.reason_code,
        confidence: model.confidence,
        utility: model.utility,
        low_intensity: model.low_intensity,
        score: model.score_snapshot,
        estimate: model.estimate_snapshot,
        affect: model.affect_snapshot,
        thought: model.thought_snapshot,
        context: model.context_snapshot,
        candidates: model.candidates_snapshot,
        decision: model.decision_snapshot,
        runtime_mode,
        delivery_attempted: model.delivery_attempted,
        delivery_status: model.delivery_status,
        generation,
        delivery,
        voice_delivery,
        config_version: model.config_version,
        evaluator_version: model.evaluator_version,
        model_version: model.model_version,
        prompt_version: model.prompt_version,
        evaluated_at: model.evaluated_at.with_timezone(&Utc),
    }
}

fn delivery_view(model: initiative_delivery::Model) -> InitiativeDeliveryView {
    InitiativeDeliveryView {
        id: model.delivery_id,
        source_event_seq: model.source_event_seq,
        generation_id: model.generation_id,
        decision_id: model.decision_id,
        episode_id: model.episode_id,
        action: model.action,
        delivery_kind: model.delivery_kind,
        observation_provenance: model.observation_provenance,
        channel: model.channel,
        status: model.status,
        conversation_id: model.conversation_id,
        message_id: model.message_id,
        conversation_event_id: model.conversation_event_id,
        turn_id: model.turn_id,
        accepted_at: model.accepted_at.with_timezone(&Utc),
        completed_at: model.completed_at.with_timezone(&Utc),
    }
}

fn voice_delivery_view(model: initiative_voice_delivery::Model) -> InitiativeVoiceDeliveryView {
    let public_status = match model.status.as_str() {
        "in_progress" => "pending",
        "interrupted" => "failed",
        status => status,
    };
    InitiativeVoiceDeliveryView {
        id: model.voice_delivery_id,
        source_event_seq: model.source_event_seq,
        generation_id: model.generation_id,
        decision_id: model.decision_id,
        episode_id: model.episode_id,
        action: model.action,
        delivery_kind: model.delivery_kind,
        observation_provenance: model.observation_provenance,
        channel: model.channel,
        target_channel_id: model.target_channel_id,
        status: public_status.to_string(),
        reason_code: model.reason_code,
        accepted_at: model.accepted_at.with_timezone(&Utc),
        completed_at: model.completed_at.map(|value| value.with_timezone(&Utc)),
    }
}

fn generation_view(model: initiative_opening_generation::Model) -> InitiativeOpeningGenerationView {
    let normalized = model
        .normalized_generation
        .clone()
        .and_then(|value| serde_json::from_value::<InitiativeOpeningGenerationOutcome>(value).ok());
    InitiativeOpeningGenerationView {
        id: model.generation_id,
        source_event_seq: model.source_event_seq,
        decision_id: model.decision_id,
        status: model.status,
        failure_code: model.failure_code,
        utterance: normalized
            .as_ref()
            .and_then(|outcome| outcome.utterance.clone()),
        dialogue_act: normalized
            .as_ref()
            .and_then(|outcome| outcome.dialogue_act)
            .map(|act| enum_string(&act)),
        question_count: normalized
            .as_ref()
            .map_or(0, |outcome| outcome.question_count),
        grounding_refs: normalized
            .as_ref()
            .map_or_else(Vec::new, |outcome| outcome.grounding_refs.clone()),
        request: model.request_snapshot,
        allowed_grounding_refs: model.allowed_grounding_refs,
        schema_version: model.schema_version,
        prompt_version: model.prompt_version,
        profile_id: model.profile_id,
        provider_id: model.provider_id,
        model_version: model.model_version,
        generator_version: model.generator_version,
        latency_ms: model.latency_ms,
        started_at: model.started_at.with_timezone(&Utc),
        completed_at: model.completed_at.map(|value| value.with_timezone(&Utc)),
    }
}

fn feedback_view(model: initiative_feedback::Model) -> InitiativeFeedbackView {
    InitiativeFeedbackView {
        id: model.feedback_id,
        kind: model.kind,
        estimate_id: model.estimate_id,
        episode_id: model.episode_id,
        estimate_fingerprint: model.estimate_fingerprint,
        decision_id: model.decision_id,
        affected_sources: model.affected_sources,
        reliability_delta: model.reliability_delta,
        reliability_expires_at: model.reliability_expires_at.with_timezone(&Utc),
        trust_delta: model.trust_delta,
        recorded_at: model.recorded_at.with_timezone(&Utc),
        reliability_scope: "persistent_source_scoped",
    }
}

fn enum_string<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

fn encode_cursor(sequence: i64) -> String {
    URL_SAFE_NO_PAD.encode(sequence.to_be_bytes())
}

fn decode_cursor(cursor: Option<&str>) -> anyhow::Result<Option<i64>> {
    let Some(cursor) = cursor else {
        return Ok(None);
    };
    let bytes = URL_SAFE_NO_PAD
        .decode(cursor)
        .map_err(|_| anyhow::anyhow!("invalid cursor"))?;
    let bytes: [u8; 8] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid cursor"))?;
    let sequence = i64::from_be_bytes(bytes);
    anyhow::ensure!(sequence >= 1, "invalid cursor");
    Ok(Some(sequence))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn opportunity_event(
        user_id: Uuid,
        event_id: &str,
        opportunity: SocialOpportunity,
        occurred_at: DateTime<Utc>,
    ) -> cognitive_event::Model {
        cognitive_event::Model {
            user_id,
            event_seq: 2,
            event_id: event_id.to_string(),
            idempotency_key: format!("test:{event_id}"),
            request_fingerprint: "test-fingerprint".to_string(),
            session_id: None,
            turn_id: None,
            channel_id: Some(WEB_CHANNEL_ID.to_string()),
            kind: "social.opportunity".to_string(),
            actor: "environment".to_string(),
            origin: "simulation".to_string(),
            source_id: Some(PERSONALITY_LAB_SOURCE_ID.to_string()),
            occurred_at: occurred_at.into(),
            received_at: occurred_at.into(),
            confidence: 1.0,
            payload: json!({ "social_opportunity": opportunity }),
            evidence_refs: json!(["source:personality_lab_web"]),
            initiative_context: json!({}),
            config_version: crate::cognition::COGNITION_CONTEXT_INPUT_VERSION.to_string(),
            rule_visible: true,
            status: "completed".to_string(),
            rejection_reason: None,
            created_at: occurred_at.into(),
            processed_at: Some(occurred_at.into()),
        }
    }

    #[test]
    fn active_observation_driven_classifier_preserves_evaluator_boundaries() {
        assert!(is_active_observation_driven_evaluator_version(
            LEGACY_OBSERVATION_EVALUATOR_VERSION
        ));
        assert!(is_active_observation_driven_evaluator_version(
            OBSERVATION_EVALUATOR_VERSION
        ));
        assert!(is_active_observation_driven_evaluator_version(
            CONTEXTUAL_OPPORTUNITY_EVALUATOR_VERSION
        ));
        assert!(!is_active_observation_driven_evaluator_version(
            SHADOW_EVALUATOR_VERSION
        ));
        assert!(!is_active_observation_driven_evaluator_version(
            "future-evaluator-v1"
        ));
        assert!(!is_observation_evaluator_version(
            CONTEXTUAL_OPPORTUNITY_EVALUATOR_VERSION
        ));
    }

    #[test]
    fn cognitive_runtime_snapshot_restores_the_exact_next_reduction() {
        let first_at = Utc
            .with_ymd_and_hms(2026, 7, 22, 9, 30, 0)
            .single()
            .expect("valid time");
        let uninterrupted_clock = FixedClock::new(first_at);
        let mut uninterrupted = CognitiveRuntime::new(uninterrupted_clock.clone());
        uninterrupted.process_event(&CognitiveEvent::user_text(
            "event-1",
            Uuid::nil().to_string(),
            "今天什么都不想做",
            first_at,
        ));

        let serialized =
            serde_json::to_value(uninterrupted.snapshot()).expect("snapshot serializes");
        let snapshot: CognitiveRuntimeSnapshot =
            serde_json::from_value(serialized).expect("snapshot deserializes");
        let restored_clock = FixedClock::new(first_at);
        let mut restored =
            CognitiveRuntime::from_snapshot(Arc::new(restored_clock.clone()), snapshot)
                .expect("snapshot restores");

        let next_at = first_at + Duration::seconds(20);
        uninterrupted_clock.set(next_at);
        restored_clock.set(next_at);
        let next =
            CognitiveEvent::user_text("event-2", Uuid::nil().to_string(), "我只是累了", next_at);
        assert_eq!(
            uninterrupted.process_event(&next),
            restored.process_event(&next)
        );
        assert_eq!(uninterrupted.snapshot(), restored.snapshot());
    }

    #[test]
    fn opaque_cursor_round_trips_and_rejects_invalid_values() {
        let cursor = encode_cursor(42);
        assert_eq!(decode_cursor(Some(&cursor)).unwrap(), Some(42));
        assert!(decode_cursor(Some("not-a-cursor")).is_err());
    }

    #[test]
    fn semantic_claim_view_derives_uncertainty_cap_and_final_confidence() {
        let claim = semantic_claim_view(
            &json!({
                "subject": "current_user",
                "label": "frustration",
                "polarity": "affirmed",
                "authority": "implicit_inference",
                "raw_probability": 0.96,
                "source_cap": 0.80,
                "evidence_span": "must-not-be-exposed"
            }),
            0.35,
        )
        .expect("valid normalized claim");

        assert!((claim.uncertainty_cap - 0.65).abs() < 0.0001);
        assert!((claim.final_confidence - 0.65).abs() < 0.0001);
        let serialized = serde_json::to_value(claim).expect("claim serializes");
        assert!(serialized.get("evidence_span").is_none());
        assert!(!serialized.to_string().contains("must-not-be-exposed"));
    }

    #[test]
    fn typed_social_opportunities_become_sourced_grounding_facts() {
        let occurred_at = Utc
            .with_ymd_and_hms(2026, 7, 29, 9, 30, 0)
            .single()
            .expect("valid time");
        for (kind, expected_summary) in [
            (
                SocialOpportunityKind::ConversationEnded,
                "真人对话已结束，现在主动开口不会打断用户。",
            ),
            (
                SocialOpportunityKind::UserBecameAvailable,
                "用户现在重新可达，出现了低强度主动开口的机会。",
            ),
            (
                SocialOpportunityKind::WebSessionActive,
                "用户的 Web 会话现在处于活跃状态，出现了低强度主动开口的机会。",
            ),
            (
                SocialOpportunityKind::ActivityTransition,
                "用户的活动状态刚刚发生转换，出现了重新评估主动开口的机会。",
            ),
        ] {
            let event = opportunity_event(
                Uuid::nil(),
                "typed-opportunity-event",
                SocialOpportunity { kind },
                occurred_at,
            );
            let kind_name = enum_string(&kind);
            let snapshot = OpportunitySnapshot {
                kind: kind_name.clone(),
                event_id: event.event_id.clone(),
                occurred_at,
            };

            let fact = opportunity_grounding_fact(&event, &snapshot)
                .expect("typed opportunity produces a grounding fact");

            assert_eq!(fact.summary, expected_summary);
            assert_eq!(fact.observed_at, occurred_at);
            assert_eq!(fact.confidence, 1.0);
            assert!(
                fact.reference
                    .starts_with(&format!("opportunity:{kind_name}:event_sha256:"))
            );
        }
    }

    #[test]
    fn opening_request_carries_observation_and_later_conversation_end_as_two_facts() {
        use crate::cognition::{AliaEmotionLabel, FactStatus, ThoughtKind};

        let user_id = Uuid::nil();
        let observation_at = Utc
            .with_ymd_and_hms(2026, 7, 29, 9, 28, 0)
            .single()
            .expect("valid observation time");
        let opportunity_at = observation_at + Duration::minutes(2);
        let opportunity = SocialOpportunity {
            kind: SocialOpportunityKind::ConversationEnded,
        };
        let event = opportunity_event(
            user_id,
            "conversation-ended-event",
            opportunity,
            opportunity_at,
        );
        let mut context = InitiativeContext::available(opportunity_at);
        context.active_web_session = true;
        context.opportunity = Some(OpportunitySnapshot {
            kind: "conversation_ended".to_string(),
            event_id: event.event_id.clone(),
            occurred_at: opportunity_at,
        });
        let mut thought = Thought::new(
            "thought:overheard-observation:context",
            Some("contextual-episode:overheard-observation".to_string()),
            ThoughtKind::Observation,
            "用户在与他人交谈时提到：技术资料很难理解；在观察发生时不适合插话。",
            vec!["overheard-observation".to_string()],
            Vec::new(),
            Vec::new(),
            vec!["goal:maintain_companionship".to_string()],
            AliaEmotionLabel::Curious,
            1.0,
            0.68,
            1.0,
            0.24,
            observation_at,
            opportunity_at + Duration::minutes(43),
            FactStatus::Observed,
        )
        .expect("grounded Thought")
        .with_initiative_kind(ThoughtInitiativeKind::ContextualCare);
        thought.status = ThoughtStatus::Held;
        let decision = initiative_decision::Model {
            user_id,
            source_event_seq: event.event_seq,
            decision_id: "selected-conversation-ended".to_string(),
            generation_id: None,
            candidate_set_id: "candidate-set".to_string(),
            estimate_id: None,
            estimate_fingerprint: None,
            episode_id: thought.episode_id.clone(),
            thought_id: Some(thought.id.clone()),
            chosen_action: "gentle_question".to_string(),
            outcome: "selected".to_string(),
            reason: "selected:contextual_care".to_string(),
            reason_code: "selected:contextual_care".to_string(),
            confidence: thought.confidence,
            utility: 0.75,
            low_intensity: true,
            score_snapshot: json!({}),
            estimate_snapshot: None,
            affect_snapshot: json!({}),
            thought_snapshot: Some(serde_json::to_value(&thought).expect("Thought serializes")),
            context_snapshot: serde_json::to_value(&context).expect("context serializes"),
            candidates_snapshot: json!([]),
            decision_snapshot: json!({}),
            delivery_attempted: false,
            delivery_status: "not_attempted".to_string(),
            state_version: 2,
            config_version: crate::cognition::COGNITION_CONTEXT_INPUT_VERSION.to_string(),
            evaluator_version: CONTEXTUAL_OPPORTUNITY_EVALUATOR_VERSION.to_string(),
            model_version: None,
            prompt_version: None,
            evaluated_at: opportunity_at.into(),
            created_at: opportunity_at.into(),
        };

        let request = opening_request_from_decision(user_id, &event, &decision)
            .expect("selected cross-event decision builds an opening request");

        assert_eq!(request.grounding_facts.len(), 2);
        assert!(
            request.grounding_facts[0]
                .summary
                .contains("在观察发生时不适合插话")
        );
        assert_eq!(
            request.grounding_facts[1].summary,
            "真人对话已结束，现在主动开口不会打断用户。"
        );
        assert_eq!(request.grounding_facts[1].observed_at, opportunity_at);
        assert!(
            request.grounding_facts[1]
                .reference
                .starts_with("opportunity:conversation_ended:event_sha256:")
        );
    }
}
