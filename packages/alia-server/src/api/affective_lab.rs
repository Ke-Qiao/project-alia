use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, TimeZone, Utc};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::cognition::{
    Clock, CognitiveEvent, CognitiveRuntime, EvidenceModality, FixedClock, UserAffectLabel,
    WrongInferenceFeedback,
};
use crate::entity::{chat_message, chat_session, conversation_event};
use crate::error::{AppError, Result};
use crate::initiative::{AffectiveSupportSimulation, InitiativeContext, InitiativeCoordinator};
use crate::state::AppState;
use crate::text_affect_inference::{
    MAX_CONTEXT_TEXT_CHARS as MAX_RECENT_TURN_CONTEXT_CHARS,
    MAX_RECENT_TURNS as MAX_SEMANTIC_RECENT_TURNS, TextAffectContextTurn, TextAffectInference,
    TextAffectInferenceOutcome, TextAffectInferenceRequest, TextAffectInferenceStatus,
    TextAffectTurnRole, semantic_affect_event,
};

const WEB_CHANNEL_ID: &str = "web";
const FORMAL_CHAT_TITLE: &str = "Alia · Proactive Chat";
const MAX_SIGNAL_TEXT_CHARS: usize = 4_000;
const MAX_IDEMPOTENCY_KEY_CHARS: usize = 200;
const PREVIEW_CACHE_CAPACITY: usize = 64;
const PREVIEW_CACHE_TTL_MINUTES: i64 = 5;
const LEGACY_LEXICAL_ENGINE: &str = "legacy_lexical_v1";

fn snake_case_debug(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

mod observation;

pub use observation::{
    AcousticEventInput, AffectiveEvidenceTrace, AffectiveLabChannelInput, AffectiveLabOriginInput,
    EvidenceContributionTrace, EvidenceCorrelationTrace, EvidenceFusionTrace,
    EvidenceHypothesisTrace, EvidenceObservationTrace, EvidenceSourceStatusTrace,
    EvidenceTraceStatus, ObservationBundleInput, ObservationEvidenceInput, ObservationFeatureInput,
    ObservationFeatureValueInput, ProsodyEvidenceInput, RecentTurnActorInput,
    RecentTurnOriginInput, TranscriptEvidenceInput, UserUtteranceInput, VadSegmentInput,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AffectiveSignalKind {
    UserText,
    Observation,
    UserUtterance,
    ObservationBundle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AffectiveLabelInput {
    Sadness,
    Anxiety,
    Frustration,
    Fatigue,
    Positive,
    Neutral,
    Unknown,
}

impl From<AffectiveLabelInput> for UserAffectLabel {
    fn from(value: AffectiveLabelInput) -> Self {
        match value {
            AffectiveLabelInput::Sadness => Self::Sadness,
            AffectiveLabelInput::Anxiety => Self::Anxiety,
            AffectiveLabelInput::Frustration => Self::Frustration,
            AffectiveLabelInput::Fatigue => Self::Fatigue,
            AffectiveLabelInput::Positive => Self::Positive,
            AffectiveLabelInput::Neutral => Self::Neutral,
            AffectiveLabelInput::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceModalityInput {
    Text,
    UserSelfReport,
    VoiceProsody,
    Face,
    Posture,
    Presence,
    InteractionRhythm,
    Mock,
    Other,
}

impl From<EvidenceModalityInput> for EvidenceModality {
    fn from(value: EvidenceModalityInput) -> Self {
        match value {
            EvidenceModalityInput::Text => Self::Text,
            EvidenceModalityInput::UserSelfReport => Self::UserSelfReport,
            EvidenceModalityInput::VoiceProsody => Self::VoiceProsody,
            EvidenceModalityInput::Face => Self::Face,
            EvidenceModalityInput::Posture => Self::Posture,
            EvidenceModalityInput::Presence => Self::Presence,
            EvidenceModalityInput::InteractionRhythm => Self::InteractionRhythm,
            EvidenceModalityInput::Mock => Self::Mock,
            EvidenceModalityInput::Other => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AffectiveSignalInput {
    pub kind: AffectiveSignalKind,
    pub text: Option<String>,
    pub label: Option<AffectiveLabelInput>,
    pub probability: Option<f32>,
    pub modalities: Option<Vec<EvidenceModalityInput>>,
    pub self_report: Option<bool>,
    pub user_utterance: Option<UserUtteranceInput>,
    pub observation_bundle: Option<ObservationBundleInput>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct InitiativeContextInput {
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
    pub awake_evidence_fresh: Option<bool>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AffectiveFeedbackKind {
    WrongInference,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AffectiveFeedbackTargetInput {
    pub estimate_id: String,
    pub episode_id: String,
    pub estimate_fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AffectiveFeedbackInput {
    pub kind: AffectiveFeedbackKind,
    pub target: Option<AffectiveFeedbackTargetInput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AffectiveLabTurnRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AffectiveLabRecentTurnInput {
    pub role: AffectiveLabTurnRole,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AffectiveLabRequest {
    pub signal: AffectiveSignalInput,
    /// Up to six chronological turns immediately preceding the current utterance.
    #[serde(default)]
    pub recent_turns: Vec<AffectiveLabRecentTurnInput>,
    #[serde(default)]
    pub context: InitiativeContextInput,
    pub feedback: Option<AffectiveFeedbackInput>,
    /// Optional retry key for formal-chat persistence. Simulation accepts but ignores it.
    pub idempotency_key: Option<String>,
    /// Server-owned preview to reuse for feedback or formal Chat without rerunning inference.
    pub simulation_id: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AffectiveLabMode {
    Simulation,
    FormalChat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AffectiveLabDelivery {
    None,
    MockPreview,
    WebChatPersisted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AffectiveLabInferenceStatus {
    Inferred,
    NoEvidence,
    TimedOut,
    InvalidOutput,
    Unavailable,
    NotApplicable,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AffectiveLabSemanticClaimTrace {
    pub subject: String,
    pub label: String,
    /// Effective evidence score after the deterministic source cap.
    pub score: f32,
    pub authority: String,
    /// Negated and uncertain claims remain visible for audit but carry a zero source cap and are
    /// not actionable cognition evidence.
    pub polarity: String,
    pub raw_score: f32,
    pub source_cap: f32,
    pub uncertainty_cap: f32,
    pub final_confidence: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AffectiveLabSemanticInferenceTrace {
    pub status: AffectiveLabInferenceStatus,
    pub engine: String,
    pub profile: String,
    pub provider: String,
    pub model: Option<String>,
    pub prompt_version: String,
    pub schema_version: String,
    pub latency_ms: u64,
    pub subject: String,
    pub speech_act: String,
    pub claims: Vec<AffectiveLabSemanticClaimTrace>,
    pub mixed: bool,
    pub uncertainty: f32,
    pub reason_codes: Vec<String>,
    pub evidence_spans: Vec<String>,
}

impl AffectiveLabSemanticInferenceTrace {
    fn from_outcome(outcome: &TextAffectInferenceOutcome) -> Self {
        let claims = outcome
            .candidates
            .iter()
            .map(|claim| {
                let final_confidence = claim.confidence(outcome.uncertainty);
                AffectiveLabSemanticClaimTrace {
                    subject: snake_case_debug(claim.subject),
                    label: snake_case_debug(claim.label),
                    score: final_confidence,
                    authority: snake_case_debug(claim.authority),
                    polarity: snake_case_debug(claim.polarity),
                    raw_score: claim.raw_probability,
                    source_cap: claim.source_cap,
                    uncertainty_cap: (1.0 - outcome.uncertainty).clamp(0.0, 1.0),
                    final_confidence,
                }
            })
            .collect::<Vec<_>>();
        let current_user_labels = claims
            .iter()
            .filter(|claim| {
                claim.subject == "current_user"
                    && claim.polarity == "affirmed"
                    && claim.source_cap > 0.0
            })
            .map(|claim| claim.label.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        Self {
            status: match outcome.status {
                TextAffectInferenceStatus::Inferred => AffectiveLabInferenceStatus::Inferred,
                TextAffectInferenceStatus::NoEvidence => AffectiveLabInferenceStatus::NoEvidence,
                TextAffectInferenceStatus::TimedOut => AffectiveLabInferenceStatus::TimedOut,
                TextAffectInferenceStatus::InvalidOutput => {
                    AffectiveLabInferenceStatus::InvalidOutput
                }
                TextAffectInferenceStatus::Unavailable => AffectiveLabInferenceStatus::Unavailable,
            },
            engine: outcome.metadata.evaluator.clone(),
            profile: outcome.metadata.profile.clone(),
            provider: outcome.metadata.provider.clone(),
            model: outcome.metadata.model.clone(),
            prompt_version: outcome.metadata.prompt_version.clone(),
            schema_version: outcome.metadata.schema_version.clone(),
            latency_ms: outcome.metadata.latency_ms,
            subject: snake_case_debug(outcome.subject),
            speech_act: snake_case_debug(outcome.speech_act),
            mixed: current_user_labels.len() > 1,
            uncertainty: outcome.uncertainty,
            reason_codes: outcome
                .reason_codes
                .iter()
                .map(|reason| snake_case_debug(*reason))
                .collect(),
            evidence_spans: outcome.evidence_spans.clone(),
            claims,
        }
    }

    fn not_applicable(engine: &str, reason: &str) -> Self {
        Self {
            status: AffectiveLabInferenceStatus::NotApplicable,
            engine: engine.to_string(),
            profile: "none".to_string(),
            provider: "none".to_string(),
            model: None,
            prompt_version: "none".to_string(),
            schema_version: "affective-lab-semantic-trace-v1".to_string(),
            latency_ms: 0,
            subject: "unclear".to_string(),
            speech_act: "no_affect".to_string(),
            claims: Vec::new(),
            mixed: false,
            uncertainty: 1.0,
            reason_codes: vec![reason.to_string()],
            evidence_spans: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AffectiveOpeningMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AffectiveLabResponse {
    pub mode: AffectiveLabMode,
    pub simulation_only: bool,
    pub formal_chat_started: bool,
    pub delivery: AffectiveLabDelivery,
    pub reason: String,
    pub clock: String,
    pub simulation_id: Option<Uuid>,
    pub semantic_inference: AffectiveLabSemanticInferenceTrace,
    #[schema(value_type = Object)]
    pub cognition: Value,
    #[schema(value_type = Option<Object>)]
    pub initiative: Option<Value>,
    #[schema(value_type = Option<Object>)]
    pub correction: Option<Value>,
    pub evidence_trace: AffectiveEvidenceTrace,
    pub conversation_id: Option<Uuid>,
    pub opening_message: Option<AffectiveOpeningMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Evaluation {
    clock: DateTime<Utc>,
    cognition: Value,
    initiative: Option<Value>,
    correction: Option<Value>,
    evidence_trace: AffectiveEvidenceTrace,
    semantic_inference: AffectiveLabSemanticInferenceTrace,
    opening_content: Option<String>,
    preview_delivery: AffectiveLabDelivery,
    reason: String,
}

impl Evaluation {
    fn response(
        &self,
        mode: AffectiveLabMode,
        conversation_id: Option<Uuid>,
        simulation_id: Option<Uuid>,
    ) -> AffectiveLabResponse {
        let formal_chat_started = conversation_id.is_some();
        AffectiveLabResponse {
            mode,
            simulation_only: !formal_chat_started,
            formal_chat_started,
            delivery: if formal_chat_started {
                AffectiveLabDelivery::WebChatPersisted
            } else {
                self.preview_delivery
            },
            reason: if formal_chat_started {
                "formal_chat_started".to_string()
            } else {
                self.reason.clone()
            },
            clock: self.clock.to_rfc3339(),
            simulation_id,
            semantic_inference: self.semantic_inference.clone(),
            cognition: self.cognition.clone(),
            initiative: self.initiative.clone(),
            correction: self.correction.clone(),
            evidence_trace: self.evidence_trace.clone(),
            conversation_id,
            opening_message: self
                .opening_content
                .as_ref()
                .map(|content| AffectiveOpeningMessage {
                    role: "assistant".to_string(),
                    content: content.clone(),
                }),
        }
    }
}

#[derive(Clone)]
struct CachedAffectiveLabPreview {
    user_id: String,
    request_fingerprint: String,
    evaluation: Evaluation,
    prepared: observation::PreparedSignal,
    expires_at: DateTime<Utc>,
    start_key_fingerprint: Option<String>,
    conversation_id: Option<Uuid>,
    corrected: Option<CachedAffectiveLabCorrection>,
}

#[derive(Clone)]
struct CachedAffectiveLabCorrection {
    feedback_fingerprint: String,
    evaluation: Evaluation,
}

#[derive(Clone, Default)]
pub struct AffectiveLabPreviewStore {
    entries: Arc<Mutex<HashMap<Uuid, CachedAffectiveLabPreview>>>,
}

impl AffectiveLabPreviewStore {
    pub fn new() -> Self {
        Self::default()
    }

    async fn insert(
        &self,
        user_id: String,
        request_fingerprint: String,
        evaluation: Evaluation,
        prepared: observation::PreparedSignal,
    ) -> Uuid {
        let now = Utc::now();
        let mut entries = self.entries.lock().await;
        entries.retain(|_, entry| entry.expires_at > now);
        if entries.len() >= PREVIEW_CACHE_CAPACITY
            && let Some(oldest_id) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(id, _)| *id)
        {
            entries.remove(&oldest_id);
        }
        let id = Uuid::new_v4();
        entries.insert(
            id,
            CachedAffectiveLabPreview {
                user_id,
                request_fingerprint,
                evaluation,
                prepared,
                expires_at: now + chrono::Duration::minutes(PREVIEW_CACHE_TTL_MINUTES),
                start_key_fingerprint: None,
                conversation_id: None,
                corrected: None,
            },
        );
        id
    }

    async fn get(
        &self,
        id: Uuid,
        user_id: &str,
        request_fingerprint: &str,
    ) -> Result<CachedAffectiveLabPreview> {
        let now = Utc::now();
        let mut entries = self.entries.lock().await;
        entries.retain(|_, entry| entry.expires_at > now);
        let entry = entries.get(&id).ok_or_else(|| {
            AppError::Validation(
                "preview_refresh_required: simulation_id expired or missing".into(),
            )
        })?;
        if entry.user_id != user_id || entry.request_fingerprint != request_fingerprint {
            return Err(AppError::Validation(
                "preview_refresh_required: simulation_id does not match this request".into(),
            ));
        }
        let mut cached = entry.clone();
        if let Some(corrected) = entry.corrected.as_ref() {
            cached.evaluation = corrected.evaluation.clone();
        }
        Ok(cached)
    }

    async fn correct(
        &self,
        id: Uuid,
        user_id: &str,
        request_fingerprint: &str,
        request: &AffectiveLabRequest,
    ) -> Result<Evaluation> {
        let feedback_fingerprint = feedback_fingerprint(request)?;
        let now = Utc::now();
        let mut entries = self.entries.lock().await;
        entries.retain(|_, entry| entry.expires_at > now);
        let entry = entries.get_mut(&id).ok_or_else(|| {
            AppError::Validation(
                "preview_refresh_required: simulation_id expired or missing".into(),
            )
        })?;
        if entry.user_id != user_id || entry.request_fingerprint != request_fingerprint {
            return Err(AppError::Validation(
                "preview_refresh_required: simulation_id does not match this request".into(),
            ));
        }
        if entry.start_key_fingerprint.is_some() {
            return Err(AppError::Validation(
                "preview_conflict: formal chat start already bound; feedback rejected".into(),
            ));
        }
        if let Some(corrected) = entry.corrected.as_ref() {
            if corrected.feedback_fingerprint != feedback_fingerprint {
                return Err(AppError::Validation(
                    "preview_conflict: preview already corrected with different feedback".into(),
                ));
            }
            return Ok(corrected.evaluation.clone());
        }

        let evaluation = evaluate_prepared(
            user_id,
            request,
            entry.prepared.clone(),
            Some(entry.evaluation.semantic_inference.clone()),
        )?;
        entry.corrected = Some(CachedAffectiveLabCorrection {
            feedback_fingerprint,
            evaluation: evaluation.clone(),
        });
        Ok(evaluation)
    }

    async fn bind_start(
        &self,
        id: Uuid,
        user_id: &str,
        request_fingerprint: &str,
        start_key_fingerprint: &str,
    ) -> Result<CachedAffectiveLabPreview> {
        let now = Utc::now();
        let mut entries = self.entries.lock().await;
        entries.retain(|_, entry| entry.expires_at > now);
        let entry = entries.get_mut(&id).ok_or_else(|| {
            AppError::Validation(
                "preview_refresh_required: simulation_id expired or missing".into(),
            )
        })?;
        if entry.user_id != user_id || entry.request_fingerprint != request_fingerprint {
            return Err(AppError::Validation(
                "preview_refresh_required: simulation_id does not match this request".into(),
            ));
        }
        validate_formal_chat_evaluation(&entry.evaluation)?;
        if entry.corrected.is_some() {
            return Err(AppError::Validation(
                "preview_conflict: preview was corrected; start-chat rejected".into(),
            ));
        }
        if entry
            .start_key_fingerprint
            .as_deref()
            .is_some_and(|bound| bound != start_key_fingerprint)
        {
            return Err(AppError::Validation(
                "simulation_id was already used with a different idempotency key".into(),
            ));
        }
        entry.start_key_fingerprint = Some(start_key_fingerprint.to_string());
        Ok(entry.clone())
    }

    async fn record_conversation(&self, id: Uuid, conversation_id: Uuid) {
        if let Some(entry) = self.entries.lock().await.get_mut(&id) {
            entry.conversation_id = Some(conversation_id);
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/v1/affective-lab/simulate",
    tag = "affective-lab",
    security(("bearer" = [])),
    request_body(
        content = AffectiveLabRequest,
        description = "Operator-only provider-backed semantic inference followed by deterministic cognition and initiative evaluation. Evidence remains separated by source and provenance.",
        examples(
            ("multisource_observation" = (
                summary = "Recent user turn, camera, sensor, audio, and a derived provider assertion",
                value = json!({
                    "signal": {
                        "kind": "observation_bundle",
                        "observation_bundle": {
                            "bundle_id": "review-bundle-1",
                            "subject_user_id": "current_user",
                            "origin": "operator_simulation",
                            "evaluated_at": "2026-07-21T09:30:00Z",
                            "evidence": [
                                {
                                    "kind": "recent_user_turn",
                                    "evidence_id": "turn-evidence-1",
                                    "origin": "operator_simulation",
                                    "provider": "conversation_history",
                                    "observed_at": "2026-07-21T09:27:00Z",
                                    "received_at": "2026-07-21T09:27:01Z",
                                    "valid_until": "2026-07-21T09:42:00Z",
                                    "quality": 0.9,
                                    "correlation_group": "turn-1",
                                    "message_id": "message-1",
                                    "turn_id": "turn-1",
                                    "actor": "user",
                                    "turn_origin": "user_input",
                                    "channel": "web",
                                    "text": "最近总觉得很累"
                                },
                                {
                                    "kind": "behavioral_observation",
                                    "evidence_id": "camera-evidence-1",
                                    "origin": "operator_simulation",
                                    "provider": "simulated_camera",
                                    "observed_at": "2026-07-21T09:29:00Z",
                                    "received_at": "2026-07-21T09:29:01Z",
                                    "valid_until": "2026-07-21T09:34:00Z",
                                    "quality": 0.82,
                                    "correlation_group": "camera-sequence-1",
                                    "summary": "用户持续发呆约三分钟，动作明显减少，目光固定",
                                    "features": [
                                        {"name": "gaze_fixed", "value": true, "confidence": 0.82},
                                        {"name": "motion_reduced", "value": true, "confidence": 0.76},
                                        {"name": "duration_seconds", "value": 180}
                                    ]
                                },
                                {
                                    "kind": "sensor_observation",
                                    "evidence_id": "sensor-evidence-1",
                                    "origin": "operator_simulation",
                                    "provider": "presence_registry",
                                    "observed_at": "2026-07-21T09:29:30Z",
                                    "received_at": "2026-07-21T09:29:31Z",
                                    "valid_until": "2026-07-21T09:31:00Z",
                                    "quality": 0.98,
                                    "correlation_group": "presence-reading-1",
                                    "features": [
                                        {"name": "user_present", "value": true, "confidence": 0.98},
                                        {"name": "interaction_rate_reduced", "value": true, "confidence": 0.64}
                                    ]
                                },
                                {
                                    "kind": "audio_observation",
                                    "evidence_id": "audio-evidence-1",
                                    "origin": "operator_simulation",
                                    "provider": "simulated_acoustic_classifier",
                                    "observed_at": "2026-07-21T09:29:10Z",
                                    "received_at": "2026-07-21T09:29:12Z",
                                    "valid_until": "2026-07-21T09:34:10Z",
                                    "quality": 0.86,
                                    "correlation_group": "declared-audio-group",
                                    "clip_id": "clip-1",
                                    "speaker_match_confidence": 0.92,
                                    "vad_segments": [{"start_ms": 1200, "end_ms": 2100}],
                                    "acoustic_events": [{"event": "sigh", "confidence": 0.81, "start_ms": 1200, "end_ms": 2100}],
                                    "prosody": [],
                                    "transcript_evidence": []
                                },
                                {
                                    "kind": "provider_affect_assertion",
                                    "evidence_id": "assertion-evidence-1",
                                    "origin": "operator_simulation",
                                    "provider": "simulated_vision_model",
                                    "observed_at": "2026-07-21T09:29:00Z",
                                    "received_at": "2026-07-21T09:29:02Z",
                                    "valid_until": "2026-07-21T09:34:00Z",
                                    "quality": 0.8,
                                    "correlation_group": "camera-sequence-1",
                                    "label": "sadness",
                                    "probability": 0.54,
                                    "derived_from": ["camera-evidence-1"]
                                }
                            ]
                        }
                    },
                    "context": {"active_web_session": true, "relationship_fit": 0.6}
                })
            )),
            ("wrong_inference" = (
                summary = "Correction bound to the exact displayed estimate",
                value = json!({
                    "signal": {
                        "kind": "user_utterance",
                        "user_utterance": {
                            "utterance_id": "utterance-1",
                            "text": "今天什么都不想做",
                            "origin": "operator_simulation",
                            "channel": "web",
                            "occurred_at": "2026-07-21T09:29:30Z",
                            "received_at": "2026-07-21T09:29:31Z"
                        }
                    },
                    "feedback": {
                        "kind": "wrong_inference",
                        "target": {
                            "estimate_id": "estimate:utterance-1",
                            "episode_id": "affect:current_user:utterance-1",
                            "estimate_fingerprint": "replace-with-the-64-character-fingerprint-from-the-preview-response"
                        }
                    }
                })
            ))
        )
    ),
    responses(
        (status = 200, description = "Semantic inference and deterministic affective personality trace", body = AffectiveLabResponse),
        (status = 400, description = "Invalid signal, context, or feedback target"),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 413, description = "Request body exceeds the configured JSON limit"),
        (status = 415, description = "Request content type is not JSON"),
        (status = 422, description = "Request body does not match the JSON contract")
    )
)]
pub async fn simulate(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<AffectiveLabRequest>,
) -> Result<Json<AffectiveLabResponse>> {
    validate_lab_request(&body)?;
    let user_id = auth.id.to_string();
    let request_fingerprint = preview_request_fingerprint(&body)?;

    if let Some(simulation_id) = body.simulation_id {
        let evaluation = if body.feedback.is_some() {
            state
                .affective_lab_previews
                .correct(simulation_id, &user_id, &request_fingerprint, &body)
                .await?
        } else {
            state
                .affective_lab_previews
                .get(simulation_id, &user_id, &request_fingerprint)
                .await?
                .evaluation
        };
        return Ok(Json(evaluation.response(
            AffectiveLabMode::Simulation,
            None,
            Some(simulation_id),
        )));
    }
    if body.feedback.is_some() {
        return Err(AppError::Validation(
            "preview_refresh_required: feedback requires simulation_id".to_string(),
        ));
    }

    let (evaluation, prepared) = evaluate_new_preview(&state, &user_id, &body).await?;
    let simulation_id = state
        .affective_lab_previews
        .insert(user_id, request_fingerprint, evaluation.clone(), prepared)
        .await;
    Ok(Json(evaluation.response(
        AffectiveLabMode::Simulation,
        None,
        Some(simulation_id),
    )))
}

#[utoipa::path(
    post,
    path = "/api/v1/affective-lab/start-chat",
    tag = "affective-lab",
    security(("bearer" = [])),
    request_body(
        content = AffectiveLabRequest,
        description = "Persist a selected spoken preview. Legacy user_text/lexical previews remain reviewable but cannot enter formal Chat. Reuse the same idempotency key when retrying the same start request.",
        example = json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "utterance-1",
                    "text": "今天什么都不想做",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:29:30Z",
                    "received_at": "2026-07-21T09:29:31Z"
                }
            },
            "context": {"active_web_session": true, "relationship_fit": 0.6},
            "idempotency_key": "reuse-this-key-for-the-same-preview"
        })
    ),
    responses(
        (status = 200, description = "Formal Web chat start result and full trace", body = AffectiveLabResponse),
        (status = 400, description = "Invalid signal, context, feedback, or idempotency reuse"),
        (status = 401, description = "Missing or rejected bearer token"),
        (status = 413, description = "Request body exceeds the configured JSON limit"),
        (status = 415, description = "Request content type is not JSON"),
        (status = 422, description = "Request body does not match the JSON contract"),
        (status = 500, description = "Formal Chat could not be persisted atomically")
    )
)]
pub async fn start_chat(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<AffectiveLabRequest>,
) -> Result<Json<AffectiveLabResponse>> {
    if body.feedback.is_some() {
        return Err(AppError::Validation(
            "feedback is only supported by affective-lab simulation".to_string(),
        ));
    }

    let idempotency_key = normalize_idempotency_key(body.idempotency_key.as_deref())?;
    let user_id = auth.id.to_string();
    validate_lab_request(&body)?;
    validate_formal_chat_signal(&body.signal)?;
    let request_fingerprint = preview_request_fingerprint(&body)?;
    let effective_idempotency_key = idempotency_key.clone().or_else(|| {
        body.simulation_id
            .map(|id| format!("affective-lab-simulation:{id}"))
    });
    if let Some(key) = effective_idempotency_key.as_deref()
        && let Some((conversation_id, evaluation)) =
            recover_existing_formal_chat(&state, &user_id, key, &request_fingerprint).await?
    {
        validate_formal_chat_evaluation(&evaluation)?;
        set_active_formal_chat(&state, &user_id, conversation_id).await;
        return Ok(Json(evaluation.response(
            AffectiveLabMode::FormalChat,
            Some(conversation_id),
            body.simulation_id,
        )));
    }
    let simulation_id = body.simulation_id.ok_or_else(|| {
        AppError::Validation(
            "preview_refresh_required: start-chat requires simulation_id".to_string(),
        )
    })?;
    let effective_idempotency_key = effective_idempotency_key
        .expect("simulation_id supplies a deterministic fallback idempotency key");
    let start_key_fingerprint =
        sha256_fingerprint(format!("{user_id}\0{effective_idempotency_key}").as_bytes());
    let evaluation = state
        .affective_lab_previews
        .bind_start(
            simulation_id,
            &user_id,
            &request_fingerprint,
            &start_key_fingerprint,
        )
        .await?
        .evaluation;
    let Some(opening_content) = formal_chat_opening(&evaluation) else {
        return Ok(Json(evaluation.response(
            AffectiveLabMode::FormalChat,
            None,
            Some(simulation_id),
        )));
    };

    let conversation_id = persist_formal_chat(
        &state,
        &user_id,
        &evaluation,
        opening_content,
        Some(&effective_idempotency_key),
        &request_fingerprint,
    )
    .await?;
    state
        .affective_lab_previews
        .record_conversation(simulation_id, conversation_id)
        .await;
    Ok(Json(evaluation.response(
        AffectiveLabMode::FormalChat,
        Some(conversation_id),
        Some(simulation_id),
    )))
}

fn validate_lab_request(request: &AffectiveLabRequest) -> Result<()> {
    validate_signal(&request.signal)?;
    validate_recent_turns(&request.recent_turns)?;
    validate_context(&request.context)?;
    validate_feedback(request.feedback.as_ref())
}

fn preview_request_fingerprint(request: &AffectiveLabRequest) -> Result<String> {
    let value = json!({
        "signal": &request.signal,
        "recent_turns": &request.recent_turns,
        "context": &request.context,
    });
    let bytes = serde_json::to_vec(&value).map_err(|error| AppError::Internal(error.into()))?;
    Ok(sha256_fingerprint(&bytes))
}

fn feedback_fingerprint(request: &AffectiveLabRequest) -> Result<String> {
    let feedback = request.feedback.as_ref().ok_or_else(|| {
        AppError::Validation("feedback fingerprint requires feedback".to_string())
    })?;
    let bytes = serde_json::to_vec(feedback).map_err(|error| AppError::Internal(error.into()))?;
    Ok(sha256_fingerprint(&bytes))
}

async fn evaluate_new_preview(
    state: &AppState,
    user_id: &str,
    request: &AffectiveLabRequest,
) -> Result<(Evaluation, observation::PreparedSignal)> {
    validate_lab_request(request)?;
    let mut prepared = prepare_signal(user_id, &request.signal)?;
    let semantic_inference = if let Some(user_text) = current_user_utterance(&request.signal) {
        let outcome = state
            .modules
            .text_affect_inference
            .infer(TextAffectInferenceRequest {
                user_text: user_text.to_string(),
                recent_turns: request
                    .recent_turns
                    .iter()
                    .map(|turn| TextAffectContextTurn {
                        role: match turn.role {
                            AffectiveLabTurnRole::User => TextAffectTurnRole::User,
                            AffectiveLabTurnRole::Assistant => TextAffectTurnRole::Assistant,
                        },
                        text: turn.text.trim().to_string(),
                    })
                    .collect(),
            })
            .await;
        if let Some(event) = semantic_affect_event(&prepared.event, &outcome) {
            prepared.event = event;
        }
        AffectiveLabSemanticInferenceTrace::from_outcome(&outcome)
    } else if let Some(bundle) = request.signal.observation_bundle.as_ref() {
        if let Some((semantic_request, outcome)) =
            infer_observation_bundle(state.modules.text_affect_inference.as_ref(), bundle).await
        {
            prepared = observation::prepare_observation_bundle_with_semantic(
                user_id,
                bundle,
                Some((&semantic_request, &outcome)),
            )?;
            AffectiveLabSemanticInferenceTrace::from_outcome(&outcome)
        } else {
            AffectiveLabSemanticInferenceTrace::not_applicable(
                "structured_observation",
                "no_eligible_recent_user_turn",
            )
        }
    } else {
        match request.signal.kind {
            AffectiveSignalKind::UserText => {
                // Kept only for the old API contract. New UI presets use user_utterance.
                let evaluation = evaluate_prepared(user_id, request, prepared.clone(), None)?;
                return Ok((evaluation, prepared));
            }
            AffectiveSignalKind::Observation | AffectiveSignalKind::ObservationBundle => {
                AffectiveLabSemanticInferenceTrace::not_applicable(
                    "structured_observation",
                    "structured_observation_does_not_require_text_inference",
                )
            }
            AffectiveSignalKind::UserUtterance => {
                unreachable!("validated user_utterance always contains text")
            }
        }
    };
    let evaluation =
        evaluate_prepared(user_id, request, prepared.clone(), Some(semantic_inference))?;
    Ok((evaluation, prepared))
}

async fn infer_observation_bundle(
    inference: &dyn TextAffectInference,
    bundle: &ObservationBundleInput,
) -> Option<(
    observation::ObservationBundleSemanticRequest,
    TextAffectInferenceOutcome,
)> {
    let semantic = observation::observation_bundle_semantic_request(bundle)?;
    let outcome = inference.infer(semantic.request.clone()).await;
    Some((semantic, outcome))
}

fn current_user_utterance(signal: &AffectiveSignalInput) -> Option<&str> {
    match signal.kind {
        AffectiveSignalKind::UserUtterance => signal
            .user_utterance
            .as_ref()
            .map(|utterance| utterance.text.trim()),
        _ => None,
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/affective-lab/simulate", post(simulate))
        .route("/affective-lab/start-chat", post(start_chat))
}

fn evaluate_request(user_id: &str, request: &AffectiveLabRequest) -> Result<Evaluation> {
    validate_signal(&request.signal)?;
    validate_recent_turns(&request.recent_turns)?;
    validate_context(&request.context)?;
    validate_feedback(request.feedback.as_ref())?;

    let prepared = prepare_signal(user_id, &request.signal)?;
    let inference = match request.signal.kind {
        AffectiveSignalKind::UserText => None,
        AffectiveSignalKind::UserUtterance => {
            Some(AffectiveLabSemanticInferenceTrace::not_applicable(
                "semantic_inference_not_invoked",
                "async_semantic_inference_required",
            ))
        }
        AffectiveSignalKind::Observation | AffectiveSignalKind::ObservationBundle => {
            Some(AffectiveLabSemanticInferenceTrace::not_applicable(
                "structured_observation",
                "structured_observation_does_not_require_text_inference",
            ))
        }
    };
    evaluate_prepared(user_id, request, prepared, inference)
}

fn evaluate_prepared(
    user_id: &str,
    request: &AffectiveLabRequest,
    mut prepared: observation::PreparedSignal,
    semantic_inference: Option<AffectiveLabSemanticInferenceTrace>,
) -> Result<Evaluation> {
    let now = prepared.evaluation_time;
    let clock = FixedClock::new(now);
    let mut cognition = CognitiveRuntime::new(clock.clone());
    let step = cognition.process_event(&prepared.event);
    observation::finalize_evidence_trace(&mut prepared.evidence_trace, &step);
    if let Some(inference) = semantic_inference.as_ref() {
        annotate_semantic_evidence_trace(&mut prepared.evidence_trace, inference);
    }
    let estimate = step.user_affect_estimate.clone();
    let thought = step.thought.clone();
    let context = initiative_context(&request.context, &prepared.evidence_trace, now);
    let mut coordinator = InitiativeCoordinator::default();

    let simulation = match (estimate.as_ref(), thought.as_ref()) {
        (Some(estimate), Some(thought)) => Some(coordinator.simulate_affective_support(
            estimate,
            cognition.affect_state(),
            &cognition.personality(),
            thought,
            &context,
        )),
        _ => None,
    };
    let initiative = simulation.as_ref().map(initiative_trace);
    let opening_content = simulation
        .as_ref()
        .and_then(|simulation| simulation.receipt.as_ref())
        .filter(|receipt| receipt.action.is_spoken())
        .and_then(|receipt| receipt.expression.utterance.clone());
    let preview_delivery = if simulation
        .as_ref()
        .and_then(|simulation| simulation.receipt.as_ref())
        .is_some()
    {
        AffectiveLabDelivery::MockPreview
    } else {
        AffectiveLabDelivery::None
    };
    let reason = evaluation_reason(&step, simulation.as_ref());

    let correction = if let Some(feedback) = request.feedback.as_ref() {
        let estimate = estimate.as_ref().ok_or_else(|| {
            AppError::Validation("feedback requires an affect estimate".to_string())
        })?;
        let target = feedback
            .target
            .as_ref()
            .expect("wrong_inference target was validated");
        if target.estimate_id != estimate.id
            || target.episode_id != estimate.episode_id
            || target.estimate_fingerprint != estimate.estimate_fingerprint
        {
            return Err(AppError::Validation(
                "feedback.target does not match the recomputed affect estimate".to_string(),
            ));
        }
        let feedback_event_id = wrong_inference_event_id(user_id, target);
        let trust_before = cognition.relationship_trust();
        let reliability_before = estimate
            .source_modalities
            .iter()
            .map(|modality| (*modality, cognition.modality_reliability(*modality, now)))
            .collect::<Vec<_>>();
        let source_reliability_before = estimate
            .supporting_contributions
            .iter()
            .map(|contribution| {
                (
                    contribution.clone(),
                    cognition.source_reliability(contribution, now),
                )
            })
            .collect::<Vec<_>>();
        let correction_event = CognitiveEvent::wrong_inference(
            &feedback_event_id,
            user_id,
            WrongInferenceFeedback {
                estimate_id: target.estimate_id.clone(),
                episode_id: target.episode_id.clone(),
                estimate_fingerprint: target.estimate_fingerprint.clone(),
            },
            clock.now(),
        )
        .with_channel_id(WEB_CHANNEL_ID);
        let correction_step = cognition.process_event(&correction_event);
        let outcome = coordinator.record_wrong_inference(
            &feedback_event_id,
            &estimate.id,
            &estimate.episode_id,
            clock.now(),
        );
        let trust_after = cognition.relationship_trust();
        let reliability = reliability_before
            .into_iter()
            .map(|(modality, before)| {
                json!({
                    "modality": modality_name(modality),
                    "before": before,
                    "after": cognition.modality_reliability(modality, now),
                })
            })
            .collect::<Vec<_>>();
        let source_reliability = source_reliability_before
            .into_iter()
            .map(|(contribution, before)| {
                json!({
                    "source_key": contribution.source_key,
                    "observation_kind": contribution.observation_kind,
                    "provider": contribution.provider,
                    "feature_keys": contribution.feature_keys,
                    "before": before,
                    "after": cognition.source_reliability(&contribution, now),
                })
            })
            .collect::<Vec<_>>();
        let corrected_estimate = cognition
            .estimates()
            .iter()
            .find(|candidate| candidate.id == estimate.id);
        let corrected_thought = thought.as_ref().and_then(|thought| {
            cognition
                .thoughts()
                .iter()
                .find(|candidate| candidate.id == thought.id)
        });
        let after_correction = match (corrected_estimate, corrected_thought) {
            (Some(estimate), Some(thought)) => Some(coordinator.simulate_affective_support(
                estimate,
                cognition.affect_state(),
                &cognition.personality(),
                thought,
                &context,
            )),
            _ => None,
        };

        Some(json!({
            "target": target,
            "affected_sources": estimate.supporting_contributions,
            "reliability_scope": "runtime_only",
            "cognitive_step": correction_step,
            "initiative_after_correction": after_correction.as_ref().map(initiative_trace),
            "outcome": outcome,
            "relationship_trust": {
                "before": trust_before,
                "after": trust_after,
            },
            "modality_reliability": reliability,
            "source_reliability": source_reliability,
        }))
    } else {
        None
    };

    let semantic_inference = semantic_inference.unwrap_or_else(|| legacy_lexical_trace(&step));
    Ok(Evaluation {
        clock: now,
        cognition: serde_json::to_value(step).map_err(|error| AppError::Internal(error.into()))?,
        initiative,
        correction,
        evidence_trace: prepared.evidence_trace,
        semantic_inference,
        opening_content,
        preview_delivery,
        reason,
    })
}

fn annotate_semantic_evidence_trace(
    evidence_trace: &mut AffectiveEvidenceTrace,
    inference: &AffectiveLabSemanticInferenceTrace,
) {
    let Some(observation) = evidence_trace
        .observations
        .iter_mut()
        .find(|observation| observation.kind == "user_utterance")
    else {
        return;
    };
    if let Some(facts) = observation.facts.as_object_mut() {
        facts.insert("semantic_engine".to_string(), json!(inference.engine));
        facts.insert("semantic_provider".to_string(), json!(inference.provider));
        facts.insert("semantic_model".to_string(), json!(inference.model));
        facts.insert(
            "semantic_latency_ms".to_string(),
            json!(inference.latency_ms),
        );
    }
    observation.reason_codes.push(format!(
        "semantic_inference:{}",
        snake_case_debug(inference.status)
    ));
    for contribution in &mut evidence_trace.fusion.contributions {
        contribution.provider = inference.provider.clone();
    }
    for group in &mut evidence_trace.fusion.correlation_groups {
        group.provider = inference.provider.clone();
    }
}

fn legacy_lexical_trace(
    step: &crate::cognition::CognitiveStep,
) -> AffectiveLabSemanticInferenceTrace {
    let claims = step
        .user_affect_estimate
        .as_ref()
        .map(|estimate| {
            estimate
                .candidates
                .iter()
                .map(|candidate| AffectiveLabSemanticClaimTrace {
                    subject: "current_user".to_string(),
                    label: snake_case_debug(candidate.label),
                    score: candidate.probability,
                    authority: if estimate.self_report {
                        "explicit_self_report".to_string()
                    } else {
                        "implicit_inference".to_string()
                    },
                    polarity: "affirmed".to_string(),
                    raw_score: candidate.probability,
                    source_cap: if estimate.self_report { 0.95 } else { 0.80 },
                    uncertainty_cap: 1.0,
                    final_confidence: candidate.probability,
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    AffectiveLabSemanticInferenceTrace {
        status: if claims.is_empty() {
            AffectiveLabInferenceStatus::NoEvidence
        } else {
            AffectiveLabInferenceStatus::Inferred
        },
        engine: "legacy_lexical_v1".to_string(),
        profile: "local".to_string(),
        provider: "cognition_runtime".to_string(),
        model: None,
        prompt_version: "legacy_lexical_v1".to_string(),
        schema_version: "affective-lab-semantic-trace-v1".to_string(),
        latency_ms: 0,
        subject: if claims.is_empty() {
            "unclear".to_string()
        } else {
            "current_user".to_string()
        },
        speech_act: if step
            .user_affect_estimate
            .as_ref()
            .is_some_and(|estimate| estimate.self_report)
        {
            "explicit_self_report".to_string()
        } else if claims.is_empty() {
            "no_affect".to_string()
        } else {
            "implicit_signal".to_string()
        },
        mixed: claims.len() > 1,
        uncertainty: claims
            .iter()
            .map(|claim| claim.final_confidence)
            .max_by(f32::total_cmp)
            .map(|confidence| 1.0 - confidence)
            .unwrap_or(1.0),
        reason_codes: vec!["legacy_compatibility_path".to_string()],
        evidence_spans: Vec::new(),
        claims,
    }
}

fn validate_recent_turns(turns: &[AffectiveLabRecentTurnInput]) -> Result<()> {
    if turns.len() > MAX_SEMANTIC_RECENT_TURNS {
        return Err(AppError::Validation(format!(
            "recent_turns must contain at most {MAX_SEMANTIC_RECENT_TURNS} turns"
        )));
    }

    let mut total_chars = 0usize;
    for (index, turn) in turns.iter().enumerate() {
        let text = turn.text.trim();
        if text.is_empty() {
            return Err(AppError::Validation(format!(
                "recent_turns[{index}].text cannot be empty"
            )));
        }
        let chars = text.chars().count();
        if chars > MAX_SIGNAL_TEXT_CHARS {
            return Err(AppError::Validation(format!(
                "recent_turns[{index}].text must be at most {MAX_SIGNAL_TEXT_CHARS} characters"
            )));
        }
        total_chars = total_chars.saturating_add(chars);
    }
    if total_chars > MAX_RECENT_TURN_CONTEXT_CHARS {
        return Err(AppError::Validation(format!(
            "recent_turns text must total at most {MAX_RECENT_TURN_CONTEXT_CHARS} characters"
        )));
    }
    Ok(())
}

fn validate_feedback(feedback: Option<&AffectiveFeedbackInput>) -> Result<()> {
    let Some(feedback) = feedback else {
        return Ok(());
    };
    let target = feedback.target.as_ref().ok_or_else(|| {
        AppError::Validation("feedback.target is required for wrong_inference".to_string())
    })?;
    for (name, value) in [
        ("feedback.target.estimate_id", &target.estimate_id),
        ("feedback.target.episode_id", &target.episode_id),
        (
            "feedback.target.estimate_fingerprint",
            &target.estimate_fingerprint,
        ),
    ] {
        if value.trim().is_empty() {
            return Err(AppError::Validation(format!("{name} cannot be empty")));
        }
    }
    Ok(())
}

fn wrong_inference_event_id(user_id: &str, target: &AffectiveFeedbackTargetInput) -> String {
    let digest = Sha256::digest(
        format!(
            "project-alia:wrong-inference:v2\0{user_id}\0{}\0{}\0{}",
            target.estimate_id, target.episode_id, target.estimate_fingerprint
        )
        .as_bytes(),
    );
    format!(
        "affective-lab:feedback:wrong-inference:{}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

fn validate_signal(signal: &AffectiveSignalInput) -> Result<()> {
    if let Some(probability) = signal.probability {
        validate_unit("signal.probability", probability)?;
    }

    match signal.kind {
        AffectiveSignalKind::UserText => {
            let text = signal
                .text
                .as_deref()
                .ok_or_else(|| AppError::Validation("signal.text is required".to_string()))?;
            validate_text(text)?;
        }
        AffectiveSignalKind::Observation => {
            if signal.label.is_none() {
                return Err(AppError::Validation(
                    "signal.label is required for an observation".to_string(),
                ));
            }
            if signal.probability.is_none() {
                return Err(AppError::Validation(
                    "signal.probability is required for an observation".to_string(),
                ));
            }
            let modalities = signal.modalities.as_ref().ok_or_else(|| {
                AppError::Validation("signal.modalities is required for an observation".to_string())
            })?;
            if modalities.is_empty() {
                return Err(AppError::Validation(
                    "signal.modalities cannot be empty".to_string(),
                ));
            }
        }
        AffectiveSignalKind::UserUtterance => {
            if signal.user_utterance.is_none() {
                return Err(AppError::Validation(
                    "signal.user_utterance is required for user_utterance".to_string(),
                ));
            }
        }
        AffectiveSignalKind::ObservationBundle => {
            if signal.observation_bundle.is_none() {
                return Err(AppError::Validation(
                    "signal.observation_bundle is required for observation_bundle".to_string(),
                ));
            }
        }
    }
    Ok(())
}

fn validate_text(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(AppError::Validation(
            "signal.text cannot be empty".to_string(),
        ));
    }
    if text.chars().count() > MAX_SIGNAL_TEXT_CHARS {
        return Err(AppError::Validation(format!(
            "signal.text must be at most {MAX_SIGNAL_TEXT_CHARS} characters"
        )));
    }
    Ok(())
}

fn normalize_idempotency_key(value: Option<&str>) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::Validation(
            "idempotency_key cannot be empty".to_string(),
        ));
    }
    if value.chars().count() > MAX_IDEMPOTENCY_KEY_CHARS {
        return Err(AppError::Validation(format!(
            "idempotency_key must be at most {MAX_IDEMPOTENCY_KEY_CHARS} characters"
        )));
    }
    Ok(Some(value.to_string()))
}

fn validate_context(context: &InitiativeContextInput) -> Result<()> {
    for (name, value) in [
        ("context.interruption_risk", context.interruption_risk),
        ("context.repetition", context.repetition),
        ("context.recent_correction", context.recent_correction),
        ("context.interaction_load", context.interaction_load),
        ("context.evidence_conflict", context.evidence_conflict),
        ("context.modality_cost", context.modality_cost),
        ("context.novelty", context.novelty),
        ("context.social_opening", context.social_opening),
        ("context.relationship_fit", context.relationship_fit),
    ] {
        if let Some(value) = value {
            validate_unit(name, value)?;
        }
    }
    Ok(())
}

fn validate_unit(name: &str, value: f32) -> Result<()> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(AppError::Validation(format!(
            "{name} must be a finite number between 0 and 1"
        )));
    }
    Ok(())
}

fn prepare_signal(
    user_id: &str,
    signal: &AffectiveSignalInput,
) -> Result<observation::PreparedSignal> {
    match signal.kind {
        AffectiveSignalKind::UserText => observation::prepare_legacy_user_text(
            user_id,
            signal
                .text
                .as_deref()
                .expect("validated user text must be present")
                .trim(),
            fixed_clock_time(),
        ),
        AffectiveSignalKind::Observation => {
            let modalities = signal
                .modalities
                .as_ref()
                .expect("validated observation modalities must be present")
                .iter()
                .copied()
                .map(evidence_modality_input_name)
                .map(str::to_string)
                .collect::<Vec<_>>();
            observation::prepare_legacy_observation(
                user_id,
                signal
                    .label
                    .expect("validated observation label must be present"),
                signal
                    .probability
                    .expect("validated observation probability must be present"),
                modalities,
                fixed_clock_time(),
            )
        }
        AffectiveSignalKind::UserUtterance => observation::prepare_user_utterance(
            user_id,
            signal
                .user_utterance
                .as_ref()
                .expect("validated user utterance must be present"),
        ),
        AffectiveSignalKind::ObservationBundle => observation::prepare_observation_bundle(
            user_id,
            signal
                .observation_bundle
                .as_ref()
                .expect("validated observation bundle must be present"),
        ),
    }
}

fn evidence_modality_input_name(modality: EvidenceModalityInput) -> &'static str {
    match modality {
        EvidenceModalityInput::Text => "text",
        EvidenceModalityInput::UserSelfReport => "user_self_report",
        EvidenceModalityInput::VoiceProsody => "voice_prosody",
        EvidenceModalityInput::Face => "face",
        EvidenceModalityInput::Posture => "posture",
        EvidenceModalityInput::Presence => "presence",
        EvidenceModalityInput::InteractionRhythm => "interaction_rhythm",
        EvidenceModalityInput::Mock => "mock",
        EvidenceModalityInput::Other => "other",
    }
}

fn initiative_context(
    input: &InitiativeContextInput,
    evidence_trace: &AffectiveEvidenceTrace,
    now: DateTime<Utc>,
) -> InitiativeContext {
    let mut context = InitiativeContext::available(now);
    context.active_web_session = true;
    context.relationship_fit = 0.60;
    context.interruption_risk = 0.02;
    context.modality_cost = 0.02;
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
    apply_bool(input.fresh_presence, &mut context.fresh_presence);
    if observation::has_fresh_user_presence(evidence_trace, now) {
        context.fresh_presence = true;
    }
    apply_bool(input.active_web_session, &mut context.active_web_session);
    apply_bool(
        input.understanding_question_needed,
        &mut context.understanding_question_needed,
    );
    if let Some(fresh) = input.awake_evidence_fresh {
        context.awake_evidence_at = fresh.then_some(now);
    }

    apply_number(input.interruption_risk, &mut context.interruption_risk);
    apply_number(input.repetition, &mut context.repetition);
    apply_number(input.recent_correction, &mut context.recent_correction);
    apply_number(input.interaction_load, &mut context.interaction_load);
    apply_number(input.evidence_conflict, &mut context.evidence_conflict);
    apply_number(input.modality_cost, &mut context.modality_cost);
    apply_number(input.novelty, &mut context.novelty);
    apply_number(input.social_opening, &mut context.social_opening);
    apply_number(input.relationship_fit, &mut context.relationship_fit);
    if evidence_trace.fusion.conflict {
        context.evidence_conflict = 1.0;
    }
    context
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

fn initiative_trace(simulation: &AffectiveSupportSimulation) -> Value {
    json!({
        "candidates": simulation.candidates,
        "decision": simulation.decision,
        "receipt": simulation.receipt,
        "receipt_semantics": "mock_preview_only",
    })
}

fn evaluation_reason(
    step: &crate::cognition::CognitiveStep,
    simulation: Option<&AffectiveSupportSimulation>,
) -> String {
    if let Some(simulation) = simulation {
        return simulation.decision.reason_code.clone();
    }
    if step.user_affect_estimate.is_none() {
        return step
            .ignored_reason
            .clone()
            .unwrap_or_else(|| "no_affect_estimate".to_string());
    }
    "no_grounded_thought".to_string()
}

fn modality_name(modality: EvidenceModality) -> &'static str {
    match modality {
        EvidenceModality::Text => "text",
        EvidenceModality::UserSelfReport => "user_self_report",
        EvidenceModality::VoiceProsody => "voice_prosody",
        EvidenceModality::Face => "face",
        EvidenceModality::Posture => "posture",
        EvidenceModality::Presence => "presence",
        EvidenceModality::InteractionRhythm => "interaction_rhythm",
        EvidenceModality::ProviderAssertion => "provider_assertion",
        EvidenceModality::Mock => "mock",
        EvidenceModality::Other => "other",
    }
}

fn fixed_clock_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 7, 21, 9, 30, 0)
        .single()
        .expect("valid affective-lab clock")
}

fn formal_chat_opening(evaluation: &Evaluation) -> Option<&str> {
    evaluation.opening_content.as_deref()
}

fn validate_formal_chat_signal(signal: &AffectiveSignalInput) -> Result<()> {
    if signal.kind == AffectiveSignalKind::UserText {
        return Err(AppError::Validation(
            "legacy_preview_only: signal.kind=user_text cannot start formal Chat; create a user_utterance semantic preview"
                .to_string(),
        ));
    }
    Ok(())
}

fn validate_formal_chat_evaluation(evaluation: &Evaluation) -> Result<()> {
    if evaluation.semantic_inference.engine == LEGACY_LEXICAL_ENGINE {
        return Err(AppError::Validation(
            "legacy_preview_only: semantic_inference.engine=legacy_lexical_v1 cannot start formal Chat"
                .to_string(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FormalChatIdentity {
    conversation_id: Uuid,
    turn_id: Uuid,
    message_id: Uuid,
    event_id: Uuid,
}

impl FormalChatIdentity {
    fn new(user_id: &str, idempotency_key: Option<&str>) -> Self {
        let Some(idempotency_key) = idempotency_key else {
            return Self {
                conversation_id: Uuid::new_v4(),
                turn_id: Uuid::new_v4(),
                message_id: Uuid::new_v4(),
                event_id: Uuid::new_v4(),
            };
        };
        Self {
            conversation_id: deterministic_formal_chat_uuid(
                user_id,
                idempotency_key,
                "conversation",
            ),
            turn_id: deterministic_formal_chat_uuid(user_id, idempotency_key, "turn"),
            message_id: deterministic_formal_chat_uuid(user_id, idempotency_key, "message"),
            event_id: deterministic_formal_chat_uuid(user_id, idempotency_key, "event"),
        }
    }
}

fn deterministic_formal_chat_uuid(user_id: &str, idempotency_key: &str, kind: &str) -> Uuid {
    let digest = Sha256::digest(
        format!("project-alia:affective-lab:start-chat:v1\0{user_id}\0{idempotency_key}\0{kind}")
            .as_bytes(),
    );
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // Mark the hash-derived identifier as an RFC 9562 variant/version 8 custom UUID.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

fn sha256_fingerprint(value: &[u8]) -> String {
    Sha256::digest(value)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn find_existing_formal_chat(
    state: &AppState,
    identity: FormalChatIdentity,
    user_id: &str,
    key_fingerprint: &str,
    request_fingerprint: &str,
    opening_content: &str,
) -> Result<Option<Uuid>> {
    let Some(session) = chat_session::Entity::find_by_id(identity.conversation_id)
        .one(&state.db)
        .await
        .map_err(AppError::Database)?
    else {
        return Ok(None);
    };

    let session_matches = session.channel_id == WEB_CHANNEL_ID
        && session.creator_id.as_deref() == Some(user_id)
        && session.name.as_deref() == Some(FORMAL_CHAT_TITLE);
    let event = conversation_event::Entity::find()
        .filter(conversation_event::Column::SessionId.eq(identity.conversation_id))
        .filter(conversation_event::Column::TurnId.eq(identity.turn_id))
        .filter(conversation_event::Column::Sequence.eq(0))
        .one(&state.db)
        .await
        .map_err(AppError::Database)?;
    let event_matches = event.as_ref().is_some_and(|event| {
        event.id == identity.event_id
            && event.event_type == "affective_initiative_opening"
            && event.actor == "initiative"
            && event
                .payload
                .pointer("/idempotency/key_fingerprint")
                .and_then(Value::as_str)
                == Some(key_fingerprint)
    });

    if !session_matches || !event_matches {
        return Err(AppError::Internal(anyhow::anyhow!(
            "formal-chat idempotency identity collision"
        )));
    }
    if event
        .as_ref()
        .and_then(|event| event.payload.pointer("/idempotency/request_fingerprint"))
        .and_then(Value::as_str)
        != Some(request_fingerprint)
    {
        return Err(AppError::Validation(
            "idempotency_key was already used for a different formal-chat request".to_string(),
        ));
    }

    let message = chat_message::Entity::find_by_id(identity.message_id)
        .one(&state.db)
        .await
        .map_err(AppError::Database)?;
    if !message.as_ref().is_some_and(|message| {
        message.session_id == identity.conversation_id
            && message.user_id.is_none()
            && message.role == "assistant"
            && message.content == opening_content
    }) {
        return Err(AppError::Internal(anyhow::anyhow!(
            "formal-chat idempotency record is incomplete"
        )));
    }

    Ok(Some(identity.conversation_id))
}

async fn recover_existing_formal_chat(
    state: &AppState,
    user_id: &str,
    idempotency_key: &str,
    request_fingerprint: &str,
) -> Result<Option<(Uuid, Evaluation)>> {
    let identity = FormalChatIdentity::new(user_id, Some(idempotency_key));
    let key_fingerprint = sha256_fingerprint(format!("{user_id}\0{idempotency_key}").as_bytes());
    let Some(session) = chat_session::Entity::find_by_id(identity.conversation_id)
        .one(&state.db)
        .await
        .map_err(AppError::Database)?
    else {
        return Ok(None);
    };
    let event = conversation_event::Entity::find()
        .filter(conversation_event::Column::SessionId.eq(identity.conversation_id))
        .filter(conversation_event::Column::TurnId.eq(identity.turn_id))
        .filter(conversation_event::Column::Sequence.eq(0))
        .one(&state.db)
        .await
        .map_err(AppError::Database)?
        .ok_or_else(|| {
            AppError::Internal(anyhow::anyhow!(
                "formal-chat idempotency record is incomplete"
            ))
        })?;
    let session_matches = session.channel_id == WEB_CHANNEL_ID
        && session.creator_id.as_deref() == Some(user_id)
        && session.name.as_deref() == Some(FORMAL_CHAT_TITLE);
    let event_matches = event.id == identity.event_id
        && event.event_type == "affective_initiative_opening"
        && event.actor == "initiative"
        && event
            .payload
            .pointer("/idempotency/key_fingerprint")
            .and_then(Value::as_str)
            == Some(key_fingerprint.as_str());
    if !session_matches || !event_matches {
        return Err(AppError::Internal(anyhow::anyhow!(
            "formal-chat idempotency identity collision"
        )));
    }
    if event
        .payload
        .pointer("/idempotency/request_fingerprint")
        .and_then(Value::as_str)
        != Some(request_fingerprint)
    {
        return Err(AppError::Validation(
            "idempotency_key was already used for a different formal-chat request".to_string(),
        ));
    }
    let evaluation = event
        .payload
        .get("lab_evaluation")
        .cloned()
        .ok_or_else(|| {
            AppError::Internal(anyhow::anyhow!(
                "formal-chat idempotency record has no reusable lab evaluation"
            ))
        })
        .and_then(|value| {
            serde_json::from_value::<Evaluation>(value)
                .map_err(|error| AppError::Internal(error.into()))
        })?;
    let message = chat_message::Entity::find_by_id(identity.message_id)
        .one(&state.db)
        .await
        .map_err(AppError::Database)?;
    if !message.as_ref().is_some_and(|message| {
        message.session_id == identity.conversation_id
            && message.user_id.is_none()
            && message.role == "assistant"
            && evaluation.opening_content.as_deref() == Some(message.content.as_str())
    }) {
        return Err(AppError::Internal(anyhow::anyhow!(
            "formal-chat idempotency record is incomplete"
        )));
    }
    Ok(Some((identity.conversation_id, evaluation)))
}

async fn set_active_formal_chat(state: &AppState, user_id: &str, conversation_id: Uuid) {
    if let Err(error) = state
        .modules
        .conversation
        .set_active_session(WEB_CHANNEL_ID, user_id, conversation_id)
        .await
    {
        tracing::warn!(
            error = ?error,
            %conversation_id,
            "formal proactive chat persisted but could not be set active"
        );
    }
}

async fn persist_formal_chat(
    state: &AppState,
    user_id: &str,
    evaluation: &Evaluation,
    opening_content: &str,
    idempotency_key: Option<&str>,
    request_fingerprint: &str,
) -> Result<Uuid> {
    let identity = FormalChatIdentity::new(user_id, idempotency_key);
    let key_fingerprint =
        idempotency_key.map(|key| sha256_fingerprint(format!("{user_id}\0{key}").as_bytes()));
    if let Some(key_fingerprint) = key_fingerprint.as_deref()
        && let Some(conversation_id) = find_existing_formal_chat(
            state,
            identity,
            user_id,
            key_fingerprint,
            request_fingerprint,
            opening_content,
        )
        .await?
    {
        set_active_formal_chat(state, user_id, conversation_id).await;
        return Ok(conversation_id);
    }

    let conversation_id = identity.conversation_id;
    let persisted_at = Utc::now();
    let payload = json!({
        "turn_origin": "initiative",
        "cognitive_origin": "initiative_assistant",
        "delivery": "web_chat_persisted",
        "automatic_trigger": false,
        "tts": false,
        "cognition_persisted": false,
        "idempotency": key_fingerprint.as_ref().map(|key_fingerprint| json!({
            "key_fingerprint": key_fingerprint,
            "request_fingerprint": request_fingerprint,
        })),
        "lab_evaluation": evaluation,
        "opening_message": {
            "role": "assistant",
            "content": opening_content,
        },
        "trace": {
            "clock": evaluation.clock.to_rfc3339(),
            "evidence": evaluation.evidence_trace,
            "cognition": evaluation.cognition,
            "initiative": evaluation.initiative,
            "correction": evaluation.correction,
        },
    });

    let transaction = state.db.begin().await.map_err(AppError::Database)?;
    let insert_result = async {
        chat_session::ActiveModel {
            id: Set(conversation_id),
            channel_id: Set(WEB_CHANNEL_ID.to_string()),
            creator_id: Set(Some(user_id.to_string())),
            name: Set(Some(FORMAL_CHAT_TITLE.to_string())),
            created_at: Set(persisted_at.into()),
            updated_at: Set(persisted_at.into()),
        }
        .insert(&transaction)
        .await?;
        chat_message::ActiveModel {
            id: Set(identity.message_id),
            session_id: Set(conversation_id),
            user_id: Set(None),
            role: Set("assistant".to_string()),
            content: Set(opening_content.to_string()),
            created_at: Set(persisted_at.into()),
        }
        .insert(&transaction)
        .await?;
        conversation_event::ActiveModel {
            id: Set(identity.event_id),
            session_id: Set(conversation_id),
            turn_id: Set(identity.turn_id),
            sequence: Set(0),
            event_type: Set("affective_initiative_opening".to_string()),
            actor: Set("initiative".to_string()),
            summary: Set(Some(
                "Alia initiated a Web conversation from the affective lab".to_string(),
            )),
            payload: Set(payload),
            created_at: Set(persisted_at.into()),
        }
        .insert(&transaction)
        .await?;
        Ok::<(), sea_orm::DbErr>(())
    }
    .await;
    if let Err(error) = insert_result {
        if let Err(rollback_error) = transaction.rollback().await {
            tracing::error!(
                error = ?rollback_error,
                %conversation_id,
                "failed to roll back formal proactive chat transaction"
            );
        }
        // Idempotent retries share the deterministic chat-session primary key. If two requests
        // raced, PostgreSQL lets one transaction commit and rejects the other insert; after the
        // rollback the loser can safely return the fully verified committed record.
        if let Some(key_fingerprint) = key_fingerprint.as_deref()
            && let Some(existing_conversation_id) = find_existing_formal_chat(
                state,
                identity,
                user_id,
                key_fingerprint,
                request_fingerprint,
                opening_content,
            )
            .await?
        {
            set_active_formal_chat(state, user_id, existing_conversation_id).await;
            return Ok(existing_conversation_id);
        }
        return Err(AppError::Database(error));
    }
    transaction.commit().await.map_err(AppError::Database)?;

    set_active_formal_chat(state, user_id, conversation_id).await;

    Ok(conversation_id)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::cognition::AffectEstimateStatus;
    use crate::text_affect_inference::{
        TextAffectClaim, TextAffectClaimAuthority, TextAffectClaimPolarity,
        TextAffectInferenceMetadata, TextAffectReasonCode, TextAffectSpeechAct, TextAffectSubject,
    };

    fn request(value: Value) -> AffectiveLabRequest {
        serde_json::from_value(value).expect("valid affective-lab request fixture")
    }

    struct CountingTextAffectInference {
        calls: AtomicUsize,
        requests: std::sync::Mutex<Vec<TextAffectInferenceRequest>>,
    }

    #[async_trait::async_trait]
    impl TextAffectInference for CountingTextAffectInference {
        async fn infer(&self, request: TextAffectInferenceRequest) -> TextAffectInferenceOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.requests.lock().unwrap().push(request);
            TextAffectInferenceOutcome {
                status: TextAffectInferenceStatus::NoEvidence,
                subject: TextAffectSubject::Unclear,
                speech_act: TextAffectSpeechAct::NoAffect,
                candidates: Vec::new(),
                uncertainty: 1.0,
                reason_codes: vec![TextAffectReasonCode::NoAffectLanguage],
                evidence_spans: Vec::new(),
                metadata: TextAffectInferenceMetadata {
                    schema_version: "text-affect-inference-v1".to_string(),
                    prompt_version: "test-prompt-v1".to_string(),
                    evaluator: "counting_test_inference".to_string(),
                    profile: "test".to_string(),
                    provider: "test".to_string(),
                    model: Some("static".to_string()),
                    latency_ms: 1,
                },
            }
        }
    }

    fn evaluate_semantic_user_utterance(
        body: &AffectiveLabRequest,
        authority: TextAffectClaimAuthority,
    ) -> Evaluation {
        let (prepared, outcome) = prepare_semantic_user_utterance(body, authority);
        evaluate_prepared(
            "admin",
            body,
            prepared,
            Some(AffectiveLabSemanticInferenceTrace::from_outcome(&outcome)),
        )
        .expect("semantic evaluation succeeds")
    }

    fn prepare_semantic_user_utterance(
        body: &AffectiveLabRequest,
        authority: TextAffectClaimAuthority,
    ) -> (observation::PreparedSignal, TextAffectInferenceOutcome) {
        let mut prepared = prepare_signal("admin", &body.signal).expect("signal prepares");
        let text = current_user_utterance(&body.signal).expect("user utterance text");
        let outcome = TextAffectInferenceOutcome {
            status: TextAffectInferenceStatus::Inferred,
            subject: TextAffectSubject::CurrentUser,
            speech_act: match authority {
                TextAffectClaimAuthority::ExplicitSelfReport => {
                    TextAffectSpeechAct::ExplicitSelfReport
                }
                _ => TextAffectSpeechAct::ImplicitSignal,
            },
            candidates: vec![TextAffectClaim {
                subject: TextAffectSubject::CurrentUser,
                label: UserAffectLabel::Sadness,
                polarity: TextAffectClaimPolarity::Affirmed,
                authority,
                raw_probability: if authority == TextAffectClaimAuthority::ExplicitSelfReport {
                    0.95
                } else {
                    0.80
                },
                source_cap: authority.source_cap(TextAffectClaimPolarity::Affirmed),
            }],
            uncertainty: 0.1,
            reason_codes: vec![
                if authority == TextAffectClaimAuthority::ExplicitSelfReport {
                    TextAffectReasonCode::ExplicitEmotionStatement
                } else {
                    TextAffectReasonCode::ImplicitLowEnergy
                },
            ],
            evidence_spans: vec![text.to_string()],
            metadata: TextAffectInferenceMetadata {
                schema_version: "text-affect-inference-v1".to_string(),
                prompt_version: "test-prompt-v1".to_string(),
                evaluator: "static_test_inference".to_string(),
                profile: "test".to_string(),
                provider: "test".to_string(),
                model: Some("static".to_string()),
                latency_ms: 7,
            },
        };
        prepared.event = semantic_affect_event(&prepared.event, &outcome)
            .expect("current-user semantic claim becomes evidence");
        (prepared, outcome)
    }

    fn wrong_inference_feedback(evaluation: &Evaluation) -> AffectiveFeedbackInput {
        let estimate = evaluation
            .cognition
            .pointer("/user_affect_estimate")
            .expect("preview has an affect estimate");
        AffectiveFeedbackInput {
            kind: AffectiveFeedbackKind::WrongInference,
            target: Some(AffectiveFeedbackTargetInput {
                estimate_id: estimate["id"].as_str().expect("estimate id").to_string(),
                episode_id: estimate["episode_id"]
                    .as_str()
                    .expect("episode id")
                    .to_string(),
                estimate_fingerprint: estimate["estimate_fingerprint"]
                    .as_str()
                    .expect("estimate fingerprint")
                    .to_string(),
            }),
        }
    }

    #[tokio::test]
    async fn observation_bundle_invokes_semantic_inference_at_most_once() {
        let body = request(json!({
            "signal": {
                "kind": "observation_bundle",
                "observation_bundle": {
                    "bundle_id": "single-semantic-call",
                    "subject_user_id": "admin",
                    "origin": "operator_simulation",
                    "evaluated_at": "2026-07-21T09:30:00Z",
                    "evidence": [
                        {
                            "kind": "recent_user_turn",
                            "evidence_id": "turn-earlier",
                            "origin": "operator_simulation",
                            "provider": "conversation_history",
                            "observed_at": "2026-07-21T09:28:00Z",
                            "received_at": "2026-07-21T09:28:00Z",
                            "valid_until": "2026-07-21T10:28:00Z",
                            "quality": 1.0,
                            "correlation_group": "turn-earlier",
                            "message_id": "message-earlier",
                            "turn_id": "turn-earlier",
                            "actor": "user",
                            "turn_origin": "user_input",
                            "channel": "web",
                            "text": "前面也没弄明白"
                        },
                        {
                            "kind": "recent_user_turn",
                            "evidence_id": "turn-current",
                            "origin": "operator_simulation",
                            "provider": "conversation_history",
                            "observed_at": "2026-07-21T09:30:00Z",
                            "received_at": "2026-07-21T09:30:00Z",
                            "valid_until": "2026-07-21T10:30:00Z",
                            "quality": 1.0,
                            "correlation_group": "turn-current",
                            "message_id": "message-current",
                            "turn_id": "turn-current",
                            "actor": "user",
                            "turn_origin": "user_input",
                            "channel": "web",
                            "text": "什么都学不会了"
                        }
                    ]
                }
            }
        }));
        let inference = CountingTextAffectInference {
            calls: AtomicUsize::new(0),
            requests: std::sync::Mutex::new(Vec::new()),
        };
        let bundle = body.signal.observation_bundle.as_ref().unwrap();

        let (semantic, outcome) = infer_observation_bundle(&inference, bundle)
            .await
            .expect("eligible current user turn");

        assert_eq!(inference.calls.load(Ordering::SeqCst), 1);
        assert_eq!(semantic.evidence_id, "turn-current");
        assert_eq!(outcome.status, TextAffectInferenceStatus::NoEvidence);
        let requests = inference.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].user_text, "什么都学不会了");
        assert_eq!(requests[0].recent_turns.len(), 1);
    }

    #[test]
    fn inferred_sadness_returns_deterministic_spoken_preview() {
        let body = request(json!({
            "signal": {
                "kind": "user_text",
                "text": "今天什么都不想做"
            }
        }));

        let evaluation = evaluate_request("admin", &body).expect("evaluation succeeds");
        let response = evaluation.response(AffectiveLabMode::Simulation, None, None);

        assert_eq!(response.clock, "2026-07-21T09:30:00+00:00");
        assert_eq!(response.delivery, AffectiveLabDelivery::MockPreview);
        assert_eq!(
            response
                .opening_message
                .as_ref()
                .map(|message| message.content.as_str()),
            Some("我可能猜错了，不过你现在好像有点难受。我在。")
        );
        assert_eq!(
            response
                .initiative
                .as_ref()
                .and_then(|value| value.pointer("/decision/chosen_action"))
                .and_then(Value::as_str),
            Some("comfort_statement")
        );
        assert_eq!(
            response
                .initiative
                .as_ref()
                .and_then(|value| value.get("receipt_semantics"))
                .and_then(Value::as_str),
            Some("mock_preview_only")
        );
    }

    #[test]
    fn fresh_typed_presence_evidence_is_merged_into_initiative_context() {
        let body = request(json!({
            "signal": {
                "kind": "observation_bundle",
                "observation_bundle": {
                    "bundle_id": "presence-context",
                    "subject_user_id": "admin",
                    "origin": "operator_simulation",
                    "evaluated_at": "2026-07-21T09:30:00Z",
                    "evidence": [{
                        "kind": "sensor_observation",
                        "evidence_id": "presence-context-reading",
                        "origin": "operator_simulation",
                        "provider": "presence_registry",
                        "observed_at": "2026-07-21T09:29:00Z",
                        "received_at": "2026-07-21T09:29:01Z",
                        "valid_until": "2026-07-21T09:39:00Z",
                        "quality": 0.9,
                        "correlation_group": "presence-context-reading",
                        "features": [{"name": "user_present", "value": true, "confidence": 0.9}]
                    }]
                }
            },
            "context": { "fresh_presence": false }
        }));

        let prepared = prepare_signal("admin", &body.signal).expect("signal prepares");
        let context = initiative_context(
            &body.context,
            &prepared.evidence_trace,
            prepared.evaluation_time,
        );
        assert!(context.fresh_presence);
    }

    #[test]
    fn additive_user_utterance_preserves_text_inference_and_complete_trace() {
        let body = request(json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "utterance-low-energy",
                    "text": "今天什么都不想做",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:29:50Z",
                    "received_at": "2026-07-21T09:30:00Z"
                }
            }
        }));

        let evaluation =
            evaluate_semantic_user_utterance(&body, TextAffectClaimAuthority::ImplicitInference);
        let response = evaluation.response(AffectiveLabMode::Simulation, None, None);

        assert_eq!(response.delivery, AffectiveLabDelivery::MockPreview);
        assert_eq!(
            response
                .opening_message
                .as_ref()
                .map(|message| message.content.as_str()),
            Some("我可能猜错了，不过你现在好像有点难受。我在。")
        );
        assert_eq!(response.evidence_trace.fusion.source_cap, 0.80);
        assert_eq!(response.evidence_trace.fusion.independent_sources, 1);
        assert_eq!(response.evidence_trace.fusion.contributions.len(), 1);
        assert_eq!(
            response.evidence_trace.fusion.selected_label.as_deref(),
            Some("sadness")
        );
        assert_eq!(
            response.evidence_trace.observations[0].valid_until,
            Utc.with_ymd_and_hms(2026, 7, 21, 11, 29, 50)
                .single()
                .expect("valid estimate TTL")
        );
    }

    #[test]
    fn additive_explicit_self_report_uses_the_authenticated_cap() {
        let body = request(json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "utterance-self-report",
                    "text": "我现在很难过",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:30:00Z",
                    "received_at": "2026-07-21T09:30:00Z"
                }
            }
        }));

        let evaluation =
            evaluate_semantic_user_utterance(&body, TextAffectClaimAuthority::ExplicitSelfReport);
        assert_eq!(evaluation.evidence_trace.fusion.source_cap, 0.95);
        assert_eq!(
            evaluation.evidence_trace.fusion.selected_probability,
            Some(0.90)
        );
        assert!(
            evaluation
                .evidence_trace
                .fusion
                .reason_codes
                .iter()
                .any(|reason| reason == "authenticated_user_self_report_cap_0_95")
        );
    }

    #[test]
    fn legacy_observation_is_one_bounded_provider_assertion_even_if_marked_self_report() {
        let body = request(json!({
            "signal": {
                "kind": "observation",
                "label": "sadness",
                "probability": 0.99,
                "modalities": ["face", "posture", "user_self_report"],
                "self_report": true
            }
        }));

        let evaluation = evaluate_request("admin", &body).expect("evaluation succeeds");
        let response = evaluation.response(AffectiveLabMode::Simulation, None, None);
        let estimate_probability = response
            .cognition
            .pointer("/user_affect_estimate/candidates/0/probability")
            .and_then(Value::as_f64)
            .expect("legacy estimate probability");

        assert!((estimate_probability - 0.55).abs() < 0.0001);
        assert_eq!(response.evidence_trace.fusion.independent_sources, 1);
        assert_eq!(response.evidence_trace.fusion.source_cap, 0.55);
        assert_eq!(response.delivery, AffectiveLabDelivery::None);
        assert!(response.opening_message.is_none());
        assert!(
            response.evidence_trace.observations[0]
                .reason_codes
                .iter()
                .any(|reason| reason == "legacy_modalities_not_counted_as_independent")
        );
        for kind in [
            "recent_user_turn",
            "behavioral_observation",
            "sensor_observation",
            "audio_observation",
            "provider_affect_assertion",
        ] {
            assert_eq!(
                response
                    .evidence_trace
                    .source_status
                    .iter()
                    .find(|source| source.kind == kind)
                    .map(|source| source.status),
                Some(EvidenceTraceStatus::Missing)
            );
        }
    }

    #[test]
    fn visual_observation_creates_ambiguous_hypotheses_without_emotion_language() {
        let body = request(json!({
            "signal": {
                "kind": "observation_bundle",
                "observation_bundle": {
                    "bundle_id": "visual-staring-api",
                    "subject_user_id": "admin",
                    "origin": "operator_simulation",
                    "evaluated_at": "2026-07-21T09:30:00Z",
                    "evidence": [{
                        "kind": "behavioral_observation",
                        "evidence_id": "camera-staring",
                        "origin": "operator_simulation",
                        "provider": "simulated_camera",
                        "observed_at": "2026-07-21T09:27:00Z",
                        "received_at": "2026-07-21T09:27:01Z",
                        "valid_until": "2026-07-21T09:37:00Z",
                        "quality": 0.9,
                        "correlation_group": "camera-staring",
                        "summary": "用户持续发呆约三分钟，动作明显减少，目光固定",
                        "features": [
                            {"name": "gaze_fixed", "value": true, "confidence": 0.82},
                            {"name": "motion_reduced", "value": true, "confidence": 0.76}
                        ]
                    }]
                }
            }
        }));

        let evaluation = evaluate_request("admin", &body).expect("evaluation succeeds");
        let response = evaluation.response(AffectiveLabMode::Simulation, None, None);

        assert_ne!(response.reason, "no_user_affect_evidence");
        assert_eq!(response.delivery, AffectiveLabDelivery::None);
        assert!(response.opening_message.is_none());
        for label in ["sadness", "fatigue", "thinking", "distraction"] {
            assert!(
                response
                    .evidence_trace
                    .hypotheses
                    .iter()
                    .any(|hypothesis| hypothesis.label == label)
            );
        }
        assert!(
            response
                .evidence_trace
                .hypotheses
                .iter()
                .all(|hypothesis| hypothesis.probability <= 0.55)
        );
    }

    #[test]
    fn synchronous_multisource_bundle_remains_bounded_without_semantic_text_inference() {
        let body = request(json!({
            "signal": {
                "kind": "observation_bundle",
                "observation_bundle": {
                    "bundle_id": "multisource-support",
                    "subject_user_id": "admin",
                    "origin": "operator_simulation",
                    "evaluated_at": "2026-07-21T09:30:00Z",
                    "evidence": [
                        {
                            "kind": "recent_user_turn",
                            "evidence_id": "recent-user-low-energy",
                            "origin": "operator_simulation",
                            "provider": "conversation_history",
                            "observed_at": "2026-07-21T09:27:00Z",
                            "received_at": "2026-07-21T09:27:02Z",
                            "valid_until": "2026-07-21T09:37:00Z",
                            "quality": 0.92,
                            "correlation_group": "real-user-turn-1",
                            "message_id": "message-low-energy",
                            "turn_id": "turn-low-energy",
                            "actor": "user",
                            "turn_origin": "user_input",
                            "channel": "web",
                            "text": "最近几天都提不起劲，今天什么都不想做"
                        },
                        {
                            "kind": "behavioral_observation",
                            "evidence_id": "camera-low-motion",
                            "origin": "operator_simulation",
                            "provider": "simulated_camera",
                            "observed_at": "2026-07-21T09:27:00Z",
                            "received_at": "2026-07-21T09:27:02Z",
                            "valid_until": "2026-07-21T09:37:00Z",
                            "quality": 0.82,
                            "correlation_group": "camera-sequence-1",
                            "summary": "持续注视且动作减少",
                            "features": [
                                {"name": "gaze_fixed", "value": true, "confidence": 0.85},
                                {"name": "motion_reduced", "value": true, "confidence": 0.82}
                            ]
                        },
                        {
                            "kind": "sensor_observation",
                            "evidence_id": "interaction-rhythm",
                            "origin": "operator_simulation",
                            "provider": "presence_registry",
                            "observed_at": "2026-07-21T09:27:00Z",
                            "received_at": "2026-07-21T09:27:02Z",
                            "valid_until": "2026-07-21T09:37:00Z",
                            "quality": 0.98,
                            "correlation_group": "presence-reading-1",
                            "features": [
                                {"name": "user_present", "value": true, "confidence": 0.98},
                                {"name": "interaction_rate_reduced", "value": true, "confidence": 0.7}
                            ]
                        },
                        {
                            "kind": "audio_observation",
                            "evidence_id": "audio-vad",
                            "origin": "operator_simulation",
                            "provider": "simulated_vad",
                            "observed_at": "2026-07-21T09:27:00Z",
                            "received_at": "2026-07-21T09:27:02Z",
                            "valid_until": "2026-07-21T09:37:00Z",
                            "quality": 0.94,
                            "correlation_group": "audio-clip-1",
                            "clip_id": "simulated-clip-1",
                            "speaker_match_confidence": 0.91,
                            "vad_segments": [{"start_ms": 1200, "end_ms": 9200}],
                            "acoustic_events": [],
                            "prosody": [],
                            "transcript_evidence": []
                        },
                        {
                            "kind": "audio_observation",
                            "evidence_id": "audio-acoustic",
                            "origin": "operator_simulation",
                            "provider": "simulated_acoustic_classifier",
                            "observed_at": "2026-07-21T09:27:00Z",
                            "received_at": "2026-07-21T09:27:02Z",
                            "valid_until": "2026-07-21T09:37:00Z",
                            "quality": 0.84,
                            "correlation_group": "audio-clip-1",
                            "clip_id": "simulated-clip-1",
                            "speaker_match_confidence": 0.91,
                            "vad_segments": [],
                            "acoustic_events": [{"event": "sigh", "confidence": 0.81, "start_ms": 1200, "end_ms": 2100}],
                            "prosody": [],
                            "transcript_evidence": []
                        },
                        {
                            "kind": "audio_observation",
                            "evidence_id": "audio-prosody",
                            "origin": "operator_simulation",
                            "provider": "simulated_prosody_classifier",
                            "observed_at": "2026-07-21T09:27:00Z",
                            "received_at": "2026-07-21T09:27:02Z",
                            "valid_until": "2026-07-21T09:37:00Z",
                            "quality": 0.79,
                            "correlation_group": "audio-clip-1",
                            "clip_id": "simulated-clip-1",
                            "speaker_match_confidence": 0.91,
                            "vad_segments": [],
                            "acoustic_events": [],
                            "prosody": [{"name": "low_energy", "value": 0.72, "confidence": 0.72, "start_ms": 2200, "end_ms": 4500}],
                            "transcript_evidence": []
                        },
                        {
                            "kind": "audio_observation",
                            "evidence_id": "audio-stt",
                            "origin": "operator_simulation",
                            "provider": "simulated_stt",
                            "observed_at": "2026-07-21T09:27:00Z",
                            "received_at": "2026-07-21T09:27:02Z",
                            "valid_until": "2026-07-21T09:37:00Z",
                            "quality": 0.9,
                            "correlation_group": "audio-clip-1",
                            "clip_id": "simulated-clip-1",
                            "speaker_match_confidence": 0.91,
                            "vad_segments": [],
                            "acoustic_events": [],
                            "prosody": [],
                            "transcript_evidence": []
                        }
                    ]
                }
            }
        }));

        let evaluation = evaluate_request("admin", &body).expect("evaluation succeeds");
        let response = evaluation.response(AffectiveLabMode::Simulation, None, None);

        assert_eq!(response.evidence_trace.fusion.independent_sources, 3);
        assert_eq!(response.evidence_trace.fusion.source_cap, 0.85);
        assert_eq!(
            response.evidence_trace.fusion.selected_label.as_deref(),
            Some("fatigue")
        );
        assert!(
            response
                .evidence_trace
                .fusion
                .selected_probability
                .is_some_and(|probability| probability <= 0.85)
        );
        assert_eq!(
            response
                .evidence_trace
                .fusion
                .correlation_groups
                .iter()
                .find(|group| {
                    group.correlation_group == "audio:operator_simulation:simulated-clip-1"
                })
                .map(|group| group.evidence_ids.len()),
            Some(4)
        );
        assert_eq!(response.delivery, AffectiveLabDelivery::None);
        assert!(response.opening_message.is_none());
    }

    #[test]
    fn additive_user_utterance_respects_active_real_turn_hard_stop() {
        let body = request(json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "utterance-active-turn",
                    "text": "今天什么都不想做",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:29:30Z",
                    "received_at": "2026-07-21T09:30:00Z"
                }
            },
            "context": { "active_real_turn": true }
        }));

        let evaluation =
            evaluate_semantic_user_utterance(&body, TextAffectClaimAuthority::ImplicitInference);
        let response = evaluation.response(AffectiveLabMode::Simulation, None, None);

        assert_eq!(response.reason, "hard_stop:active_real_turn");
        assert_eq!(response.delivery, AffectiveLabDelivery::None);
        assert!(response.opening_message.is_none());
        assert_eq!(
            response
                .initiative
                .as_ref()
                .and_then(|initiative| initiative.pointer("/decision/reason_code"))
                .and_then(Value::as_str),
            Some("hard_stop:active_real_turn")
        );
    }

    #[test]
    fn explicit_self_report_during_quiet_hours_without_awake_evidence_is_nonverbal() {
        let body = request(json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "utterance-quiet-hours",
                    "text": "我现在很难过",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:29:30Z",
                    "received_at": "2026-07-21T09:30:00Z"
                }
            },
            "context": {
                "quiet_hours": true,
                "user_awake": false,
                "awake_evidence_fresh": false,
                "fresh_presence": false
            }
        }));

        let evaluation =
            evaluate_semantic_user_utterance(&body, TextAffectClaimAuthority::ExplicitSelfReport);
        let response = evaluation.response(AffectiveLabMode::Simulation, None, None);

        assert_eq!(response.reason, "restraint:quiet_hours_nonverbal_only");
        assert_eq!(response.delivery, AffectiveLabDelivery::MockPreview);
        assert!(response.opening_message.is_none());
        let action = response
            .initiative
            .as_ref()
            .and_then(|initiative| initiative.pointer("/decision/chosen_action"))
            .and_then(Value::as_str)
            .expect("quiet-hours decision action");
        assert!(matches!(
            action,
            "observe" | "look_at" | "soften_expression" | "remain_silent"
        ));
    }

    #[test]
    fn single_voice_signal_has_no_grounded_thought_or_opening() {
        let body = request(json!({
            "signal": {
                "kind": "observation",
                "label": "sadness",
                "probability": 0.99,
                "modalities": ["voice_prosody"]
            }
        }));

        let evaluation = evaluate_request("admin", &body).expect("evaluation succeeds");
        let response = evaluation.response(AffectiveLabMode::Simulation, None, None);

        assert_eq!(response.reason, "no_grounded_thought");
        assert_eq!(response.delivery, AffectiveLabDelivery::None);
        assert!(response.initiative.is_none());
        assert!(response.opening_message.is_none());
    }

    #[test]
    fn wrong_inference_is_review_only_and_preserves_relationship_trust() {
        let mut body = request(json!({
            "signal": {
                "kind": "user_text",
                "text": "今天什么都不想做"
            }
        }));
        let initial = evaluate_request("admin", &body).expect("initial evaluation succeeds");
        let estimate = initial
            .cognition
            .pointer("/user_affect_estimate")
            .cloned()
            .expect("estimate trace");
        let target = AffectiveFeedbackTargetInput {
            estimate_id: estimate
                .get("id")
                .and_then(Value::as_str)
                .expect("estimate id")
                .to_string(),
            episode_id: estimate
                .get("episode_id")
                .and_then(Value::as_str)
                .expect("episode id")
                .to_string(),
            estimate_fingerprint: estimate
                .get("estimate_fingerprint")
                .and_then(Value::as_str)
                .expect("estimate fingerprint")
                .to_string(),
        };
        assert_eq!(target.estimate_fingerprint.len(), 64);
        body.feedback = Some(AffectiveFeedbackInput {
            kind: AffectiveFeedbackKind::WrongInference,
            target: Some(target.clone()),
        });

        let evaluation = evaluate_request("admin", &body).expect("evaluation succeeds");
        let correction = evaluation.correction.expect("correction trace");
        let repeated = evaluate_request("admin", &body)
            .expect("repeated evaluation succeeds")
            .correction
            .expect("repeated correction trace");
        assert_eq!(
            correction.pointer("/cognitive_step/event_id"),
            repeated.pointer("/cognitive_step/event_id")
        );

        assert_eq!(
            correction
                .pointer("/cognitive_step/user_affect_estimate/status")
                .and_then(Value::as_str),
            Some("contradicted")
        );
        assert_eq!(
            correction
                .pointer("/initiative_after_correction/decision/reason_code")
                .and_then(Value::as_str),
            Some("hard_stop:invalid_or_expired_evidence")
        );
        assert_eq!(
            correction.pointer("/relationship_trust/before"),
            correction.pointer("/relationship_trust/after")
        );
        let reliability_after = correction
            .pointer("/source_reliability/0/after")
            .and_then(Value::as_f64)
            .expect("reliability after correction");
        assert!((reliability_after - 0.95).abs() < 0.0001);
        assert_eq!(
            correction
                .pointer("/reliability_scope")
                .and_then(Value::as_str),
            Some("runtime_only")
        );
        assert_eq!(
            correction.pointer("/target/estimate_fingerprint"),
            Some(&Value::String(target.estimate_fingerprint))
        );
        let affected_source = correction
            .pointer("/affected_sources/0")
            .expect("affected source provenance");
        for field in [
            "evidence_id",
            "observation_kind",
            "provider",
            "source_key",
            "correlation_group",
            "feature_keys",
            "modality",
            "effective_contribution",
            "source_cap",
            "derived_from",
        ] {
            assert!(
                affected_source.get(field).is_some(),
                "affected source is missing {field}"
            );
        }
        assert_eq!(
            serde_json::from_value::<AffectEstimateStatus>(json!("contradicted"))
                .expect("domain status deserializes"),
            AffectEstimateStatus::Contradicted
        );
    }

    #[test]
    fn wrong_inference_requires_an_exact_recomputed_target() {
        let missing_target = request(json!({
            "signal": { "kind": "user_text", "text": "今天什么都不想做" },
            "feedback": { "kind": "wrong_inference" }
        }));
        assert!(matches!(
            evaluate_request("admin", &missing_target),
            Err(AppError::Validation(message)) if message.contains("feedback.target")
        ));

        let base = request(json!({
            "signal": { "kind": "user_text", "text": "今天什么都不想做" }
        }));
        let initial = evaluate_request("admin", &base).expect("initial evaluation succeeds");
        let estimate = initial
            .cognition
            .pointer("/user_affect_estimate")
            .expect("estimate trace");
        let exact = AffectiveFeedbackTargetInput {
            estimate_id: estimate
                .get("id")
                .and_then(Value::as_str)
                .expect("id")
                .to_string(),
            episode_id: estimate
                .get("episode_id")
                .and_then(Value::as_str)
                .expect("episode")
                .to_string(),
            estimate_fingerprint: estimate
                .get("estimate_fingerprint")
                .and_then(Value::as_str)
                .expect("fingerprint")
                .to_string(),
        };
        let mut wrong_estimate = exact.clone();
        wrong_estimate.estimate_id.push_str(":wrong");
        let mut wrong_episode = exact.clone();
        wrong_episode.episode_id.push_str(":wrong");
        let mut wrong_fingerprint = exact;
        wrong_fingerprint.estimate_fingerprint = "f".repeat(64);
        for target in [wrong_estimate, wrong_episode, wrong_fingerprint] {
            let mut mismatch = base.clone();
            mismatch.feedback = Some(AffectiveFeedbackInput {
                kind: AffectiveFeedbackKind::WrongInference,
                target: Some(target),
            });
            assert!(matches!(
                evaluate_request("admin", &mismatch),
                Err(AppError::Validation(message)) if message.contains("does not match")
            ));
        }
    }

    #[test]
    fn validation_rejects_missing_observation_fields_and_out_of_range_context() {
        let missing_modalities = request(json!({
            "signal": {
                "kind": "observation",
                "label": "sadness",
                "probability": 0.8
            }
        }));
        assert!(matches!(
            evaluate_request("admin", &missing_modalities),
            Err(AppError::Validation(message)) if message.contains("modalities")
        ));

        let missing_user_utterance = request(json!({
            "signal": { "kind": "user_utterance" }
        }));
        assert!(matches!(
            evaluate_request("admin", &missing_user_utterance),
            Err(AppError::Validation(message)) if message.contains("signal.user_utterance")
        ));

        let empty_bundle = request(json!({
            "signal": {
                "kind": "observation_bundle",
                "observation_bundle": {
                    "bundle_id": "empty",
                    "subject_user_id": "admin",
                    "origin": "operator_simulation",
                    "evaluated_at": "2026-07-21T09:30:00Z",
                    "evidence": []
                }
            }
        }));
        assert!(matches!(
            evaluate_request("admin", &empty_bundle),
            Err(AppError::Validation(message)) if message.contains("evidence cannot be empty")
        ));

        let invalid_context = request(json!({
            "signal": {
                "kind": "user_text",
                "text": "今天什么都不想做"
            },
            "context": { "relationship_fit": 1.01 }
        }));
        assert!(matches!(
            evaluate_request("admin", &invalid_context),
            Err(AppError::Validation(message)) if message.contains("relationship_fit")
        ));
    }

    #[test]
    fn formal_chat_idempotency_identity_reuses_one_conversation_per_user_and_key() {
        let first = FormalChatIdentity::new("admin", Some("start-request-1"));
        let retry = FormalChatIdentity::new("admin", Some("start-request-1"));
        let independent = FormalChatIdentity::new("admin", Some("start-request-2"));
        let other_user = FormalChatIdentity::new("other-user", Some("start-request-1"));

        assert_eq!(retry, first);
        assert_ne!(independent.conversation_id, first.conversation_id);
        assert_ne!(other_user.conversation_id, first.conversation_id);
        assert_ne!(first.message_id, first.event_id);
        assert_ne!(first.turn_id, first.conversation_id);
    }

    #[test]
    fn formal_chat_idempotency_key_is_optional_but_rejects_blank_and_oversized_values() {
        assert_eq!(normalize_idempotency_key(None).expect("optional key"), None);
        assert_eq!(
            normalize_idempotency_key(Some("  retry-key  ")).expect("valid key"),
            Some("retry-key".to_string())
        );
        assert!(matches!(
            normalize_idempotency_key(Some("  ")),
            Err(AppError::Validation(message)) if message.contains("cannot be empty")
        ));
        let oversized = "x".repeat(MAX_IDEMPOTENCY_KEY_CHARS + 1);
        assert!(matches!(
            normalize_idempotency_key(Some(&oversized)),
            Err(AppError::Validation(message)) if message.contains("at most")
        ));
    }

    #[test]
    fn formal_chat_api_gate_keeps_legacy_preview_readable_but_rejects_start() {
        let legacy = request(json!({
            "signal": { "kind": "user_text", "text": "今天什么都不想做" }
        }));
        let legacy_evaluation =
            evaluate_request("admin", &legacy).expect("legacy preview remains readable");
        let legacy_preview = legacy_evaluation.response(AffectiveLabMode::Simulation, None, None);

        assert_eq!(
            legacy_preview.semantic_inference.engine,
            LEGACY_LEXICAL_ENGINE
        );
        assert!(legacy_preview.opening_message.is_some());
        assert!(matches!(
            validate_formal_chat_signal(&legacy.signal),
            Err(AppError::Validation(message)) if message.contains("legacy_preview_only")
        ));

        let semantic = request(json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "formal-chat-semantic",
                    "text": "我现在很难过",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:30:00Z",
                    "received_at": "2026-07-21T09:30:00Z"
                }
            }
        }));
        assert!(validate_formal_chat_signal(&semantic.signal).is_ok());

        let structured = request(json!({
            "signal": {
                "kind": "observation_bundle",
                "observation_bundle": {
                    "bundle_id": "formal-chat-structured",
                    "subject_user_id": "admin",
                    "origin": "operator_simulation",
                    "evaluated_at": "2026-07-21T09:30:00Z",
                    "evidence": [{
                        "kind": "sensor_observation",
                        "evidence_id": "presence-only",
                        "origin": "operator_simulation",
                        "provider": "presence_registry",
                        "observed_at": "2026-07-21T09:29:59Z",
                        "received_at": "2026-07-21T09:30:00Z",
                        "valid_until": "2026-07-21T09:35:00Z",
                        "quality": 1.0,
                        "correlation_group": "presence-only",
                        "features": [{"name": "user_present", "value": true, "confidence": 1.0}]
                    }]
                }
            }
        }));
        assert!(validate_formal_chat_signal(&structured.signal).is_ok());
    }

    #[test]
    fn semantic_context_is_bounded_to_the_shared_six_turn_contract() {
        let mut body = request(json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "context-limit",
                    "text": "现在这一句",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:29:30Z",
                    "received_at": "2026-07-21T09:30:00Z"
                }
            }
        }));
        body.recent_turns = (0..=MAX_SEMANTIC_RECENT_TURNS)
            .map(|index| AffectiveLabRecentTurnInput {
                role: AffectiveLabTurnRole::User,
                text: format!("turn {index}"),
            })
            .collect();
        assert!(matches!(
            validate_lab_request(&body),
            Err(AppError::Validation(message)) if message.contains("at most 6")
        ));

        body.recent_turns.truncate(MAX_SEMANTIC_RECENT_TURNS);
        body.recent_turns[0].text = "x".repeat(MAX_RECENT_TURN_CONTEXT_CHARS + 1);
        assert!(matches!(
            validate_lab_request(&body),
            Err(AppError::Validation(message)) if message.contains("at most 4000")
        ));
        for turn in &mut body.recent_turns {
            turn.text = "x".repeat(1_001);
        }
        assert!(matches!(
            validate_lab_request(&body),
            Err(AppError::Validation(message)) if message.contains("total at most 6000")
        ));
    }

    #[tokio::test]
    async fn preview_store_binds_one_start_key_and_reuses_the_exact_evaluation() {
        let body = request(json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "preview-store",
                    "text": "今天什么都不想做",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:29:30Z",
                    "received_at": "2026-07-21T09:30:00Z"
                }
            }
        }));
        let evaluation =
            evaluate_semantic_user_utterance(&body, TextAffectClaimAuthority::ImplicitInference);
        let prepared = prepare_signal("admin", &body.signal).expect("signal prepares");
        let store = AffectiveLabPreviewStore::new();
        let fingerprint = preview_request_fingerprint(&body).expect("request fingerprints");
        let id = store
            .insert(
                "admin".to_string(),
                fingerprint.clone(),
                evaluation.clone(),
                prepared,
            )
            .await;

        let first = store
            .bind_start(id, "admin", &fingerprint, "key-a")
            .await
            .expect("first key binds");
        let retry = store
            .bind_start(id, "admin", &fingerprint, "key-a")
            .await
            .expect("same key retries");
        assert_eq!(first.evaluation.cognition, retry.evaluation.cognition);
        assert!(matches!(
            store.bind_start(id, "admin", &fingerprint, "key-b").await,
            Err(AppError::Validation(message)) if message.contains("different idempotency key")
        ));
    }

    #[tokio::test]
    async fn preview_store_rejects_legacy_engine_without_consuming_start_reservation() {
        let body = request(json!({
            "signal": { "kind": "user_text", "text": "今天什么都不想做" }
        }));
        let evaluation = evaluate_request("admin", &body).expect("legacy preview evaluates");
        let prepared = prepare_signal("admin", &body.signal).expect("signal prepares");
        let store = AffectiveLabPreviewStore::new();
        let fingerprint = preview_request_fingerprint(&body).expect("request fingerprints");
        let id = store
            .insert(
                "admin".to_string(),
                fingerprint.clone(),
                evaluation,
                prepared,
            )
            .await;

        let cached = store
            .get(id, "admin", &fingerprint)
            .await
            .expect("legacy preview remains readable");
        assert_eq!(
            cached.evaluation.semantic_inference.engine,
            LEGACY_LEXICAL_ENGINE
        );
        assert!(cached.evaluation.opening_content.is_some());
        assert!(matches!(
            store.bind_start(id, "admin", &fingerprint, "legacy-key").await,
            Err(AppError::Validation(message)) if message.contains("semantic_inference.engine=legacy_lexical_v1")
        ));
        assert!(
            store
                .get(id, "admin", &fingerprint)
                .await
                .expect("rejected preview remains cached")
                .start_key_fingerprint
                .is_none()
        );
    }

    #[tokio::test]
    async fn preview_store_allows_a_pure_structured_observation_opening() {
        let body = request(json!({
            "signal": {
                "kind": "observation_bundle",
                "observation_bundle": {
                    "bundle_id": "structured-spoken-opening",
                    "subject_user_id": "admin",
                    "origin": "operator_simulation",
                    "evaluated_at": "2026-07-21T09:30:00Z",
                    "evidence": [
                        {
                            "kind": "behavioral_observation",
                            "evidence_id": "visible-tears",
                            "origin": "operator_simulation",
                            "provider": "simulated_camera",
                            "observed_at": "2026-07-21T09:29:55Z",
                            "received_at": "2026-07-21T09:29:56Z",
                            "valid_until": "2026-07-21T09:35:00Z",
                            "quality": 1.0,
                            "correlation_group": "camera-1",
                            "summary": "持续观察到流泪",
                            "features": [{"name": "tears_visible", "value": true, "confidence": 1.0}]
                        },
                        {
                            "kind": "sensor_observation",
                            "evidence_id": "reduced-interaction",
                            "origin": "operator_simulation",
                            "provider": "presence_registry",
                            "observed_at": "2026-07-21T09:29:55Z",
                            "received_at": "2026-07-21T09:29:56Z",
                            "valid_until": "2026-07-21T09:35:00Z",
                            "quality": 1.0,
                            "correlation_group": "sensor-1",
                            "features": [
                                {"name": "user_present", "value": true, "confidence": 1.0},
                                {"name": "interaction_rate_reduced", "value": true, "confidence": 1.0}
                            ]
                        },
                        {
                            "kind": "audio_observation",
                            "evidence_id": "crying-audio",
                            "origin": "operator_simulation",
                            "provider": "simulated_acoustic_classifier",
                            "observed_at": "2026-07-21T09:29:55Z",
                            "received_at": "2026-07-21T09:29:56Z",
                            "valid_until": "2026-07-21T09:35:00Z",
                            "quality": 1.0,
                            "correlation_group": "audio-1",
                            "clip_id": "clip-structured-1",
                            "speaker_match_confidence": 1.0,
                            "vad_segments": [],
                            "acoustic_events": [{"event": "crying", "confidence": 1.0, "start_ms": 0, "end_ms": 1000}],
                            "prosody": [],
                            "transcript_evidence": []
                        }
                    ]
                }
            }
        }));
        let evaluation = evaluate_request("admin", &body).expect("structured bundle evaluates");
        assert_eq!(
            evaluation.semantic_inference.engine,
            "structured_observation"
        );
        assert!(evaluation.opening_content.is_some());
        let prepared = prepare_signal("admin", &body.signal).expect("signal prepares");
        let store = AffectiveLabPreviewStore::new();
        let fingerprint = preview_request_fingerprint(&body).expect("request fingerprints");
        let id = store
            .insert(
                "admin".to_string(),
                fingerprint.clone(),
                evaluation,
                prepared,
            )
            .await;

        let bound = store
            .bind_start(id, "admin", &fingerprint, "structured-key")
            .await
            .expect("structured opening remains eligible for formal Chat");
        assert!(formal_chat_opening(&bound.evaluation).is_some());
    }

    #[tokio::test]
    async fn preview_store_start_wins_over_feedback() {
        let mut body = request(json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "preview-start-first",
                    "text": "今天什么都不想做",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:29:30Z",
                    "received_at": "2026-07-21T09:30:00Z"
                }
            }
        }));
        let evaluation =
            evaluate_semantic_user_utterance(&body, TextAffectClaimAuthority::ImplicitInference);
        let prepared = prepare_signal("admin", &body.signal).expect("signal prepares");
        let store = AffectiveLabPreviewStore::new();
        let fingerprint = preview_request_fingerprint(&body).expect("request fingerprints");
        let id = store
            .insert(
                "admin".to_string(),
                fingerprint.clone(),
                evaluation.clone(),
                prepared,
            )
            .await;
        body.feedback = Some(wrong_inference_feedback(&evaluation));
        let (start, correction) = tokio::join!(
            store.bind_start(id, "admin", &fingerprint, "start-first"),
            store.correct(id, "admin", &fingerprint, &body),
        );
        start.expect("start reservation wins");
        assert!(matches!(
            correction,
            Err(AppError::Validation(message))
                if message.contains("formal chat start already bound")
        ));
    }

    #[tokio::test]
    async fn preview_store_correction_wins_over_start_and_retries_exactly() {
        let mut body = request(json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "preview-correction-first",
                    "text": "今天什么都不想做",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:29:30Z",
                    "received_at": "2026-07-21T09:30:00Z"
                }
            }
        }));
        let (prepared, outcome) =
            prepare_semantic_user_utterance(&body, TextAffectClaimAuthority::ImplicitInference);
        let evaluation = evaluate_prepared(
            "admin",
            &body,
            prepared.clone(),
            Some(AffectiveLabSemanticInferenceTrace::from_outcome(&outcome)),
        )
        .expect("semantic evaluation succeeds");
        let store = AffectiveLabPreviewStore::new();
        let fingerprint = preview_request_fingerprint(&body).expect("request fingerprints");
        let id = store
            .insert(
                "admin".to_string(),
                fingerprint.clone(),
                evaluation.clone(),
                prepared,
            )
            .await;
        body.feedback = Some(wrong_inference_feedback(&evaluation));
        let (correction, start) = tokio::join!(
            store.correct(id, "admin", &fingerprint, &body),
            store.bind_start(id, "admin", &fingerprint, "too-late"),
        );
        let first = correction.expect("correction reservation wins");
        assert!(matches!(
            start,
            Err(AppError::Validation(message)) if message.contains("preview was corrected")
        ));
        let retry = store
            .correct(id, "admin", &fingerprint, &body)
            .await
            .expect("same correction retries");
        assert_eq!(first.correction, retry.correction);
        assert_eq!(first.cognition, retry.cognition);
        assert_eq!(
            store
                .get(id, "admin", &fingerprint)
                .await
                .expect("corrected preview remains cached")
                .evaluation
                .correction,
            first.correction
        );
    }

    #[test]
    fn semantic_failure_is_visible_and_does_not_fall_back_to_lexical_inference() {
        let body = request(json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "semantic-unavailable",
                    "text": "我现在很难过",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:29:30Z",
                    "received_at": "2026-07-21T09:30:00Z"
                }
            }
        }));
        let prepared = prepare_signal("admin", &body.signal).expect("signal prepares");
        let outcome = TextAffectInferenceOutcome {
            status: TextAffectInferenceStatus::Unavailable,
            subject: TextAffectSubject::Unclear,
            speech_act: TextAffectSpeechAct::NoAffect,
            candidates: Vec::new(),
            uncertainty: 1.0,
            reason_codes: Vec::new(),
            evidence_spans: Vec::new(),
            metadata: TextAffectInferenceMetadata {
                schema_version: "text-affect-inference-v1".to_string(),
                prompt_version: "test-prompt-v1".to_string(),
                evaluator: "static_test_inference".to_string(),
                profile: "test".to_string(),
                provider: "noop_llm".to_string(),
                model: None,
                latency_ms: 3,
            },
        };
        let evaluation = evaluate_prepared(
            "admin",
            &body,
            prepared,
            Some(AffectiveLabSemanticInferenceTrace::from_outcome(&outcome)),
        )
        .expect("failure remains reviewable");
        let response = evaluation.response(AffectiveLabMode::Simulation, None, None);

        assert_eq!(
            response.semantic_inference.status,
            AffectiveLabInferenceStatus::Unavailable
        );
        assert!(response.cognition["user_affect_estimate"].is_null());
        assert!(response.opening_message.is_none());
        assert_eq!(response.reason, "no_user_affect_evidence");
    }

    #[test]
    fn blocked_and_nonverbal_evaluations_do_not_cross_the_formal_chat_write_gate() {
        let blocked = request(json!({
            "signal": { "kind": "user_text", "text": "今天什么都不想做" },
            "context": { "active_real_turn": true }
        }));
        let nonverbal = request(json!({
            "signal": {
                "kind": "user_text",
                "text": "我现在很难过"
            },
            "context": {
                "quiet_hours": true,
                "user_awake": false,
                "awake_evidence_fresh": false,
                "fresh_presence": false
            }
        }));

        let blocked = evaluate_request("admin", &blocked).expect("blocked evaluation succeeds");
        let nonverbal =
            evaluate_request("admin", &nonverbal).expect("nonverbal evaluation succeeds");

        assert_eq!(blocked.reason, "hard_stop:active_real_turn");
        assert_eq!(nonverbal.reason, "restraint:quiet_hours_nonverbal_only");
        assert!(formal_chat_opening(&blocked).is_none());
        assert!(formal_chat_opening(&nonverbal).is_none());
    }

    #[test]
    fn formal_response_marks_only_the_web_opening_as_persisted() {
        let body = request(json!({
            "signal": {
                "kind": "user_utterance",
                "user_utterance": {
                    "utterance_id": "formal-response",
                    "text": "今天什么都不想做",
                    "origin": "operator_simulation",
                    "channel": "web",
                    "occurred_at": "2026-07-21T09:29:30Z",
                    "received_at": "2026-07-21T09:30:00Z"
                }
            }
        }));
        let evaluation =
            evaluate_semantic_user_utterance(&body, TextAffectClaimAuthority::ImplicitInference);
        let conversation_id = Uuid::new_v4();

        let response =
            evaluation.response(AffectiveLabMode::FormalChat, Some(conversation_id), None);

        assert!(!response.simulation_only);
        assert!(response.formal_chat_started);
        assert_eq!(response.delivery, AffectiveLabDelivery::WebChatPersisted);
        assert_eq!(response.conversation_id, Some(conversation_id));
        assert_eq!(response.reason, "formal_chat_started");
    }
}
