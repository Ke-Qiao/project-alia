use crate::cognition::{PersonalityTraits, Thought};

use super::{Candidate, InitiativeAction, clamp_unit, is_unit};

pub fn generate_affective_support_candidates(
    thought: &Thought,
    personality: &PersonalityTraits,
) -> Vec<Candidate> {
    let episode_id = thought
        .episode_id
        .as_deref()
        .unwrap_or("unscoped")
        .to_string();
    let source_numeric_inputs_valid = personality_numeric_inputs_valid(personality)
        && [
            thought.confidence,
            thought.expression_motivation,
            thought.novelty,
            thought.urgency,
        ]
        .into_iter()
        .all(is_unit);

    let motives = [
        (
            InitiativeAction::Observe,
            0.25 + (0.25 * personality.restraint),
        ),
        (InitiativeAction::LookAt, 0.32 + (0.20 * personality.warmth)),
        (
            InitiativeAction::SoftenExpression,
            0.38 + (0.24 * personality.warmth),
        ),
        (
            InitiativeAction::ComfortStatement,
            thought.expression_motivation
                + (0.08 * personality.warmth)
                + (0.05 * personality.initiative),
        ),
        (
            InitiativeAction::GentleQuestion,
            thought.expression_motivation
                + (0.07 * personality.curiosity)
                + (0.03 * personality.initiative)
                - (0.04 * personality.restraint),
        ),
        (
            InitiativeAction::Wait,
            0.22 + (0.25 * personality.patience) + (0.18 * personality.restraint),
        ),
        (
            InitiativeAction::ScheduleNearFollowup,
            0.28 + (0.20 * personality.patience),
        ),
        (
            InitiativeAction::RemainSilent,
            0.18 + (0.38 * personality.restraint),
        ),
    ];

    motives
        .into_iter()
        .map(|(action, motive_strength)| Candidate {
            id: format!("candidate:{}:{}:{}", episode_id, thought.id, action.code()),
            episode_id: episode_id.clone(),
            thought_id: thought.id.clone(),
            action,
            motive_strength: if source_numeric_inputs_valid {
                clamp_unit(motive_strength)
            } else {
                0.0
            },
            source_numeric_inputs_valid,
        })
        .collect()
}

fn personality_numeric_inputs_valid(personality: &PersonalityTraits) -> bool {
    [
        personality.warmth,
        personality.patience,
        personality.curiosity,
        personality.initiative,
        personality.candor,
        personality.restraint,
        personality.playfulness,
        personality.formality,
    ]
    .into_iter()
    .all(is_unit)
}
