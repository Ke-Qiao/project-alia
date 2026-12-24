use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::cognition::UserAffectLabel;

use super::{DecisionOutcome, DecisionRecord, InitiativeAction};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeterministicExpression {
    pub utterance: Option<String>,
    pub dialogue_act: String,
    pub tone: String,
    pub directness: String,
    pub question_count: u8,
    pub low_intensity: bool,
    pub nonverbal_cue: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MockDeliveryStatus {
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MockDeliveryReceipt {
    pub id: String,
    pub decision_id: String,
    pub episode_id: String,
    pub action: InitiativeAction,
    pub expression: DeterministicExpression,
    pub accepted_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
    pub status: MockDeliveryStatus,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MockDelivery {
    receipts: Vec<MockDeliveryReceipt>,
}

impl MockDelivery {
    pub fn deliver(
        &mut self,
        decision: &DecisionRecord,
        expression: DeterministicExpression,
    ) -> Option<MockDeliveryReceipt> {
        if decision.outcome != DecisionOutcome::Selected
            || matches!(
                decision.chosen_action,
                InitiativeAction::Observe
                    | InitiativeAction::Wait
                    | InitiativeAction::ScheduleNearFollowup
                    | InitiativeAction::RemainSilent
            )
        {
            return None;
        }

        if let Some(existing) = self
            .receipts
            .iter()
            .find(|receipt| receipt.decision_id == decision.id)
        {
            return Some(existing.clone());
        }
        if decision.chosen_action.is_spoken()
            && self.receipts.iter().any(|receipt| {
                receipt.episode_id == decision.episode_id && receipt.action.is_spoken()
            })
        {
            return None;
        }

        let receipt = MockDeliveryReceipt {
            id: format!("mock-delivery:{}", decision.id),
            decision_id: decision.id.clone(),
            episode_id: decision.episode_id.clone(),
            action: decision.chosen_action,
            expression,
            accepted_at: decision.evaluated_at,
            completed_at: decision.evaluated_at,
            status: MockDeliveryStatus::Completed,
        };
        self.receipts.push(receipt.clone());
        Some(receipt)
    }

    pub fn receipts(&self) -> &[MockDeliveryReceipt] {
        &self.receipts
    }

    pub fn spoken_receipt_for_episode(&self, episode_id: &str) -> Option<&MockDeliveryReceipt> {
        self.receipts
            .iter()
            .find(|receipt| receipt.episode_id == episode_id && receipt.action.is_spoken())
    }

    pub fn receipt_by_id(&self, receipt_id: &str) -> Option<&MockDeliveryReceipt> {
        self.receipts
            .iter()
            .find(|receipt| receipt.id == receipt_id)
    }
}

pub fn render_deterministic_expression(decision: &DecisionRecord) -> DeterministicExpression {
    let label = decision.user_affect_label;

    match decision.chosen_action {
        InitiativeAction::ComfortStatement => DeterministicExpression {
            utterance: Some(statement_for(label, decision.low_intensity).to_string()),
            dialogue_act: "affective_support".to_string(),
            tone: if decision.low_intensity {
                "quiet_warm"
            } else {
                "warm_grounded"
            }
            .to_string(),
            directness: "hypothetical_statement".to_string(),
            question_count: 0,
            low_intensity: decision.low_intensity,
            nonverbal_cue: Some("soften_expression".to_string()),
        },
        InitiativeAction::GentleQuestion => DeterministicExpression {
            utterance: Some(question_for(label).to_string()),
            dialogue_act: "affective_support".to_string(),
            tone: "warm_grounded".to_string(),
            directness: "hypothetical_statement_then_question".to_string(),
            question_count: 1,
            low_intensity: decision.low_intensity,
            nonverbal_cue: Some("soften_expression".to_string()),
        },
        InitiativeAction::LookAt => nonverbal_expression("look_at", decision.low_intensity),
        InitiativeAction::SoftenExpression => {
            nonverbal_expression("soften_expression", decision.low_intensity)
        }
        InitiativeAction::Observe => nonverbal_expression("observe", decision.low_intensity),
        InitiativeAction::Wait => nonverbal_expression("wait", decision.low_intensity),
        InitiativeAction::ScheduleNearFollowup => {
            nonverbal_expression("schedule_near_followup", decision.low_intensity)
        }
        InitiativeAction::RemainSilent => {
            nonverbal_expression("remain_silent", decision.low_intensity)
        }
    }
}

fn nonverbal_expression(cue: &str, low_intensity: bool) -> DeterministicExpression {
    DeterministicExpression {
        utterance: None,
        dialogue_act: "nonverbal_presence".to_string(),
        tone: "quiet".to_string(),
        directness: "nonverbal".to_string(),
        question_count: 0,
        low_intensity,
        nonverbal_cue: Some(cue.to_string()),
    }
}

fn statement_for(label: UserAffectLabel, low_intensity: bool) -> &'static str {
    if low_intensity {
        return "我可能猜错了，不过感觉你现在不太轻松。我在。";
    }

    match label {
        UserAffectLabel::Sadness => "我可能猜错了，不过你现在好像有点难受。我在。",
        UserAffectLabel::Anxiety => "听起来你现在有些绷着。先别急，我在。",
        UserAffectLabel::Frustration => "这件事听起来挺让人憋闷的。我陪你缓一缓。",
        UserAffectLabel::Fatigue => "感觉你现在有些累。先别硬撑，我在。",
        _ => "感觉你现在不太轻松。我在。",
    }
}

fn question_for(label: UserAffectLabel) -> &'static str {
    match label {
        UserAffectLabel::Sadness => "感觉你今天有点沉。我在，刚才发生什么了吗？",
        UserAffectLabel::Anxiety => "听起来你现在有些绷着。我在，是什么让你不安？",
        UserAffectLabel::Frustration => "这件事听起来挺憋闷的。我在，哪里最卡住了？",
        UserAffectLabel::Fatigue => "感觉你已经很累了。先别硬撑，今天消耗最大的是哪件事？",
        _ => "感觉你现在不太轻松。我在，刚才发生什么了吗？",
    }
}
