use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserAffectLabel {
    Sadness,
    Anxiety,
    Frustration,
    Fatigue,
    Positive,
    Neutral,
    Unknown,
}

impl UserAffectLabel {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "sadness" | "sad" => Some(Self::Sadness),
            "anxiety" | "anxious" => Some(Self::Anxiety),
            "frustration" | "frustrated" => Some(Self::Frustration),
            "fatigue" | "tired" => Some(Self::Fatigue),
            "positive" | "happy" => Some(Self::Positive),
            "neutral" => Some(Self::Neutral),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    pub(crate) fn is_support_relevant(self) -> bool {
        matches!(
            self,
            Self::Sadness | Self::Anxiety | Self::Frustration | Self::Fatigue
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceModality {
    Text,
    UserSelfReport,
    VoiceProsody,
    Face,
    Posture,
    Presence,
    InteractionRhythm,
    ProviderAssertion,
    Mock,
    Other,
}

impl EvidenceModality {
    pub(crate) fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "text" => Self::Text,
            "user_self_report" | "self_report" => Self::UserSelfReport,
            "voice" | "voice_prosody" | "prosody" => Self::VoiceProsody,
            "face" | "facial" => Self::Face,
            "posture" | "pose" => Self::Posture,
            "presence" => Self::Presence,
            "interaction_rhythm" | "rhythm" => Self::InteractionRhythm,
            "provider_assertion" | "provider_affect_assertion" => Self::ProviderAssertion,
            "mock" | "simulation" => Self::Mock,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AffectEstimateStatus {
    Active,
    Contradicted,
    Confirmed,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AffectCandidate {
    pub label: UserAffectLabel,
    pub probability: f32,
}

/// Server-derived provenance for one source that actually supported the selected hypothesis.
///
/// These fields intentionally describe the stable source scope separately from the evidence and
/// correlation identifiers of a single observation. Reliability feedback can therefore affect a
/// later observation from the same provider/feature source without treating every event from that
/// modality as unreliable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupportingContribution {
    pub evidence_id: String,
    pub observation_kind: String,
    pub provider: String,
    pub source_key: String,
    pub correlation_group: String,
    #[serde(default)]
    pub feature_keys: Vec<String>,
    pub modality: EvidenceModality,
    pub effective_contribution: f32,
    pub source_cap: f32,
    #[serde(default)]
    pub derived_from: Vec<String>,
}

impl SupportingContribution {
    pub(crate) fn normalize(&mut self) {
        self.feature_keys.sort();
        self.feature_keys.dedup();
        self.derived_from.sort();
        self.derived_from.dedup();
        self.effective_contribution = clamp_probability(self.effective_contribution);
        self.source_cap = clamp_probability(self.source_cap);
    }
}

impl AffectCandidate {
    pub fn new(label: UserAffectLabel, probability: f32) -> Self {
        Self {
            label,
            probability: clamp_probability(probability),
        }
    }

    pub(crate) fn normalize(&mut self) {
        self.probability = clamp_probability(self.probability);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserAffectEstimate {
    pub id: String,
    pub user_id: String,
    pub episode_id: String,
    #[serde(default)]
    pub estimate_fingerprint: String,
    pub candidates: Vec<AffectCandidate>,
    pub source_modalities: Vec<EvidenceModality>,
    pub observed_at: DateTime<Utc>,
    pub valid_until: DateTime<Utc>,
    pub evidence_refs: Vec<String>,
    pub conflicting_evidence_refs: Vec<String>,
    pub status: AffectEstimateStatus,
    pub status_updated_at: DateTime<Utc>,
    pub source_event_ids: Vec<String>,
    pub self_report: bool,
    #[serde(default)]
    pub supporting_contributions: Vec<SupportingContribution>,
}

impl UserAffectEstimate {
    pub fn top_candidate(&self) -> Option<&AffectCandidate> {
        self.candidates.iter().max_by(|left, right| {
            left.probability
                .total_cmp(&right.probability)
                .then_with(|| right.label.cmp(&left.label))
        })
    }

    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        matches!(
            self.status,
            AffectEstimateStatus::Active | AffectEstimateStatus::Confirmed
        ) && now < self.valid_until
    }

    /// Marks this hypothesis as contradicted. Repeated corrections are idempotent.
    pub fn contradict(&mut self, now: DateTime<Utc>) -> bool {
        if self.status == AffectEstimateStatus::Contradicted {
            return false;
        }
        self.status = AffectEstimateStatus::Contradicted;
        self.status_updated_at = now;
        true
    }

    pub(crate) fn normalize(&mut self) {
        for candidate in &mut self.candidates {
            candidate.normalize();
        }
        self.candidates.sort_by(|left, right| {
            right
                .probability
                .total_cmp(&left.probability)
                .then_with(|| left.label.cmp(&right.label))
        });
        self.source_modalities.sort();
        self.source_modalities.dedup();
        self.evidence_refs.sort();
        self.evidence_refs.dedup();
        self.conflicting_evidence_refs.sort();
        self.conflicting_evidence_refs.dedup();
        self.source_event_ids.sort();
        self.source_event_ids.dedup();
        for contribution in &mut self.supporting_contributions {
            contribution.normalize();
        }
        self.supporting_contributions.sort_by(|left, right| {
            left.source_key
                .cmp(&right.source_key)
                .then_with(|| left.observation_kind.cmp(&right.observation_kind))
                .then_with(|| left.provider.cmp(&right.provider))
                .then_with(|| left.feature_keys.cmp(&right.feature_keys))
                .then_with(|| left.correlation_group.cmp(&right.correlation_group))
                .then_with(|| left.evidence_id.cmp(&right.evidence_id))
                .then_with(|| left.modality.cmp(&right.modality))
        });
        self.supporting_contributions.dedup();
        self.estimate_fingerprint = self.compute_fingerprint();
    }

    /// Stable SHA-256 over the hypothesis and server-derived supporting provenance only.
    /// Lifecycle status and correction refs are excluded so feedback can still target the exact
    /// hypothesis after its status changes.
    pub fn compute_fingerprint(&self) -> String {
        let mut canonical = Vec::new();
        canonical_field(&mut canonical, "user-affect-estimate-fingerprint-v1");
        canonical_i64(&mut canonical, self.observed_at.timestamp());
        canonical_u32(&mut canonical, self.observed_at.timestamp_subsec_nanos());
        canonical_i64(&mut canonical, self.valid_until.timestamp());
        canonical_u32(&mut canonical, self.valid_until.timestamp_subsec_nanos());
        canonical_u64(&mut canonical, self.candidates.len() as u64);
        for candidate in &self.candidates {
            canonical_field(&mut canonical, affect_label_name(candidate.label));
            canonical_u32(&mut canonical, candidate.probability.to_bits());
        }
        canonical_u64(&mut canonical, self.supporting_contributions.len() as u64);
        for contribution in &self.supporting_contributions {
            canonical_field(&mut canonical, &contribution.evidence_id);
            canonical_field(&mut canonical, &contribution.observation_kind);
            canonical_field(&mut canonical, &contribution.provider);
            canonical_field(&mut canonical, &contribution.source_key);
            canonical_field(&mut canonical, &contribution.correlation_group);
            canonical_u64(&mut canonical, contribution.feature_keys.len() as u64);
            for feature_key in &contribution.feature_keys {
                canonical_field(&mut canonical, feature_key);
            }
            canonical_field(&mut canonical, modality_name(contribution.modality));
            canonical_u32(
                &mut canonical,
                contribution.effective_contribution.to_bits(),
            );
            canonical_u32(&mut canonical, contribution.source_cap.to_bits());
            canonical_u64(&mut canonical, contribution.derived_from.len() as u64);
            for evidence_id in &contribution.derived_from {
                canonical_field(&mut canonical, evidence_id);
            }
        }
        Sha256::digest(canonical)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

fn canonical_field(output: &mut Vec<u8>, value: &str) {
    canonical_u64(output, value.len() as u64);
    output.extend_from_slice(value.as_bytes());
}

fn canonical_u32(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_be_bytes());
}

fn canonical_u64(output: &mut Vec<u8>, value: u64) {
    output.extend_from_slice(&value.to_be_bytes());
}

fn canonical_i64(output: &mut Vec<u8>, value: i64) {
    output.extend_from_slice(&value.to_be_bytes());
}

fn affect_label_name(label: UserAffectLabel) -> &'static str {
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

pub(crate) fn clamp_probability(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}
