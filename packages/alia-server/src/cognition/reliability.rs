use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use super::{EvidenceModality, SupportingContribution};
use crate::cognition::affect::clamp_unit;

pub const WRONG_INFERENCE_RELIABILITY_DELTA: f32 = -0.05;
pub const WRONG_INFERENCE_RELIABILITY_DECAY: Duration = Duration::days(14);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModalityReliabilityAdjustment {
    pub modality: EvidenceModality,
    #[serde(default)]
    pub observation_kind: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub feature_keys: Vec<String>,
    #[serde(default)]
    pub source_key: Option<String>,
    pub delta: f32,
    pub adjusted_at: DateTime<Utc>,
    pub decays_until: DateTime<Utc>,
    pub source_estimate_id: String,
    pub feedback_event_id: String,
}

impl ModalityReliabilityAdjustment {
    pub(crate) fn wrong_inference(
        modality: EvidenceModality,
        adjusted_at: DateTime<Utc>,
        source_estimate_id: String,
        feedback_event_id: String,
    ) -> Self {
        Self {
            modality,
            observation_kind: None,
            provider: None,
            feature_keys: Vec::new(),
            source_key: None,
            delta: WRONG_INFERENCE_RELIABILITY_DELTA,
            adjusted_at,
            decays_until: adjusted_at
                .checked_add_signed(WRONG_INFERENCE_RELIABILITY_DECAY)
                .unwrap_or(adjusted_at),
            source_estimate_id,
            feedback_event_id,
        }
    }

    pub(crate) fn wrong_inference_source(
        contribution: &SupportingContribution,
        adjusted_at: DateTime<Utc>,
        source_estimate_id: String,
        feedback_event_id: String,
    ) -> Self {
        let mut feature_keys = contribution.feature_keys.clone();
        feature_keys.sort();
        feature_keys.dedup();
        Self {
            modality: contribution.modality,
            observation_kind: Some(contribution.observation_kind.clone()),
            provider: Some(contribution.provider.clone()),
            feature_keys,
            source_key: Some(contribution.source_key.clone()),
            delta: WRONG_INFERENCE_RELIABILITY_DELTA,
            adjusted_at,
            decays_until: adjusted_at
                .checked_add_signed(WRONG_INFERENCE_RELIABILITY_DECAY)
                .unwrap_or(adjusted_at),
            source_estimate_id,
            feedback_event_id,
        }
    }

    pub fn matches_source(&self, contribution: &SupportingContribution) -> bool {
        let (Some(observation_kind), Some(provider), Some(source_key)) = (
            self.observation_kind.as_deref(),
            self.provider.as_deref(),
            self.source_key.as_deref(),
        ) else {
            return false;
        };
        let mut feature_keys = contribution.feature_keys.clone();
        feature_keys.sort();
        feature_keys.dedup();
        self.modality == contribution.modality
            && observation_kind == contribution.observation_kind
            && provider == contribution.provider
            && source_key == contribution.source_key
            && self.feature_keys == feature_keys
    }

    pub(crate) fn is_legacy_modality_scope(&self) -> bool {
        self.observation_kind.is_none() && self.provider.is_none() && self.source_key.is_none()
    }

    pub fn effective_delta(&self, now: DateTime<Utc>) -> f32 {
        if now < self.adjusted_at {
            return 0.0;
        }
        if now == self.adjusted_at {
            return self.delta;
        }
        if now >= self.decays_until {
            return 0.0;
        }

        let total_millis = (self.decays_until - self.adjusted_at).num_milliseconds();
        let remaining_millis = (self.decays_until - now).num_milliseconds();
        if total_millis <= 0 {
            0.0
        } else {
            self.delta * (remaining_millis as f32 / total_millis as f32)
        }
    }
}

pub(crate) fn reliability_with_adjustments<'a>(
    modality: EvidenceModality,
    now: DateTime<Utc>,
    adjustments: impl Iterator<Item = &'a ModalityReliabilityAdjustment>,
) -> f32 {
    let delta = adjustments
        .filter(|adjustment| {
            adjustment.modality == modality && adjustment.is_legacy_modality_scope()
        })
        .map(|adjustment| adjustment.effective_delta(now))
        .sum::<f32>();
    clamp_unit(1.0 + delta)
}

pub(crate) fn source_reliability_with_adjustments<'a>(
    contribution: &SupportingContribution,
    now: DateTime<Utc>,
    adjustments: impl Iterator<Item = &'a ModalityReliabilityAdjustment>,
) -> f32 {
    let delta = adjustments
        .filter(|adjustment| adjustment.matches_source(contribution))
        .map(|adjustment| adjustment.effective_delta(now))
        .sum::<f32>();
    clamp_unit(1.0 + delta)
}
