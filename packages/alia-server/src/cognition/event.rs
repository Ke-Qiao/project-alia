use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{AffectCandidate, EvidenceModality, SupportingContribution};

/// Raw user-text events created after semantic inference became mandatory.
/// The deterministic runtime must never apply the legacy lexical classifier to
/// events carrying this version.
pub const COGNITION_SEMANTIC_INPUT_VERSION: &str = "cognition-v2-semantic";
pub const COGNITION_CONTEXT_INPUT_VERSION: &str = "cognition-context-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextualObservationKind {
    ActivityEnvironment,
    OverheardConversation,
    ContactGap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextualActivity {
    Gaming,
    Working,
    Resting,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationAddressee {
    Alia,
    Other,
    Unknown,
}

/// Trusted, normalized mock fact. It describes observable context and never asserts a hidden
/// user emotion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextualObservation {
    pub kind: ContextualObservationKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<ContextualActivity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambient_light_lux: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addressee: Option<ObservationAddressee>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_gap_seconds: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocialOpportunityKind {
    ConversationEnded,
    UserBecameAvailable,
    WebSessionActive,
    ActivityTransition,
}

/// A new social opportunity can re-evaluate an existing held Thought. It carries no emotion and
/// cannot create a Thought by itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SocialOpportunity {
    pub kind: SocialOpportunityKind,
}

/// Metadata produced by a trusted observation normalizer.
///
/// This keeps the domain reducer from reconstructing independence, expiry, or supporting
/// provenance from a lossy list of modality enums.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NormalizedAffectMetadata {
    pub source_cap: f32,
    pub independent_sources: usize,
    pub observed_at: DateTime<Utc>,
    pub valid_until: DateTime<Utc>,
    pub supporting_evidence_refs: Vec<String>,
    pub conflicting_evidence_refs: Vec<String>,
    #[serde(default)]
    pub supporting_contributions: Vec<SupportingContribution>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CognitiveActor {
    User,
    Alia,
    Environment,
    Operator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CognitiveOrigin {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrongInferenceFeedback {
    pub estimate_id: String,
    pub episode_id: String,
    pub estimate_fingerprint: String,
}

/// Immutable input contract for deterministic cognition processing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CognitiveEvent {
    pub id: String,
    pub user_id: String,
    pub channel_id: Option<String>,
    pub kind: String,
    pub actor: CognitiveActor,
    pub origin: CognitiveOrigin,
    pub source_id: Option<String>,
    pub occurred_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub confidence: f32,
    pub payload: Value,
    pub evidence_refs: Vec<String>,
    pub idempotency_key: Option<String>,
    pub config_version: String,
    pub rule_visible: bool,
}

impl CognitiveEvent {
    pub fn new(
        id: impl Into<String>,
        user_id: impl Into<String>,
        kind: impl Into<String>,
        actor: CognitiveActor,
        origin: CognitiveOrigin,
        occurred_at: DateTime<Utc>,
        payload: Value,
    ) -> Self {
        Self {
            id: id.into(),
            user_id: user_id.into(),
            channel_id: None,
            kind: kind.into(),
            actor,
            origin,
            source_id: None,
            occurred_at,
            received_at: occurred_at,
            confidence: 1.0,
            payload,
            evidence_refs: Vec::new(),
            idempotency_key: None,
            config_version: "cognition-v1".to_string(),
            rule_visible: matches!(origin, CognitiveOrigin::UserInput),
        }
    }

    pub fn user_text(
        id: impl Into<String>,
        user_id: impl Into<String>,
        text: impl Into<String>,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        Self::new(
            id,
            user_id,
            "dialogue.user_text",
            CognitiveActor::User,
            CognitiveOrigin::UserInput,
            occurred_at,
            json!({ "text": text.into() }),
        )
    }

    /// Creates a raw user-text event whose affect evidence must be supplied by
    /// the semantic inference pipeline. Unlike `user_text`, this event cannot
    /// fall back to the legacy lexical classifier during replay.
    pub fn semantic_user_text(
        id: impl Into<String>,
        user_id: impl Into<String>,
        text: impl Into<String>,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        let mut event = Self::user_text(id, user_id, text, occurred_at);
        event.config_version = COGNITION_SEMANTIC_INPUT_VERSION.to_string();
        event
    }

    pub fn affect_observation(
        id: impl Into<String>,
        user_id: impl Into<String>,
        candidates: Vec<AffectCandidate>,
        source_modalities: Vec<EvidenceModality>,
        self_report: bool,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        let user_id = user_id.into();
        Self::new(
            id,
            user_id.clone(),
            "affect.observed",
            if self_report {
                CognitiveActor::User
            } else {
                CognitiveActor::Environment
            },
            if self_report {
                CognitiveOrigin::UserInput
            } else {
                CognitiveOrigin::Simulation
            },
            occurred_at,
            json!({
                "affect_observation": {
                    "subject_user_id": user_id,
                    "candidates": candidates,
                    "source_modalities": source_modalities,
                    "self_report": self_report,
                }
            }),
        )
    }

    pub fn wrong_inference(
        id: impl Into<String>,
        user_id: impl Into<String>,
        feedback: WrongInferenceFeedback,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        Self::new(
            id,
            user_id,
            "feedback.wrong_inference",
            CognitiveActor::User,
            CognitiveOrigin::Feedback,
            occurred_at,
            json!({ "wrong_inference": feedback }),
        )
    }

    pub fn contextual_observation(
        id: impl Into<String>,
        user_id: impl Into<String>,
        observation: ContextualObservation,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        let mut event = Self::new(
            id,
            user_id,
            "context.observed",
            CognitiveActor::Environment,
            CognitiveOrigin::Simulation,
            occurred_at,
            json!({ "contextual_observation": observation }),
        );
        event.config_version = COGNITION_CONTEXT_INPUT_VERSION.to_string();
        event
    }

    pub fn social_opportunity(
        id: impl Into<String>,
        user_id: impl Into<String>,
        opportunity: SocialOpportunity,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        let mut event = Self::new(
            id,
            user_id,
            "social.opportunity",
            CognitiveActor::Environment,
            CognitiveOrigin::Simulation,
            occurred_at,
            json!({ "social_opportunity": opportunity }),
        );
        event.config_version = COGNITION_CONTEXT_INPUT_VERSION.to_string();
        event
    }

    pub fn contextual_observation_payload(&self) -> Option<ContextualObservation> {
        if self.kind != "context.observed"
            || self.actor != CognitiveActor::Environment
            || self.origin != CognitiveOrigin::Simulation
            || self.config_version != COGNITION_CONTEXT_INPUT_VERSION
        {
            return None;
        }
        serde_json::from_value(self.payload.get("contextual_observation")?.clone()).ok()
    }

    pub fn social_opportunity_payload(&self) -> Option<SocialOpportunity> {
        if self.kind != "social.opportunity"
            || self.actor != CognitiveActor::Environment
            || self.origin != CognitiveOrigin::Simulation
            || self.config_version != COGNITION_CONTEXT_INPUT_VERSION
        {
            return None;
        }
        serde_json::from_value(self.payload.get("social_opportunity")?.clone()).ok()
    }

    pub(crate) fn wrong_inference_feedback(&self) -> Option<WrongInferenceFeedback> {
        if self.kind != "feedback.wrong_inference"
            || self.actor != CognitiveActor::User
            || self.origin != CognitiveOrigin::Feedback
        {
            return None;
        }
        serde_json::from_value(self.payload.get("wrong_inference")?.clone()).ok()
    }

    pub fn with_confidence(mut self, confidence: f32) -> Self {
        self.confidence = clamp_probability(confidence);
        self
    }

    pub fn with_channel_id(mut self, channel_id: impl Into<String>) -> Self {
        self.channel_id = Some(channel_id.into());
        self
    }

    pub fn with_evidence_refs(mut self, evidence_refs: Vec<String>) -> Self {
        self.evidence_refs = evidence_refs;
        self
    }

    pub fn with_normalized_affect_metadata(mut self, metadata: NormalizedAffectMetadata) -> Self {
        if let Some(observation) = self
            .payload
            .get_mut("affect_observation")
            .and_then(Value::as_object_mut)
        {
            observation.insert(
                "normalized_fusion".to_string(),
                serde_json::to_value(metadata)
                    .expect("normalized affect metadata must be serializable"),
            );
        }
        self
    }
}

fn clamp_probability(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}
