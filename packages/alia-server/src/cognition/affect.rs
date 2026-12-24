use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AliaEmotionLabel {
    Neutral,
    Happy,
    Curious,
    Concerned,
    Surprised,
    Disappointed,
    Relieved,
    Sleepy,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AffectVector {
    pub valence: f32,
    pub arousal: f32,
    pub calmness: f32,
}

impl AffectVector {
    pub fn new(valence: f32, arousal: f32, calmness: f32) -> Self {
        let mut vector = Self {
            valence,
            arousal,
            calmness,
        };
        vector.clamp_all();
        vector
    }

    pub fn clamp_all(&mut self) {
        self.valence = clamp_signed(self.valence);
        self.arousal = clamp_unit(self.arousal);
        self.calmness = clamp_unit(self.calmness);
    }
}

impl Default for AffectVector {
    fn default() -> Self {
        Self {
            valence: 0.05,
            arousal: 0.35,
            calmness: 0.65,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DriveState {
    pub social_connection: f32,
    pub curiosity: f32,
    pub care: f32,
    pub competence: f32,
    pub stability: f32,
    pub rest: f32,
}

impl DriveState {
    pub fn clamp_all(&mut self) {
        self.social_connection = clamp_unit(self.social_connection);
        self.curiosity = clamp_unit(self.curiosity);
        self.care = clamp_unit(self.care);
        self.competence = clamp_unit(self.competence);
        self.stability = clamp_unit(self.stability);
        self.rest = clamp_unit(self.rest);
    }
}

impl Default for DriveState {
    fn default() -> Self {
        Self {
            social_connection: 0.20,
            curiosity: 0.25,
            care: 0.25,
            competence: 0.20,
            stability: 0.20,
            rest: 0.10,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PersonalityTraits {
    pub warmth: f32,
    pub patience: f32,
    pub curiosity: f32,
    pub initiative: f32,
    pub candor: f32,
    pub restraint: f32,
    pub playfulness: f32,
    pub formality: f32,
}

impl PersonalityTraits {
    pub fn clamp_all(&mut self) {
        self.warmth = clamp_unit(self.warmth);
        self.patience = clamp_unit(self.patience);
        self.curiosity = clamp_unit(self.curiosity);
        self.initiative = clamp_unit(self.initiative);
        self.candor = clamp_unit(self.candor);
        self.restraint = clamp_unit(self.restraint);
        self.playfulness = clamp_unit(self.playfulness);
        self.formality = clamp_unit(self.formality);
    }
}

impl Default for PersonalityTraits {
    fn default() -> Self {
        Self {
            warmth: 0.82,
            patience: 0.78,
            curiosity: 0.68,
            initiative: 0.72,
            candor: 0.62,
            restraint: 0.68,
            playfulness: 0.45,
            formality: 0.25,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AliaAffectState {
    pub emotion: AliaEmotionLabel,
    pub emotion_intensity: f32,
    pub fast: AffectVector,
    pub mood: AffectVector,
    pub drives: DriveState,
    pub updated_at: DateTime<Utc>,
    pub cause_event_ids: Vec<String>,
    pub version: u64,
}

impl AliaAffectState {
    pub fn baseline(at: DateTime<Utc>) -> Self {
        Self {
            emotion: AliaEmotionLabel::Neutral,
            emotion_intensity: 0.0,
            fast: AffectVector::default(),
            mood: AffectVector::default(),
            drives: DriveState::default(),
            updated_at: at,
            cause_event_ids: Vec::new(),
            version: 0,
        }
    }

    pub fn clamp_all(&mut self) {
        self.emotion_intensity = clamp_unit(self.emotion_intensity);
        self.fast.clamp_all();
        self.mood.clamp_all();
        self.drives.clamp_all();
    }
}

pub(crate) fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(crate) fn clamp_signed(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}
