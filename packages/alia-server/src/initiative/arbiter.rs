use crate::cognition::{
    AliaAffectState, CONCERN_THOUGHT_CONFIDENCE, EvidenceModality, Thought, UserAffectEstimate,
    UserAffectLabel,
};

use super::{
    Candidate, DecisionOutcome, DecisionReason, DecisionRecord, InitiativeAction,
    InitiativeContext, ScoreComponents, is_signed_unit, is_unit, score_candidate,
};

pub const EMOTION_LANGUAGE_CONFIDENCE: f32 = CONCERN_THOUGHT_CONFIDENCE;
pub const NONVERBAL_CONFIDENCE: f32 = 0.40;
pub const DIRECT_SUPPORT_CONFIDENCE: f32 = 0.78;
pub const SPOKEN_SUPPORT_UTILITY: f32 = 0.58;
pub const QUESTION_UTILITY: f32 = 0.68;
pub const NONVERBAL_UTILITY: f32 = 0.35;

#[derive(Debug, Clone, Copy, Default)]
pub struct InitiativeArbiter;

impl InitiativeArbiter {
    pub fn decide(
        &self,
        estimate: &UserAffectEstimate,
        affect: &AliaAffectState,
        thought: &Thought,
        context: &InitiativeContext,
        candidates: &[Candidate],
    ) -> DecisionRecord {
        let top_candidate = estimate.top_candidate();
        let label = top_candidate
            .map(|candidate| candidate.label)
            .unwrap_or(UserAffectLabel::Unknown);
        let confidence = top_candidate
            .map(|candidate| candidate.probability)
            .unwrap_or(0.0);
        let diagnostic = candidate_for(candidates, InitiativeAction::ComfortStatement)
            .or_else(|| candidates.first());
        let diagnostic_score = diagnostic
            .map(|candidate| score_candidate(candidate, confidence, affect, thought, context))
            .unwrap_or_else(|| empty_score(confidence, affect, thought, context));

        if !numeric_inputs_valid(estimate, affect, thought, context, candidates) {
            return decision(
                estimate,
                thought,
                label,
                InitiativeAction::RemainSilent,
                DecisionOutcome::Blocked,
                DecisionReason::InvalidNumericInput,
                diagnostic_score,
                context,
                false,
            );
        }

        if let Some(reason) = hard_stop_reason(estimate, thought, context, label, confidence) {
            return decision(
                estimate,
                thought,
                label,
                InitiativeAction::RemainSilent,
                DecisionOutcome::Blocked,
                reason,
                diagnostic_score,
                context,
                false,
            );
        }

        if confidence < NONVERBAL_CONFIDENCE {
            let (action, score) = scored_action_or(
                candidates,
                InitiativeAction::Observe,
                confidence,
                affect,
                thought,
                context,
                diagnostic_score,
            );
            return decision(
                estimate,
                thought,
                label,
                action,
                DecisionOutcome::Selected,
                DecisionReason::ConfidenceBelowObservationThreshold,
                score,
                context,
                false,
            );
        }

        if context.quiet_hours {
            return self.decide_during_quiet_hours(
                estimate,
                affect,
                thought,
                context,
                candidates,
                label,
                confidence,
                diagnostic_score,
            );
        }

        if confidence < EMOTION_LANGUAGE_CONFIDENCE {
            return nonverbal_or_silent(
                estimate,
                affect,
                thought,
                context,
                candidates,
                label,
                confidence,
                DecisionReason::NonverbalConfidenceBand,
                diagnostic_score,
                false,
            );
        }

        if !has_spoken_support_evidence(estimate) {
            return nonverbal_or_silent(
                estimate,
                affect,
                thought,
                context,
                candidates,
                label,
                confidence,
                DecisionReason::InsufficientIndependentEvidenceForSpeech,
                diagnostic_score,
                false,
            );
        }

        if !context.speech_recipient_reachable() {
            return nonverbal_or_silent(
                estimate,
                affect,
                thought,
                context,
                candidates,
                label,
                confidence,
                DecisionReason::RecipientUnavailableForSpeech,
                diagnostic_score,
                false,
            );
        }

        let comfort = scored_candidate(
            candidates,
            InitiativeAction::ComfortStatement,
            confidence,
            affect,
            thought,
            context,
        );

        if confidence >= DIRECT_SUPPORT_CONFIDENCE && context.understanding_question_needed {
            if let Some((question, score)) = scored_candidate(
                candidates,
                InitiativeAction::GentleQuestion,
                confidence,
                affect,
                thought,
                context,
            ) {
                if score.utility >= QUESTION_UTILITY {
                    return decision(
                        estimate,
                        thought,
                        label,
                        question.action,
                        DecisionOutcome::Selected,
                        DecisionReason::HighConfidenceQuestionSelected,
                        score,
                        context,
                        false,
                    );
                }
            }
        }

        if let Some((comfort, score)) = comfort {
            if score.utility >= SPOKEN_SUPPORT_UTILITY {
                return decision(
                    estimate,
                    thought,
                    label,
                    comfort.action,
                    DecisionOutcome::Selected,
                    DecisionReason::AffectiveSupportSelected,
                    score,
                    context,
                    false,
                );
            }
        }

        nonverbal_or_silent(
            estimate,
            affect,
            thought,
            context,
            candidates,
            label,
            confidence,
            DecisionReason::NonverbalUtilityBand,
            diagnostic_score,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn decide_during_quiet_hours(
        &self,
        estimate: &UserAffectEstimate,
        affect: &AliaAffectState,
        thought: &Thought,
        context: &InitiativeContext,
        candidates: &[Candidate],
        label: UserAffectLabel,
        confidence: f32,
        diagnostic_score: ScoreComponents,
    ) -> DecisionRecord {
        if confidence >= DIRECT_SUPPORT_CONFIDENCE
            && context.has_fresh_awake_evidence()
            && context.speech_recipient_reachable()
            && has_spoken_support_evidence(estimate)
        {
            if let Some((comfort, score)) = scored_candidate(
                candidates,
                InitiativeAction::ComfortStatement,
                confidence,
                affect,
                thought,
                context,
            ) {
                if score.utility >= SPOKEN_SUPPORT_UTILITY {
                    return decision(
                        estimate,
                        thought,
                        label,
                        comfort.action,
                        DecisionOutcome::Selected,
                        DecisionReason::QuietHoursLowIntensitySupport,
                        score,
                        context,
                        true,
                    );
                }
            }
        }

        nonverbal_or_silent(
            estimate,
            affect,
            thought,
            context,
            candidates,
            label,
            confidence,
            DecisionReason::QuietHoursNonverbalOnly,
            diagnostic_score,
            true,
        )
    }
}

fn has_spoken_support_evidence(estimate: &UserAffectEstimate) -> bool {
    if estimate.self_report
        || estimate.source_modalities.iter().any(|modality| {
            matches!(
                modality,
                EvidenceModality::Text | EvidenceModality::UserSelfReport
            )
        })
    {
        return true;
    }

    let mut modalities = estimate.source_modalities.clone();
    modalities.sort();
    modalities.dedup();
    modalities.len() >= 2
}

fn hard_stop_reason(
    estimate: &UserAffectEstimate,
    thought: &Thought,
    context: &InitiativeContext,
    label: UserAffectLabel,
    _confidence: f32,
) -> Option<DecisionReason> {
    if context.explicit_boundary {
        return Some(DecisionReason::ExplicitBoundary);
    }
    if context.master_mute {
        return Some(DecisionReason::MasterMute);
    }
    if context.active_real_turn {
        return Some(DecisionReason::ActiveRealTurn);
    }

    let episode_matches = thought
        .episode_id
        .as_deref()
        .is_some_and(|episode_id| episode_id == estimate.episode_id);
    let evidence_invalid = !context.evidence_valid
        || !estimate.is_active(context.now)
        || !thought.is_active(context.now)
        || !thought.is_grounded()
        || !episode_matches
        || !label.is_support_relevant();
    if evidence_invalid {
        return Some(DecisionReason::InvalidOrExpiredEvidence);
    }
    if context.duplicate_episode {
        return Some(DecisionReason::DuplicateEpisode);
    }
    if context.episode_already_addressed {
        return Some(DecisionReason::EpisodeAlreadyAddressed);
    }
    if context.recent_affective_care {
        return Some(DecisionReason::RecentAffectiveCare);
    }
    if !context.channel_available {
        return Some(DecisionReason::ChannelUnavailable);
    }
    if !context.hardware_safe {
        return Some(DecisionReason::HardwareUnsafe);
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn nonverbal_or_silent(
    estimate: &UserAffectEstimate,
    affect: &AliaAffectState,
    thought: &Thought,
    context: &InitiativeContext,
    candidates: &[Candidate],
    label: UserAffectLabel,
    confidence: f32,
    selected_reason: DecisionReason,
    fallback_score: ScoreComponents,
    low_intensity: bool,
) -> DecisionRecord {
    let best = [InitiativeAction::SoftenExpression, InitiativeAction::LookAt]
        .into_iter()
        .filter_map(|action| {
            scored_candidate(candidates, action, confidence, affect, thought, context)
        })
        .max_by(|left, right| left.1.utility.total_cmp(&right.1.utility));

    if let Some((candidate, score)) = best {
        if score.utility >= NONVERBAL_UTILITY {
            return decision(
                estimate,
                thought,
                label,
                candidate.action,
                DecisionOutcome::Selected,
                selected_reason,
                score,
                context,
                low_intensity,
            );
        }
    }

    let (_, score) = scored_action_or(
        candidates,
        InitiativeAction::RemainSilent,
        confidence,
        affect,
        thought,
        context,
        fallback_score,
    );
    decision(
        estimate,
        thought,
        label,
        InitiativeAction::RemainSilent,
        DecisionOutcome::Silent,
        DecisionReason::UtilityBelowExpressionThreshold,
        score,
        context,
        low_intensity,
    )
}

fn candidate_for(candidates: &[Candidate], action: InitiativeAction) -> Option<&Candidate> {
    candidates
        .iter()
        .find(|candidate| candidate.action == action)
}

#[allow(clippy::too_many_arguments)]
fn scored_candidate<'a>(
    candidates: &'a [Candidate],
    action: InitiativeAction,
    confidence: f32,
    affect: &AliaAffectState,
    thought: &Thought,
    context: &InitiativeContext,
) -> Option<(&'a Candidate, ScoreComponents)> {
    let candidate = candidate_for(candidates, action)?;
    Some((
        candidate,
        score_candidate(candidate, confidence, affect, thought, context),
    ))
}

#[allow(clippy::too_many_arguments)]
fn scored_action_or(
    candidates: &[Candidate],
    action: InitiativeAction,
    confidence: f32,
    affect: &AliaAffectState,
    thought: &Thought,
    context: &InitiativeContext,
    fallback: ScoreComponents,
) -> (InitiativeAction, ScoreComponents) {
    scored_candidate(candidates, action, confidence, affect, thought, context)
        .map(|(candidate, score)| (candidate.action, score))
        .unwrap_or((action, fallback))
}

fn decision(
    estimate: &UserAffectEstimate,
    thought: &Thought,
    label: UserAffectLabel,
    action: InitiativeAction,
    outcome: DecisionOutcome,
    reason: DecisionReason,
    score: ScoreComponents,
    context: &InitiativeContext,
    low_intensity: bool,
) -> DecisionRecord {
    DecisionRecord::new(
        &estimate.id,
        &estimate.episode_id,
        &thought.id,
        label,
        action,
        outcome,
        reason,
        score,
        context.now,
        low_intensity,
    )
}

fn empty_score(
    confidence: f32,
    affect: &AliaAffectState,
    thought: &Thought,
    context: &InitiativeContext,
) -> ScoreComponents {
    let candidate = Candidate {
        id: "diagnostic:missing_candidate".to_string(),
        episode_id: thought.episode_id.clone().unwrap_or_default(),
        thought_id: thought.id.clone(),
        action: InitiativeAction::RemainSilent,
        motive_strength: 0.0,
        source_numeric_inputs_valid: true,
    };
    score_candidate(&candidate, confidence, affect, thought, context)
}

fn numeric_inputs_valid(
    estimate: &UserAffectEstimate,
    affect: &AliaAffectState,
    thought: &Thought,
    context: &InitiativeContext,
    candidates: &[Candidate],
) -> bool {
    estimate
        .candidates
        .iter()
        .all(|candidate| is_unit(candidate.probability))
        && [
            affect.emotion_intensity,
            affect.fast.arousal,
            affect.fast.calmness,
            affect.mood.arousal,
            affect.mood.calmness,
            affect.drives.social_connection,
            affect.drives.curiosity,
            affect.drives.care,
            affect.drives.competence,
            affect.drives.stability,
            affect.drives.rest,
            thought.confidence,
            thought.expression_motivation,
            thought.novelty,
            thought.urgency,
        ]
        .into_iter()
        .all(is_unit)
        && is_signed_unit(affect.fast.valence)
        && is_signed_unit(affect.mood.valence)
        && context.numeric_inputs_valid()
        && candidates.iter().all(|candidate| {
            candidate.source_numeric_inputs_valid && is_unit(candidate.motive_strength)
        })
}
