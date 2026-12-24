use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::affect::{clamp_signed, clamp_unit};
use super::reliability::{reliability_with_adjustments, source_reliability_with_adjustments};
use super::{
    AffectCandidate, AffectEstimateStatus, AliaAffectState, AliaEmotionLabel, AppraisalAgency,
    AppraisalResult, Clock, CognitiveActor, CognitiveEvent, CognitiveOrigin, ContextualActivity,
    ContextualObservation, ContextualObservationKind, DriveState, EvidenceModality, FactStatus,
    ModalityReliabilityAdjustment, NormalizedAffectMetadata, ObservationAddressee,
    PersonalityTraits, SocialMeaning, SupportingContribution, SystemClock, Thought,
    ThoughtInitiativeKind, ThoughtKind, ThoughtStatus, UserAffectEstimate, UserAffectLabel,
    WrongInferenceFeedback,
};

const INFERRED_ESTIMATE_TTL: Duration = Duration::hours(2);
const SELF_REPORT_ESTIMATE_TTL: Duration = Duration::hours(24);
const THOUGHT_TTL: Duration = Duration::minutes(10);
const CONTEXTUAL_THOUGHT_TTL: Duration = Duration::minutes(45);
/// Shared confidence floor for forming a concern Thought and considering emotion language.
pub const CONCERN_THOUGHT_CONFIDENCE: f32 = 0.62;
const CARE_DRIVE_BASELINE: f32 = 0.25;
const CARE_DRIVE_CONFIDENCE_WEIGHT: f32 = 0.45;
const CONCERN_THOUGHT_DRIVE_THRESHOLD: f32 =
    CARE_DRIVE_BASELINE + CARE_DRIVE_CONFIDENCE_WEIGHT * CONCERN_THOUGHT_CONFIDENCE;
const CURIOSITY_THOUGHT_DRIVE_THRESHOLD: f32 = 0.60;
const MAX_FUTURE_EVENT_SKEW: Duration = Duration::minutes(5);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CognitiveStep {
    pub event_id: String,
    pub user_affect_estimate: Option<UserAffectEstimate>,
    pub appraisal: Option<AppraisalResult>,
    pub affect_state: AliaAffectState,
    pub thought: Option<Thought>,
    pub duplicate: bool,
    pub ignored_reason: Option<String>,
}

pub const COGNITIVE_RUNTIME_SNAPSHOT_VERSION: &str = "cognition-runtime-v1";

/// Serializable reducer state. The clock remains an injected runtime dependency and is never
/// persisted. Durable event sequencing is responsible for ensuring that a restored reducer only
/// receives events after the snapshot cursor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CognitiveRuntimeSnapshot {
    pub schema_version: String,
    pub personality: PersonalityTraits,
    pub affect: AliaAffectState,
    pub estimates: Vec<UserAffectEstimate>,
    pub thoughts: Vec<Thought>,
    pub processed_event_ids: BTreeSet<String>,
    pub reliability_adjustments: Vec<ModalityReliabilityAdjustment>,
    pub relationship_trust: f32,
}

/// Pure in-memory reducer for the first affective personality loop.
#[derive(Debug)]
pub struct CognitiveRuntime {
    clock: Arc<dyn Clock>,
    personality: PersonalityTraits,
    affect: AliaAffectState,
    estimates: Vec<UserAffectEstimate>,
    thoughts: Vec<Thought>,
    processed_event_ids: BTreeSet<String>,
    reliability_adjustments: Vec<ModalityReliabilityAdjustment>,
    relationship_trust: f32,
}

impl Default for CognitiveRuntime {
    fn default() -> Self {
        Self::new(SystemClock)
    }
}

impl CognitiveRuntime {
    pub fn new<C>(clock: C) -> Self
    where
        C: Clock + 'static,
    {
        let now = clock.now();
        Self {
            clock: Arc::new(clock),
            personality: PersonalityTraits::default(),
            affect: AliaAffectState::baseline(now),
            estimates: Vec::new(),
            thoughts: Vec::new(),
            processed_event_ids: BTreeSet::new(),
            reliability_adjustments: Vec::new(),
            relationship_trust: 0.55,
        }
    }

    pub fn from_shared_clock(clock: Arc<dyn Clock>) -> Self {
        let now = clock.now();
        Self {
            clock,
            personality: PersonalityTraits::default(),
            affect: AliaAffectState::baseline(now),
            estimates: Vec::new(),
            thoughts: Vec::new(),
            processed_event_ids: BTreeSet::new(),
            reliability_adjustments: Vec::new(),
            relationship_trust: 0.55,
        }
    }

    pub fn with_personality<C>(clock: C, mut personality: PersonalityTraits) -> Self
    where
        C: Clock + 'static,
    {
        personality.clamp_all();
        let mut runtime = Self::new(clock);
        runtime.personality = personality;
        runtime
    }

    pub fn snapshot(&self) -> CognitiveRuntimeSnapshot {
        CognitiveRuntimeSnapshot {
            schema_version: COGNITIVE_RUNTIME_SNAPSHOT_VERSION.to_string(),
            personality: self.personality,
            affect: self.affect.clone(),
            estimates: self.estimates.clone(),
            thoughts: self.thoughts.clone(),
            processed_event_ids: self.processed_event_ids.clone(),
            reliability_adjustments: self.reliability_adjustments.clone(),
            relationship_trust: self.relationship_trust,
        }
    }

    pub fn from_snapshot(
        clock: Arc<dyn Clock>,
        mut snapshot: CognitiveRuntimeSnapshot,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            snapshot.schema_version == COGNITIVE_RUNTIME_SNAPSHOT_VERSION,
            "unsupported cognitive runtime snapshot version"
        );
        anyhow::ensure!(
            snapshot.relationship_trust.is_finite()
                && (0.0..=1.0).contains(&snapshot.relationship_trust),
            "invalid relationship trust in cognitive runtime snapshot"
        );
        snapshot.personality.clamp_all();
        snapshot.affect.clamp_all();
        for estimate in &mut snapshot.estimates {
            estimate.normalize();
        }
        for thought in &mut snapshot.thoughts {
            thought.clamp_all();
        }
        Ok(Self {
            clock,
            personality: snapshot.personality,
            affect: snapshot.affect,
            estimates: snapshot.estimates,
            thoughts: snapshot.thoughts,
            processed_event_ids: snapshot.processed_event_ids,
            reliability_adjustments: snapshot.reliability_adjustments,
            relationship_trust: snapshot.relationship_trust,
        })
    }

    pub fn personality(&self) -> PersonalityTraits {
        self.personality
    }

    pub fn affect_state(&self) -> &AliaAffectState {
        &self.affect
    }

    pub fn estimates(&self) -> &[UserAffectEstimate] {
        &self.estimates
    }

    pub fn thoughts(&self) -> &[Thought] {
        &self.thoughts
    }

    pub fn latest_held_contextual_thought(&self, now: DateTime<Utc>) -> Option<&Thought> {
        self.thoughts
            .iter()
            .filter(|thought| {
                thought.status == ThoughtStatus::Held
                    && thought.expires_at >= now
                    && thought.initiative_kind != ThoughtInitiativeKind::AffectiveSupport
                    && thought.is_grounded()
            })
            .max_by(|left, right| {
                left.created_at
                    .cmp(&right.created_at)
                    .then_with(|| left.id.cmp(&right.id))
            })
    }

    /// Marks the exact bounded Thought that produced a completed initiative receipt.
    ///
    /// Delivery remains owned by the persistence layer; this method only keeps the replayable
    /// cognition snapshot aligned after that transaction has accepted the expression.
    pub fn mark_thought_expressed(&mut self, thought_id: &str) -> bool {
        let Some(thought) = self
            .thoughts
            .iter_mut()
            .find(|thought| thought.id == thought_id)
        else {
            return false;
        };
        if !matches!(thought.status, ThoughtStatus::Active | ThoughtStatus::Held) {
            return thought.status == ThoughtStatus::Expressed;
        }
        thought.status = ThoughtStatus::Expressed;
        true
    }

    pub fn relationship_trust(&self) -> f32 {
        self.relationship_trust
    }

    pub fn reliability_adjustments(&self) -> &[ModalityReliabilityAdjustment] {
        &self.reliability_adjustments
    }

    pub fn modality_reliability(&self, modality: EvidenceModality, now: DateTime<Utc>) -> f32 {
        reliability_with_adjustments(modality, now, self.reliability_adjustments.iter())
    }

    pub fn source_reliability(
        &self,
        contribution: &SupportingContribution,
        now: DateTime<Utc>,
    ) -> f32 {
        source_reliability_with_adjustments(contribution, now, self.reliability_adjustments.iter())
    }

    pub fn current_estimate(
        &self,
        user_id: &str,
        now: DateTime<Utc>,
    ) -> Option<&UserAffectEstimate> {
        self.estimates
            .iter()
            .filter(|estimate| estimate.user_id == user_id && estimate.is_active(now))
            .max_by(|left, right| compare_estimate_priority(left, right))
    }

    pub fn process_event(&mut self, event: &CognitiveEvent) -> CognitiveStep {
        let now = self.clock.now();

        if event.id.trim().is_empty() {
            return self.ignored_step(event, "event_id_missing", false);
        }
        if event.occurred_at > now + MAX_FUTURE_EVENT_SKEW {
            return self.ignored_step(event, "event_occurred_in_future", false);
        }
        if event.kind == "feedback.wrong_inference" {
            return self.process_wrong_inference_event(event, now);
        }
        if !self.processed_event_ids.insert(event.id.clone()) {
            return self.ignored_step(event, "duplicate_event", true);
        }
        self.expire_stale_at(now);

        if let Some(observation) = event.contextual_observation_payload() {
            let thought = self.generate_contextual_thought(event, &observation, now);
            let ignored_reason = if thought.is_some() {
                "awaiting_social_opportunity"
            } else if observation.kind == ContextualObservationKind::OverheardConversation
                && observation.addressee == Some(ObservationAddressee::Alia)
            {
                "direct_user_address_is_reactive"
            } else {
                "no_grounded_contextual_thought"
            };
            if let Some(thought) = thought.clone() {
                self.thoughts.push(thought);
            }
            return CognitiveStep {
                event_id: event.id.clone(),
                user_affect_estimate: None,
                appraisal: None,
                affect_state: self.affect.clone(),
                thought,
                duplicate: false,
                ignored_reason: Some(ignored_reason.to_string()),
            };
        }
        if event.social_opportunity_payload().is_some() {
            return self.ignored_step(event, "social_opportunity_requires_held_thought", false);
        }

        let Some(mut estimate) = estimate_from_event(event, now, &self.reliability_adjustments)
        else {
            return self.ignored_step(event, "no_user_affect_evidence", false);
        };
        estimate.normalize();

        if !estimate.is_active(now) {
            estimate.status = AffectEstimateStatus::Expired;
            let step_estimate = estimate.clone();
            self.estimates.push(estimate);
            return CognitiveStep {
                event_id: event.id.clone(),
                user_affect_estimate: Some(step_estimate),
                appraisal: None,
                affect_state: self.affect.clone(),
                thought: None,
                duplicate: false,
                ignored_reason: Some("affect_evidence_expired".to_string()),
            };
        }

        if self.resolve_against_self_reports(&mut estimate, now) {
            let step_estimate = estimate.clone();
            self.estimates.push(estimate);
            self.recompute_episode_state(now);
            return CognitiveStep {
                event_id: event.id.clone(),
                user_affect_estimate: Some(step_estimate),
                appraisal: None,
                affect_state: self.affect.clone(),
                thought: None,
                duplicate: false,
                ignored_reason: Some("overridden_by_active_self_report".to_string()),
            };
        }

        let appraisal = appraise(event, &estimate, now);
        self.apply_appraisal(&appraisal, &estimate, now);
        self.estimates.push(estimate.clone());
        self.recompute_episode_state(now);
        let thought = self.generate_thought(event, &estimate, &appraisal, now);
        if let Some(thought) = thought.clone() {
            self.thoughts.push(thought);
        }

        CognitiveStep {
            event_id: event.id.clone(),
            user_affect_estimate: Some(estimate),
            appraisal: Some(appraisal),
            affect_state: self.affect.clone(),
            thought,
            duplicate: false,
            ignored_reason: None,
        }
    }

    /// Applies a deterministic event sequence to the current state.
    pub fn replay(&mut self, events: &[CognitiveEvent]) -> Vec<CognitiveStep> {
        events
            .iter()
            .map(|event| self.process_event(event))
            .collect()
    }

    /// Marks stale estimates and thoughts without synthesizing an event.
    pub fn expire_stale(&mut self) -> (usize, usize) {
        self.expire_stale_at(self.clock.now())
    }

    /// Applies user feedback to the exact hypothesis and its still-active thoughts.
    ///
    /// This is idempotent and deliberately leaves relationship trust untouched: a corrected
    /// probabilistic hypothesis is cognition feedback, not relationship damage.
    pub fn apply_wrong_inference(&mut self, estimate_id: &str) -> bool {
        let now = self.clock.now();
        let Some(estimate) = self
            .estimates
            .iter()
            .find(|estimate| estimate.id == estimate_id)
        else {
            return false;
        };
        let user_id = estimate.user_id.clone();
        let feedback = WrongInferenceFeedback {
            estimate_id: estimate.id.clone(),
            episode_id: estimate.episode_id.clone(),
            estimate_fingerprint: estimate.estimate_fingerprint.clone(),
        };
        let event = CognitiveEvent::wrong_inference(
            wrong_inference_event_id(&feedback),
            user_id,
            feedback,
            now,
        );
        let step = self.process_event(&event);
        !step.duplicate && step.ignored_reason.is_none()
    }

    fn process_wrong_inference_event(
        &mut self,
        event: &CognitiveEvent,
        now: DateTime<Utc>,
    ) -> CognitiveStep {
        let Some(feedback) = event.wrong_inference_feedback() else {
            return self.ignored_step(event, "invalid_wrong_inference_feedback", false);
        };
        if feedback.estimate_id.trim().is_empty()
            || feedback.episode_id.trim().is_empty()
            || feedback.estimate_fingerprint.trim().is_empty()
        {
            return self.ignored_step(event, "wrong_inference_target_missing", false);
        }
        let Some(index) = self.estimates.iter().position(|estimate| {
            estimate.user_id == event.user_id
                && estimate.id == feedback.estimate_id
                && estimate.episode_id == feedback.episode_id
                && estimate.estimate_fingerprint == feedback.estimate_fingerprint
        }) else {
            return self.ignored_step(event, "wrong_inference_target_mismatch", false);
        };
        if !self.processed_event_ids.insert(event.id.clone()) {
            return self.ignored_step(event, "duplicate_event", true);
        }

        let changed = self.apply_wrong_inference_reducer(index, &event.id, now);
        let estimate = self.estimates.get(index).cloned();
        CognitiveStep {
            event_id: event.id.clone(),
            user_affect_estimate: estimate,
            appraisal: None,
            affect_state: self.affect.clone(),
            thought: None,
            duplicate: false,
            ignored_reason: (!changed).then(|| "wrong_inference_not_applied".to_string()),
        }
    }

    fn apply_wrong_inference_reducer(
        &mut self,
        index: usize,
        feedback_event_id: &str,
        now: DateTime<Utc>,
    ) -> bool {
        let trust_before = self.relationship_trust;
        if self.estimates[index].self_report {
            return false;
        }

        let estimate = &mut self.estimates[index];
        if !estimate.contradict(now) {
            return false;
        }
        let estimate_id = estimate.id.clone();
        let mut modalities = estimate.source_modalities.clone();
        let supporting_contributions = estimate.supporting_contributions.clone();
        estimate
            .conflicting_evidence_refs
            .push(feedback_event_id.to_string());
        estimate.conflicting_evidence_refs.sort();
        estimate.conflicting_evidence_refs.dedup();
        modalities.sort();
        modalities.dedup();

        for thought in &mut self.thoughts {
            if matches!(thought.status, ThoughtStatus::Active | ThoughtStatus::Held)
                && thought.source_estimate_ids.contains(&estimate_id)
            {
                thought.status = ThoughtStatus::Discarded;
            }
        }
        if supporting_contributions.is_empty() {
            for modality in modalities {
                self.reliability_adjustments
                    .push(ModalityReliabilityAdjustment::wrong_inference(
                        modality,
                        now,
                        estimate_id.clone(),
                        feedback_event_id.to_string(),
                    ));
            }
        } else {
            self.push_source_adjustments(
                &supporting_contributions,
                &estimate_id,
                feedback_event_id,
                now,
            );
        }

        self.recompute_episode_state(now);
        self.affect.fast.valence = clamp_signed(self.affect.fast.valence + 0.08);
        self.affect.fast.arousal = clamp_unit(self.affect.fast.arousal - 0.08);
        self.affect.fast.calmness = clamp_unit(self.affect.fast.calmness + 0.10);
        blend_mood_toward_fast(&mut self.affect, 0.03);
        self.record_affect_transition(feedback_event_id, now);

        debug_assert_eq!(self.relationship_trust, trust_before);
        true
    }

    fn push_source_adjustments(
        &mut self,
        contributions: &[SupportingContribution],
        estimate_id: &str,
        feedback_event_id: &str,
        now: DateTime<Utc>,
    ) {
        let mut seen = BTreeSet::new();
        for contribution in contributions {
            let mut feature_keys = contribution.feature_keys.clone();
            feature_keys.sort();
            feature_keys.dedup();
            let scope = (
                contribution.observation_kind.clone(),
                contribution.provider.clone(),
                contribution.source_key.clone(),
                feature_keys,
                contribution.modality,
            );
            if seen.insert(scope) {
                self.reliability_adjustments.push(
                    ModalityReliabilityAdjustment::wrong_inference_source(
                        contribution,
                        now,
                        estimate_id.to_string(),
                        feedback_event_id.to_string(),
                    ),
                );
            }
        }
    }

    /// Returns true when the incoming estimate is superseded and must not be appraised.
    fn resolve_against_self_reports(
        &mut self,
        incoming: &mut UserAffectEstimate,
        now: DateTime<Utc>,
    ) -> bool {
        let Some(incoming_label) = incoming.top_candidate().map(|candidate| candidate.label) else {
            return false;
        };
        let authoritative = self
            .estimates
            .iter()
            .enumerate()
            .filter(|(_, estimate)| {
                estimate.user_id == incoming.user_id
                    && estimate.self_report
                    && estimate.is_active(now)
                    && estimate
                        .top_candidate()
                        .is_some_and(|candidate| labels_conflict(candidate.label, incoming_label))
            })
            .max_by(|(_, left), (_, right)| compare_estimate_priority(left, right))
            .map(|(index, estimate)| (index, estimate.observed_at, estimate.id.clone()));

        if let Some((_, observed_at, authoritative_id)) = authoritative.as_ref() {
            if !incoming.self_report || *observed_at > incoming.observed_at {
                incoming.contradict(now);
                incoming
                    .conflicting_evidence_refs
                    .push(authoritative_id.clone());
                incoming.normalize();
                return true;
            }
        }
        if !incoming.self_report {
            return false;
        }

        let correction_event_id = incoming
            .source_event_ids
            .first()
            .cloned()
            .unwrap_or_else(|| incoming.id.clone());
        let conflicting_indices = self
            .estimates
            .iter()
            .enumerate()
            .filter(|(_, estimate)| {
                estimate.user_id == incoming.user_id
                    && estimate.is_active(now)
                    && estimate
                        .top_candidate()
                        .is_some_and(|candidate| labels_conflict(candidate.label, incoming_label))
            })
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        for index in conflicting_indices {
            self.contradict_estimate_from_self_report(index, &correction_event_id, now);
        }
        false
    }

    fn contradict_estimate_from_self_report(
        &mut self,
        index: usize,
        correction_event_id: &str,
        now: DateTime<Utc>,
    ) {
        let estimate = &mut self.estimates[index];
        let penalize_reliability = !estimate.self_report
            && estimate
                .top_candidate()
                .is_some_and(|candidate| candidate.label != UserAffectLabel::Unknown);
        if !estimate.contradict(now) {
            return;
        }
        let estimate_id = estimate.id.clone();
        let mut modalities = estimate.source_modalities.clone();
        let supporting_contributions = estimate.supporting_contributions.clone();
        estimate
            .conflicting_evidence_refs
            .push(correction_event_id.to_string());
        estimate.conflicting_evidence_refs.sort();
        estimate.conflicting_evidence_refs.dedup();
        modalities.sort();
        modalities.dedup();

        for thought in &mut self.thoughts {
            if matches!(thought.status, ThoughtStatus::Active | ThoughtStatus::Held)
                && thought.source_estimate_ids.contains(&estimate_id)
            {
                thought.status = ThoughtStatus::Discarded;
            }
        }
        if penalize_reliability {
            if supporting_contributions.is_empty() {
                for modality in modalities {
                    self.reliability_adjustments.push(
                        ModalityReliabilityAdjustment::wrong_inference(
                            modality,
                            now,
                            estimate_id.clone(),
                            correction_event_id.to_string(),
                        ),
                    );
                }
            } else {
                self.push_source_adjustments(
                    &supporting_contributions,
                    &estimate_id,
                    correction_event_id,
                    now,
                );
            }
        }
    }

    fn recompute_episode_state(&mut self, now: DateTime<Utc>) {
        let mut drives = DriveState::default();
        let mut care_confidence = 0.0_f32;
        let mut anxiety_confidence = 0.0_f32;
        let mut frustration_confidence = 0.0_f32;
        let mut fatigue_confidence = 0.0_f32;
        let mut unknown_confidence = 0.0_f32;
        let mut positive_confidence = 0.0_f32;

        for candidate in self
            .estimates
            .iter()
            .filter(|estimate| estimate.is_active(now))
            .filter_map(UserAffectEstimate::top_candidate)
        {
            match candidate.label {
                UserAffectLabel::Sadness => {
                    care_confidence = care_confidence.max(candidate.probability);
                }
                UserAffectLabel::Anxiety => {
                    care_confidence = care_confidence.max(candidate.probability);
                    anxiety_confidence = anxiety_confidence.max(candidate.probability);
                }
                UserAffectLabel::Frustration => {
                    care_confidence = care_confidence.max(candidate.probability);
                    frustration_confidence = frustration_confidence.max(candidate.probability);
                }
                UserAffectLabel::Fatigue => {
                    care_confidence = care_confidence.max(candidate.probability);
                    fatigue_confidence = fatigue_confidence.max(candidate.probability);
                }
                UserAffectLabel::Positive => {
                    positive_confidence = positive_confidence.max(candidate.probability);
                }
                UserAffectLabel::Unknown => {
                    unknown_confidence = unknown_confidence.max(candidate.probability);
                }
                UserAffectLabel::Neutral => {}
            }
        }

        drives.care = CARE_DRIVE_BASELINE + CARE_DRIVE_CONFIDENCE_WEIGHT * care_confidence;
        drives.stability = 0.20 + 0.25 * anxiety_confidence + 0.08 * unknown_confidence;
        drives.competence = 0.20 + 0.18 * frustration_confidence;
        drives.rest = 0.10 + 0.35 * fatigue_confidence;
        drives.curiosity = 0.25 + 0.20 * unknown_confidence;
        drives.social_connection = 0.20 - 0.10 * positive_confidence;
        drives.clamp_all();
        self.affect.drives = drives;

        let current = self
            .estimates
            .iter()
            .filter(|estimate| estimate.is_active(now))
            .max_by(|left, right| compare_estimate_priority(left, right))
            .and_then(UserAffectEstimate::top_candidate)
            .map(|candidate| (candidate.label, candidate.probability));
        match current {
            Some((label, probability)) => {
                let (emotion, severity) = emotion_for_user_affect(label);
                self.affect.emotion = emotion;
                self.affect.emotion_intensity = clamp_unit(severity * probability);
            }
            None if self.affect.emotion == AliaEmotionLabel::Concerned => {
                self.affect.emotion = AliaEmotionLabel::Relieved;
                self.affect.emotion_intensity = 0.20;
            }
            None => {
                self.affect.emotion = AliaEmotionLabel::Neutral;
                self.affect.emotion_intensity = 0.0;
            }
        }
        self.affect.clamp_all();
    }

    fn record_affect_transition(&mut self, cause_event_id: &str, now: DateTime<Utc>) {
        self.affect.updated_at = now;
        self.affect.version = self.affect.version.saturating_add(1);
        self.affect.cause_event_ids.push(cause_event_id.to_string());
        trim_oldest(&mut self.affect.cause_event_ids, 16);
        self.affect.clamp_all();
    }

    fn ignored_step(&self, event: &CognitiveEvent, reason: &str, duplicate: bool) -> CognitiveStep {
        CognitiveStep {
            event_id: event.id.clone(),
            user_affect_estimate: None,
            appraisal: None,
            affect_state: self.affect.clone(),
            thought: None,
            duplicate,
            ignored_reason: Some(reason.to_string()),
        }
    }

    fn expire_stale_at(&mut self, now: DateTime<Utc>) -> (usize, usize) {
        let mut estimates_expired = 0;
        for estimate in &mut self.estimates {
            if matches!(
                estimate.status,
                AffectEstimateStatus::Active | AffectEstimateStatus::Confirmed
            ) && now >= estimate.valid_until
            {
                estimate.status = AffectEstimateStatus::Expired;
                estimate.status_updated_at = now;
                estimates_expired += 1;
            }
        }

        let mut thoughts_expired = 0;
        for thought in &mut self.thoughts {
            if matches!(thought.status, ThoughtStatus::Active | ThoughtStatus::Held)
                && now > thought.expires_at
            {
                thought.status = ThoughtStatus::Expired;
                thoughts_expired += 1;
            }
        }
        if estimates_expired > 0 || thoughts_expired > 0 {
            self.recompute_episode_state(now);
            self.record_affect_transition(&format!("clock:expiry:{}", now.to_rfc3339()), now);
        }
        (estimates_expired, thoughts_expired)
    }

    fn apply_appraisal(
        &mut self,
        appraisal: &AppraisalResult,
        _estimate: &UserAffectEstimate,
        now: DateTime<Utc>,
    ) {
        let impulse_arousal = clamp_unit(
            0.45 * appraisal.unexpectedness
                + 0.35 * appraisal.goal_relevance
                + 0.20 * appraisal.intensity,
        );
        let impulse_calmness =
            clamp_unit(0.72 - 0.42 * appraisal.intensity - 0.18 * appraisal.unexpectedness);
        self.affect.fast.valence =
            clamp_signed(0.55 * self.affect.fast.valence + 0.45 * appraisal.desirability);
        self.affect.fast.arousal =
            clamp_unit(0.55 * self.affect.fast.arousal + 0.45 * impulse_arousal);
        self.affect.fast.calmness =
            clamp_unit(0.55 * self.affect.fast.calmness + 0.45 * impulse_calmness);
        blend_mood_toward_fast(&mut self.affect, 0.03);

        self.affect.emotion = appraisal.candidate_emotion;
        self.affect.emotion_intensity = appraisal.intensity;
        self.record_affect_transition(&appraisal.event_id, now);
    }

    fn generate_thought(
        &self,
        event: &CognitiveEvent,
        estimate: &UserAffectEstimate,
        appraisal: &AppraisalResult,
        now: DateTime<Utc>,
    ) -> Option<Thought> {
        let candidate = estimate.top_candidate()?;
        let (kind, content, drive, drive_threshold) = match candidate.label {
            UserAffectLabel::Sadness => (
                ThoughtKind::Concern,
                "用户现在可能有些低落，我想让对方知道我注意到了。",
                self.affect.drives.care,
                CONCERN_THOUGHT_DRIVE_THRESHOLD,
            ),
            UserAffectLabel::Anxiety => (
                ThoughtKind::Concern,
                "用户现在可能有些焦虑，我想用克制的方式提供支持。",
                self.affect.drives.care,
                CONCERN_THOUGHT_DRIVE_THRESHOLD,
            ),
            UserAffectLabel::Frustration => (
                ThoughtKind::Concern,
                "用户现在可能感到受挫，我想先承接感受而不是争辩。",
                self.affect.drives.care,
                CONCERN_THOUGHT_DRIVE_THRESHOLD,
            ),
            UserAffectLabel::Fatigue => (
                ThoughtKind::Concern,
                "用户现在可能很疲惫，我想降低互动负担并表达关心。",
                self.affect.drives.care,
                CONCERN_THOUGHT_DRIVE_THRESHOLD,
            ),
            UserAffectLabel::Unknown => (
                ThoughtKind::Question,
                "用户当前状态还不明确，我可以继续观察而不武断下结论。",
                self.affect.drives.curiosity,
                CURIOSITY_THOUGHT_DRIVE_THRESHOLD,
            ),
            UserAffectLabel::Positive | UserAffectLabel::Neutral => return None,
        };
        if drive < drive_threshold || !estimate.is_active(now) {
            return None;
        }

        let fact_status = if estimate.self_report {
            FactStatus::Observed
        } else {
            FactStatus::Inferred
        };
        let expression_motivation = clamp_unit(
            0.55 * drive + 0.25 * self.personality.warmth + 0.20 * candidate.probability,
        );
        let default_expiry = now.checked_add_signed(THOUGHT_TTL).unwrap_or(now);
        let expires_at = default_expiry.min(estimate.valid_until);

        Thought::new(
            format!("thought:{}:{}", event.id, label_slug(candidate.label)),
            Some(estimate.episode_id.clone()),
            kind,
            content,
            vec![event.id.clone()],
            vec![estimate.id.clone()],
            Vec::new(),
            vec!["goal:maintain_companionship".to_string()],
            appraisal.candidate_emotion,
            candidate.probability,
            expression_motivation,
            1.0,
            0.40 * appraisal.intensity,
            now,
            expires_at,
            fact_status,
        )
    }

    fn generate_contextual_thought(
        &self,
        event: &CognitiveEvent,
        observation: &ContextualObservation,
        now: DateTime<Utc>,
    ) -> Option<Thought> {
        let (kind, content, initiative_kind, motivation, urgency) = match observation.kind {
            ContextualObservationKind::ActivityEnvironment => {
                let activity = match observation.activity.unwrap_or(ContextualActivity::Unknown) {
                    ContextualActivity::Gaming => "用户正在玩游戏",
                    ContextualActivity::Working => "用户正在工作",
                    ContextualActivity::Resting => "用户正在休息",
                    ContextualActivity::Unknown => "用户当前活动已被观察",
                };
                let light = observation.ambient_light_lux.map_or_else(
                    || "环境亮度未知".to_string(),
                    |lux| format!("环境光约为 {:.0} lux", lux.clamp(0.0, 200_000.0)),
                );
                (
                    ThoughtKind::Observation,
                    format!("{activity}，{light}；这不代表用户情绪。"),
                    ThoughtInitiativeKind::ContextualCare,
                    0.62,
                    0.20,
                )
            }
            ContextualObservationKind::OverheardConversation => {
                if observation.addressee == Some(ObservationAddressee::Alia) {
                    return None;
                }
                let topic = observation
                    .topic_summary
                    .as_deref()
                    .map(compact_context_text)
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| "用户与他人交谈的主题已被观察".to_string());
                (
                    ThoughtKind::Observation,
                    format!("用户在与他人交谈时提到：{topic}；在观察发生时不适合插话。"),
                    ThoughtInitiativeKind::ContextualCare,
                    0.68,
                    0.24,
                )
            }
            ContextualObservationKind::ContactGap => {
                let gap_seconds = observation.contact_gap_seconds?.max(0);
                if gap_seconds == 0 {
                    return None;
                }
                let minutes = gap_seconds.saturating_add(59) / 60;
                (
                    ThoughtKind::Question,
                    format!("已约 {minutes} 分钟没有收到用户主动联系；这不代表负面情绪。"),
                    ThoughtInitiativeKind::SocialCheckIn,
                    0.66,
                    0.12,
                )
            }
        };
        let expires_at = now
            .checked_add_signed(CONTEXTUAL_THOUGHT_TTL)
            .unwrap_or(now);
        let mut thought = Thought::new(
            format!("thought:{}:context", event.id),
            Some(format!("contextual-episode:{}", event.id)),
            kind,
            content,
            vec![event.id.clone()],
            Vec::new(),
            Vec::new(),
            vec!["goal:maintain_companionship".to_string()],
            AliaEmotionLabel::Curious,
            event.confidence,
            motivation,
            1.0,
            urgency,
            now,
            expires_at,
            FactStatus::Observed,
        )?
        .with_initiative_kind(initiative_kind);
        thought.status = ThoughtStatus::Held;
        Some(thought)
    }
}

fn compact_context_text(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(48)
        .collect()
}

fn wrong_inference_event_id(feedback: &WrongInferenceFeedback) -> String {
    let digest = Sha256::digest(
        format!(
            "project-alia:cognition:wrong-inference:v2\0{}\0{}\0{}",
            feedback.estimate_id, feedback.episode_id, feedback.estimate_fingerprint
        )
        .as_bytes(),
    );
    format!(
        "feedback:wrong_inference:{}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

fn compare_estimate_priority(left: &UserAffectEstimate, right: &UserAffectEstimate) -> Ordering {
    left.self_report
        .cmp(&right.self_report)
        .then_with(|| left.observed_at.cmp(&right.observed_at))
        .then_with(|| left.status_updated_at.cmp(&right.status_updated_at))
        .then_with(|| left.id.cmp(&right.id))
}

fn labels_conflict(left: UserAffectLabel, right: UserAffectLabel) -> bool {
    left != right
}

fn emotion_for_user_affect(label: UserAffectLabel) -> (AliaEmotionLabel, f32) {
    match label {
        UserAffectLabel::Sadness => (AliaEmotionLabel::Concerned, 0.82),
        UserAffectLabel::Anxiety => (AliaEmotionLabel::Concerned, 0.86),
        UserAffectLabel::Frustration => (AliaEmotionLabel::Concerned, 0.78),
        UserAffectLabel::Fatigue => (AliaEmotionLabel::Concerned, 0.68),
        UserAffectLabel::Positive => (AliaEmotionLabel::Happy, 0.72),
        UserAffectLabel::Neutral => (AliaEmotionLabel::Neutral, 0.25),
        UserAffectLabel::Unknown => (AliaEmotionLabel::Curious, 0.28),
    }
}

fn observation_probability_cap(modalities: &[EvidenceModality]) -> f32 {
    // A modality list describes signal kinds, not independent physical sources. Only a trusted
    // normalizer can raise the cap for independently correlated evidence.
    modalities
        .iter()
        .copied()
        .filter(|modality| {
            !matches!(
                *modality,
                EvidenceModality::UserSelfReport | EvidenceModality::Other
            )
        })
        .map(|modality| match modality {
            EvidenceModality::Text => 0.80,
            EvidenceModality::VoiceProsody => 0.58,
            EvidenceModality::Face | EvidenceModality::Posture => 0.55,
            EvidenceModality::Presence | EvidenceModality::InteractionRhythm => 0.35,
            EvidenceModality::ProviderAssertion | EvidenceModality::Mock => 0.55,
            EvidenceModality::UserSelfReport | EvidenceModality::Other => 0.35,
        })
        .max_by(f32::total_cmp)
        .unwrap_or(0.35)
}

fn default_modality_for_origin(origin: CognitiveOrigin) -> EvidenceModality {
    match origin {
        CognitiveOrigin::UserInput => EvidenceModality::Text,
        CognitiveOrigin::Simulation => EvidenceModality::Mock,
        CognitiveOrigin::PhysicalSensor | CognitiveOrigin::WebSensor => EvidenceModality::Other,
        _ => EvidenceModality::Other,
    }
}

fn estimate_from_event(
    event: &CognitiveEvent,
    now: DateTime<Utc>,
    reliability_adjustments: &[ModalityReliabilityAdjustment],
) -> Option<UserAffectEstimate> {
    if event.user_id.trim().is_empty() || is_internal_origin(event.origin) {
        return None;
    }

    let mut candidates = BTreeMap::<UserAffectLabel, f32>::new();
    let mut candidate_self_reports = BTreeMap::<UserAffectLabel, bool>::new();
    let mut modalities = BTreeSet::<EvidenceModality>::new();
    let event_confidence = clamp_unit(event.confidence);

    // The lexical path is retained only for deterministic replay of persisted
    // cognition-v1 events. New semantic events must fail closed when their
    // provider result is unavailable or invalid; they never fall back here.
    if event.actor == CognitiveActor::User
        && event.origin == CognitiveOrigin::UserInput
        && event.config_version == "cognition-v1"
    {
        if let Some(text) = event.payload.get("text").and_then(Value::as_str) {
            if let Some(signal) = classify_user_text(text) {
                merge_probability_with_authority(
                    &mut candidates,
                    &mut candidate_self_reports,
                    signal.label,
                    if signal.self_report {
                        0.95
                    } else {
                        signal.probability.min(event_confidence)
                    },
                    signal.self_report,
                );
                modalities.insert(EvidenceModality::Text);
                if signal.self_report {
                    modalities.insert(EvidenceModality::UserSelfReport);
                }
            }
        }
    }

    if let Some(observation) = parse_structured_observation(event) {
        if observation
            .subject_user_id
            .as_deref()
            .is_none_or(|subject| {
                subject == event.user_id || subject == "current_user" || subject == "user"
            })
        {
            let authenticated_self_report = observation.self_report
                && event.actor == CognitiveActor::User
                && event.origin == CognitiveOrigin::UserInput;
            let mut observation_modalities = observation
                .modalities
                .into_iter()
                .filter(|modality| {
                    authenticated_self_report || *modality != EvidenceModality::UserSelfReport
                })
                .collect::<Vec<_>>();
            if observation_modalities.is_empty() {
                observation_modalities.push(default_modality_for_origin(event.origin));
            }
            observation_modalities.sort();
            observation_modalities.dedup();
            if observation.claims.is_empty() {
                let probability_cap = observation
                    .normalized_fusion
                    .as_ref()
                    .map(|metadata| clamp_unit(metadata.source_cap))
                    .unwrap_or_else(|| {
                        if authenticated_self_report {
                            0.95
                        } else {
                            observation_probability_cap(&observation_modalities)
                        }
                    });
                for mut candidate in observation.candidates {
                    candidate.normalize();
                    let probability =
                        if authenticated_self_report && observation.normalized_fusion.is_none() {
                            0.95
                        } else {
                            candidate
                                .probability
                                .min(event_confidence)
                                .min(probability_cap)
                        };
                    merge_probability_with_authority(
                        &mut candidates,
                        &mut candidate_self_reports,
                        candidate.label,
                        probability,
                        authenticated_self_report,
                    );
                }
            } else {
                for claim in observation.claims {
                    if !claim.subject_current_user
                        || claim.polarity != StructuredClaimPolarity::Affirmed
                        || matches!(
                            claim.authority,
                            StructuredClaimAuthority::QuotedReport
                                | StructuredClaimAuthority::ThirdPartyReport
                        )
                    {
                        continue;
                    }
                    let claim_is_authenticated_self_report = claim.authority
                        == StructuredClaimAuthority::ExplicitSelfReport
                        && event.actor == CognitiveActor::User
                        && event.origin == CognitiveOrigin::UserInput;
                    let authority_cap = if claim_is_authenticated_self_report {
                        0.95
                    } else {
                        0.80
                    };
                    let probability = claim
                        .raw_score
                        .min(claim.source_cap)
                        .min(claim.uncertainty_cap)
                        .min(authority_cap)
                        .min(event_confidence);
                    merge_probability_with_authority(
                        &mut candidates,
                        &mut candidate_self_reports,
                        claim.label,
                        probability,
                        claim_is_authenticated_self_report,
                    );
                }
            }
            modalities.extend(observation_modalities);
            if authenticated_self_report {
                modalities.insert(EvidenceModality::UserSelfReport);
            }
        }
    }

    if candidates.is_empty() {
        return None;
    }

    let candidates = candidates
        .into_iter()
        .map(|(label, probability)| AffectCandidate::new(label, probability))
        .collect::<Vec<_>>();
    let winning_label = candidates
        .iter()
        .max_by(|left, right| {
            left.probability
                .total_cmp(&right.probability)
                .then_with(|| right.label.cmp(&left.label))
        })
        .map(|candidate| candidate.label);
    let self_report = winning_label
        .and_then(|label| candidate_self_reports.get(&label).copied())
        .unwrap_or(false);
    modalities.remove(&EvidenceModality::UserSelfReport);
    if self_report {
        modalities.insert(EvidenceModality::UserSelfReport);
    }
    let normalized_fusion =
        parse_structured_observation(event).and_then(|observation| observation.normalized_fusion);
    let observed_at = normalized_fusion
        .as_ref()
        .map_or(event.occurred_at, |metadata| metadata.observed_at);
    let valid_until = normalized_fusion.as_ref().map_or_else(
        || {
            let ttl = if self_report {
                SELF_REPORT_ESTIMATE_TTL
            } else {
                INFERRED_ESTIMATE_TTL
            };
            event
                .occurred_at
                .checked_add_signed(ttl)
                .unwrap_or(event.occurred_at)
        },
        |metadata| metadata.valid_until,
    );
    let mut evidence_refs = normalized_fusion.as_ref().map_or_else(
        || {
            let mut refs = event.evidence_refs.clone();
            refs.push(event.id.clone());
            refs
        },
        |metadata| metadata.supporting_evidence_refs.clone(),
    );
    evidence_refs.sort();
    evidence_refs.dedup();
    let mut conflicting_evidence_refs = normalized_fusion
        .as_ref()
        .map_or_else(Vec::new, |metadata| {
            metadata.conflicting_evidence_refs.clone()
        });
    conflicting_evidence_refs.sort();
    conflicting_evidence_refs.dedup();
    let status = if now < valid_until {
        AffectEstimateStatus::Active
    } else {
        AffectEstimateStatus::Expired
    };

    let mut supporting_contributions = normalized_fusion
        .as_ref()
        .map(|metadata| metadata.supporting_contributions.clone())
        .unwrap_or_default();
    if supporting_contributions.is_empty() && event.kind == "dialogue.user_text" {
        supporting_contributions =
            synthesize_supporting_contributions(event, &candidates, &modalities, &evidence_refs);
    } else if supporting_contributions.is_empty()
        && event.kind == "affect.semantic_inference"
        && let Some(winning_label) = winning_label
    {
        supporting_contributions =
            synthesize_semantic_supporting_contributions(event, &evidence_refs, winning_label);
    }

    let mut estimate = UserAffectEstimate {
        id: format!("estimate:{}", event.id),
        user_id: event.user_id.clone(),
        episode_id: format!("affect:{}:{}", event.user_id, event.id),
        estimate_fingerprint: String::new(),
        candidates,
        source_modalities: modalities.into_iter().collect(),
        observed_at,
        valid_until,
        evidence_refs,
        conflicting_evidence_refs,
        status,
        status_updated_at: now,
        source_event_ids: vec![event.id.clone()],
        self_report,
        supporting_contributions,
    };
    apply_reliability_calibration(&mut estimate, now, reliability_adjustments);
    Some(estimate)
}

fn synthesize_semantic_supporting_contributions(
    event: &CognitiveEvent,
    evidence_refs: &[String],
    winning_label: UserAffectLabel,
) -> Vec<SupportingContribution> {
    let Some(observation) = parse_structured_observation(event) else {
        return Vec::new();
    };
    let provider = event
        .payload
        .pointer("/semantic_inference/metadata/provider")
        .and_then(Value::as_str)
        .filter(|provider| !provider.trim().is_empty())
        .or(event.source_id.as_deref())
        .unwrap_or("text_affect_inference");
    let evidence_id = evidence_refs
        .first()
        .cloned()
        .unwrap_or_else(|| event.id.clone());
    observation
        .claims
        .into_iter()
        .filter(|claim| {
            claim.subject_current_user
                && claim.label == winning_label
                && claim.polarity == StructuredClaimPolarity::Affirmed
                && matches!(
                    claim.authority,
                    StructuredClaimAuthority::ExplicitSelfReport
                        | StructuredClaimAuthority::ImplicitInference
                )
        })
        .map(|claim| {
            let authority = match claim.authority {
                StructuredClaimAuthority::ExplicitSelfReport => "explicit_self_report",
                StructuredClaimAuthority::ImplicitInference => "implicit_inference",
                StructuredClaimAuthority::QuotedReport => "quoted_report",
                StructuredClaimAuthority::ThirdPartyReport => "third_party_report",
            };
            let authority_cap = match claim.authority {
                StructuredClaimAuthority::ExplicitSelfReport => 0.95,
                StructuredClaimAuthority::ImplicitInference => 0.80,
                StructuredClaimAuthority::QuotedReport
                | StructuredClaimAuthority::ThirdPartyReport => 0.0,
            };
            SupportingContribution {
                evidence_id: evidence_id.clone(),
                observation_kind: "semantic_text_inference".to_string(),
                provider: provider.to_string(),
                source_key: format!("semantic_text_inference:{provider}:{authority}"),
                correlation_group: event.id.clone(),
                feature_keys: vec![
                    "text_semantics".to_string(),
                    authority.to_string(),
                    format!("label:{}", label_slug(claim.label)),
                ],
                modality: EvidenceModality::Text,
                effective_contribution: claim
                    .raw_score
                    .min(claim.source_cap)
                    .min(claim.uncertainty_cap)
                    .min(authority_cap),
                source_cap: claim.source_cap.min(authority_cap),
                derived_from: evidence_refs.to_vec(),
            }
        })
        .collect()
}

fn synthesize_supporting_contributions(
    event: &CognitiveEvent,
    candidates: &[AffectCandidate],
    modalities: &BTreeSet<EvidenceModality>,
    evidence_refs: &[String],
) -> Vec<SupportingContribution> {
    let Some(top) = candidates.iter().max_by(|left, right| {
        left.probability
            .total_cmp(&right.probability)
            .then_with(|| right.label.cmp(&left.label))
    }) else {
        return Vec::new();
    };
    let authenticated_self_report = modalities.contains(&EvidenceModality::UserSelfReport);
    let observation_kind = if authenticated_self_report {
        "user_self_report"
    } else if event.kind == "dialogue.user_text" {
        "user_utterance"
    } else {
        "legacy_affect_observation"
    };
    let provider = event
        .source_id
        .as_deref()
        .unwrap_or(if authenticated_self_report {
            "legacy_lexical_self_report"
        } else if event.kind == "dialogue.user_text" {
            "legacy_lexical_classifier"
        } else {
            "cognition_structured_observation"
        });
    let modality = modalities
        .iter()
        .copied()
        .find(|modality| *modality != EvidenceModality::UserSelfReport)
        .or_else(|| modalities.iter().copied().next())
        .unwrap_or(EvidenceModality::Other);
    let source_cap = if authenticated_self_report {
        0.95
    } else {
        observation_probability_cap(&modalities.iter().copied().collect::<Vec<_>>())
    };
    vec![SupportingContribution {
        evidence_id: evidence_refs
            .first()
            .cloned()
            .unwrap_or_else(|| event.id.clone()),
        observation_kind: observation_kind.to_string(),
        provider: provider.to_string(),
        source_key: format!("{observation_kind}:{provider}"),
        correlation_group: event.id.clone(),
        feature_keys: vec![if authenticated_self_report {
            "legacy_lexical_self_report".to_string()
        } else if event.kind == "dialogue.user_text" {
            "legacy_lexical_match".to_string()
        } else {
            "affect_candidates".to_string()
        }],
        modality,
        effective_contribution: top.probability,
        source_cap,
        derived_from: Vec::new(),
    }]
}

fn apply_reliability_calibration(
    estimate: &mut UserAffectEstimate,
    now: DateTime<Utc>,
    adjustments: &[ModalityReliabilityAdjustment],
) {
    if estimate.self_report {
        return;
    }
    if estimate.supporting_contributions.is_empty() {
        let reliability = estimate
            .source_modalities
            .iter()
            .copied()
            .map(|modality| reliability_with_adjustments(modality, now, adjustments.iter()))
            .min_by(f32::total_cmp)
            .unwrap_or(1.0);
        for candidate in &mut estimate.candidates {
            candidate.probability = clamp_unit(candidate.probability * reliability);
        }
        return;
    }

    for contribution in &mut estimate.supporting_contributions {
        let reliability =
            source_reliability_with_adjustments(contribution, now, adjustments.iter());
        contribution.effective_contribution =
            clamp_unit(contribution.effective_contribution * reliability);
    }
    let independent_sources = estimate
        .supporting_contributions
        .iter()
        .map(|contribution| contribution.source_key.clone())
        .collect::<BTreeSet<_>>()
        .len();
    let fused_probability = 1.0
        - estimate
            .supporting_contributions
            .iter()
            .fold(1.0, |remaining, contribution| {
                remaining * (1.0 - contribution.effective_contribution)
            });
    let consensus_bonus = 0.04 * independent_sources.saturating_sub(1) as f32;
    let cap = if independent_sources >= 2 {
        0.85
    } else {
        estimate
            .supporting_contributions
            .iter()
            .map(|contribution| contribution.source_cap)
            .max_by(f32::total_cmp)
            .unwrap_or(0.0)
    };
    if let Some(top) = estimate.candidates.iter_mut().max_by(|left, right| {
        left.probability
            .total_cmp(&right.probability)
            .then_with(|| right.label.cmp(&left.label))
    }) {
        top.probability = clamp_unit(fused_probability + consensus_bonus).min(cap);
    }
}

fn appraise(
    event: &CognitiveEvent,
    estimate: &UserAffectEstimate,
    now: DateTime<Utc>,
) -> AppraisalResult {
    let candidate = estimate
        .top_candidate()
        .cloned()
        .unwrap_or_else(|| AffectCandidate::new(UserAffectLabel::Unknown, 0.0));
    let (
        goal_relevance,
        desirability,
        unexpectedness,
        controllability,
        social_meaning,
        emotion,
        severity,
        interpretation,
    ) = match candidate.label {
        UserAffectLabel::Sadness => (
            0.90,
            -0.58,
            0.38,
            0.58,
            SocialMeaning::CareNeeded,
            AliaEmotionLabel::Concerned,
            0.82,
            "Current evidence suggests possible user sadness",
        ),
        UserAffectLabel::Anxiety => (
            0.88,
            -0.50,
            0.46,
            0.52,
            SocialMeaning::CareNeeded,
            AliaEmotionLabel::Concerned,
            0.86,
            "Current evidence suggests possible user anxiety",
        ),
        UserAffectLabel::Frustration => (
            0.82,
            -0.42,
            0.42,
            0.62,
            SocialMeaning::CareNeeded,
            AliaEmotionLabel::Concerned,
            0.78,
            "Current evidence suggests possible user frustration",
        ),
        UserAffectLabel::Fatigue => (
            0.76,
            -0.30,
            0.28,
            0.55,
            SocialMeaning::CareNeeded,
            AliaEmotionLabel::Concerned,
            0.68,
            "Current evidence suggests possible user fatigue",
        ),
        UserAffectLabel::Positive => (
            0.62,
            0.58,
            0.30,
            0.70,
            SocialMeaning::Connection,
            AliaEmotionLabel::Happy,
            0.72,
            "Current evidence suggests positive user affect",
        ),
        UserAffectLabel::Neutral => (
            0.32,
            0.04,
            0.12,
            0.75,
            SocialMeaning::Neutral,
            AliaEmotionLabel::Neutral,
            0.25,
            "Current evidence suggests neutral user affect",
        ),
        UserAffectLabel::Unknown => (
            0.35,
            0.0,
            0.40,
            0.35,
            SocialMeaning::Unknown,
            AliaEmotionLabel::Curious,
            0.28,
            "Available evidence does not establish the user's affect",
        ),
    };
    let mut appraisal = AppraisalResult {
        event_id: event.id.clone(),
        appraised_at: now,
        goal_relevance,
        desirability,
        unexpectedness,
        certainty: candidate.probability,
        controllability,
        norm_compatibility: 0.90,
        agency: AppraisalAgency::from(event.actor),
        social_meaning,
        candidate_emotion: emotion,
        intensity: severity * candidate.probability,
        evidence_refs: estimate.evidence_refs.clone(),
        interpretation: interpretation.to_string(),
        uncertainty_note: (!estimate.self_report && candidate.probability < 0.78)
            .then(|| "Treat as a hypothesis and avoid assertive emotion language".to_string()),
    };
    appraisal.clamp_all();
    appraisal
}

#[derive(Debug)]
struct TextSignal {
    label: UserAffectLabel,
    probability: f32,
    self_report: bool,
}

fn classify_user_text(text: &str) -> Option<TextSignal> {
    let normalized = text.trim().to_lowercase();
    if normalized.is_empty() {
        return None;
    }

    if contains_any(
        &normalized,
        &[
            "我没难过",
            "我没有难过",
            "我不难过",
            "我没事",
            "i am not sad",
            "i'm not sad",
            "i am fine",
        ],
    ) {
        return Some(TextSignal {
            label: UserAffectLabel::Neutral,
            probability: 0.95,
            self_report: true,
        });
    }
    if contains_any(
        &normalized,
        &[
            "我很难过",
            "我今天很难过",
            "我现在很难过",
            "我好难过",
            "我有点难过",
            "我感到难过",
            "我也很难过",
            "我自己很难过",
            "我自己也很难过",
            "i am sad",
            "i'm sad",
            "i feel sad",
            "and i am sad",
            "and i'm sad",
        ],
    ) {
        return Some(TextSignal {
            label: UserAffectLabel::Sadness,
            probability: 0.95,
            self_report: true,
        });
    }
    if contains_any(
        &normalized,
        &[
            "我很焦虑",
            "我好焦虑",
            "我现在很焦虑",
            "我很担心",
            "i am anxious",
            "i'm anxious",
        ],
    ) {
        return Some(TextSignal {
            label: UserAffectLabel::Anxiety,
            probability: 0.95,
            self_report: true,
        });
    }
    if contains_any(
        &normalized,
        &[
            "我很烦",
            "我好烦",
            "我受够了",
            "烦死我了",
            "i am frustrated",
            "i'm frustrated",
        ],
    ) {
        return Some(TextSignal {
            label: UserAffectLabel::Frustration,
            probability: 0.95,
            self_report: true,
        });
    }
    if contains_any(
        &normalized,
        &[
            "我很累",
            "我好累",
            "我累了",
            "我只是累",
            "i am tired",
            "i'm tired",
        ],
    ) {
        return Some(TextSignal {
            label: UserAffectLabel::Fatigue,
            probability: 0.95,
            self_report: true,
        });
    }
    if contains_any(
        &normalized,
        &[
            "我很开心",
            "我好开心",
            "我今天很高兴",
            "i am happy",
            "i'm happy",
        ],
    ) {
        return Some(TextSignal {
            label: UserAffectLabel::Positive,
            probability: 0.95,
            self_report: true,
        });
    }

    if refers_to_someone_else(&normalized) {
        return Some(TextSignal {
            label: UserAffectLabel::Unknown,
            probability: 0.35,
            self_report: false,
        });
    }

    let inferred_label = if contains_any(
        &normalized,
        &[
            "今天什么都不想做",
            "什么都不想做",
            "提不起劲",
            "感觉很低落",
            "心里很沉",
        ],
    ) {
        Some(UserAffectLabel::Sadness)
    } else if contains_any(&normalized, &["静不下来", "一直睡不着", "心里发慌"]) {
        Some(UserAffectLabel::Anxiety)
    } else if contains_any(&normalized, &["烦死了", "真烦", "受不了了", "annoying"]) {
        Some(UserAffectLabel::Frustration)
    } else if contains_any(&normalized, &["没睡好", "困死了", "没精神", "精疲力尽"]) {
        Some(UserAffectLabel::Fatigue)
    } else if contains_any(&normalized, &["太好了", "太棒了", "真开心", "great news"]) {
        Some(UserAffectLabel::Positive)
    } else {
        None
    };
    inferred_label.map(|label| TextSignal {
        label,
        probability: 0.80,
        self_report: false,
    })
}

#[derive(Debug)]
struct StructuredObservation {
    subject_user_id: Option<String>,
    candidates: Vec<AffectCandidate>,
    claims: Vec<StructuredAffectClaim>,
    modalities: Vec<EvidenceModality>,
    self_report: bool,
    normalized_fusion: Option<NormalizedAffectMetadata>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StructuredClaimAuthority {
    ExplicitSelfReport,
    ImplicitInference,
    QuotedReport,
    ThirdPartyReport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StructuredClaimPolarity {
    Affirmed,
    Negated,
    Uncertain,
}

#[derive(Debug)]
struct StructuredAffectClaim {
    subject_current_user: bool,
    label: UserAffectLabel,
    polarity: StructuredClaimPolarity,
    authority: StructuredClaimAuthority,
    raw_score: f32,
    source_cap: f32,
    uncertainty_cap: f32,
}

fn parse_structured_observation(event: &CognitiveEvent) -> Option<StructuredObservation> {
    let value = event.payload.get("affect_observation")?;
    let subject_user_id = value
        .get("subject_user_id")
        .or_else(|| value.get("subject"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let self_report = value
        .get("self_report")
        .or_else(|| value.get("explicit_self_report"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let normalized_fusion = value
        .get("normalized_fusion")
        .cloned()
        .and_then(|metadata| serde_json::from_value(metadata).ok())
        .filter(|metadata: &NormalizedAffectMetadata| {
            metadata.source_cap.is_finite()
                && (0.0..=1.0).contains(&metadata.source_cap)
                && metadata.independent_sources > 0
                && metadata.valid_until >= metadata.observed_at
        });

    let mut candidates = Vec::new();
    if let Some(values) = value.get("candidates").and_then(Value::as_array) {
        for candidate in values {
            let Some(label) = candidate
                .get("label")
                .and_then(Value::as_str)
                .and_then(UserAffectLabel::parse)
            else {
                continue;
            };
            let probability = candidate
                .get("probability")
                .or_else(|| candidate.get("confidence"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0) as f32;
            candidates.push(AffectCandidate::new(label, probability));
        }
    } else if let Some(label) = value
        .get("label")
        .and_then(Value::as_str)
        .and_then(UserAffectLabel::parse)
    {
        let probability = value
            .get("probability")
            .or_else(|| value.get("confidence"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as f32;
        candidates.push(AffectCandidate::new(label, probability));
    }

    let mut claims = Vec::new();
    if let Some(values) = value.get("claims").and_then(Value::as_array) {
        for claim in values {
            let Some(label) = claim
                .get("label")
                .and_then(Value::as_str)
                .and_then(UserAffectLabel::parse)
            else {
                return None;
            };
            if matches!(label, UserAffectLabel::Neutral | UserAffectLabel::Unknown) {
                return None;
            }
            let Some(authority) = claim.get("authority").and_then(Value::as_str).and_then(
                |authority| match authority {
                    "explicit_self_report" => Some(StructuredClaimAuthority::ExplicitSelfReport),
                    "implicit_inference" => Some(StructuredClaimAuthority::ImplicitInference),
                    "quoted_report" => Some(StructuredClaimAuthority::QuotedReport),
                    "third_party_report" => Some(StructuredClaimAuthority::ThirdPartyReport),
                    _ => None,
                },
            ) else {
                return None;
            };
            let Some(polarity) =
                claim
                    .get("polarity")
                    .and_then(Value::as_str)
                    .and_then(|polarity| match polarity {
                        "affirmed" => Some(StructuredClaimPolarity::Affirmed),
                        "negated" => Some(StructuredClaimPolarity::Negated),
                        "uncertain" => Some(StructuredClaimPolarity::Uncertain),
                        _ => None,
                    })
            else {
                return None;
            };
            let Some(subject) = claim.get("subject").and_then(Value::as_str) else {
                return None;
            };
            let subject_current_user = match subject {
                "current_user" | "user" => true,
                "other" | "unclear" => false,
                subject if subject == event.user_id => true,
                _ => return None,
            };
            let Some(raw_score) = claim.get("raw_score").and_then(Value::as_f64) else {
                return None;
            };
            let Some(source_cap) = claim.get("source_cap").and_then(Value::as_f64) else {
                return None;
            };
            let Some(uncertainty_cap) = claim.get("uncertainty_cap").and_then(Value::as_f64) else {
                return None;
            };
            let raw_score = raw_score as f32;
            let source_cap = source_cap as f32;
            let uncertainty_cap = uncertainty_cap as f32;
            if !raw_score.is_finite()
                || !(0.0..=1.0).contains(&raw_score)
                || !source_cap.is_finite()
                || !(0.0..=1.0).contains(&source_cap)
                || !uncertainty_cap.is_finite()
                || !(0.0..=1.0).contains(&uncertainty_cap)
            {
                return None;
            }
            claims.push(StructuredAffectClaim {
                subject_current_user,
                label,
                polarity,
                authority,
                raw_score,
                source_cap,
                uncertainty_cap,
            });
        }
    }

    let mut modalities = value
        .get("source_modalities")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(EvidenceModality::parse)
        .collect::<Vec<_>>();
    if let Some(modality) = value.get("modality").and_then(Value::as_str) {
        modalities.push(EvidenceModality::parse(modality));
    }
    if modalities.is_empty() {
        modalities.push(default_modality_for_origin(event.origin));
    }

    Some(StructuredObservation {
        subject_user_id,
        candidates,
        claims,
        modalities,
        self_report,
        normalized_fusion,
    })
}

fn is_internal_origin(origin: CognitiveOrigin) -> bool {
    matches!(
        origin,
        CognitiveOrigin::AssistantAction
            | CognitiveOrigin::InitiativeRuntime
            | CognitiveOrigin::InitiativeAssistant
            | CognitiveOrigin::Delivery
    )
}

fn refers_to_someone_else(text: &str) -> bool {
    contains_any(
        text,
        &[
            "我朋友",
            "我的朋友",
            "我同事",
            "我的同事",
            "我家人",
            "我妈妈",
            "我爸爸",
            "我妹妹",
            "我姐姐",
            "我哥哥",
            "我弟弟",
            "我孩子",
            "我女儿",
            "我儿子",
            "我室友",
            "我的室友",
            "朋友说",
            "同事说",
            "家人说",
            "他很难过",
            "她很难过",
            "my friend",
            "my colleague",
            "my sister",
            "my brother",
            "my roommate",
            "my child",
        ],
    )
}

fn contains_any(text: &str, values: &[&str]) -> bool {
    values.iter().any(|value| text.contains(value))
}

fn merge_probability(
    candidates: &mut BTreeMap<UserAffectLabel, f32>,
    label: UserAffectLabel,
    probability: f32,
) {
    let probability = clamp_unit(probability);
    candidates
        .entry(label)
        .and_modify(|current| *current = current.max(probability))
        .or_insert(probability);
}

fn merge_probability_with_authority(
    candidates: &mut BTreeMap<UserAffectLabel, f32>,
    candidate_self_reports: &mut BTreeMap<UserAffectLabel, bool>,
    label: UserAffectLabel,
    probability: f32,
    self_report: bool,
) {
    let probability = clamp_unit(probability);
    let should_replace_authority = candidates.get(&label).is_none_or(|current| {
        probability > *current || (probability.total_cmp(current) == Ordering::Equal && self_report)
    });
    merge_probability(candidates, label, probability);
    if should_replace_authority {
        candidate_self_reports.insert(label, self_report);
    }
}

fn blend_mood_toward_fast(affect: &mut AliaAffectState, blend: f32) {
    let blend = clamp_unit(blend);
    affect.mood.valence =
        clamp_signed(affect.mood.valence + (affect.fast.valence - affect.mood.valence) * blend);
    affect.mood.arousal =
        clamp_unit(affect.mood.arousal + (affect.fast.arousal - affect.mood.arousal) * blend);
    affect.mood.calmness =
        clamp_unit(affect.mood.calmness + (affect.fast.calmness - affect.mood.calmness) * blend);
}

fn trim_oldest(values: &mut Vec<String>, capacity: usize) {
    if values.len() > capacity {
        values.drain(..values.len() - capacity);
    }
}

fn label_slug(label: UserAffectLabel) -> &'static str {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cognition::{COGNITION_SEMANTIC_INPUT_VERSION, FixedClock};
    use chrono::TimeZone;
    use serde_json::json;

    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 7, 20, 9, 0, 0)
            .single()
            .expect("valid test timestamp")
    }

    fn runtime() -> (FixedClock, CognitiveRuntime) {
        let clock = FixedClock::new(at());
        let runtime = CognitiveRuntime::new(clock.clone());
        (clock, runtime)
    }

    fn normalized_camera_event(
        id: &str,
        provider: &str,
        feature_keys: Vec<&str>,
        evidence_id: &str,
        correlation_group: &str,
        occurred_at: DateTime<Utc>,
    ) -> CognitiveEvent {
        let source_key = format!("behavioral_observation:{provider}");
        let valid_until = occurred_at + Duration::hours(2);
        CognitiveEvent::affect_observation(
            id,
            "user-1",
            vec![AffectCandidate::new(UserAffectLabel::Sadness, 0.50)],
            vec![EvidenceModality::Face],
            false,
            occurred_at,
        )
        .with_evidence_refs(vec![evidence_id.to_string()])
        .with_normalized_affect_metadata(NormalizedAffectMetadata {
            source_cap: 0.55,
            independent_sources: 1,
            observed_at: occurred_at,
            valid_until,
            supporting_evidence_refs: vec![evidence_id.to_string()],
            conflicting_evidence_refs: Vec::new(),
            supporting_contributions: vec![SupportingContribution {
                evidence_id: evidence_id.to_string(),
                observation_kind: "behavioral_observation".to_string(),
                provider: provider.to_string(),
                source_key,
                correlation_group: correlation_group.to_string(),
                feature_keys: feature_keys.into_iter().map(str::to_string).collect(),
                modality: EvidenceModality::Face,
                effective_contribution: 0.50,
                source_cap: 0.55,
                derived_from: Vec::new(),
            }],
        })
    }

    fn normalized_multisource_event(id: &str, occurred_at: DateTime<Utc>) -> CognitiveEvent {
        let valid_until = occurred_at + Duration::hours(2);
        let camera = SupportingContribution {
            evidence_id: format!("{id}:camera"),
            observation_kind: "behavioral_observation".to_string(),
            provider: "camera-a".to_string(),
            source_key: "behavioral_observation:camera-a".to_string(),
            correlation_group: format!("{id}:camera-sequence"),
            feature_keys: vec!["gaze_fixed".to_string(), "motion_reduced".to_string()],
            modality: EvidenceModality::Face,
            effective_contribution: 0.55,
            source_cap: 0.55,
            derived_from: Vec::new(),
        };
        let voice = SupportingContribution {
            evidence_id: format!("{id}:voice"),
            observation_kind: "audio_observation".to_string(),
            provider: "microphone-a".to_string(),
            source_key: "audio_observation:microphone-a".to_string(),
            correlation_group: format!("{id}:audio-clip"),
            feature_keys: vec!["prosody:low_energy".to_string()],
            modality: EvidenceModality::VoiceProsody,
            effective_contribution: 0.58,
            source_cap: 0.58,
            derived_from: Vec::new(),
        };
        CognitiveEvent::affect_observation(
            id,
            "user-1",
            vec![AffectCandidate::new(UserAffectLabel::Sadness, 0.85)],
            vec![EvidenceModality::Face, EvidenceModality::VoiceProsody],
            false,
            occurred_at,
        )
        .with_evidence_refs(vec![camera.evidence_id.clone(), voice.evidence_id.clone()])
        .with_normalized_affect_metadata(NormalizedAffectMetadata {
            source_cap: 0.85,
            independent_sources: 2,
            observed_at: occurred_at,
            valid_until,
            supporting_evidence_refs: vec![camera.evidence_id.clone(), voice.evidence_id.clone()],
            conflicting_evidence_refs: Vec::new(),
            supporting_contributions: vec![camera, voice],
        })
    }

    #[test]
    fn default_personality_matches_the_approved_baseline() {
        let traits = PersonalityTraits::default();
        assert_eq!(traits.warmth, 0.82);
        assert_eq!(traits.patience, 0.78);
        assert_eq!(traits.curiosity, 0.68);
        assert_eq!(traits.initiative, 0.72);
        assert_eq!(traits.candor, 0.62);
        assert_eq!(traits.restraint, 0.68);
        assert_eq!(traits.playfulness, 0.45);
        assert_eq!(traits.formality, 0.25);
    }

    #[test]
    fn explicit_sadness_is_a_self_report_and_generates_grounded_concern() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::user_text("event-1", "user-1", "我今天很难过", at());

        let step = runtime.process_event(&event);
        let estimate = step.user_affect_estimate.expect("estimate");
        assert_eq!(
            estimate.top_candidate().expect("candidate").label,
            UserAffectLabel::Sadness
        );
        assert_eq!(
            estimate.top_candidate().expect("candidate").probability,
            0.95
        );
        assert!(estimate.self_report);
        assert_eq!(estimate.valid_until, at() + Duration::hours(24));
        assert_eq!(
            step.appraisal.expect("appraisal").social_meaning,
            SocialMeaning::CareNeeded
        );
        assert!(step.affect_state.drives.care >= CONCERN_THOUGHT_DRIVE_THRESHOLD);
        let thought = step.thought.expect("thought");
        assert_eq!(thought.fact_status, FactStatus::Observed);
        assert_eq!(thought.kind, ThoughtKind::Concern);
        assert!(thought.is_grounded());
    }

    #[test]
    fn inferred_sadness_uses_strong_text_cap_and_two_hour_ttl() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::user_text("event-2", "user-1", "今天什么都不想做", at());

        let step = runtime.process_event(&event);
        let estimate = step.user_affect_estimate.expect("estimate");
        let candidate = estimate.top_candidate().expect("candidate");
        assert_eq!(candidate.label, UserAffectLabel::Sadness);
        assert_eq!(candidate.probability, 0.80);
        assert!(!estimate.self_report);
        assert_eq!(estimate.valid_until, at() + Duration::hours(2));
        assert_eq!(
            step.thought.expect("thought").fact_status,
            FactStatus::Inferred
        );
    }

    #[test]
    fn sadness_about_a_friend_is_not_assigned_to_the_user() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::user_text(
            "event-friend",
            "user-1",
            "我朋友今天很难过，我有点担心他",
            at(),
        );

        let step = runtime.process_event(&event);
        let candidate = step
            .user_affect_estimate
            .expect("unknown estimate")
            .top_candidate()
            .expect("candidate")
            .clone();
        assert_eq!(candidate.label, UserAffectLabel::Unknown);
        assert!(step.thought.is_none());
    }

    #[test]
    fn ordinary_text_without_affect_signal_does_not_create_an_estimate() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::user_text("event-ordinary", "user-1", "帮我设个闹钟", at());

        let step = runtime.process_event(&event);

        assert!(step.user_affect_estimate.is_none());
        assert_eq!(
            step.ignored_reason.as_deref(),
            Some("no_user_affect_evidence")
        );
        assert!(runtime.estimates().is_empty());
        assert_eq!(runtime.affect_state().version, 0);
    }

    #[test]
    fn semantic_user_text_never_falls_back_to_the_legacy_lexical_classifier() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::semantic_user_text(
            "event-semantic-raw",
            "user-1",
            "烦死了，什么都学不会",
            at(),
        );

        let step = runtime.process_event(&event);

        assert!(step.user_affect_estimate.is_none());
        assert_eq!(
            step.ignored_reason.as_deref(),
            Some("no_user_affect_evidence")
        );
    }

    #[test]
    fn semantic_claims_keep_per_claim_authority_and_server_caps() {
        let (_, mut runtime) = runtime();
        let mut event = CognitiveEvent::new(
            "semantic-affect:event-1",
            "user-1",
            "affect.semantic_inference",
            CognitiveActor::User,
            CognitiveOrigin::UserInput,
            at(),
            json!({
                "affect_observation": {
                    "subject_user_id": "user-1",
                    "claims": [
                        {
                            "subject": "current_user",
                            "label": "sadness",
                            "polarity": "affirmed",
                            "authority": "explicit_self_report",
                            "raw_score": 0.72,
                            "source_cap": 0.95,
                            "uncertainty_cap": 1.0
                        },
                        {
                            "subject": "current_user",
                            "label": "fatigue",
                            "polarity": "affirmed",
                            "authority": "implicit_inference",
                            "raw_score": 0.99,
                            "source_cap": 0.99,
                            "uncertainty_cap": 1.0
                        }
                    ],
                    "source_modalities": ["text"]
                },
                "semantic_inference": {
                    "metadata": {"provider": "fake_provider"}
                }
            }),
        );
        event.config_version = COGNITION_SEMANTIC_INPUT_VERSION.to_string();
        event.source_id = Some("text_affect_inference:test".to_string());
        event.evidence_refs = vec!["event-1".to_string()];

        let estimate = runtime
            .process_event(&event)
            .user_affect_estimate
            .expect("semantic estimate");

        assert_eq!(estimate.candidates.len(), 2);
        let sadness = estimate
            .candidates
            .iter()
            .find(|candidate| candidate.label == UserAffectLabel::Sadness)
            .expect("sadness claim");
        let fatigue = estimate
            .candidates
            .iter()
            .find(|candidate| candidate.label == UserAffectLabel::Fatigue)
            .expect("fatigue claim");
        assert_eq!(sadness.probability, 0.72);
        assert_eq!(fatigue.probability, 0.80);
        assert!(
            estimate
                .candidates
                .iter()
                .all(|candidate| candidate.probability < 0.95)
        );
        assert!(!estimate.self_report);
        assert_eq!(estimate.valid_until, at() + Duration::hours(2));
        assert_eq!(estimate.supporting_contributions.len(), 1);
        assert!(
            estimate.supporting_contributions[0]
                .feature_keys
                .contains(&"implicit_inference".to_string())
        );
        assert_eq!(
            estimate.supporting_contributions[0].provider,
            "fake_provider"
        );
        assert_eq!(
            estimate.supporting_contributions[0].source_key,
            "semantic_text_inference:fake_provider:implicit_inference"
        );
    }

    #[test]
    fn semantic_explicit_winner_controls_estimate_authority_and_ttl() {
        let (_, mut runtime) = runtime();
        let mut event = CognitiveEvent::new(
            "semantic-affect:event-explicit",
            "user-1",
            "affect.semantic_inference",
            CognitiveActor::User,
            CognitiveOrigin::UserInput,
            at(),
            json!({
                "affect_observation": {
                    "subject_user_id": "user-1",
                    "claims": [
                        {
                            "subject": "current_user",
                            "label": "positive",
                            "polarity": "affirmed",
                            "authority": "explicit_self_report",
                            "raw_score": 0.91,
                            "source_cap": 0.95,
                            "uncertainty_cap": 1.0
                        },
                        {
                            "subject": "current_user",
                            "label": "fatigue",
                            "polarity": "affirmed",
                            "authority": "implicit_inference",
                            "raw_score": 0.70,
                            "source_cap": 0.80,
                            "uncertainty_cap": 1.0
                        }
                    ],
                    "source_modalities": ["text"]
                }
            }),
        );
        event.config_version = COGNITION_SEMANTIC_INPUT_VERSION.to_string();
        event.source_id = Some("text_affect_inference:test".to_string());

        let estimate = runtime
            .process_event(&event)
            .user_affect_estimate
            .expect("semantic estimate");

        assert_eq!(
            estimate.top_candidate().expect("winner").label,
            UserAffectLabel::Positive
        );
        assert!(estimate.self_report);
        assert_eq!(estimate.valid_until, at() + Duration::hours(24));
        assert_eq!(estimate.supporting_contributions.len(), 1);
        assert!(
            estimate.supporting_contributions[0]
                .feature_keys
                .contains(&"explicit_self_report".to_string())
        );
    }

    #[test]
    fn relative_subject_is_guarded_but_explicit_first_person_clause_wins() {
        let (_, mut runtime) = runtime();
        let relative =
            CognitiveEvent::user_text("event-relative", "user-1", "我妹妹感觉很低落", at());
        let relative_step = runtime.process_event(&relative);
        assert_eq!(
            relative_step
                .user_affect_estimate
                .expect("unknown estimate")
                .top_candidate()
                .expect("candidate")
                .label,
            UserAffectLabel::Unknown
        );

        let own_report = CognitiveEvent::user_text(
            "event-own-report",
            "user-1",
            "我妈妈出事了，我也很难过",
            at(),
        );
        let own_step = runtime.process_event(&own_report);
        let own_estimate = own_step.user_affect_estimate.expect("self report");
        assert!(own_estimate.self_report);
        assert_eq!(
            own_estimate.top_candidate().expect("candidate").label,
            UserAffectLabel::Sadness
        );
    }

    #[test]
    fn fast_affect_moves_more_than_slow_mood() {
        let (_, mut runtime) = runtime();
        let baseline = runtime.affect_state().clone();
        let event = CognitiveEvent::user_text("event-3", "user-1", "我很难过", at());

        let step = runtime.process_event(&event);
        let fast_delta = (step.affect_state.fast.valence - baseline.fast.valence).abs();
        let mood_delta = (step.affect_state.mood.valence - baseline.mood.valence).abs();
        assert!(fast_delta > mood_delta);
        assert!(step.affect_state.fast.valence >= -1.0);
        assert!(step.affect_state.mood.valence >= -1.0);
    }

    #[test]
    fn wrong_inference_contradicts_estimate_discards_thought_and_preserves_trust() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::user_text("event-4", "user-1", "今天什么都不想做", at());
        let step = runtime.process_event(&event);
        let estimate_id = step.user_affect_estimate.expect("estimate").id;
        let trust_before = runtime.relationship_trust();

        assert!(runtime.apply_wrong_inference(&estimate_id));
        assert!(!runtime.apply_wrong_inference(&estimate_id));
        assert_eq!(runtime.relationship_trust(), trust_before);
        assert_eq!(
            runtime.estimates()[0].status,
            AffectEstimateStatus::Contradicted
        );
        assert_eq!(runtime.thoughts()[0].status, ThoughtStatus::Discarded);
    }

    #[test]
    fn wrong_inference_target_mismatch_has_zero_mutation_and_does_not_consume_event_id() {
        let (_, mut runtime) = runtime();
        let estimate = runtime
            .process_event(&CognitiveEvent::user_text(
                "event-exact-target",
                "user-1",
                "今天什么都不想做",
                at(),
            ))
            .user_affect_estimate
            .expect("estimate");
        let valid_target = WrongInferenceFeedback {
            estimate_id: estimate.id.clone(),
            episode_id: estimate.episode_id.clone(),
            estimate_fingerprint: estimate.estimate_fingerprint.clone(),
        };
        let mut mismatched_target = valid_target.clone();
        mismatched_target.estimate_fingerprint = "0".repeat(64);
        let estimates_before = runtime.estimates.clone();
        let thoughts_before = runtime.thoughts.clone();
        let affect_before = runtime.affect.clone();
        let processed_before = runtime.processed_event_ids.clone();
        let adjustments_before = runtime.reliability_adjustments.clone();
        let trust_before = runtime.relationship_trust;

        let rejected = runtime.process_event(&CognitiveEvent::wrong_inference(
            "feedback-exact-target",
            "user-1",
            mismatched_target,
            at(),
        ));

        assert_eq!(
            rejected.ignored_reason.as_deref(),
            Some("wrong_inference_target_mismatch")
        );
        assert_eq!(runtime.estimates, estimates_before);
        assert_eq!(runtime.thoughts, thoughts_before);
        assert_eq!(runtime.affect, affect_before);
        assert_eq!(runtime.processed_event_ids, processed_before);
        assert_eq!(runtime.reliability_adjustments, adjustments_before);
        assert_eq!(runtime.relationship_trust, trust_before);

        let accepted = runtime.process_event(&CognitiveEvent::wrong_inference(
            "feedback-exact-target",
            "user-1",
            valid_target,
            at(),
        ));
        assert!(!accepted.duplicate);
        assert!(accepted.ignored_reason.is_none());
    }

    #[test]
    fn source_scoped_feedback_lowers_only_later_matching_provider_and_features() {
        let (clock, mut runtime) = runtime();
        let first = runtime
            .process_event(&normalized_camera_event(
                "camera-event-1",
                "camera-a",
                vec!["gaze_fixed", "motion_reduced"],
                "camera-frame-1",
                "camera-sequence-1",
                at(),
            ))
            .user_affect_estimate
            .expect("first estimate");
        assert_eq!(first.top_candidate().expect("candidate").probability, 0.50);
        assert!(runtime.apply_wrong_inference(&first.id));
        assert_eq!(runtime.reliability_adjustments.len(), 1);

        clock.advance(Duration::minutes(1));
        let matching = runtime
            .process_event(&normalized_camera_event(
                "camera-event-2",
                "camera-a",
                vec!["motion_reduced", "gaze_fixed"],
                "camera-frame-2",
                "camera-sequence-2",
                clock.now(),
            ))
            .user_affect_estimate
            .expect("matching estimate");
        let different_feature = runtime
            .process_event(&normalized_camera_event(
                "camera-event-3",
                "camera-a",
                vec!["gaze_averted"],
                "camera-frame-3",
                "camera-sequence-3",
                clock.now(),
            ))
            .user_affect_estimate
            .expect("different feature estimate");
        let different_provider = runtime
            .process_event(&normalized_camera_event(
                "camera-event-4",
                "camera-b",
                vec!["gaze_fixed", "motion_reduced"],
                "camera-frame-4",
                "camera-sequence-4",
                clock.now(),
            ))
            .user_affect_estimate
            .expect("different provider estimate");

        let matching_probability = matching.top_candidate().expect("candidate").probability;
        assert!((matching_probability - 0.475).abs() < 0.0001);
        assert_eq!(
            different_feature
                .top_candidate()
                .expect("candidate")
                .probability,
            0.50
        );
        assert_eq!(
            different_provider
                .top_candidate()
                .expect("candidate")
                .probability,
            0.50
        );
    }

    #[test]
    fn source_feedback_never_downweights_a_later_authenticated_self_report() {
        let (clock, mut runtime) = runtime();
        let inferred = runtime
            .process_event(&CognitiveEvent::user_text(
                "inferred-before-self-report",
                "user-1",
                "今天什么都不想做",
                at(),
            ))
            .user_affect_estimate
            .expect("inferred estimate");
        assert!(runtime.apply_wrong_inference(&inferred.id));

        clock.advance(Duration::minutes(1));
        let self_report = runtime
            .process_event(&CognitiveEvent::user_text(
                "explicit-self-report-after-feedback",
                "user-1",
                "我现在很难过",
                clock.now(),
            ))
            .user_affect_estimate
            .expect("self report");

        assert!(self_report.self_report);
        assert_eq!(
            self_report.top_candidate().expect("candidate").probability,
            0.95
        );
        assert_eq!(
            self_report.supporting_contributions[0].provider,
            "legacy_lexical_self_report"
        );
    }

    #[test]
    fn legacy_estimates_without_source_provenance_keep_modality_fallback() {
        let (clock, mut runtime) = runtime();
        let first = runtime
            .process_event(&CognitiveEvent::affect_observation(
                "legacy-camera-1",
                "user-1",
                vec![AffectCandidate::new(UserAffectLabel::Sadness, 0.50)],
                vec![EvidenceModality::Face],
                false,
                at(),
            ))
            .user_affect_estimate
            .expect("legacy estimate");
        assert!(first.supporting_contributions.is_empty());
        assert!(runtime.apply_wrong_inference(&first.id));
        assert!((runtime.modality_reliability(EvidenceModality::Face, at()) - 0.95).abs() < 0.0001);

        clock.advance(Duration::minutes(1));
        let second = runtime
            .process_event(&CognitiveEvent::affect_observation(
                "legacy-camera-2",
                "user-1",
                vec![AffectCandidate::new(UserAffectLabel::Sadness, 0.50)],
                vec![EvidenceModality::Face],
                false,
                clock.now(),
            ))
            .user_affect_estimate
            .expect("later legacy estimate");
        assert!((second.top_candidate().expect("candidate").probability - 0.475).abs() < 0.0001);
    }

    #[test]
    fn multisource_refusion_calibrates_only_the_matching_source_and_keeps_the_cap() {
        let (clock, mut runtime) = runtime();
        let corrected = runtime
            .process_event(&normalized_camera_event(
                "camera-feedback-source",
                "camera-a",
                vec!["gaze_fixed", "motion_reduced"],
                "camera-feedback-frame",
                "camera-feedback-sequence",
                at(),
            ))
            .user_affect_estimate
            .expect("feedback source");
        assert!(runtime.apply_wrong_inference(&corrected.id));

        clock.advance(Duration::minutes(1));
        let fused = runtime
            .process_event(&normalized_multisource_event(
                "camera-and-voice-after-feedback",
                clock.now(),
            ))
            .user_affect_estimate
            .expect("multisource estimate");
        let camera = fused
            .supporting_contributions
            .iter()
            .find(|contribution| contribution.provider == "camera-a")
            .expect("camera source");
        let voice = fused
            .supporting_contributions
            .iter()
            .find(|contribution| contribution.provider == "microphone-a")
            .expect("voice source");

        assert!((camera.effective_contribution - 0.5225).abs() < 0.0001);
        assert!((voice.effective_contribution - 0.58).abs() < 0.0001);
        let probability = fused.top_candidate().expect("candidate").probability;
        assert!((probability - 0.83945).abs() < 0.0001);
        assert!(probability <= 0.85);
    }

    #[test]
    fn duplicate_support_from_the_same_source_creates_one_adjustment() {
        let (_, mut runtime) = runtime();
        let event = normalized_camera_event(
            "camera-event-duplicates",
            "camera-a",
            vec!["gaze_fixed"],
            "camera-frame-a",
            "camera-sequence-a",
            at(),
        );
        let mut event = event;
        let normalized = event
            .payload
            .pointer_mut("/affect_observation/normalized_fusion/supporting_contributions")
            .and_then(Value::as_array_mut)
            .expect("supporting contributions");
        let mut duplicate = normalized[0].clone();
        duplicate["evidence_id"] = json!("camera-frame-b");
        normalized.push(duplicate);
        let estimate = runtime
            .process_event(&event)
            .user_affect_estimate
            .expect("estimate");

        assert!(runtime.apply_wrong_inference(&estimate.id));
        assert_eq!(runtime.reliability_adjustments.len(), 1);
    }

    #[test]
    fn self_report_closes_conflicting_inference_and_blocks_later_sensor_override() {
        let (clock, mut runtime) = runtime();
        runtime.process_event(&CognitiveEvent::user_text(
            "event-inferred-sadness",
            "user-1",
            "今天什么都不想做",
            at(),
        ));
        clock.advance(Duration::minutes(1));
        let correction = runtime.process_event(&CognitiveEvent::user_text(
            "event-not-sad",
            "user-1",
            "我没难过",
            clock.now(),
        ));

        assert_eq!(
            runtime.estimates()[0].status,
            AffectEstimateStatus::Contradicted
        );
        assert_eq!(runtime.thoughts()[0].status, ThoughtStatus::Discarded);
        let correction_estimate = correction.user_affect_estimate.expect("self report");
        assert!(correction_estimate.self_report);
        assert_eq!(
            correction_estimate
                .top_candidate()
                .expect("candidate")
                .label,
            UserAffectLabel::Neutral
        );
        assert_eq!(
            runtime.affect_state().drives.care,
            DriveState::default().care
        );
        assert_eq!(runtime.affect_state().emotion, AliaEmotionLabel::Neutral);
        assert_eq!(runtime.reliability_adjustments().len(), 1);
        assert_eq!(
            runtime.reliability_adjustments()[0].modality,
            EvidenceModality::Text
        );

        clock.advance(Duration::minutes(1));
        let later_sensor = CognitiveEvent::new(
            "event-later-sensor",
            "user-1",
            "affect.observed",
            CognitiveActor::Environment,
            CognitiveOrigin::PhysicalSensor,
            clock.now(),
            json!({
                "affect_observation": {
                    "subject_user_id": "user-1",
                    "label": "sadness",
                    "probability": 0.90,
                    "source_modalities": ["voice_prosody"]
                }
            }),
        );
        let sensor_step = runtime.process_event(&later_sensor);
        assert_eq!(
            sensor_step
                .user_affect_estimate
                .expect("stored contradicted estimate")
                .status,
            AffectEstimateStatus::Contradicted
        );
        assert_eq!(
            runtime
                .current_estimate("user-1", clock.now())
                .expect("authoritative estimate")
                .top_candidate()
                .expect("candidate")
                .label,
            UserAffectLabel::Neutral
        );
        assert_eq!(
            runtime.affect_state().drives.care,
            DriveState::default().care
        );
    }

    #[test]
    fn just_tired_relabels_an_active_sadness_hypothesis() {
        let (clock, mut runtime) = runtime();
        runtime.process_event(&CognitiveEvent::user_text(
            "event-sad-before-fatigue",
            "user-1",
            "今天什么都不想做",
            at(),
        ));
        clock.advance(Duration::minutes(1));
        let step = runtime.process_event(&CognitiveEvent::user_text(
            "event-fatigue-correction",
            "user-1",
            "我只是累",
            clock.now(),
        ));

        assert_eq!(
            runtime.estimates()[0].status,
            AffectEstimateStatus::Contradicted
        );
        let fatigue = step.user_affect_estimate.expect("fatigue self report");
        assert!(fatigue.self_report);
        assert_eq!(
            fatigue.top_candidate().expect("candidate").label,
            UserAffectLabel::Fatigue
        );
        assert_eq!(
            step.thought.expect("fatigue thought").fact_status,
            FactStatus::Observed
        );
        assert_eq!(
            runtime
                .current_estimate("user-1", clock.now())
                .expect("current fatigue")
                .id,
            fatigue.id
        );
    }

    #[test]
    fn typed_wrong_inference_is_idempotent_and_replay_includes_reliability() {
        let source =
            CognitiveEvent::user_text("event-feedback-source", "user-1", "今天什么都不想做", at());
        let mut target_runtime = CognitiveRuntime::new(FixedClock::new(at()));
        let target = target_runtime
            .process_event(&source)
            .user_affect_estimate
            .expect("target estimate");
        let feedback = WrongInferenceFeedback {
            estimate_id: target.id.clone(),
            episode_id: target.episode_id.clone(),
            estimate_fingerprint: target.estimate_fingerprint.clone(),
        };
        let events = vec![
            source,
            CognitiveEvent::wrong_inference("event-feedback", "user-1", feedback.clone(), at()),
            CognitiveEvent::wrong_inference("event-feedback", "user-1", feedback, at()),
        ];
        let left_clock = FixedClock::new(at());
        let right_clock = FixedClock::new(at());
        let mut left = CognitiveRuntime::new(left_clock.clone());
        let mut right = CognitiveRuntime::new(right_clock);
        let left_trust = left.relationship_trust();

        let left_steps = left.replay(&events);
        let right_steps = right.replay(&events);

        assert_eq!(left_steps, right_steps);
        assert!(left_steps[2].duplicate);
        assert_eq!(left.estimates(), right.estimates());
        assert_eq!(left.thoughts(), right.thoughts());
        assert_eq!(
            left.reliability_adjustments(),
            right.reliability_adjustments()
        );
        assert_eq!(left.reliability_adjustments().len(), 1);
        assert_eq!(left.relationship_trust(), left_trust);
        let source = left.estimates()[0].supporting_contributions[0].clone();
        assert!((left.source_reliability(&source, at()) - 0.95).abs() < 0.0001);
        assert_eq!(left.modality_reliability(EvidenceModality::Text, at()), 1.0);

        left_clock.advance(Duration::days(7));
        assert!((left.source_reliability(&source, left_clock.now()) - 0.975).abs() < 0.0001);
        left_clock.advance(Duration::days(7));
        assert_eq!(left.source_reliability(&source, left_clock.now()), 1.0);
    }

    #[test]
    fn inferred_estimate_and_thought_expire_with_fixed_clock() {
        let (clock, mut runtime) = runtime();
        let event = CognitiveEvent::user_text("event-5", "user-1", "今天什么都不想做", at());
        runtime.process_event(&event);

        clock.advance(Duration::hours(2) + Duration::seconds(1));
        let (estimates, thoughts) = runtime.expire_stale();
        assert_eq!(estimates, 1);
        assert_eq!(thoughts, 1);
        assert_eq!(runtime.estimates()[0].status, AffectEstimateStatus::Expired);
        assert_eq!(runtime.thoughts()[0].status, ThoughtStatus::Expired);
        assert!(!runtime.estimates()[0].is_active(clock.now()));
        assert_eq!(
            runtime.affect_state().drives.care,
            DriveState::default().care
        );
        assert_ne!(runtime.affect_state().emotion, AliaEmotionLabel::Concerned);
    }

    #[test]
    fn unnormalized_structured_observation_is_conservatively_bounded() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::new(
            "event-structured",
            "user-1",
            "affect.observed",
            CognitiveActor::Environment,
            CognitiveOrigin::Simulation,
            at(),
            json!({
                "affect_observation": {
                    "subject_user_id": "user-1",
                    "label": "sadness",
                    "probability": 4.2,
                    "source_modalities": ["voice_prosody", "posture"]
                }
            }),
        );

        let step = runtime.process_event(&event);
        let probability = step
            .user_affect_estimate
            .expect("estimate")
            .top_candidate()
            .expect("candidate")
            .probability;
        assert_eq!(probability, 0.58);
        assert!(step.thought.is_none());
    }

    #[test]
    fn modality_names_alone_never_claim_independent_sources() {
        for (id, modalities, expected) in [
            (
                "same-camera",
                vec![EvidenceModality::Face, EvidenceModality::Posture],
                0.55,
            ),
            ("mock", vec![EvidenceModality::Mock], 0.55),
        ] {
            let (_, mut runtime) = runtime();
            let event = CognitiveEvent::affect_observation(
                format!("event-{id}"),
                "user-1",
                vec![AffectCandidate::new(UserAffectLabel::Sadness, 0.99)],
                modalities,
                false,
                at(),
            );
            let probability = runtime
                .process_event(&event)
                .user_affect_estimate
                .expect("estimate")
                .top_candidate()
                .expect("candidate")
                .probability;
            assert_eq!(probability, expected, "{id}");
        }
    }

    #[test]
    fn structured_observation_applies_single_modality_caps() {
        for (id, modality, expected) in [
            ("voice", "voice_prosody", 0.58),
            ("face", "face", 0.55),
            ("posture", "posture", 0.55),
            ("presence", "presence", 0.35),
            ("rhythm", "interaction_rhythm", 0.35),
        ] {
            let (_, mut runtime) = runtime();
            let event = CognitiveEvent::new(
                format!("event-{id}"),
                "user-1",
                "affect.observed",
                CognitiveActor::Environment,
                CognitiveOrigin::Simulation,
                at(),
                json!({
                    "affect_observation": {
                        "subject_user_id": "user-1",
                        "label": "sadness",
                        "probability": 0.99,
                        "source_modalities": [modality]
                    }
                }),
            );

            let probability = runtime
                .process_event(&event)
                .user_affect_estimate
                .expect("estimate")
                .top_candidate()
                .expect("candidate")
                .probability;
            assert_eq!(probability, expected, "unexpected cap for {modality}");
        }
    }

    #[test]
    fn structured_self_report_requires_user_input_actor_and_origin() {
        let (_, mut untrusted_runtime) = runtime();
        let untrusted = CognitiveEvent::new(
            "event-untrusted-self-report",
            "user-1",
            "affect.observed",
            CognitiveActor::Environment,
            CognitiveOrigin::Simulation,
            at(),
            json!({
                "affect_observation": {
                    "subject_user_id": "user-1",
                    "label": "sadness",
                    "probability": 0.99,
                    "source_modalities": ["voice_prosody"],
                    "self_report": true
                }
            }),
        );
        let untrusted_estimate = untrusted_runtime
            .process_event(&untrusted)
            .user_affect_estimate
            .expect("downgraded estimate");
        assert!(!untrusted_estimate.self_report);
        assert_eq!(
            untrusted_estimate
                .top_candidate()
                .expect("candidate")
                .probability,
            0.58
        );
        assert_eq!(untrusted_estimate.valid_until, at() + Duration::hours(2));

        let (_, mut trusted_runtime) = runtime();
        let trusted = CognitiveEvent::new(
            "event-trusted-self-report",
            "user-1",
            "affect.observed",
            CognitiveActor::User,
            CognitiveOrigin::UserInput,
            at(),
            json!({
                "affect_observation": {
                    "subject_user_id": "user-1",
                    "label": "sadness",
                    "probability": 0.20,
                    "source_modalities": ["text"],
                    "self_report": true
                }
            }),
        );
        let trusted_estimate = trusted_runtime
            .process_event(&trusted)
            .user_affect_estimate
            .expect("trusted estimate");
        assert!(trusted_estimate.self_report);
        assert_eq!(
            trusted_estimate
                .top_candidate()
                .expect("candidate")
                .probability,
            0.95
        );
        assert_eq!(trusted_estimate.valid_until, at() + Duration::hours(24));
    }

    #[test]
    fn current_estimate_uses_observation_time_instead_of_insertion_order() {
        let (_, mut runtime) = runtime();
        let recent = CognitiveEvent::affect_observation(
            "event-recent",
            "user-1",
            vec![AffectCandidate::new(UserAffectLabel::Fatigue, 0.70)],
            vec![EvidenceModality::Mock],
            false,
            at() - Duration::minutes(1),
        );
        let late_old = CognitiveEvent::affect_observation(
            "event-late-old",
            "user-1",
            vec![AffectCandidate::new(UserAffectLabel::Sadness, 0.70)],
            vec![EvidenceModality::Mock],
            false,
            at() - Duration::minutes(30),
        );
        runtime.process_event(&recent);
        runtime.process_event(&late_old);

        assert_eq!(
            runtime
                .current_estimate("user-1", at())
                .expect("current estimate")
                .id,
            "estimate:event-recent"
        );
    }

    #[test]
    fn clearly_future_event_is_rejected() {
        let (_, mut runtime) = runtime();
        let future = CognitiveEvent::user_text(
            "event-future",
            "user-1",
            "今天什么都不想做",
            at() + Duration::minutes(6),
        );

        let step = runtime.process_event(&future);

        assert!(step.user_affect_estimate.is_none());
        assert_eq!(
            step.ignored_reason.as_deref(),
            Some("event_occurred_in_future")
        );
        assert!(runtime.estimates().is_empty());
    }

    #[test]
    fn concern_thought_boundary_matches_spoken_confidence_boundary() {
        let (_, mut at_boundary) = runtime();
        let boundary = CognitiveEvent::affect_observation(
            "event-concern-boundary",
            "user-1",
            vec![AffectCandidate::new(
                UserAffectLabel::Frustration,
                CONCERN_THOUGHT_CONFIDENCE,
            )],
            vec![EvidenceModality::Text],
            false,
            at(),
        );

        let boundary_step = at_boundary.process_event(&boundary);

        assert_eq!(
            boundary_step
                .user_affect_estimate
                .as_ref()
                .and_then(UserAffectEstimate::top_candidate)
                .map(|candidate| candidate.probability),
            Some(CONCERN_THOUGHT_CONFIDENCE)
        );
        assert_eq!(
            boundary_step.affect_state.drives.care,
            CONCERN_THOUGHT_DRIVE_THRESHOLD
        );
        assert!(boundary_step.thought.is_some());

        let (_, mut below_boundary) = runtime();
        let below = CognitiveEvent::affect_observation(
            "event-below-concern-boundary",
            "user-1",
            vec![AffectCandidate::new(
                UserAffectLabel::Frustration,
                CONCERN_THOUGHT_CONFIDENCE - 0.01,
            )],
            vec![EvidenceModality::Text],
            false,
            at(),
        );

        let below_step = below_boundary.process_event(&below);

        assert!(below_step.affect_state.drives.care < CONCERN_THOUGHT_DRIVE_THRESHOLD);
        assert!(below_step.thought.is_none());
    }

    #[test]
    fn weak_sensor_drive_does_not_generate_a_thought() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::affect_observation(
            "event-weak",
            "user-1",
            vec![AffectCandidate::new(UserAffectLabel::Sadness, 0.58)],
            vec![EvidenceModality::VoiceProsody],
            false,
            at(),
        );

        let step = runtime.process_event(&event);
        assert!(step.affect_state.drives.care < CONCERN_THOUGHT_DRIVE_THRESHOLD);
        assert!(step.thought.is_none());
    }

    #[test]
    fn frustration_and_sadness_never_reduce_relationship_trust() {
        let (_, mut runtime) = runtime();
        let trust = runtime.relationship_trust();
        runtime.process_event(&CognitiveEvent::user_text(
            "frustration",
            "user-1",
            "我很烦",
            at(),
        ));
        runtime.process_event(&CognitiveEvent::user_text(
            "sadness",
            "user-1",
            "我很难过",
            at(),
        ));
        assert_eq!(runtime.relationship_trust(), trust);
    }

    #[test]
    fn replay_with_fixed_clock_is_deterministic() {
        let events = vec![
            CognitiveEvent::user_text("event-replay-1", "user-1", "今天什么都不想做", at()),
            CognitiveEvent::affect_observation(
                "event-replay-2",
                "user-1",
                vec![AffectCandidate::new(UserAffectLabel::Fatigue, 0.70)],
                vec![EvidenceModality::Mock],
                false,
                at(),
            ),
        ];
        let mut left = CognitiveRuntime::new(FixedClock::new(at()));
        let mut right = CognitiveRuntime::new(FixedClock::new(at()));

        let left_steps = left.replay(&events);
        let right_steps = right.replay(&events);

        assert_eq!(left_steps, right_steps);
        assert_eq!(left.affect_state(), right.affect_state());
        assert_eq!(left.estimates(), right.estimates());
        assert_eq!(left.thoughts(), right.thoughts());
    }

    #[test]
    fn initiative_assistant_text_is_not_user_evidence() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::new(
            "event-internal",
            "user-1",
            "initiative.prompt",
            CognitiveActor::Alia,
            CognitiveOrigin::InitiativeAssistant,
            at(),
            json!({ "text": "我很难过" }),
        );

        let step = runtime.process_event(&event);
        assert!(step.user_affect_estimate.is_none());
        assert!(step.thought.is_none());
        assert_eq!(runtime.affect_state().version, 0);
    }

    #[test]
    fn contextual_activity_creates_a_held_non_affective_thought() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::contextual_observation(
            "context-gaming-dark",
            "user-1",
            ContextualObservation {
                kind: ContextualObservationKind::ActivityEnvironment,
                activity: Some(ContextualActivity::Gaming),
                ambient_light_lux: Some(8.0),
                topic_summary: None,
                addressee: None,
                contact_gap_seconds: None,
            },
            at(),
        );

        let step = runtime.process_event(&event);

        assert!(step.user_affect_estimate.is_none());
        assert_eq!(
            step.ignored_reason.as_deref(),
            Some("awaiting_social_opportunity")
        );
        let thought = step.thought.expect("contextual thought");
        assert_eq!(thought.status, ThoughtStatus::Held);
        assert_eq!(
            thought.initiative_kind,
            ThoughtInitiativeKind::ContextualCare
        );
        assert!(thought.content.contains("8 lux"));
        assert_eq!(runtime.affect_state().version, 0);
        assert_eq!(
            runtime
                .latest_held_contextual_thought(at())
                .map(|value| value.id.as_str()),
            Some(thought.id.as_str())
        );
    }

    #[test]
    fn contact_gap_supports_check_in_without_manufacturing_sadness() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::contextual_observation(
            "context-gap",
            "user-1",
            ContextualObservation {
                kind: ContextualObservationKind::ContactGap,
                activity: None,
                ambient_light_lux: None,
                topic_summary: None,
                addressee: None,
                contact_gap_seconds: Some(4 * 60 * 60),
            },
            at(),
        );

        let step = runtime.process_event(&event);

        assert!(step.user_affect_estimate.is_none());
        assert!(runtime.estimates().is_empty());
        let thought = step.thought.expect("social check-in thought");
        assert_eq!(
            thought.initiative_kind,
            ThoughtInitiativeKind::SocialCheckIn
        );
        assert!(thought.content.contains("不代表负面情绪"));
    }

    #[test]
    fn speech_addressed_to_alia_is_reactive_and_does_not_create_held_initiative() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::contextual_observation(
            "context-direct-to-alia",
            "user-1",
            ContextualObservation {
                kind: ContextualObservationKind::OverheardConversation,
                activity: None,
                ambient_light_lux: None,
                topic_summary: Some("我有点看不懂".to_string()),
                addressee: Some(ObservationAddressee::Alia),
                contact_gap_seconds: None,
            },
            at(),
        );

        let step = runtime.process_event(&event);

        assert!(step.thought.is_none());
        assert!(runtime.latest_held_contextual_thought(at()).is_none());
    }

    #[test]
    fn overheard_conversation_thought_scopes_interruption_restraint_to_observation_time() {
        let (_, mut runtime) = runtime();
        let event = CognitiveEvent::contextual_observation(
            "context-overheard",
            "user-1",
            ContextualObservation {
                kind: ContextualObservationKind::OverheardConversation,
                activity: None,
                ambient_light_lux: None,
                topic_summary: Some("最近看的技术资料很难理解".to_string()),
                addressee: Some(ObservationAddressee::Other),
                contact_gap_seconds: None,
            },
            at(),
        );

        let thought = runtime
            .process_event(&event)
            .thought
            .expect("overheard conversation creates a held Thought");

        assert!(thought.content.contains("在观察发生时不适合插话"));
        assert!(!thought.content.contains("尚不适合插话"));
        assert_eq!(thought.status, ThoughtStatus::Held);
    }

    #[test]
    fn held_contextual_thought_expires_without_creating_an_opportunity() {
        let (clock, mut runtime) = runtime();
        runtime.process_event(&CognitiveEvent::contextual_observation(
            "context-expiry",
            "user-1",
            ContextualObservation {
                kind: ContextualObservationKind::ContactGap,
                activity: None,
                ambient_light_lux: None,
                topic_summary: None,
                addressee: None,
                contact_gap_seconds: Some(3_600),
            },
            at(),
        ));
        clock.set(at() + Duration::minutes(46));

        assert_eq!(runtime.expire_stale(), (0, 1));
        assert!(
            runtime
                .latest_held_contextual_thought(clock.now())
                .is_none()
        );
        assert_eq!(runtime.thoughts()[0].status, ThoughtStatus::Expired);
    }
}
