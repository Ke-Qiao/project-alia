use crate::cognition::{AliaAffectState, Thought};

use super::{Candidate, InitiativeContext, ScoreComponents, ScoreWeights, clamp_unit};

pub fn score_candidate(
    candidate: &Candidate,
    hypothesis_confidence: f32,
    affect: &AliaAffectState,
    thought: &Thought,
    context: &InitiativeContext,
) -> ScoreComponents {
    let motive_strength = clamp_unit(candidate.motive_strength);
    let hypothesis_confidence = clamp_unit(hypothesis_confidence);
    let care_drive = clamp_unit(affect.drives.care);
    let urgency = clamp_unit(thought.urgency);
    let novelty = clamp_unit(context.novelty.max(thought.novelty));
    let social_opening = clamp_unit(context.social_opening);
    let relationship_fit = clamp_unit(context.relationship_fit);
    let interruption_risk = clamp_unit(context.interruption_risk);
    let repetition = clamp_unit(context.repetition);
    let recent_correction = clamp_unit(context.recent_correction);
    let interaction_load = clamp_unit(context.interaction_load);
    let evidence_conflict = clamp_unit(context.evidence_conflict);
    let modality_cost = clamp_unit(context.modality_cost);
    let weights = ScoreWeights::default();

    let positive = (weights.motive_strength * motive_strength)
        + (weights.hypothesis_confidence * hypothesis_confidence)
        + (weights.care_drive * care_drive)
        + (weights.urgency * urgency)
        + (weights.novelty * novelty)
        + (weights.social_opening * social_opening)
        + (weights.relationship_fit * relationship_fit);
    let penalty = (weights.interruption_risk * interruption_risk)
        + (weights.repetition * repetition)
        + (weights.recent_correction * recent_correction)
        + (weights.interaction_load * interaction_load)
        + (weights.evidence_conflict * evidence_conflict)
        + (weights.modality_cost * modality_cost);

    ScoreComponents {
        weights,
        motive_strength,
        hypothesis_confidence,
        care_drive,
        urgency,
        novelty,
        social_opening,
        relationship_fit,
        interruption_risk,
        repetition,
        recent_correction,
        interaction_load,
        evidence_conflict,
        modality_cost,
        positive,
        penalty,
        utility: clamp_unit(positive - penalty),
    }
}
