use std::fmt::Write;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use crate::cognition::UserAffectLabel;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InitiativeAction {
    Observe,
    LookAt,
    SoftenExpression,
    ComfortStatement,
    GentleQuestion,
    Wait,
    ScheduleNearFollowup,
    RemainSilent,
}

impl InitiativeAction {
    pub fn is_spoken(self) -> bool {
        matches!(self, Self::ComfortStatement | Self::GentleQuestion)
    }

    pub fn is_nonverbal(self) -> bool {
        matches!(self, Self::LookAt | Self::SoftenExpression)
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Observe => "observe",
            Self::LookAt => "look_at",
            Self::SoftenExpression => "soften_expression",
            Self::ComfortStatement => "comfort_statement",
            Self::GentleQuestion => "gentle_question",
            Self::Wait => "wait",
            Self::ScheduleNearFollowup => "schedule_near_followup",
            Self::RemainSilent => "remain_silent",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InitiativeContext {
    pub now: DateTime<Utc>,
    pub explicit_boundary: bool,
    pub master_mute: bool,
    pub active_real_turn: bool,
    pub evidence_valid: bool,
    pub duplicate_episode: bool,
    pub episode_already_addressed: bool,
    pub channel_available: bool,
    pub hardware_safe: bool,
    pub quiet_hours: bool,
    pub user_awake: bool,
    pub awake_evidence_at: Option<DateTime<Utc>>,
    pub fresh_presence: bool,
    pub active_web_session: bool,
    pub understanding_question_needed: bool,
    #[serde(default)]
    pub recent_affective_care: bool,
    #[serde(default)]
    pub repetition_basis: Option<RepetitionBasis>,
    #[serde(default)]
    pub opportunity: Option<OpportunitySnapshot>,
    #[serde(default)]
    pub contact_gap: Option<ContactGapSnapshot>,
    pub interruption_risk: f32,
    pub repetition: f32,
    pub recent_correction: f32,
    pub interaction_load: f32,
    pub evidence_conflict: f32,
    pub modality_cost: f32,
    pub novelty: f32,
    pub social_opening: f32,
    pub relationship_fit: f32,
}

impl InitiativeContext {
    pub fn available(now: DateTime<Utc>) -> Self {
        Self {
            now,
            explicit_boundary: false,
            master_mute: false,
            active_real_turn: false,
            evidence_valid: true,
            duplicate_episode: false,
            episode_already_addressed: false,
            channel_available: true,
            hardware_safe: true,
            quiet_hours: false,
            user_awake: false,
            awake_evidence_at: None,
            fresh_presence: false,
            active_web_session: false,
            understanding_question_needed: false,
            recent_affective_care: false,
            repetition_basis: None,
            opportunity: None,
            contact_gap: None,
            interruption_risk: 0.0,
            repetition: 0.0,
            recent_correction: 0.0,
            interaction_load: 0.0,
            evidence_conflict: 0.0,
            modality_cost: 0.0,
            novelty: 1.0,
            social_opening: 1.0,
            relationship_fit: 0.5,
        }
    }

    pub fn has_fresh_awake_evidence(&self) -> bool {
        let Some(observed_at) = self.awake_evidence_at else {
            return false;
        };
        let age = self.now.signed_duration_since(observed_at);
        self.user_awake && age >= Duration::zero() && age <= AWAKE_EVIDENCE_MAX_AGE
    }

    pub fn speech_recipient_reachable(&self) -> bool {
        self.fresh_presence || self.active_web_session
    }

    pub(crate) fn numeric_inputs_valid(&self) -> bool {
        [
            self.interruption_risk,
            self.repetition,
            self.recent_correction,
            self.interaction_load,
            self.evidence_conflict,
            self.modality_cost,
            self.novelty,
            self.social_opening,
            self.relationship_fit,
        ]
        .into_iter()
        .all(is_unit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpportunitySnapshot {
    pub kind: String,
    pub event_id: String,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactGapSnapshot {
    pub gap_seconds: i64,
    pub observed_at: DateTime<Utc>,
}

/// Auditable evidence for suppressing a new, otherwise-spoken affective observation.
///
/// This is decision context only: it never schedules or defers work. String identifiers keep the
/// initiative domain independent from persistence-specific UUID types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepetitionBasis {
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

pub const AWAKE_EVIDENCE_MAX_AGE: Duration = Duration::minutes(5);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub episode_id: String,
    pub thought_id: String,
    pub action: InitiativeAction,
    pub motive_strength: f32,
    /// Preserves validation failure from generator inputs that are not otherwise present here.
    pub source_numeric_inputs_valid: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScoreWeights {
    pub motive_strength: f32,
    pub hypothesis_confidence: f32,
    pub care_drive: f32,
    pub urgency: f32,
    pub novelty: f32,
    pub social_opening: f32,
    pub relationship_fit: f32,
    pub interruption_risk: f32,
    pub repetition: f32,
    pub recent_correction: f32,
    pub interaction_load: f32,
    pub evidence_conflict: f32,
    pub modality_cost: f32,
}

impl Default for ScoreWeights {
    fn default() -> Self {
        Self {
            motive_strength: 0.24,
            hypothesis_confidence: 0.22,
            care_drive: 0.14,
            urgency: 0.12,
            novelty: 0.10,
            social_opening: 0.10,
            relationship_fit: 0.08,
            interruption_risk: 0.28,
            repetition: 0.20,
            recent_correction: 0.18,
            interaction_load: 0.14,
            evidence_conflict: 0.10,
            modality_cost: 0.10,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScoreComponents {
    pub weights: ScoreWeights,
    pub motive_strength: f32,
    pub hypothesis_confidence: f32,
    pub care_drive: f32,
    pub urgency: f32,
    pub novelty: f32,
    pub social_opening: f32,
    pub relationship_fit: f32,
    pub interruption_risk: f32,
    pub repetition: f32,
    pub recent_correction: f32,
    pub interaction_load: f32,
    pub evidence_conflict: f32,
    pub modality_cost: f32,
    pub positive: f32,
    pub penalty: f32,
    pub utility: f32,
}

impl ScoreComponents {
    pub const MOTIVE_WEIGHT: f32 = 0.24;
    pub const CONFIDENCE_WEIGHT: f32 = 0.22;
    pub const CARE_WEIGHT: f32 = 0.14;
    pub const URGENCY_WEIGHT: f32 = 0.12;
    pub const NOVELTY_WEIGHT: f32 = 0.10;
    pub const SOCIAL_OPENING_WEIGHT: f32 = 0.10;
    pub const RELATIONSHIP_FIT_WEIGHT: f32 = 0.08;

    pub const INTERRUPTION_WEIGHT: f32 = 0.28;
    pub const REPETITION_WEIGHT: f32 = 0.20;
    pub const RECENT_CORRECTION_WEIGHT: f32 = 0.18;
    pub const INTERACTION_LOAD_WEIGHT: f32 = 0.14;
    pub const EVIDENCE_CONFLICT_WEIGHT: f32 = 0.10;
    pub const MODALITY_COST_WEIGHT: f32 = 0.10;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionOutcome {
    Selected,
    Silent,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionReason {
    ExplicitBoundary,
    MasterMute,
    ActiveRealTurn,
    InvalidOrExpiredEvidence,
    DuplicateEpisode,
    EpisodeAlreadyAddressed,
    RecentAffectiveCare,
    ChannelUnavailable,
    HardwareUnsafe,
    InvalidNumericInput,
    ConfidenceBelowObservationThreshold,
    UtilityBelowExpressionThreshold,
    NonverbalConfidenceBand,
    InsufficientIndependentEvidenceForSpeech,
    RecipientUnavailableForSpeech,
    NonverbalUtilityBand,
    QuietHoursNonverbalOnly,
    QuietHoursLowIntensitySupport,
    AffectiveSupportSelected,
    HighConfidenceQuestionSelected,
}

impl DecisionReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::ExplicitBoundary => "hard_stop:explicit_boundary",
            Self::MasterMute => "hard_stop:master_mute",
            Self::ActiveRealTurn => "hard_stop:active_real_turn",
            Self::InvalidOrExpiredEvidence => "hard_stop:invalid_or_expired_evidence",
            Self::DuplicateEpisode => "hard_stop:duplicate_episode",
            Self::EpisodeAlreadyAddressed => "hard_stop:episode_already_addressed",
            Self::RecentAffectiveCare => "hard_stop:recent_affective_care",
            Self::ChannelUnavailable => "hard_stop:channel_unavailable",
            Self::HardwareUnsafe => "hard_stop:hardware_unsafe",
            Self::InvalidNumericInput => "hard_stop:invalid_numeric_input",
            Self::ConfidenceBelowObservationThreshold => {
                "restraint:confidence_below_observation_threshold"
            }
            Self::UtilityBelowExpressionThreshold => "restraint:utility_below_expression_threshold",
            Self::NonverbalConfidenceBand => "selected:nonverbal_confidence_band",
            Self::InsufficientIndependentEvidenceForSpeech => {
                "restraint:insufficient_independent_evidence_for_speech"
            }
            Self::RecipientUnavailableForSpeech => "restraint:recipient_unavailable_for_speech",
            Self::NonverbalUtilityBand => "selected:nonverbal_utility_band",
            Self::QuietHoursNonverbalOnly => "restraint:quiet_hours_nonverbal_only",
            Self::QuietHoursLowIntensitySupport => "selected:quiet_hours_low_intensity_support",
            Self::AffectiveSupportSelected => "selected:affective_support_statement",
            Self::HighConfidenceQuestionSelected => "selected:affective_support_with_one_question",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionRecord {
    pub id: String,
    pub estimate_id: String,
    pub episode_id: String,
    pub thought_id: String,
    pub user_affect_label: UserAffectLabel,
    pub chosen_action: InitiativeAction,
    pub outcome: DecisionOutcome,
    pub reason: DecisionReason,
    pub reason_code: String,
    pub score: ScoreComponents,
    pub evaluated_at: DateTime<Utc>,
    pub low_intensity: bool,
}

impl DecisionRecord {
    pub(crate) fn new(
        estimate_id: &str,
        episode_id: &str,
        thought_id: &str,
        user_affect_label: UserAffectLabel,
        chosen_action: InitiativeAction,
        outcome: DecisionOutcome,
        reason: DecisionReason,
        score: ScoreComponents,
        evaluated_at: DateTime<Utc>,
        low_intensity: bool,
    ) -> Self {
        let id = decision_id(
            estimate_id,
            episode_id,
            thought_id,
            user_affect_label,
            chosen_action,
            outcome,
            reason,
            &score,
            evaluated_at,
            low_intensity,
        );
        Self {
            id,
            estimate_id: estimate_id.to_string(),
            episode_id: episode_id.to_string(),
            thought_id: thought_id.to_string(),
            user_affect_label,
            chosen_action,
            outcome,
            reason,
            reason_code: reason.code().to_string(),
            score,
            evaluated_at,
            low_intensity,
        }
    }
}

pub(crate) fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(crate) fn is_unit(value: f32) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}

pub(crate) fn is_signed_unit(value: f32) -> bool {
    value.is_finite() && (-1.0..=1.0).contains(&value)
}

#[allow(clippy::too_many_arguments)]
fn decision_id(
    estimate_id: &str,
    episode_id: &str,
    thought_id: &str,
    label: UserAffectLabel,
    action: InitiativeAction,
    outcome: DecisionOutcome,
    reason: DecisionReason,
    score: &ScoreComponents,
    evaluated_at: DateTime<Utc>,
    low_intensity: bool,
) -> String {
    let timestamp = evaluated_at.to_rfc3339_opts(SecondsFormat::Nanos, true);
    format!(
        "decision:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
        id_component(estimate_id),
        id_component(episode_id),
        id_component(thought_id),
        affect_label_code(label),
        action.code(),
        outcome_code(outcome),
        reason.code(),
        timestamp,
        u8::from(low_intensity),
        score_identity(score),
        "v1",
    )
}

fn id_component(value: &str) -> String {
    format!("{}:{value}", value.len())
}

fn affect_label_code(label: UserAffectLabel) -> &'static str {
    match label {
        UserAffectLabel::Sadness => "sadness",
        UserAffectLabel::Anxiety => "anxiety",
        UserAffectLabel::Frustration => "frustration",
        UserAffectLabel::Fatigue => "fatigue",
        UserAffectLabel::Positive => "positive",
        UserAffectLabel::Neutral => "neutral",
        UserAffectLabel::Unknown => "unknown",
    }
}

fn outcome_code(outcome: DecisionOutcome) -> &'static str {
    match outcome {
        DecisionOutcome::Selected => "selected",
        DecisionOutcome::Silent => "silent",
        DecisionOutcome::Blocked => "blocked",
    }
}

fn score_identity(score: &ScoreComponents) -> String {
    let values = [
        score.weights.motive_strength,
        score.weights.hypothesis_confidence,
        score.weights.care_drive,
        score.weights.urgency,
        score.weights.novelty,
        score.weights.social_opening,
        score.weights.relationship_fit,
        score.weights.interruption_risk,
        score.weights.repetition,
        score.weights.recent_correction,
        score.weights.interaction_load,
        score.weights.evidence_conflict,
        score.weights.modality_cost,
        score.motive_strength,
        score.hypothesis_confidence,
        score.care_drive,
        score.urgency,
        score.novelty,
        score.social_opening,
        score.relationship_fit,
        score.interruption_risk,
        score.repetition,
        score.recent_correction,
        score.interaction_load,
        score.evidence_conflict,
        score.modality_cost,
        score.positive,
        score.penalty,
        score.utility,
    ];
    let mut identity = String::with_capacity(values.len() * 8);
    for value in values {
        write!(&mut identity, "{:08x}", value.to_bits()).expect("writing to a String cannot fail");
    }
    identity
}
