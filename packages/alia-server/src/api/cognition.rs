use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use crate::affective_shadow::{
    AffectiveObservationInput, AffectiveObservationOutcome, CognitiveEventView,
    CognitiveSemanticClaimView, CognitiveSemanticInferenceView, CognitiveStateView,
    CognitiveThoughtView, ContextualObservationInput, CursorPage, InitiativeDecisionView,
    InitiativeDeliveryView, InitiativeOpeningGenerationView, InitiativeOpportunityInput,
    InitiativeVoiceDeliveryView, ShadowDecision,
};
use crate::auth::AuthUser;
use crate::cognition::{
    Clock, CognitiveActor, CognitiveEvent, CognitiveOrigin, CognitiveRuntime, CognitiveStep,
    ContextualActivity, ContextualObservation, ContextualObservationKind, FixedClock,
    ObservationAddressee, SocialOpportunity, SocialOpportunityKind,
};
use crate::error::{AppError, Result};
use crate::initiative::{
    InitiativeArbiter, InitiativeContext, RepetitionBasis, ScoreComponents, ScoreWeights,
    generate_affective_support_candidates, render_deterministic_expression,
};
use crate::state::AppState;

const DEFAULT_CONFIG_VERSION: &str = "cognition-v1";
const MAX_SIMULATION_EVENTS: usize = 100;
const MAX_OBSERVATION_TEXT_CHARS: usize = 4_000;
const MAX_OBSERVATION_IDEMPOTENCY_KEY_CHARS: usize = 200;
const OBSERVATION_PROVENANCE: &str = "operator_simulation";
const OBSERVATION_DELIVERY_TRIGGER: &str = "affective_automatic";

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionStateResponse {
    pub runtime_mode: String,
    pub automatic_delivery_enabled: bool,
    pub delivery_status: String,
    pub state: Option<CognitionStateResponseState>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionStateResponseState {
    pub user_id: uuid::Uuid,
    pub version: i64,
    pub last_processed_event_seq: i64,
    #[schema(value_type = Object)]
    pub affect: Value,
    #[schema(value_type = Option<Object>)]
    pub latest_user_affect_estimate: Option<Value>,
    pub relationship_trust: f32,
    pub config_version: String,
    pub updated_at: DateTime<Utc>,
}

impl From<CognitiveStateView> for CognitionStateResponseState {
    fn from(value: CognitiveStateView) -> Self {
        Self {
            user_id: value.user_id,
            version: value.version,
            last_processed_event_seq: value.last_processed_event_seq,
            affect: value.affect,
            latest_user_affect_estimate: value.latest_user_affect_estimate,
            relationship_trust: value.relationship_trust,
            config_version: value.config_version,
            updated_at: value.updated_at,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CognitionCursorQuery {
    pub cursor: Option<String>,
    pub limit: Option<u64>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionEventResponse {
    pub sequence: i64,
    pub id: String,
    pub kind: String,
    pub actor: String,
    pub origin: String,
    pub channel_id: Option<String>,
    pub occurred_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub confidence: f32,
    pub idempotency_key: Option<String>,
    pub config_version: String,
    pub evidence_refs: Vec<String>,
    pub processing_status: String,
    pub processing_reason: Option<String>,
    pub semantic_inference: Option<CognitionSemanticInferenceResponse>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionSemanticInferenceResponse {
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
    pub claims: Vec<CognitionSemanticClaimResponse>,
    pub reason_codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionSemanticClaimResponse {
    pub subject: String,
    pub label: String,
    pub polarity: String,
    pub authority: String,
    pub raw_probability: f32,
    pub source_cap: f32,
    pub uncertainty_cap: f32,
    pub final_confidence: f32,
}

impl From<CognitiveSemanticClaimView> for CognitionSemanticClaimResponse {
    fn from(value: CognitiveSemanticClaimView) -> Self {
        Self {
            subject: value.subject,
            label: value.label,
            polarity: value.polarity,
            authority: value.authority,
            raw_probability: value.raw_probability,
            source_cap: value.source_cap,
            uncertainty_cap: value.uncertainty_cap,
            final_confidence: value.final_confidence,
        }
    }
}

impl From<CognitiveSemanticInferenceView> for CognitionSemanticInferenceResponse {
    fn from(value: CognitiveSemanticInferenceView) -> Self {
        Self {
            status: value.status,
            schema_version: value.schema_version,
            prompt_version: value.prompt_version,
            profile_id: value.profile_id,
            provider_id: value.provider_id,
            model_version: value.model_version,
            evaluator_version: value.evaluator_version,
            latency_ms: value.latency_ms,
            subject: value.subject,
            speech_act: value.speech_act,
            uncertainty: value.uncertainty,
            claims: value.claims.into_iter().map(Into::into).collect(),
            reason_codes: value.reason_codes,
        }
    }
}

impl From<CognitiveEventView> for CognitionEventResponse {
    fn from(value: CognitiveEventView) -> Self {
        let evidence_refs = value
            .evidence_refs
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        Self {
            sequence: value.sequence,
            id: value.id,
            kind: value.kind,
            actor: value.actor,
            origin: value.origin,
            channel_id: value.channel_id,
            occurred_at: value.occurred_at,
            received_at: value.received_at,
            confidence: value.confidence,
            idempotency_key: Some(value.idempotency_key),
            config_version: value.config_version,
            evidence_refs,
            processing_status: value.processing_status,
            processing_reason: value.processing_reason,
            semantic_inference: value.semantic_inference.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionEventPage {
    pub items: Vec<CognitionEventResponse>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

impl From<CursorPage<CognitiveEventView>> for CognitionEventPage {
    fn from(value: CursorPage<CognitiveEventView>) -> Self {
        Self {
            items: value.items.into_iter().map(Into::into).collect(),
            next_cursor: value.next_cursor,
            has_more: value.has_more,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionThoughtResponse {
    pub user_id: uuid::Uuid,
    pub id: String,
    pub episode_id: Option<String>,
    pub kind: String,
    pub fact_status: String,
    pub status: String,
    pub initiative_kind: String,
    pub content: String,
    pub source_event_ids: Vec<String>,
    pub source_estimate_ids: Vec<String>,
    pub source_memory_ids: Vec<String>,
    pub related_goal_ids: Vec<String>,
    pub emotion: String,
    pub confidence: f32,
    pub expression_motivation: f32,
    pub novelty: f32,
    pub urgency: f32,
    pub source_event_seq: i64,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub expressed_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

impl From<CognitiveThoughtView> for CognitionThoughtResponse {
    fn from(value: CognitiveThoughtView) -> Self {
        let source_event_ids = snapshot_string_array(&value.snapshot, "source_event_ids");
        let source_estimate_ids = snapshot_string_array(&value.snapshot, "source_estimate_ids");
        let source_memory_ids = snapshot_string_array(&value.snapshot, "source_memory_ids");
        let related_goal_ids = snapshot_string_array(&value.snapshot, "related_goal_ids");
        let emotion = value
            .snapshot
            .get("emotion")
            .and_then(Value::as_str)
            .unwrap_or("neutral")
            .to_string();
        let initiative_kind = value
            .snapshot
            .get("initiative_kind")
            .and_then(Value::as_str)
            .unwrap_or("affective_support")
            .to_string();
        Self {
            user_id: value.user_id,
            id: value.id,
            episode_id: value.episode_id,
            kind: value.kind,
            fact_status: value.fact_status,
            status: value.status,
            initiative_kind,
            content: value.content,
            source_event_ids,
            source_estimate_ids,
            source_memory_ids,
            related_goal_ids,
            emotion,
            confidence: value.confidence,
            expression_motivation: value.expression_motivation,
            novelty: value.novelty,
            urgency: value.urgency,
            source_event_seq: value.source_event_seq,
            created_at: value.created_at,
            expires_at: value.expires_at,
            expressed_at: value.expressed_at,
            updated_at: value.updated_at,
        }
    }
}

fn snapshot_string_array(snapshot: &Value, key: &str) -> Vec<String> {
    snapshot
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionThoughtPage {
    pub items: Vec<CognitionThoughtResponse>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

impl From<CursorPage<CognitiveThoughtView>> for CognitionThoughtPage {
    fn from(value: CursorPage<CognitiveThoughtView>) -> Self {
        Self {
            items: value.items.into_iter().map(Into::into).collect(),
            next_cursor: value.next_cursor,
            has_more: value.has_more,
        }
    }
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CognitionObservationRequest {
    /// The simulated current-user utterance. Identity, source, channel, confidence, and event
    /// timestamps are assigned by the authenticated server boundary.
    pub text: String,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CognitionContextObservationKind {
    ActivityEnvironment,
    OverheardConversation,
    ContactGap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CognitionContextualActivity {
    Gaming,
    Working,
    Resting,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CognitionObservationAddressee {
    Alia,
    Other,
    Unknown,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CognitionContextObservationInput {
    pub kind: CognitionContextObservationKind,
    pub activity: Option<CognitionContextualActivity>,
    pub ambient_light_lux: Option<f32>,
    pub topic_summary: Option<String>,
    pub addressee: Option<CognitionObservationAddressee>,
    pub contact_gap_seconds: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CognitionContextObservationRequest {
    pub idempotency_key: String,
    pub observation: CognitionContextObservationInput,
    /// Mock-only relative occurrence time. The server still assigns received_at and provenance.
    pub occurred_seconds_ago: Option<i64>,
    pub context: Option<CognitionSimulationContextInput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CognitionOpportunityKind {
    ConversationEnded,
    UserBecameAvailable,
    WebSessionActive,
    ActivityTransition,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CognitionOpportunityInput {
    pub kind: CognitionOpportunityKind,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CognitionOpportunityRequest {
    pub idempotency_key: String,
    pub opportunity: CognitionOpportunityInput,
    pub occurred_seconds_ago: Option<i64>,
    pub context: Option<CognitionSimulationContextInput>,
}

impl From<CognitionContextObservationKind> for ContextualObservationKind {
    fn from(value: CognitionContextObservationKind) -> Self {
        match value {
            CognitionContextObservationKind::ActivityEnvironment => Self::ActivityEnvironment,
            CognitionContextObservationKind::OverheardConversation => Self::OverheardConversation,
            CognitionContextObservationKind::ContactGap => Self::ContactGap,
        }
    }
}

impl From<CognitionContextualActivity> for ContextualActivity {
    fn from(value: CognitionContextualActivity) -> Self {
        match value {
            CognitionContextualActivity::Gaming => Self::Gaming,
            CognitionContextualActivity::Working => Self::Working,
            CognitionContextualActivity::Resting => Self::Resting,
            CognitionContextualActivity::Unknown => Self::Unknown,
        }
    }
}

impl From<CognitionObservationAddressee> for ObservationAddressee {
    fn from(value: CognitionObservationAddressee) -> Self {
        match value {
            CognitionObservationAddressee::Alia => Self::Alia,
            CognitionObservationAddressee::Other => Self::Other,
            CognitionObservationAddressee::Unknown => Self::Unknown,
        }
    }
}

impl From<CognitionOpportunityKind> for SocialOpportunityKind {
    fn from(value: CognitionOpportunityKind) -> Self {
        match value {
            CognitionOpportunityKind::ConversationEnded => Self::ConversationEnded,
            CognitionOpportunityKind::UserBecameAvailable => Self::UserBecameAvailable,
            CognitionOpportunityKind::WebSessionActive => Self::WebSessionActive,
            CognitionOpportunityKind::ActivityTransition => Self::ActivityTransition,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionObservationDecisionResponse {
    pub id: String,
    pub action: String,
    pub outcome: String,
    pub reason_code: String,
    pub source_thought_id: Option<String>,
    pub initiative_kind: Option<String>,
    pub opportunity_kind: Option<String>,
    pub utility: f32,
    pub runtime_mode: String,
    pub delivery_attempted: bool,
    pub delivery_status: String,
    pub recent_affective_care: bool,
    pub repetition: f32,
    pub repetition_basis: Option<CognitionRepetitionBasisResponse>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionOpeningGenerationResponse {
    pub id: uuid::Uuid,
    pub source_event_sequence: i64,
    pub decision_id: String,
    pub status: String,
    pub failure_code: Option<String>,
    pub utterance: Option<String>,
    pub dialogue_act: Option<String>,
    pub question_count: u8,
    pub grounding_refs: Vec<String>,
    #[schema(value_type = Object)]
    pub request: Value,
    #[schema(value_type = Vec<String>)]
    pub allowed_grounding_refs: Value,
    pub schema_version: String,
    pub prompt_version: String,
    pub profile: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub generator: String,
    pub latency_ms: Option<i64>,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

impl From<InitiativeOpeningGenerationView> for CognitionOpeningGenerationResponse {
    fn from(value: InitiativeOpeningGenerationView) -> Self {
        Self {
            id: value.id,
            source_event_sequence: value.source_event_seq,
            decision_id: value.decision_id,
            status: value.status,
            failure_code: value.failure_code,
            utterance: value.utterance,
            dialogue_act: value.dialogue_act,
            question_count: value.question_count,
            grounding_refs: value.grounding_refs,
            request: value.request,
            allowed_grounding_refs: value.allowed_grounding_refs,
            schema_version: value.schema_version,
            prompt_version: value.prompt_version,
            profile: value.profile_id,
            provider: value.provider_id,
            model: value.model_version,
            generator: value.generator_version,
            latency_ms: value.latency_ms,
            started_at: value.started_at,
            completed_at: value.completed_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionRepetitionBasisResponse {
    pub policy_version: String,
    pub window_seconds: i64,
    pub care_family: String,
    pub matched_delivery_id: String,
    pub matched_source_event_seq: i64,
    pub matched_decision_id: String,
    pub matched_thought_id: String,
    pub matched_message_id: String,
    pub prior_completed_at: DateTime<Utc>,
    pub prior_source_event_received_at: DateTime<Utc>,
    pub current_event_received_at: DateTime<Utc>,
    pub age_seconds: i64,
    pub same_care_family: bool,
    pub same_content: bool,
    pub deferred_delivery: bool,
}

impl From<RepetitionBasis> for CognitionRepetitionBasisResponse {
    fn from(value: RepetitionBasis) -> Self {
        Self {
            policy_version: value.policy_version,
            window_seconds: value.window_seconds,
            care_family: value.care_family,
            matched_delivery_id: value.matched_delivery_id,
            matched_source_event_seq: value.matched_source_event_seq,
            matched_decision_id: value.matched_decision_id,
            matched_thought_id: value.matched_thought_id,
            matched_message_id: value.matched_message_id,
            prior_completed_at: value.prior_completed_at,
            prior_source_event_received_at: value.prior_source_event_received_at,
            current_event_received_at: value.current_event_received_at,
            age_seconds: value.age_seconds,
            same_care_family: value.same_care_family,
            same_content: value.same_content,
            deferred_delivery: value.deferred_delivery,
        }
    }
}

impl From<InitiativeDecisionView> for CognitionObservationDecisionResponse {
    fn from(value: InitiativeDecisionView) -> Self {
        let recent_affective_care = value
            .context
            .get("recent_affective_care")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let repetition = value
            .context
            .get("repetition")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
            .map(|value| value as f32)
            .unwrap_or(0.0);
        let repetition_basis = value
            .context
            .get("repetition_basis")
            .filter(|basis| !basis.is_null())
            .cloned()
            .and_then(|basis| serde_json::from_value::<RepetitionBasis>(basis).ok())
            .map(Into::into);
        let initiative_kind = value
            .thought
            .as_ref()
            .and_then(|thought| thought.get("initiative_kind"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let opportunity_kind = value
            .context
            .pointer("/opportunity/kind")
            .and_then(Value::as_str)
            .map(str::to_string);
        Self {
            id: value.decision_id,
            action: value.chosen_action,
            outcome: value.outcome,
            reason_code: value.reason_code,
            source_thought_id: value.thought_id,
            initiative_kind,
            opportunity_kind,
            utility: value.utility,
            runtime_mode: value.runtime_mode.to_string(),
            delivery_attempted: value.delivery_attempted,
            delivery_status: value.delivery_status,
            recent_affective_care,
            repetition,
            repetition_basis,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionObservationDeliveryResponse {
    pub id: uuid::Uuid,
    pub source_event_sequence: i64,
    pub generation_id: Option<uuid::Uuid>,
    pub decision_id: String,
    pub episode_id: String,
    pub action: String,
    pub delivery_kind: String,
    pub observation_provenance: String,
    pub channel: String,
    pub status: String,
    pub conversation_id: uuid::Uuid,
    pub message_id: uuid::Uuid,
    pub conversation_event_id: uuid::Uuid,
    pub turn_id: uuid::Uuid,
    pub accepted_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
}

impl From<InitiativeDeliveryView> for CognitionObservationDeliveryResponse {
    fn from(value: InitiativeDeliveryView) -> Self {
        Self {
            id: value.id,
            source_event_sequence: value.source_event_seq,
            generation_id: value.generation_id,
            decision_id: value.decision_id,
            episode_id: value.episode_id,
            action: value.action,
            delivery_kind: value.delivery_kind,
            observation_provenance: value.observation_provenance,
            channel: value.channel,
            status: value.status,
            conversation_id: value.conversation_id,
            message_id: value.message_id,
            conversation_event_id: value.conversation_event_id,
            turn_id: value.turn_id,
            accepted_at: value.accepted_at,
            completed_at: value.completed_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionVoiceDeliveryResponse {
    pub id: uuid::Uuid,
    pub source_event_sequence: i64,
    pub generation_id: uuid::Uuid,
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

impl From<InitiativeVoiceDeliveryView> for CognitionVoiceDeliveryResponse {
    fn from(value: InitiativeVoiceDeliveryView) -> Self {
        Self {
            id: value.id,
            source_event_sequence: value.source_event_seq,
            generation_id: value.generation_id,
            decision_id: value.decision_id,
            episode_id: value.episode_id,
            action: value.action,
            delivery_kind: value.delivery_kind,
            observation_provenance: value.observation_provenance,
            channel: value.channel,
            target_channel_id: value.target_channel_id,
            status: value.status,
            reason_code: value.reason_code,
            accepted_at: value.accepted_at,
            completed_at: value.completed_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionObservationResponse {
    pub event_sequence: i64,
    pub reused: bool,
    pub observation_provenance: String,
    pub delivery_trigger: String,
    pub delivery_status: String,
    pub event: CognitionEventResponse,
    pub decision: Option<CognitionObservationDecisionResponse>,
    pub generation: Option<CognitionOpeningGenerationResponse>,
    pub delivery: Option<CognitionObservationDeliveryResponse>,
    pub voice_delivery: Option<CognitionVoiceDeliveryResponse>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CognitionSimulationActor {
    User,
    Alia,
    Environment,
    Operator,
}

impl From<CognitionSimulationActor> for CognitiveActor {
    fn from(value: CognitionSimulationActor) -> Self {
        match value {
            CognitionSimulationActor::User => Self::User,
            CognitionSimulationActor::Alia => Self::Alia,
            CognitionSimulationActor::Environment => Self::Environment,
            CognitionSimulationActor::Operator => Self::Operator,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CognitionSimulationOrigin {
    UserInput,
    PhysicalSensor,
    WebSensor,
    SystemClock,
    Memory,
    Schedule,
    AssistantAction,
    InitiativeRuntime,
    InitiativeAssistant,
    Delivery,
    Feedback,
    Simulation,
}

impl From<CognitionSimulationOrigin> for CognitiveOrigin {
    fn from(value: CognitionSimulationOrigin) -> Self {
        match value {
            CognitionSimulationOrigin::UserInput => Self::UserInput,
            CognitionSimulationOrigin::PhysicalSensor => Self::PhysicalSensor,
            CognitionSimulationOrigin::WebSensor => Self::WebSensor,
            CognitionSimulationOrigin::SystemClock => Self::SystemClock,
            CognitionSimulationOrigin::Memory => Self::Memory,
            CognitionSimulationOrigin::Schedule => Self::Schedule,
            CognitionSimulationOrigin::AssistantAction => Self::AssistantAction,
            CognitionSimulationOrigin::InitiativeRuntime => Self::InitiativeRuntime,
            CognitionSimulationOrigin::InitiativeAssistant => Self::InitiativeAssistant,
            CognitionSimulationOrigin::Delivery => Self::Delivery,
            CognitionSimulationOrigin::Feedback => Self::Feedback,
            CognitionSimulationOrigin::Simulation => Self::Simulation,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CognitionSimulationContextInput {
    pub explicit_boundary: Option<bool>,
    pub master_mute: Option<bool>,
    pub active_real_turn: Option<bool>,
    pub evidence_valid: Option<bool>,
    pub duplicate_episode: Option<bool>,
    pub episode_already_addressed: Option<bool>,
    pub channel_available: Option<bool>,
    pub hardware_safe: Option<bool>,
    pub quiet_hours: Option<bool>,
    pub user_awake: Option<bool>,
    pub awake_evidence_at: Option<DateTime<Utc>>,
    pub fresh_presence: Option<bool>,
    pub active_web_session: Option<bool>,
    pub understanding_question_needed: Option<bool>,
    pub interruption_risk: Option<f32>,
    pub repetition: Option<f32>,
    pub recent_correction: Option<f32>,
    pub interaction_load: Option<f32>,
    pub evidence_conflict: Option<f32>,
    pub modality_cost: Option<f32>,
    pub novelty: Option<f32>,
    pub social_opening: Option<f32>,
    pub relationship_fit: Option<f32>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CognitionSimulationEventInput {
    pub id: String,
    pub channel_id: Option<String>,
    pub kind: String,
    pub actor: CognitionSimulationActor,
    pub origin: CognitionSimulationOrigin,
    pub source_id: Option<String>,
    pub occurred_at: DateTime<Utc>,
    pub received_at: Option<DateTime<Utc>>,
    pub confidence: Option<f32>,
    #[schema(value_type = Object)]
    pub payload: Value,
    pub evidence_refs: Option<Vec<String>>,
    pub idempotency_key: Option<String>,
    pub config_version: Option<String>,
    pub rule_visible: Option<bool>,
    pub context: Option<CognitionSimulationContextInput>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CognitionSimulationRequest {
    pub events: Vec<CognitionSimulationEventInput>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionSimulationStepResponse {
    #[schema(value_type = Object)]
    pub cognition: Value,
    #[schema(value_type = Vec<Object>)]
    pub candidates: Vec<Value>,
    #[schema(value_type = Object)]
    pub decision: Value,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionSimulationStateResponse {
    #[schema(value_type = Object)]
    pub affect: Value,
    #[schema(value_type = Option<Object>)]
    pub latest_user_affect_estimate: Option<Value>,
    #[schema(value_type = Vec<Object>)]
    pub thoughts: Vec<Value>,
    pub relationship_trust: f32,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CognitionSimulationResponse {
    pub runtime_mode: String,
    pub simulation_only: bool,
    pub automatic_delivery_enabled: bool,
    pub delivery_status: String,
    pub steps: Vec<CognitionSimulationStepResponse>,
    pub state: CognitionSimulationStateResponse,
}

#[utoipa::path(
    get,
    path = "/api/v1/cognition/state",
    tag = "cognition",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "Authenticated user's persisted cognition state and observation-driven delivery capability", body = CognitionStateResponse),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 500, description = "Cognition state could not be read")
    )
)]
pub async fn get_state(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<CognitionStateResponse>> {
    let state = state
        .affective_shadow
        .state(auth.id)
        .await
        .map_err(map_shadow_internal_error)?
        .map(Into::into);
    Ok(Json(CognitionStateResponse {
        runtime_mode: "active_observation_driven".to_string(),
        automatic_delivery_enabled: true,
        delivery_status: "web_inbox_enabled".to_string(),
        state,
    }))
}

#[utoipa::path(
    get,
    path = "/api/v1/cognition/events",
    tag = "cognition",
    security(("bearer" = [])),
    params(
        ("cursor" = Option<String>, Query, description = "Opaque continuation cursor from the previous page"),
        ("limit" = Option<u64>, Query, description = "Page size; defaults to 50 and is capped at 200")
    ),
    responses(
        (status = 200, description = "Redacted cognition event page; payload and raw text are never returned", body = CognitionEventPage),
        (status = 400, description = "Invalid cursor"),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 500, description = "Cognition events could not be read")
    )
)]
pub async fn list_events(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<CognitionCursorQuery>,
) -> Result<Json<CognitionEventPage>> {
    let page = state
        .affective_shadow
        .events(auth.id, query.cursor.as_deref(), query.limit)
        .await
        .map_err(map_shadow_query_error)?;
    Ok(Json(page.into()))
}

#[utoipa::path(
    get,
    path = "/api/v1/cognition/thoughts",
    tag = "cognition",
    security(("bearer" = [])),
    params(
        ("cursor" = Option<String>, Query, description = "Opaque continuation cursor from the previous page"),
        ("limit" = Option<u64>, Query, description = "Page size; defaults to 50 and is capped at 200")
    ),
    responses(
        (status = 200, description = "Bounded semantic thought summaries", body = CognitionThoughtPage),
        (status = 400, description = "Invalid cursor"),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 500, description = "Cognition thoughts could not be read")
    )
)]
pub async fn list_thoughts(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<CognitionCursorQuery>,
) -> Result<Json<CognitionThoughtPage>> {
    let page = state
        .affective_shadow
        .thoughts(auth.id, query.cursor.as_deref(), query.limit)
        .await
        .map_err(map_shadow_query_error)?;
    Ok(Json(page.into()))
}

#[utoipa::path(
    post,
    path = "/api/v1/cognition/observations",
    tag = "cognition",
    security(("bearer" = [])),
    request_body = CognitionObservationRequest,
    responses(
        (status = 200, description = "Durable operator-simulated observation and its autonomous decision/receipt", body = CognitionObservationResponse),
        (status = 400, description = "Invalid text, idempotency key, or conflicting idempotent request"),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 409, description = "Observation is durably queued behind earlier cognition work; retry with the same idempotency key"),
        (status = 422, description = "Request body does not match the JSON contract"),
        (status = 500, description = "Observation could not be processed")
    )
)]
pub async fn submit_observation(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<CognitionObservationRequest>,
) -> Result<Json<CognitionObservationResponse>> {
    let input = observation_input(auth.id, body, Utc::now())?;
    let enqueued = state
        .affective_shadow
        .enqueue_web_observation(input)
        .await
        .map_err(map_observation_error)?;
    let outcome =
        process_runtime_event_outcome(&state, auth.id, enqueued.event_seq, "observation").await?;
    let decision = outcome.decision.ok_or_else(|| {
        AppError::Internal(anyhow::anyhow!(
            "processed affective observation has no initiative decision"
        ))
    })?;

    let delivery_status = decision.delivery_status.clone();
    let generation = decision.generation.clone().map(Into::into);
    Ok(Json(CognitionObservationResponse {
        event_sequence: enqueued.event_seq,
        reused: enqueued.reused,
        observation_provenance: OBSERVATION_PROVENANCE.to_string(),
        delivery_trigger: OBSERVATION_DELIVERY_TRIGGER.to_string(),
        delivery_status,
        event: outcome.event.into(),
        decision: Some(decision.into()),
        generation,
        delivery: outcome.delivery.map(Into::into),
        voice_delivery: outcome.voice_delivery.map(Into::into),
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/cognition/context-observations",
    tag = "cognition",
    security(("bearer" = [])),
    request_body = CognitionContextObservationRequest,
    responses(
        (status = 200, description = "Durable mock contextual evidence held until a later opportunity", body = CognitionObservationResponse),
        (status = 400, description = "Invalid mock fact, context, time offset, or idempotency conflict"),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 409, description = "Event is durably queued; retry with the same idempotency key"),
        (status = 422, description = "Request body does not match the JSON contract"),
        (status = 500, description = "Contextual observation could not be processed")
    )
)]
pub async fn submit_context_observation(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<CognitionContextObservationRequest>,
) -> Result<Json<CognitionObservationResponse>> {
    let now = Utc::now();
    let input = contextual_observation_input(auth.id, body, now)?;
    let enqueued = state
        .affective_shadow
        .enqueue_contextual_observation(input)
        .await
        .map_err(map_observation_error)?;
    runtime_event_response(&state, auth.id, enqueued, "held_until_opportunity").await
}

#[utoipa::path(
    post,
    path = "/api/v1/cognition/opportunities",
    tag = "cognition",
    security(("bearer" = [])),
    request_body = CognitionOpportunityRequest,
    responses(
        (status = 200, description = "A new mock social opportunity and its re-evaluated held Thought", body = CognitionObservationResponse),
        (status = 400, description = "Invalid opportunity, context, time offset, or idempotency conflict"),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 409, description = "Event is durably queued; retry with the same idempotency key"),
        (status = 422, description = "Request body does not match the JSON contract"),
        (status = 500, description = "Opportunity could not be processed")
    )
)]
pub async fn submit_opportunity(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<CognitionOpportunityRequest>,
) -> Result<Json<CognitionObservationResponse>> {
    let now = Utc::now();
    let input = opportunity_input(auth.id, body, now)?;
    let enqueued = state
        .affective_shadow
        .enqueue_initiative_opportunity(input)
        .await
        .map_err(map_observation_error)?;
    runtime_event_response(&state, auth.id, enqueued, OBSERVATION_DELIVERY_TRIGGER).await
}

async fn runtime_event_response(
    state: &AppState,
    user_id: uuid::Uuid,
    enqueued: crate::affective_shadow::EnqueuedCognitiveEvent,
    delivery_trigger: &str,
) -> Result<Json<CognitionObservationResponse>> {
    let outcome =
        process_runtime_event_outcome(state, user_id, enqueued.event_seq, "runtime event").await?;
    let decision = outcome.decision.ok_or_else(|| {
        AppError::Internal(anyhow::anyhow!(
            "processed runtime event has no initiative decision"
        ))
    })?;
    let delivery_status = decision.delivery_status.clone();
    let generation = decision.generation.clone().map(Into::into);
    Ok(Json(CognitionObservationResponse {
        event_sequence: enqueued.event_seq,
        reused: enqueued.reused,
        observation_provenance: OBSERVATION_PROVENANCE.to_string(),
        delivery_trigger: delivery_trigger.to_string(),
        delivery_status,
        event: outcome.event.into(),
        decision: Some(decision.into()),
        generation,
        delivery: outcome.delivery.map(Into::into),
        voice_delivery: outcome.voice_delivery.map(Into::into),
    }))
}

async fn process_runtime_event_outcome(
    state: &AppState,
    user_id: uuid::Uuid,
    event_seq: i64,
    event_label: &'static str,
) -> Result<AffectiveObservationOutcome> {
    state
        .affective_shadow
        .process_user(user_id)
        .await
        .map_err(map_shadow_internal_error)?;
    let mut outcome = load_runtime_event_outcome(state, user_id, event_seq, event_label).await?;

    // A concurrent worker may have persisted a terminal generation just after this request saw
    // its event decision. Reconcile that already-frozen generation once; the shadow runtime will
    // recover delivery from the existing generation rather than invoke the Provider again.
    if selected_spoken_delivery_is_pending(&outcome) && has_terminal_opening_generation(&outcome) {
        state
            .affective_shadow
            .process_user(user_id)
            .await
            .map_err(map_shadow_internal_error)?;
        outcome = load_runtime_event_outcome(state, user_id, event_seq, event_label).await?;
    }

    if outcome.event.processing_status == "pending" {
        return Err(AppError::Processing(format!(
            "{event_label} is still processing; retry with the same idempotency_key"
        )));
    }
    if outcome.event.processing_status != "processed" {
        return Err(AppError::Internal(anyhow::anyhow!(
            "{event_label} did not reach a processed state"
        )));
    }
    if selected_spoken_delivery_is_pending(&outcome) {
        return Err(AppError::Processing(format!(
            "{event_label} delivery is still processing; retry with the same idempotency_key"
        )));
    }
    Ok(outcome)
}

async fn load_runtime_event_outcome(
    state: &AppState,
    user_id: uuid::Uuid,
    event_seq: i64,
    event_label: &'static str,
) -> Result<AffectiveObservationOutcome> {
    state
        .affective_shadow
        .observation_outcome(user_id, event_seq)
        .await
        .map_err(map_shadow_internal_error)?
        .ok_or_else(|| {
            AppError::Internal(anyhow::anyhow!(
                "persisted {event_label} outcome is unavailable"
            ))
        })
}

fn selected_spoken_delivery_is_pending(outcome: &AffectiveObservationOutcome) -> bool {
    outcome.event.processing_status == "processed"
        && outcome.decision.as_ref().is_some_and(|decision| {
            decision.outcome == "selected"
                && matches!(
                    decision.chosen_action.as_str(),
                    "comfort_statement" | "gentle_question"
                )
                && decision.delivery_status == "not_attempted"
        })
}

fn has_terminal_opening_generation(outcome: &AffectiveObservationOutcome) -> bool {
    outcome
        .decision
        .as_ref()
        .and_then(|decision| decision.generation.as_ref())
        .is_some_and(|generation| {
            generation.status != "in_progress" && generation.completed_at.is_some()
        })
}

fn contextual_observation_input(
    user_id: uuid::Uuid,
    body: CognitionContextObservationRequest,
    now: DateTime<Utc>,
) -> Result<ContextualObservationInput> {
    let idempotency_key = bounded_idempotency_key(body.idempotency_key)?;
    let occurred_at = mock_occurred_at(now, body.occurred_seconds_ago)?;
    let observation = body.observation;
    let ambient_light_lux = match observation.ambient_light_lux {
        Some(value) if value.is_finite() && (0.0..=200_000.0).contains(&value) => Some(value),
        Some(_) => {
            return Err(AppError::Validation(
                "observation.ambient_light_lux must be between 0 and 200000".to_string(),
            ));
        }
        None => None,
    };
    let topic_summary =
        normalize_optional_text("observation.topic_summary", observation.topic_summary)?;
    if topic_summary
        .as_ref()
        .is_some_and(|value| value.chars().count() > 500)
    {
        return Err(AppError::Validation(
            "observation.topic_summary must be at most 500 characters".to_string(),
        ));
    }
    match observation.kind {
        CognitionContextObservationKind::ActivityEnvironment => {
            if observation.activity.is_none() && ambient_light_lux.is_none() {
                return Err(AppError::Validation(
                    "activity_environment requires activity or ambient_light_lux".to_string(),
                ));
            }
            if topic_summary.is_some()
                || observation.addressee.is_some()
                || observation.contact_gap_seconds.is_some()
            {
                return Err(AppError::Validation(
                    "activity_environment contains fields for another observation kind".to_string(),
                ));
            }
        }
        CognitionContextObservationKind::OverheardConversation => {
            if topic_summary.is_none() || observation.addressee.is_none() {
                return Err(AppError::Validation(
                    "overheard_conversation requires topic_summary and addressee".to_string(),
                ));
            }
            if observation.activity.is_some()
                || ambient_light_lux.is_some()
                || observation.contact_gap_seconds.is_some()
            {
                return Err(AppError::Validation(
                    "overheard_conversation contains fields for another observation kind"
                        .to_string(),
                ));
            }
        }
        CognitionContextObservationKind::ContactGap => {
            if !observation
                .contact_gap_seconds
                .is_some_and(|value| (1..=31 * 24 * 60 * 60).contains(&value))
            {
                return Err(AppError::Validation(
                    "contact_gap requires contact_gap_seconds between 1 and 2678400".to_string(),
                ));
            }
            if observation.activity.is_some()
                || ambient_light_lux.is_some()
                || topic_summary.is_some()
                || observation.addressee.is_some()
            {
                return Err(AppError::Validation(
                    "contact_gap contains fields for another observation kind".to_string(),
                ));
            }
        }
    }
    let context = simulation_context(body.context, now)?;
    Ok(ContextualObservationInput {
        user_id,
        idempotency_key,
        observation: ContextualObservation {
            kind: observation.kind.into(),
            activity: observation.activity.map(Into::into),
            ambient_light_lux,
            topic_summary,
            addressee: observation.addressee.map(Into::into),
            contact_gap_seconds: observation.contact_gap_seconds,
        },
        occurred_at,
        context,
    })
}

fn opportunity_input(
    user_id: uuid::Uuid,
    body: CognitionOpportunityRequest,
    now: DateTime<Utc>,
) -> Result<InitiativeOpportunityInput> {
    let idempotency_key = bounded_idempotency_key(body.idempotency_key)?;
    let occurred_at = mock_occurred_at(now, body.occurred_seconds_ago)?;
    let context = simulation_context(body.context, now)?;
    Ok(InitiativeOpportunityInput {
        user_id,
        idempotency_key,
        opportunity: SocialOpportunity {
            kind: body.opportunity.kind.into(),
        },
        occurred_at,
        context,
    })
}

fn bounded_idempotency_key(value: String) -> Result<String> {
    let value = required_text("idempotency_key", value)?;
    if value.chars().count() > MAX_OBSERVATION_IDEMPOTENCY_KEY_CHARS {
        return Err(AppError::Validation(format!(
            "idempotency_key must be at most {MAX_OBSERVATION_IDEMPOTENCY_KEY_CHARS} characters"
        )));
    }
    Ok(value)
}

fn mock_occurred_at(now: DateTime<Utc>, seconds_ago: Option<i64>) -> Result<DateTime<Utc>> {
    let seconds_ago = seconds_ago.unwrap_or(0);
    if !(0..=7 * 24 * 60 * 60).contains(&seconds_ago) {
        return Err(AppError::Validation(
            "occurred_seconds_ago must be between 0 and 604800".to_string(),
        ));
    }
    now.checked_sub_signed(chrono::Duration::seconds(seconds_ago))
        .ok_or_else(|| AppError::Validation("occurred_seconds_ago is out of range".to_string()))
}

fn observation_input(
    user_id: uuid::Uuid,
    body: CognitionObservationRequest,
    occurred_at: DateTime<Utc>,
) -> Result<AffectiveObservationInput> {
    let text = required_text("text", body.text)?;
    if text.chars().count() > MAX_OBSERVATION_TEXT_CHARS {
        return Err(AppError::Validation(format!(
            "text must be at most {MAX_OBSERVATION_TEXT_CHARS} characters"
        )));
    }
    let idempotency_key = required_text("idempotency_key", body.idempotency_key)?;
    if idempotency_key.chars().count() > MAX_OBSERVATION_IDEMPOTENCY_KEY_CHARS {
        return Err(AppError::Validation(format!(
            "idempotency_key must be at most {MAX_OBSERVATION_IDEMPOTENCY_KEY_CHARS} characters"
        )));
    }
    Ok(AffectiveObservationInput {
        user_id,
        idempotency_key,
        text,
        occurred_at,
    })
}

#[utoipa::path(
    post,
    path = "/api/v1/cognition/simulate",
    tag = "cognition",
    security(("bearer" = [])),
    request_body = CognitionSimulationRequest,
    responses(
        (status = 200, description = "Pure deterministic replay with no persistence or delivery", body = CognitionSimulationResponse),
        (status = 400, description = "Invalid replay event or event count"),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 422, description = "Request body does not match the JSON contract"),
        (status = 500, description = "Simulation could not be serialized")
    )
)]
pub async fn simulate(
    auth: AuthUser,
    Json(body): Json<CognitionSimulationRequest>,
) -> Result<Json<CognitionSimulationResponse>> {
    Ok(Json(replay_simulation(auth.id, body)?))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/cognition/state", get(get_state))
        .route("/cognition/events", get(list_events))
        .route("/cognition/thoughts", get(list_thoughts))
        .route("/cognition/observations", post(submit_observation))
        .route(
            "/cognition/context-observations",
            post(submit_context_observation),
        )
        .route("/cognition/opportunities", post(submit_opportunity))
        .route("/cognition/simulate", post(simulate))
}

fn replay_simulation(
    user_id: uuid::Uuid,
    body: CognitionSimulationRequest,
) -> Result<CognitionSimulationResponse> {
    if !(1..=MAX_SIMULATION_EVENTS).contains(&body.events.len()) {
        return Err(AppError::Validation(format!(
            "events must contain between 1 and {MAX_SIMULATION_EVENTS} items"
        )));
    }

    let mut ordered = body
        .events
        .into_iter()
        .enumerate()
        .map(|(index, input)| {
            let received_at = input.received_at.unwrap_or(input.occurred_at);
            (received_at, index, input)
        })
        .collect::<Vec<_>>();
    ordered.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));

    let initial_time = ordered[0].0;
    let clock = FixedClock::new(initial_time);
    let mut runtime = CognitiveRuntime::new(clock.clone());
    let user_id = user_id.to_string();
    let mut steps = Vec::with_capacity(ordered.len());

    for (received_at, _, input) in ordered {
        let (event, context) = simulation_event(input, &user_id, received_at)?;
        clock.set(received_at);
        let step = runtime.process_event(&event);
        steps.push(simulation_step(&runtime, &step, context, &event.id)?);
    }

    let final_time = clock.now();
    let latest_user_affect_estimate = runtime
        .current_estimate(&user_id, final_time)
        .map(serde_json::to_value)
        .transpose()
        .map_err(|error| AppError::Internal(error.into()))?;
    let thoughts = runtime
        .thoughts()
        .iter()
        .map(serde_json::to_value)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| AppError::Internal(error.into()))?;
    let affect = serde_json::to_value(runtime.affect_state())
        .map_err(|error| AppError::Internal(error.into()))?;

    Ok(CognitionSimulationResponse {
        runtime_mode: "simulation".to_string(),
        simulation_only: true,
        automatic_delivery_enabled: false,
        delivery_status: "shadow_not_delivered".to_string(),
        steps,
        state: CognitionSimulationStateResponse {
            affect,
            latest_user_affect_estimate,
            thoughts,
            relationship_trust: runtime.relationship_trust(),
        },
    })
}

fn simulation_event(
    input: CognitionSimulationEventInput,
    user_id: &str,
    received_at: DateTime<Utc>,
) -> Result<(CognitiveEvent, InitiativeContext)> {
    let id = required_text("events[].id", input.id)?;
    let kind = required_text("events[].kind", input.kind)?;
    if received_at < input.occurred_at {
        return Err(AppError::Validation(
            "events[].received_at must not precede occurred_at".to_string(),
        ));
    }
    if !input.payload.is_object() {
        return Err(AppError::Validation(
            "events[].payload must be a JSON object".to_string(),
        ));
    }
    let confidence = input.confidence.unwrap_or(1.0);
    validate_unit("events[].confidence", confidence)?;
    let actor: CognitiveActor = input.actor.into();
    let origin: CognitiveOrigin = input.origin.into();
    let config_version = input
        .config_version
        .map(|value| required_text("events[].config_version", value))
        .transpose()?
        .unwrap_or_else(|| DEFAULT_CONFIG_VERSION.to_string());
    let channel_id = normalize_optional_text("events[].channel_id", input.channel_id)?;
    let source_id = normalize_optional_text("events[].source_id", input.source_id)?;
    let idempotency_key =
        normalize_optional_text("events[].idempotency_key", input.idempotency_key)?;
    let evidence_refs = input
        .evidence_refs
        .unwrap_or_default()
        .into_iter()
        .map(|value| required_text("events[].evidence_refs[]", value))
        .collect::<Result<Vec<_>>>()?;
    let context = simulation_context(input.context, received_at)?;
    Ok((
        CognitiveEvent {
            id,
            user_id: user_id.to_string(),
            channel_id,
            kind,
            actor,
            origin,
            source_id,
            occurred_at: input.occurred_at,
            received_at,
            confidence,
            payload: input.payload,
            evidence_refs,
            idempotency_key,
            config_version,
            rule_visible: input
                .rule_visible
                .unwrap_or(matches!(origin, CognitiveOrigin::UserInput)),
        },
        context,
    ))
}

fn simulation_context(
    input: Option<CognitionSimulationContextInput>,
    now: DateTime<Utc>,
) -> Result<InitiativeContext> {
    let input = input.unwrap_or_default();
    for (name, value) in [
        ("context.interruption_risk", input.interruption_risk),
        ("context.repetition", input.repetition),
        ("context.recent_correction", input.recent_correction),
        ("context.interaction_load", input.interaction_load),
        ("context.evidence_conflict", input.evidence_conflict),
        ("context.modality_cost", input.modality_cost),
        ("context.novelty", input.novelty),
        ("context.social_opening", input.social_opening),
        ("context.relationship_fit", input.relationship_fit),
    ] {
        if let Some(value) = value {
            validate_unit(name, value)?;
        }
    }

    let mut context = InitiativeContext::available(now);
    apply_bool(input.explicit_boundary, &mut context.explicit_boundary);
    apply_bool(input.master_mute, &mut context.master_mute);
    apply_bool(input.active_real_turn, &mut context.active_real_turn);
    apply_bool(input.evidence_valid, &mut context.evidence_valid);
    apply_bool(input.duplicate_episode, &mut context.duplicate_episode);
    apply_bool(
        input.episode_already_addressed,
        &mut context.episode_already_addressed,
    );
    apply_bool(input.channel_available, &mut context.channel_available);
    apply_bool(input.hardware_safe, &mut context.hardware_safe);
    apply_bool(input.quiet_hours, &mut context.quiet_hours);
    apply_bool(input.user_awake, &mut context.user_awake);
    context.awake_evidence_at = input.awake_evidence_at;
    apply_bool(input.fresh_presence, &mut context.fresh_presence);
    apply_bool(input.active_web_session, &mut context.active_web_session);
    apply_bool(
        input.understanding_question_needed,
        &mut context.understanding_question_needed,
    );
    apply_number(input.interruption_risk, &mut context.interruption_risk);
    apply_number(input.repetition, &mut context.repetition);
    apply_number(input.recent_correction, &mut context.recent_correction);
    apply_number(input.interaction_load, &mut context.interaction_load);
    apply_number(input.evidence_conflict, &mut context.evidence_conflict);
    apply_number(input.modality_cost, &mut context.modality_cost);
    apply_number(input.novelty, &mut context.novelty);
    apply_number(input.social_opening, &mut context.social_opening);
    apply_number(input.relationship_fit, &mut context.relationship_fit);
    context.now = now;
    Ok(context)
}

fn simulation_step(
    runtime: &CognitiveRuntime,
    step: &CognitiveStep,
    context: InitiativeContext,
    identity: &str,
) -> Result<CognitionSimulationStepResponse> {
    let (candidates, decision) = match (&step.user_affect_estimate, &step.thought) {
        (Some(estimate), Some(thought)) => {
            let candidates = generate_affective_support_candidates(thought, &runtime.personality());
            let record = InitiativeArbiter.decide(
                estimate,
                runtime.affect_state(),
                thought,
                &context,
                &candidates,
            );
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
                score: serde_json::to_value(record.score)
                    .map_err(|error| AppError::Internal(error.into()))?,
                would_expression: Some(render_deterministic_expression(&record)),
                record: Some(record),
            };
            (candidates, decision)
        }
        (Some(estimate), None) => (
            Vec::new(),
            silent_simulation_decision(
                identity,
                "no_grounded_thought",
                estimate
                    .top_candidate()
                    .map(|candidate| candidate.probability)
                    .unwrap_or(0.0),
            )?,
        ),
        (None, _) => (
            Vec::new(),
            silent_simulation_decision(identity, "no_affect_estimate", 0.0)?,
        ),
    };
    let candidates = candidates
        .into_iter()
        .map(serde_json::to_value)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| AppError::Internal(error.into()))?;
    Ok(CognitionSimulationStepResponse {
        cognition: serde_json::to_value(step).map_err(|error| AppError::Internal(error.into()))?,
        candidates,
        decision: serde_json::to_value(decision)
            .map_err(|error| AppError::Internal(error.into()))?,
    })
}

fn silent_simulation_decision(
    identity: &str,
    reason: &str,
    confidence: f32,
) -> Result<ShadowDecision> {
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
    Ok(ShadowDecision {
        id: format!(
            "shadow-decision:{}",
            Sha256::digest(format!("{identity}\0{reason}").as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        ),
        chosen_action: "remain_silent".to_string(),
        outcome: "silent".to_string(),
        reason: reason.to_string(),
        reason_code: format!("shadow:{reason}"),
        confidence,
        utility: 0.0,
        low_intensity: false,
        score: serde_json::to_value(score).map_err(|error| AppError::Internal(error.into()))?,
        would_expression: None,
        record: None,
    })
}

fn required_text(path: &str, value: String) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::Validation(format!("{path} cannot be empty")));
    }
    Ok(value.to_string())
}

fn normalize_optional_text(path: &str, value: Option<String>) -> Result<Option<String>> {
    value.map(|value| required_text(path, value)).transpose()
}

fn validate_unit(path: &str, value: f32) -> Result<()> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(AppError::Validation(format!(
            "{path} must be a finite number between 0 and 1"
        )));
    }
    Ok(())
}

fn apply_bool(value: Option<bool>, target: &mut bool) {
    if let Some(value) = value {
        *target = value;
    }
}

fn apply_number(value: Option<f32>, target: &mut f32) {
    if let Some(value) = value {
        *target = value;
    }
}

fn enum_string<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

pub(crate) fn map_shadow_query_error(error: anyhow::Error) -> AppError {
    if error.to_string() == "invalid cursor" {
        AppError::Validation("invalid cursor".to_string())
    } else {
        map_shadow_internal_error(error)
    }
}

pub(crate) fn map_shadow_internal_error(error: anyhow::Error) -> AppError {
    match error.downcast::<sea_orm::DbErr>() {
        Ok(error) => AppError::Database(error),
        Err(error) => AppError::Internal(error),
    }
}

fn map_observation_error(error: anyhow::Error) -> AppError {
    if error
        .to_string()
        .contains("idempotency key was reused with different content")
    {
        AppError::Validation(
            "idempotency_key was reused with different observation text".to_string(),
        )
    } else {
        map_shadow_internal_error(error)
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use serde_json::json;
    use uuid::Uuid;

    use super::*;

    fn at(second: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 7, 22, 9, 30, second)
            .single()
            .expect("valid test timestamp")
    }

    fn event(id: &str, second: u32, claimed_user: Option<&str>) -> CognitionSimulationEventInput {
        let mut payload = json!({ "text": "今天什么都不想做" });
        if let Some(claimed_user) = claimed_user {
            payload["claimed_user_id"] = Value::String(claimed_user.to_string());
        }
        CognitionSimulationEventInput {
            id: id.to_string(),
            channel_id: Some("web".to_string()),
            kind: "dialogue.user_text".to_string(),
            actor: CognitionSimulationActor::User,
            origin: CognitionSimulationOrigin::UserInput,
            source_id: Some("api-test".to_string()),
            occurred_at: at(second),
            received_at: Some(at(second)),
            confidence: Some(1.0),
            payload,
            evidence_refs: Some(vec![format!("evidence-{id}")]),
            idempotency_key: None,
            config_version: None,
            rule_visible: None,
            context: Some(CognitionSimulationContextInput {
                active_web_session: Some(true),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn observation_input_uses_authenticated_identity_and_server_time() {
        let user_id = Uuid::new_v4();
        let input = observation_input(
            user_id,
            CognitionObservationRequest {
                text: "  我今天有点撑不住了  ".to_string(),
                idempotency_key: "  observation-1  ".to_string(),
            },
            at(0),
        )
        .expect("valid observation");

        assert_eq!(input.user_id, user_id);
        assert_eq!(input.text, "我今天有点撑不住了");
        assert_eq!(input.idempotency_key, "observation-1");
        assert_eq!(input.occurred_at, at(0));
    }

    #[test]
    fn observation_request_rejects_spoofed_provenance_fields() {
        let error = serde_json::from_value::<CognitionObservationRequest>(json!({
            "text": "我今天有点撑不住了",
            "idempotency_key": "observation-1",
            "origin": "physical_sensor",
            "confidence": 1.0,
        }))
        .expect_err("unknown provenance fields must be rejected");

        assert!(error.to_string().contains("unknown field"));
    }

    #[test]
    fn observation_input_enforces_bounded_text_and_idempotency_key() {
        let user_id = Uuid::new_v4();
        let oversized_text = observation_input(
            user_id,
            CognitionObservationRequest {
                text: "x".repeat(MAX_OBSERVATION_TEXT_CHARS + 1),
                idempotency_key: "observation-1".to_string(),
            },
            at(0),
        );
        assert!(
            matches!(oversized_text, Err(AppError::Validation(message)) if message.contains("text must be at most"))
        );

        let oversized_key = observation_input(
            user_id,
            CognitionObservationRequest {
                text: "我今天有点撑不住了".to_string(),
                idempotency_key: "x".repeat(MAX_OBSERVATION_IDEMPOTENCY_KEY_CHARS + 1),
            },
            at(0),
        );
        assert!(
            matches!(oversized_key, Err(AppError::Validation(message)) if message.contains("idempotency_key must be at most"))
        );
    }

    #[test]
    fn simulation_requires_one_to_one_hundred_events() {
        let user_id = Uuid::new_v4();
        assert!(matches!(
            replay_simulation(user_id, CognitionSimulationRequest { events: vec![] }),
            Err(AppError::Validation(_))
        ));
        let events = (0..101)
            .map(|index| event(&format!("event-{index}"), 0, None))
            .collect();
        assert!(matches!(
            replay_simulation(user_id, CognitionSimulationRequest { events }),
            Err(AppError::Validation(_))
        ));
    }

    #[test]
    fn simulation_forces_authenticated_user_and_replays_by_received_time() {
        let user_id = Uuid::new_v4();
        let mut later = event("later", 2, Some("another-user"));
        later.occurred_at = at(1);
        later.received_at = Some(at(2));
        let response = replay_simulation(
            user_id,
            CognitionSimulationRequest {
                events: vec![later, event("earlier", 0, None)],
            },
        )
        .expect("simulation succeeds");

        assert_eq!(response.runtime_mode, "simulation");
        assert!(response.simulation_only);
        assert!(!response.automatic_delivery_enabled);
        assert_eq!(response.delivery_status, "shadow_not_delivered");
        assert_eq!(response.steps[0].cognition["event_id"], "earlier");
        assert_eq!(response.steps[1].cognition["event_id"], "later");
        assert_eq!(
            response.steps[0].cognition["user_affect_estimate"]["user_id"],
            user_id.to_string()
        );
    }

    #[test]
    fn event_response_never_serializes_payload_or_raw_text() {
        let response = CognitionEventResponse::from(CognitiveEventView {
            sequence: 1,
            id: "event-1".to_string(),
            idempotency_key: "key-1".to_string(),
            session_id: None,
            turn_id: None,
            channel_id: Some("web".to_string()),
            kind: "dialogue.user_text".to_string(),
            actor: "user".to_string(),
            origin: "user_input".to_string(),
            occurred_at: at(0),
            received_at: at(0),
            confidence: 1.0,
            evidence_refs: json!(["safe-ref", { "text": "must-not-leak" }]),
            processing_status: "processed".to_string(),
            processing_reason: None,
            config_version: DEFAULT_CONFIG_VERSION.to_string(),
            semantic_inference: None,
        });
        let value = serde_json::to_value(response).expect("event response serializes");
        assert!(value.get("payload").is_none());
        assert!(!value.to_string().contains("must-not-leak"));
        assert_eq!(value["evidence_refs"], json!(["safe-ref"]));
    }

    #[test]
    fn event_response_exposes_normalized_semantic_inference_without_source_text() {
        let response = CognitionEventResponse::from(CognitiveEventView {
            sequence: 2,
            id: "event-2".to_string(),
            idempotency_key: "key-2".to_string(),
            session_id: None,
            turn_id: None,
            channel_id: Some("web".to_string()),
            kind: "dialogue.user_text".to_string(),
            actor: "user".to_string(),
            origin: "user_input".to_string(),
            occurred_at: at(0),
            received_at: at(0),
            confidence: 1.0,
            evidence_refs: json!([]),
            processing_status: "processed".to_string(),
            processing_reason: None,
            config_version: "cognition-v2-semantic".to_string(),
            semantic_inference: Some(CognitiveSemanticInferenceView {
                status: "inferred".to_string(),
                schema_version: "text-affect-inference-v1".to_string(),
                prompt_version: "text-affect-inference-prompt-v2".to_string(),
                profile_id: "affect_inference".to_string(),
                provider_id: Some("fake".to_string()),
                model_version: Some("fake-model".to_string()),
                evaluator_version: "llm_text_affect_inference".to_string(),
                latency_ms: Some(7),
                subject: Some("current_user".to_string()),
                speech_act: Some("implicit_signal".to_string()),
                uncertainty: Some(0.18),
                claims: vec![CognitiveSemanticClaimView {
                    subject: "current_user".to_string(),
                    label: "frustration".to_string(),
                    polarity: "affirmed".to_string(),
                    authority: "implicit_inference".to_string(),
                    raw_probability: 0.91,
                    source_cap: 0.80,
                    uncertainty_cap: 0.82,
                    final_confidence: 0.80,
                }],
                reason_codes: vec!["implicit_failure_or_helplessness".to_string()],
            }),
        });

        let value = serde_json::to_value(response).expect("event response serializes");
        let inference = &value["semantic_inference"];
        assert_eq!(inference["status"], "inferred");
        assert_eq!(inference["subject"], "current_user");
        assert!((inference["uncertainty"].as_f64().unwrap() - 0.18).abs() < 0.0001);
        assert_eq!(inference["claims"][0]["label"], "frustration");
        assert!(
            (inference["claims"][0]["uncertainty_cap"].as_f64().unwrap() - 0.82).abs() < 0.0001
        );
        assert!(
            (inference["claims"][0]["final_confidence"].as_f64().unwrap() - 0.80).abs() < 0.0001
        );
        assert!(inference.get("evidence_spans").is_none());
        assert!(!value.to_string().contains("什么都学不会"));
    }

    #[test]
    fn opening_generation_response_preserves_the_bounded_truncation_code() {
        let response = CognitionOpeningGenerationResponse::from(InitiativeOpeningGenerationView {
            id: Uuid::new_v4(),
            source_event_seq: 7,
            decision_id: "decision-7".to_string(),
            status: "invalid_output".to_string(),
            failure_code: Some("output_truncated".to_string()),
            utterance: None,
            dialogue_act: None,
            question_count: 0,
            grounding_refs: Vec::new(),
            request: json!({ "schema_version": "initiative-opening-v1" }),
            allowed_grounding_refs: json!([]),
            schema_version: "initiative-opening-v1".to_string(),
            prompt_version: "initiative-opening-prompt-v3".to_string(),
            profile_id: "initiative_opening".to_string(),
            provider_id: Some("replaceable-provider".to_string()),
            model_version: Some("model-v1".to_string()),
            generator_version: "llm_initiative_opening_v1".to_string(),
            latency_ms: Some(12),
            started_at: at(0),
            completed_at: Some(at(1)),
        });

        let value = serde_json::to_value(response).expect("generation response serializes");
        assert_eq!(value["status"], "invalid_output");
        assert_eq!(value["failure_code"], "output_truncated");
        assert_eq!(value["utterance"], Value::Null);
    }

    #[test]
    fn thought_response_restores_public_trace_fields_without_exposing_snapshot() {
        let response = CognitionThoughtResponse::from(CognitiveThoughtView {
            user_id: Uuid::new_v4(),
            id: "thought-1".to_string(),
            episode_id: Some("episode-1".to_string()),
            kind: "concern".to_string(),
            fact_status: "inferred".to_string(),
            status: "active".to_string(),
            content: "用户可能需要一点陪伴".to_string(),
            confidence: 0.78,
            expression_motivation: 0.72,
            novelty: 0.61,
            urgency: 0.45,
            source_event_seq: 7,
            snapshot: json!({
                "source_event_ids": ["event-1", { "raw": "ignored" }],
                "source_estimate_ids": ["estimate-1"],
                "source_memory_ids": ["memory-1"],
                "related_goal_ids": ["goal-1"],
                "emotion": "concerned",
                "private_internal_field": "must-not-leak"
            }),
            created_at: at(0),
            expires_at: at(1),
            expressed_at: Some(at(1)),
            updated_at: at(2),
        });

        let value = serde_json::to_value(response).expect("thought response serializes");
        assert_eq!(value["source_event_ids"], json!(["event-1"]));
        assert_eq!(value["source_estimate_ids"], json!(["estimate-1"]));
        assert_eq!(value["source_memory_ids"], json!(["memory-1"]));
        assert_eq!(value["related_goal_ids"], json!(["goal-1"]));
        assert_eq!(value["emotion"], "concerned");
        assert_eq!(
            value["expressed_at"],
            serde_json::to_value(at(1)).expect("timestamp serializes")
        );
        assert!(value.get("snapshot").is_none());
        assert!(!value.to_string().contains("must-not-leak"));
    }

    #[test]
    fn simulation_request_rejects_client_supplied_user_id() {
        let request = json!({
            "events": [{
                "id": "event-1",
                "kind": "dialogue.user_text",
                "actor": "user",
                "origin": "user_input",
                "occurred_at": at(0),
                "payload": {},
                "user_id": Uuid::new_v4()
            }]
        });

        assert!(serde_json::from_value::<CognitionSimulationRequest>(request).is_err());
    }

    #[test]
    fn invalid_cursor_is_a_validation_error() {
        assert!(matches!(
            map_shadow_query_error(anyhow::anyhow!("invalid cursor")),
            AppError::Validation(message) if message == "invalid cursor"
        ));
    }

    #[test]
    fn contextual_observation_contract_keeps_addressee_and_contact_gap_typed() {
        let user_id = Uuid::new_v4();
        let overheard = contextual_observation_input(
            user_id,
            CognitionContextObservationRequest {
                idempotency_key: "overheard-1".to_string(),
                observation: CognitionContextObservationInput {
                    kind: CognitionContextObservationKind::OverheardConversation,
                    activity: None,
                    ambient_light_lux: None,
                    topic_summary: Some("  用户向家人提到任务很挫败  ".to_string()),
                    addressee: Some(CognitionObservationAddressee::Other),
                    contact_gap_seconds: None,
                },
                occurred_seconds_ago: Some(20 * 60),
                context: None,
            },
            at(0),
        )
        .expect("valid overheard observation");
        assert_eq!(overheard.user_id, user_id);
        assert_eq!(overheard.occurred_at, at(0) - chrono::Duration::minutes(20));
        assert_eq!(
            overheard.observation.addressee,
            Some(ObservationAddressee::Other)
        );
        assert_eq!(
            overheard.observation.topic_summary.as_deref(),
            Some("用户向家人提到任务很挫败")
        );

        let gap = contextual_observation_input(
            user_id,
            CognitionContextObservationRequest {
                idempotency_key: "gap-1".to_string(),
                observation: CognitionContextObservationInput {
                    kind: CognitionContextObservationKind::ContactGap,
                    activity: None,
                    ambient_light_lux: None,
                    topic_summary: None,
                    addressee: None,
                    contact_gap_seconds: Some(18 * 60 * 60),
                },
                occurred_seconds_ago: None,
                context: None,
            },
            at(0),
        )
        .expect("valid contact gap");
        assert_eq!(gap.observation.contact_gap_seconds, Some(18 * 60 * 60));
    }

    #[test]
    fn contextual_observation_rejects_cross_kind_fields_and_unbounded_mock_time() {
        let request = CognitionContextObservationRequest {
            idempotency_key: "invalid-context".to_string(),
            observation: CognitionContextObservationInput {
                kind: CognitionContextObservationKind::ActivityEnvironment,
                activity: Some(CognitionContextualActivity::Gaming),
                ambient_light_lux: Some(12.0),
                topic_summary: Some("not allowed for this kind".to_string()),
                addressee: None,
                contact_gap_seconds: None,
            },
            occurred_seconds_ago: None,
            context: None,
        };
        assert!(matches!(
            contextual_observation_input(Uuid::new_v4(), request, at(0)),
            Err(AppError::Validation(message)) if message.contains("another observation kind")
        ));

        assert!(matches!(
            mock_occurred_at(at(0), Some(7 * 24 * 60 * 60 + 1)),
            Err(AppError::Validation(message)) if message.contains("604800")
        ));
    }

    #[test]
    fn opportunity_contract_preserves_hard_stop_context_without_creating_time_triggers() {
        let user_id = Uuid::new_v4();
        let input = opportunity_input(
            user_id,
            CognitionOpportunityRequest {
                idempotency_key: "opportunity-1".to_string(),
                opportunity: CognitionOpportunityInput {
                    kind: CognitionOpportunityKind::ConversationEnded,
                },
                occurred_seconds_ago: None,
                context: Some(CognitionSimulationContextInput {
                    active_real_turn: Some(true),
                    active_web_session: Some(true),
                    fresh_presence: Some(true),
                    ..Default::default()
                }),
            },
            at(0),
        )
        .expect("valid opportunity");
        assert_eq!(input.user_id, user_id);
        assert_eq!(
            input.opportunity.kind,
            SocialOpportunityKind::ConversationEnded
        );
        assert!(input.context.active_real_turn);
        assert!(input.context.active_web_session);
        assert!(input.context.fresh_presence);
    }
}
