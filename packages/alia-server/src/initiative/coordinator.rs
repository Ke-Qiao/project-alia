use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::cognition::{
    AliaAffectState, PersonalityTraits, Thought, UserAffectEstimate,
    WRONG_INFERENCE_RELIABILITY_DECAY as COGNITION_RELIABILITY_DECAY,
    WRONG_INFERENCE_RELIABILITY_DELTA as COGNITION_RELIABILITY_DELTA,
};

use super::{
    Candidate, DecisionRecord, InitiativeArbiter, InitiativeContext, MockDelivery,
    MockDeliveryReceipt, MockDeliveryStatus, generate_affective_support_candidates,
    render_deterministic_expression,
};

pub const WRONG_INFERENCE_RELIABILITY_DELTA: f32 = COGNITION_RELIABILITY_DELTA;
pub const WRONG_INFERENCE_RELIABILITY_TTL: Duration = COGNITION_RELIABILITY_DECAY;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AffectiveSupportSimulation {
    pub candidates: Vec<Candidate>,
    pub decision: DecisionRecord,
    pub receipt: Option<MockDeliveryReceipt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MockFeedbackKind {
    WrongInference,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MockFeedbackRecord {
    pub id: String,
    pub idempotency_key: String,
    pub kind: MockFeedbackKind,
    pub estimate_id: String,
    pub episode_id: String,
    pub decision_id: Option<String>,
    pub delivery_id: Option<String>,
    pub recorded_at: DateTime<Utc>,
    pub reliability_delta: f32,
    pub reliability_expires_at: DateTime<Utc>,
    pub trust_delta: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WrongInferenceOutcome {
    pub feedback: MockFeedbackRecord,
    pub feedback_recorded: bool,
    pub future_actions_blocked: bool,
    pub original_delivery_preserved: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct InitiativeCoordinator {
    addressed_episodes: BTreeSet<String>,
    corrected_episodes: BTreeSet<String>,
    decisions: Vec<DecisionRecord>,
    delivery: MockDelivery,
    feedback: Vec<MockFeedbackRecord>,
}

pub type InitiativeSimulator = InitiativeCoordinator;

impl InitiativeCoordinator {
    pub fn simulate_affective_support(
        &mut self,
        estimate: &UserAffectEstimate,
        affect: &AliaAffectState,
        personality: &PersonalityTraits,
        thought: &Thought,
        context: &InitiativeContext,
    ) -> AffectiveSupportSimulation {
        let candidates = generate_affective_support_candidates(thought, personality);
        let mut effective_context = context.clone();
        if self.addressed_episodes.contains(&estimate.episode_id) {
            effective_context.episode_already_addressed = true;
        }
        if self.corrected_episodes.contains(&estimate.episode_id) {
            effective_context.evidence_valid = false;
        }

        let evaluated =
            InitiativeArbiter.decide(estimate, affect, thought, &effective_context, &candidates);
        let decision = self.record_decision(evaluated);
        let expression = render_deterministic_expression(&decision);
        let receipt = self.delivery.deliver(&decision, expression);
        if receipt
            .as_ref()
            .is_some_and(|receipt| receipt.action.is_spoken())
        {
            self.addressed_episodes.insert(estimate.episode_id.clone());
        }

        AffectiveSupportSimulation {
            candidates,
            decision,
            receipt,
        }
    }

    pub fn record_wrong_inference(
        &mut self,
        feedback_id: &str,
        estimate_id: &str,
        episode_id: &str,
        corrected_at: DateTime<Utc>,
    ) -> WrongInferenceOutcome {
        if let Some(existing) = self
            .feedback
            .iter()
            .find(|record| record.idempotency_key == feedback_id)
            .cloned()
        {
            return self.wrong_inference_outcome(existing, false);
        }

        let receipt = self
            .delivery
            .spoken_receipt_for_episode(episode_id)
            .cloned();
        let feedback = MockFeedbackRecord {
            id: format!("mock-feedback:{}:{feedback_id}", feedback_id.len()),
            idempotency_key: feedback_id.to_string(),
            kind: MockFeedbackKind::WrongInference,
            estimate_id: estimate_id.to_string(),
            episode_id: episode_id.to_string(),
            decision_id: receipt.as_ref().map(|receipt| receipt.decision_id.clone()),
            delivery_id: receipt.as_ref().map(|receipt| receipt.id.clone()),
            recorded_at: corrected_at,
            reliability_delta: WRONG_INFERENCE_RELIABILITY_DELTA,
            reliability_expires_at: corrected_at + WRONG_INFERENCE_RELIABILITY_TTL,
            trust_delta: 0.0,
        };
        self.corrected_episodes.insert(episode_id.to_string());
        self.feedback.push(feedback.clone());
        self.wrong_inference_outcome(feedback, true)
    }

    pub fn decisions(&self) -> &[DecisionRecord] {
        &self.decisions
    }

    pub fn delivery(&self) -> &MockDelivery {
        &self.delivery
    }

    pub fn feedback(&self) -> &[MockFeedbackRecord] {
        &self.feedback
    }

    pub fn episode_was_addressed_by_speech(&self, episode_id: &str) -> bool {
        self.addressed_episodes.contains(episode_id)
    }

    pub fn episode_was_corrected(&self, episode_id: &str) -> bool {
        self.corrected_episodes.contains(episode_id)
    }

    fn record_decision(&mut self, decision: DecisionRecord) -> DecisionRecord {
        if let Some(existing) = self
            .decisions
            .iter()
            .find(|existing| existing.id == decision.id)
        {
            return existing.clone();
        }
        self.decisions.push(decision.clone());
        decision
    }

    fn wrong_inference_outcome(
        &self,
        feedback: MockFeedbackRecord,
        feedback_recorded: bool,
    ) -> WrongInferenceOutcome {
        let original_delivery_preserved = feedback
            .delivery_id
            .as_deref()
            .and_then(|delivery_id| self.delivery.receipt_by_id(delivery_id))
            .is_none_or(|receipt| receipt.status == MockDeliveryStatus::Completed);
        WrongInferenceOutcome {
            future_actions_blocked: self.corrected_episodes.contains(&feedback.episode_id),
            original_delivery_preserved,
            feedback,
            feedback_recorded,
        }
    }
}
