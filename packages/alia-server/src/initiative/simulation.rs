use chrono::{DateTime, Utc};

use crate::cognition::{AliaAffectState, PersonalityTraits, Thought, UserAffectEstimate};

use super::{
    AffectiveSupportSimulation, InitiativeContext, InitiativeCoordinator, WrongInferenceOutcome,
};

pub fn simulate_affective_support(
    estimate: &UserAffectEstimate,
    affect: &AliaAffectState,
    personality: &PersonalityTraits,
    thought: &Thought,
    context: &InitiativeContext,
) -> AffectiveSupportSimulation {
    InitiativeCoordinator::default().simulate_affective_support(
        estimate,
        affect,
        personality,
        thought,
        context,
    )
}

pub fn apply_wrong_inference(
    coordinator: &mut InitiativeCoordinator,
    feedback_id: &str,
    estimate_id: &str,
    episode_id: &str,
    corrected_at: DateTime<Utc>,
) -> WrongInferenceOutcome {
    coordinator.record_wrong_inference(feedback_id, estimate_id, episode_id, corrected_at)
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone, Utc};

    use crate::cognition::{
        AffectCandidate, AffectEstimateStatus, AliaEmotionLabel, EvidenceModality, FactStatus,
        ThoughtKind, UserAffectLabel,
    };

    use super::*;
    use crate::initiative::{
        AWAKE_EVIDENCE_MAX_AGE, DIRECT_SUPPORT_CONFIDENCE, DecisionOutcome, DecisionReason,
        EMOTION_LANGUAGE_CONFIDENCE, InitiativeAction, MockDelivery, MockDeliveryStatus,
        NONVERBAL_CONFIDENCE, SPOKEN_SUPPORT_UTILITY, ScoreComponents,
        WRONG_INFERENCE_RELIABILITY_DELTA, WRONG_INFERENCE_RELIABILITY_TTL,
        generate_affective_support_candidates, render_deterministic_expression, score_candidate,
    };

    #[test]
    fn all_expected_affective_support_actions_are_generated() {
        let fixture = Fixture::new(0.68);
        let candidates =
            generate_affective_support_candidates(&fixture.thought, &fixture.personality);

        assert_eq!(candidates.len(), 8);
        for expected in [
            InitiativeAction::Observe,
            InitiativeAction::LookAt,
            InitiativeAction::SoftenExpression,
            InitiativeAction::ComfortStatement,
            InitiativeAction::GentleQuestion,
            InitiativeAction::Wait,
            InitiativeAction::ScheduleNearFollowup,
            InitiativeAction::RemainSilent,
        ] {
            assert!(
                candidates
                    .iter()
                    .any(|candidate| candidate.action == expected)
            );
        }
    }

    #[test]
    fn legacy_context_without_repetition_audit_fields_uses_safe_defaults() {
        let now = Utc.with_ymd_and_hms(2026, 7, 20, 9, 30, 0).unwrap();
        let mut legacy = serde_json::to_value(InitiativeContext::available(now)).unwrap();
        let object = legacy.as_object_mut().unwrap();
        object.remove("recent_affective_care");
        object.remove("repetition_basis");

        let restored: InitiativeContext = serde_json::from_value(legacy).unwrap();

        assert!(!restored.recent_affective_care);
        assert!(restored.repetition_basis.is_none());
    }

    #[test]
    fn confidence_and_utility_thresholds_select_the_expected_intensity() {
        let below_observation = Fixture::new(NONVERBAL_CONFIDENCE - 0.01).simulate();
        assert_eq!(
            below_observation.decision.chosen_action,
            InitiativeAction::Observe
        );
        assert!(below_observation.receipt.is_none());

        let nonverbal = Fixture::new(EMOTION_LANGUAGE_CONFIDENCE - 0.01).simulate();
        assert!(!nonverbal.decision.chosen_action.is_spoken());
        assert!(nonverbal.decision.chosen_action.is_nonverbal());
        assert_eq!(
            nonverbal.decision.reason,
            DecisionReason::NonverbalConfidenceBand
        );
        assert!(
            nonverbal
                .receipt
                .as_ref()
                .is_some_and(|receipt| receipt.expression.utterance.is_none())
        );

        let spoken = Fixture::new(EMOTION_LANGUAGE_CONFIDENCE).simulate();
        assert_eq!(
            spoken.decision.chosen_action,
            InitiativeAction::ComfortStatement
        );
        assert!(spoken.decision.score.utility >= SPOKEN_SUPPORT_UTILITY);
        assert_eq!(
            spoken
                .receipt
                .as_ref()
                .map(|receipt| receipt.expression.question_count),
            Some(0)
        );

        let high_confidence_statement = Fixture::new(0.80).simulate();
        assert_eq!(
            high_confidence_statement.decision.chosen_action,
            InitiativeAction::ComfortStatement
        );
        assert_eq!(
            high_confidence_statement
                .receipt
                .as_ref()
                .map(|receipt| receipt.expression.question_count),
            Some(0)
        );

        let mut explicit_question = Fixture::new(DIRECT_SUPPORT_CONFIDENCE);
        explicit_question.context.understanding_question_needed = true;
        let explicit_question = explicit_question.simulate();
        assert_eq!(
            explicit_question.decision.chosen_action,
            InitiativeAction::GentleQuestion
        );
        assert_eq!(
            explicit_question
                .receipt
                .as_ref()
                .map(|receipt| receipt.expression.question_count),
            Some(1)
        );
    }

    #[test]
    fn high_confidence_does_not_override_low_social_utility() {
        let mut fixture = Fixture::new(0.90);
        fixture.context.interruption_risk = 1.0;
        fixture.context.repetition = 1.0;
        fixture.context.recent_correction = 1.0;
        fixture.context.interaction_load = 1.0;
        fixture.context.evidence_conflict = 1.0;
        fixture.context.modality_cost = 1.0;

        let simulation = fixture.simulate();

        assert!(!simulation.decision.chosen_action.is_spoken());
        assert!(simulation.decision.score.utility < SPOKEN_SUPPORT_UTILITY);
    }

    #[test]
    fn a_single_weak_sensor_modality_never_triggers_emotion_language() {
        let mut single_modality = Fixture::new(0.90);
        single_modality.estimate.source_modalities = vec![EvidenceModality::VoiceProsody];
        let single_modality = single_modality.simulate();
        assert!(single_modality.decision.chosen_action.is_nonverbal());
        assert_eq!(
            single_modality.decision.reason,
            DecisionReason::InsufficientIndependentEvidenceForSpeech
        );

        let mut fused_modalities = Fixture::new(0.90);
        fused_modalities.estimate.source_modalities =
            vec![EvidenceModality::VoiceProsody, EvidenceModality::Posture];
        let fused_modalities = fused_modalities.simulate();
        assert!(fused_modalities.decision.chosen_action.is_spoken());
    }

    #[test]
    fn every_hard_stop_has_a_stable_exact_reason() {
        let cases: [(fn(&mut InitiativeContext), DecisionReason); 9] = [
            (
                |context| context.explicit_boundary = true,
                DecisionReason::ExplicitBoundary,
            ),
            (
                |context| context.master_mute = true,
                DecisionReason::MasterMute,
            ),
            (
                |context| context.active_real_turn = true,
                DecisionReason::ActiveRealTurn,
            ),
            (
                |context| context.evidence_valid = false,
                DecisionReason::InvalidOrExpiredEvidence,
            ),
            (
                |context| context.duplicate_episode = true,
                DecisionReason::DuplicateEpisode,
            ),
            (
                |context| context.channel_available = false,
                DecisionReason::ChannelUnavailable,
            ),
            (
                |context| context.hardware_safe = false,
                DecisionReason::HardwareUnsafe,
            ),
            (
                |context| context.episode_already_addressed = true,
                DecisionReason::EpisodeAlreadyAddressed,
            ),
            (
                |context| context.recent_affective_care = true,
                DecisionReason::RecentAffectiveCare,
            ),
        ];

        for (mutate, expected_reason) in cases {
            let mut fixture = Fixture::new(0.82);
            mutate(&mut fixture.context);
            let simulation = fixture.simulate();

            assert_eq!(simulation.decision.outcome, DecisionOutcome::Blocked);
            assert_eq!(simulation.decision.reason, expected_reason);
            assert_eq!(
                simulation.decision.reason_code,
                expected_reason.code().to_string()
            );
            assert_eq!(
                simulation.decision.chosen_action,
                InitiativeAction::RemainSilent
            );
            assert!(simulation.receipt.is_none());
        }
    }

    #[test]
    fn expired_estimate_is_a_hard_stop() {
        let mut fixture = Fixture::new(0.82);
        fixture.estimate.valid_until = fixture.now - Duration::seconds(1);

        let simulation = fixture.simulate();

        assert_eq!(
            simulation.decision.reason,
            DecisionReason::InvalidOrExpiredEvidence
        );
        assert_eq!(simulation.decision.outcome, DecisionOutcome::Blocked);
    }

    #[test]
    fn invalid_numeric_inputs_fail_closed_before_arbitration() {
        let mut invalid_confidence = Fixture::new(0.90);
        invalid_confidence.estimate.candidates[0].probability = 1.10;
        assert_invalid_numeric(invalid_confidence);

        let mut nan_penalty = Fixture::new(0.90);
        nan_penalty.context.interruption_risk = f32::NAN;
        assert_invalid_numeric(nan_penalty);

        let mut infinite_affect = Fixture::new(0.90);
        infinite_affect.affect.drives.care = f32::INFINITY;
        assert_invalid_numeric(infinite_affect);

        let mut negative_thought = Fixture::new(0.90);
        negative_thought.thought.urgency = -0.01;
        assert_invalid_numeric(negative_thought);

        let mut invalid_personality = Fixture::new(0.90);
        invalid_personality.personality.warmth = f32::NAN;
        assert_invalid_numeric(invalid_personality);
    }

    #[test]
    fn ordinary_speech_requires_fresh_presence_or_an_active_web_session() {
        let mut unreachable = Fixture::new(0.90);
        unreachable.context.active_web_session = false;
        let unreachable = unreachable.simulate();
        assert!(unreachable.decision.chosen_action.is_nonverbal());
        assert_eq!(
            unreachable.decision.reason,
            DecisionReason::RecipientUnavailableForSpeech
        );

        let mut physically_present = Fixture::new(0.90);
        physically_present.context.active_web_session = false;
        physically_present.context.fresh_presence = true;
        assert!(
            physically_present
                .simulate()
                .decision
                .chosen_action
                .is_spoken()
        );
    }

    #[test]
    fn quiet_hours_require_high_confidence_and_awake_evidence_for_speech() {
        let mut not_awake = Fixture::new(0.90);
        not_awake.context.quiet_hours = true;
        let not_awake = not_awake.simulate();
        assert!(not_awake.decision.chosen_action.is_nonverbal());
        assert!(not_awake.decision.low_intensity);
        assert!(
            not_awake
                .receipt
                .as_ref()
                .is_some_and(|receipt| receipt.expression.low_intensity)
        );
        assert_eq!(
            not_awake.decision.reason,
            DecisionReason::QuietHoursNonverbalOnly
        );

        let mut awake = Fixture::new(0.90);
        awake.context.quiet_hours = true;
        awake.context.user_awake = true;
        awake.context.awake_evidence_at = Some(awake.now);
        let awake = awake.simulate();
        assert_eq!(
            awake.decision.chosen_action,
            InitiativeAction::ComfortStatement
        );
        assert!(awake.decision.low_intensity);
        assert_eq!(
            awake.decision.reason,
            DecisionReason::QuietHoursLowIntensitySupport
        );

        let mut stale_awake = Fixture::new(0.90);
        stale_awake.context.quiet_hours = true;
        stale_awake.context.user_awake = true;
        stale_awake.context.awake_evidence_at =
            Some(stale_awake.now - AWAKE_EVIDENCE_MAX_AGE - Duration::seconds(1));
        let stale_awake = stale_awake.simulate();
        assert!(stale_awake.decision.chosen_action.is_nonverbal());
        assert_eq!(
            stale_awake.decision.reason,
            DecisionReason::QuietHoursNonverbalOnly
        );
    }

    #[test]
    fn unanswered_episode_does_not_speak_twice() {
        let fixture = Fixture::new(0.68);
        let mut coordinator = InitiativeCoordinator::default();
        let first = fixture.simulate_with(&mut coordinator);
        assert!(
            first
                .receipt
                .as_ref()
                .is_some_and(|receipt| receipt.action.is_spoken())
        );
        assert!(coordinator.episode_was_addressed_by_speech("episode-1"));

        let repeated = fixture.simulate_with(&mut coordinator);

        assert_eq!(
            repeated.decision.reason,
            DecisionReason::EpisodeAlreadyAddressed
        );
        assert_eq!(repeated.decision.outcome, DecisionOutcome::Blocked);
        assert!(repeated.receipt.is_none());
        assert_eq!(coordinator.delivery().receipts().len(), 1);
    }

    #[test]
    fn wrong_inference_is_append_only_idempotent_and_does_not_mutate_cognition() {
        let fixture = Fixture::new(0.68);
        let original_estimate = fixture.estimate.clone();
        let original_thought = fixture.thought.clone();
        let mut coordinator = InitiativeCoordinator::default();
        let simulation = fixture.simulate_with(&mut coordinator);
        let corrected_at = fixture.now + Duration::seconds(20);
        let first = apply_wrong_inference(
            &mut coordinator,
            "feedback-1",
            &fixture.estimate.id,
            &fixture.estimate.episode_id,
            corrected_at,
        );

        assert!(first.feedback_recorded);
        assert!(first.future_actions_blocked);
        assert!(first.original_delivery_preserved);
        assert_eq!(first.feedback.trust_delta, 0.0);
        assert_eq!(
            first.feedback.reliability_delta,
            WRONG_INFERENCE_RELIABILITY_DELTA
        );
        assert_eq!(
            first.feedback.reliability_expires_at,
            corrected_at + WRONG_INFERENCE_RELIABILITY_TTL
        );
        assert_eq!(fixture.estimate, original_estimate);
        assert_eq!(fixture.thought, original_thought);
        assert_eq!(coordinator.feedback().len(), 1);
        assert_eq!(
            coordinator.delivery().receipts()[0].status,
            MockDeliveryStatus::Completed
        );
        assert_eq!(
            simulation.receipt.as_ref().map(|receipt| receipt.status),
            Some(MockDeliveryStatus::Completed)
        );

        let repeated = apply_wrong_inference(
            &mut coordinator,
            "feedback-1",
            "different-estimate-must-not-replace-first",
            "different-episode-must-not-replace-first",
            corrected_at + Duration::seconds(1),
        );
        assert!(!repeated.feedback_recorded);
        assert_eq!(repeated.feedback, first.feedback);
        assert_eq!(coordinator.feedback().len(), 1);

        let after_correction = fixture.simulate_with(&mut coordinator);
        assert_eq!(
            after_correction.decision.reason,
            DecisionReason::InvalidOrExpiredEvidence
        );
        assert!(after_correction.receipt.is_none());
    }

    #[test]
    fn default_spoken_copy_is_assertive_but_never_requests_authorization() {
        for confidence in [0.68, 0.90] {
            let simulation = Fixture::new(confidence).simulate();
            let utterance = simulation
                .receipt
                .as_ref()
                .and_then(|receipt| receipt.expression.utterance.as_deref())
                .expect("spoken support should have deterministic copy");

            assert!(!utterance.contains("授权"));
            assert!(!utterance.contains("允许"));
            assert!(!utterance.contains("需要我"));
            assert!(!utterance.contains("要不要"));
            assert!(!utterance.contains("如果你愿意"));
            assert!(utterance.contains("我在"));
        }
    }

    #[test]
    fn decision_and_mock_receipt_are_deterministic() {
        let first = Fixture::new(0.68).simulate();
        let second = Fixture::new(0.68).simulate();

        assert_eq!(first, second);

        let different_causal_input = Fixture::new(0.90).simulate();
        assert_ne!(first.decision.id, different_causal_input.decision.id);
        assert_ne!(
            first.receipt.as_ref().map(|receipt| &receipt.id),
            different_causal_input
                .receipt
                .as_ref()
                .map(|receipt| &receipt.id)
        );

        let mut different_estimate = Fixture::new(0.68);
        different_estimate.estimate.id = "estimate-2".to_string();
        let different_estimate = different_estimate.simulate();
        assert_ne!(first.decision.id, different_estimate.decision.id);
    }

    #[test]
    fn mock_delivery_is_idempotent_per_decision_and_spoken_episode() {
        let first = Fixture::new(0.68).simulate();
        let mut delivery = MockDelivery::default();
        let expression = render_deterministic_expression(&first.decision);
        let first_receipt = delivery
            .deliver(&first.decision, expression.clone())
            .expect("first delivery");
        let repeated_receipt = delivery
            .deliver(&first.decision, expression)
            .expect("same decision returns its existing receipt");
        assert_eq!(first_receipt, repeated_receipt);
        assert_eq!(delivery.receipts().len(), 1);

        let other_decision = Fixture::new(0.90).simulate().decision;
        assert_ne!(other_decision.id, first.decision.id);
        assert!(
            delivery
                .deliver(
                    &other_decision,
                    render_deterministic_expression(&other_decision)
                )
                .is_none()
        );
        assert_eq!(delivery.receipts().len(), 1);
    }

    #[test]
    fn score_record_preserves_every_formula_component() {
        let fixture = Fixture::new(0.68);
        let candidate =
            generate_affective_support_candidates(&fixture.thought, &fixture.personality)
                .into_iter()
                .find(|candidate| candidate.action == InitiativeAction::ComfortStatement)
                .expect("comfort candidate");
        let score = score_candidate(
            &candidate,
            0.68,
            &fixture.affect,
            &fixture.thought,
            &fixture.context,
        );
        let expected_positive = (ScoreComponents::MOTIVE_WEIGHT * score.motive_strength)
            + (ScoreComponents::CONFIDENCE_WEIGHT * score.hypothesis_confidence)
            + (ScoreComponents::CARE_WEIGHT * score.care_drive)
            + (ScoreComponents::URGENCY_WEIGHT * score.urgency)
            + (ScoreComponents::NOVELTY_WEIGHT * score.novelty)
            + (ScoreComponents::SOCIAL_OPENING_WEIGHT * score.social_opening)
            + (ScoreComponents::RELATIONSHIP_FIT_WEIGHT * score.relationship_fit);
        let expected_penalty = (ScoreComponents::INTERRUPTION_WEIGHT * score.interruption_risk)
            + (ScoreComponents::REPETITION_WEIGHT * score.repetition)
            + (ScoreComponents::RECENT_CORRECTION_WEIGHT * score.recent_correction)
            + (ScoreComponents::INTERACTION_LOAD_WEIGHT * score.interaction_load)
            + (ScoreComponents::EVIDENCE_CONFLICT_WEIGHT * score.evidence_conflict)
            + (ScoreComponents::MODALITY_COST_WEIGHT * score.modality_cost);

        assert!((score.positive - expected_positive).abs() < f32::EPSILON);
        assert!((score.penalty - expected_penalty).abs() < f32::EPSILON);
        assert!((score.utility - (expected_positive - expected_penalty)).abs() < f32::EPSILON);
    }

    struct Fixture {
        now: DateTime<Utc>,
        estimate: UserAffectEstimate,
        affect: AliaAffectState,
        personality: PersonalityTraits,
        thought: Thought,
        context: InitiativeContext,
    }

    fn assert_invalid_numeric(fixture: Fixture) {
        let simulation = fixture.simulate();
        assert_eq!(simulation.decision.outcome, DecisionOutcome::Blocked);
        assert_eq!(
            simulation.decision.reason,
            DecisionReason::InvalidNumericInput
        );
        assert!(simulation.receipt.is_none());
    }

    impl Fixture {
        fn new(confidence: f32) -> Self {
            let now = Utc
                .with_ymd_and_hms(2026, 7, 20, 9, 30, 0)
                .single()
                .expect("valid fixed timestamp");
            let estimate = UserAffectEstimate {
                id: "estimate-1".to_string(),
                user_id: "admin".to_string(),
                episode_id: "episode-1".to_string(),
                estimate_fingerprint: String::new(),
                candidates: vec![AffectCandidate::new(UserAffectLabel::Sadness, confidence)],
                source_modalities: vec![EvidenceModality::Text],
                observed_at: now,
                valid_until: now + Duration::hours(2),
                evidence_refs: vec!["event-1:text".to_string()],
                conflicting_evidence_refs: Vec::new(),
                status: AffectEstimateStatus::Active,
                status_updated_at: now,
                source_event_ids: vec!["event-1".to_string()],
                self_report: false,
                supporting_contributions: Vec::new(),
            };
            let mut affect = AliaAffectState::baseline(now);
            affect.emotion = AliaEmotionLabel::Concerned;
            affect.emotion_intensity = 0.72;
            affect.drives.care = 0.82;
            let thought = Thought::new(
                "thought-1",
                Some("episode-1".to_string()),
                ThoughtKind::Concern,
                "用户今天听起来可能有些低落，我想让他知道我注意到了。",
                vec!["event-1".to_string()],
                vec!["estimate-1".to_string()],
                Vec::new(),
                Vec::new(),
                AliaEmotionLabel::Concerned,
                confidence,
                0.78,
                0.88,
                0.34,
                now,
                now + Duration::hours(2),
                FactStatus::Inferred,
            )
            .expect("grounded thought");
            let mut context = InitiativeContext::available(now);
            context.relationship_fit = 0.60;
            context.interruption_risk = 0.02;
            context.modality_cost = 0.02;
            context.active_web_session = true;

            Self {
                now,
                estimate,
                affect,
                personality: PersonalityTraits::default(),
                thought,
                context,
            }
        }

        fn simulate(&self) -> AffectiveSupportSimulation {
            simulate_affective_support(
                &self.estimate,
                &self.affect,
                &self.personality,
                &self.thought,
                &self.context,
            )
        }

        fn simulate_with(
            &self,
            coordinator: &mut InitiativeCoordinator,
        ) -> AffectiveSupportSimulation {
            coordinator.simulate_affective_support(
                &self.estimate,
                &self.affect,
                &self.personality,
                &self.thought,
                &self.context,
            )
        }
    }
}
