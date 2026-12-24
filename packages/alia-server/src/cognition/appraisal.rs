use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{AliaEmotionLabel, CognitiveActor};
use crate::cognition::affect::{clamp_signed, clamp_unit};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppraisalAgency {
    User,
    Alia,
    Other,
    Environment,
    Unknown,
}

impl From<CognitiveActor> for AppraisalAgency {
    fn from(value: CognitiveActor) -> Self {
        match value {
            CognitiveActor::User => Self::User,
            CognitiveActor::Alia => Self::Alia,
            CognitiveActor::Environment => Self::Environment,
            CognitiveActor::Operator => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocialMeaning {
    Connection,
    Distance,
    CareNeeded,
    Conflict,
    Achievement,
    Neutral,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppraisalResult {
    pub event_id: String,
    pub appraised_at: DateTime<Utc>,
    pub goal_relevance: f32,
    pub desirability: f32,
    pub unexpectedness: f32,
    pub certainty: f32,
    pub controllability: f32,
    pub norm_compatibility: f32,
    pub agency: AppraisalAgency,
    pub social_meaning: SocialMeaning,
    pub candidate_emotion: AliaEmotionLabel,
    pub intensity: f32,
    pub evidence_refs: Vec<String>,
    pub interpretation: String,
    pub uncertainty_note: Option<String>,
}

impl AppraisalResult {
    pub fn clamp_all(&mut self) {
        self.goal_relevance = clamp_unit(self.goal_relevance);
        self.desirability = clamp_signed(self.desirability);
        self.unexpectedness = clamp_unit(self.unexpectedness);
        self.certainty = clamp_unit(self.certainty);
        self.controllability = clamp_unit(self.controllability);
        self.norm_compatibility = clamp_signed(self.norm_compatibility);
        self.intensity = clamp_unit(self.intensity);
    }
}
