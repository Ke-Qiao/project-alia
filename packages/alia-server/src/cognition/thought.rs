use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::AliaEmotionLabel;
use crate::cognition::affect::clamp_unit;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactStatus {
    Observed,
    Inferred,
    Imagined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThoughtKind {
    Observation,
    Question,
    Concern,
    Association,
    Commitment,
    SelfCheck,
    Reflection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThoughtStatus {
    Active,
    Held,
    Expressed,
    Expired,
    Discarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThoughtInitiativeKind {
    AffectiveSupport,
    ContextualCare,
    SocialCheckIn,
}

fn default_initiative_kind() -> ThoughtInitiativeKind {
    ThoughtInitiativeKind::AffectiveSupport
}

/// A bounded semantic summary, not a model's hidden chain-of-thought.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thought {
    pub id: String,
    pub episode_id: Option<String>,
    pub kind: ThoughtKind,
    pub content: String,
    pub source_event_ids: Vec<String>,
    pub source_estimate_ids: Vec<String>,
    pub source_memory_ids: Vec<String>,
    pub related_goal_ids: Vec<String>,
    pub emotion: AliaEmotionLabel,
    pub confidence: f32,
    pub expression_motivation: f32,
    pub novelty: f32,
    pub urgency: f32,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub status: ThoughtStatus,
    pub fact_status: FactStatus,
    /// The bounded social motive this Thought may support. Older snapshots predate this field and
    /// remain affective-support compatible.
    #[serde(default = "default_initiative_kind")]
    pub initiative_kind: ThoughtInitiativeKind,
}

impl Thought {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<String>,
        episode_id: Option<String>,
        kind: ThoughtKind,
        content: impl Into<String>,
        source_event_ids: Vec<String>,
        source_estimate_ids: Vec<String>,
        source_memory_ids: Vec<String>,
        related_goal_ids: Vec<String>,
        emotion: AliaEmotionLabel,
        confidence: f32,
        expression_motivation: f32,
        novelty: f32,
        urgency: f32,
        created_at: DateTime<Utc>,
        expires_at: DateTime<Utc>,
        fact_status: FactStatus,
    ) -> Option<Self> {
        if source_event_ids.is_empty()
            && source_memory_ids.is_empty()
            && related_goal_ids.is_empty()
        {
            return None;
        }

        let mut thought = Self {
            id: id.into(),
            episode_id,
            kind,
            content: truncate_chars(content.into(), 80),
            source_event_ids,
            source_estimate_ids,
            source_memory_ids,
            related_goal_ids,
            emotion,
            confidence,
            expression_motivation,
            novelty,
            urgency,
            created_at,
            expires_at,
            status: ThoughtStatus::Active,
            fact_status,
            initiative_kind: ThoughtInitiativeKind::AffectiveSupport,
        };
        thought.clamp_all();
        Some(thought)
    }

    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        self.status == ThoughtStatus::Active && now <= self.expires_at
    }

    pub fn is_grounded(&self) -> bool {
        !self.source_event_ids.is_empty()
            || !self.source_memory_ids.is_empty()
            || !self.related_goal_ids.is_empty()
    }

    pub fn with_initiative_kind(mut self, initiative_kind: ThoughtInitiativeKind) -> Self {
        self.initiative_kind = initiative_kind;
        self
    }

    pub fn clamp_all(&mut self) {
        self.confidence = clamp_unit(self.confidence);
        self.expression_motivation = clamp_unit(self.expression_motivation);
        self.novelty = clamp_unit(self.novelty);
        self.urgency = clamp_unit(self.urgency);
    }
}

fn truncate_chars(value: String, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value
    } else {
        value.chars().take(max_chars).collect()
    }
}
