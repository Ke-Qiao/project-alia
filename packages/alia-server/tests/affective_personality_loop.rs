use alia_server::cognition::{
    AffectEstimateStatus, AliaEmotionLabel, Clock, CognitiveEvent, CognitiveRuntime, CognitiveStep,
    EvidenceModality, FactStatus, FixedClock, ThoughtStatus, UserAffectLabel,
    WrongInferenceFeedback,
};
use alia_server::initiative::{
    AffectiveSupportSimulation, InitiativeAction, InitiativeContext, InitiativeCoordinator,
    MockDeliveryStatus, SPOKEN_SUPPORT_UTILITY, WrongInferenceOutcome,
};
use chrono::{Duration, TimeZone, Utc};

#[derive(Debug, PartialEq)]
struct LoopTrace {
    inference: CognitiveStep,
    first_initiative: AffectiveSupportSimulation,
    unanswered_repeat: AffectiveSupportSimulation,
    correction: CognitiveStep,
    feedback: WrongInferenceOutcome,
    after_correction: AffectiveSupportSimulation,
    trust_before: f32,
    trust_after: f32,
    corrected_source_reliability: f32,
}

fn fixed_time() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 7, 21, 9, 30, 0)
        .single()
        .expect("valid fixed timestamp")
}

fn run_loop() -> LoopTrace {
    let clock = FixedClock::new(fixed_time());
    let mut cognition = CognitiveRuntime::new(clock.clone());
    let inference_event = CognitiveEvent::user_text(
        "event-user-low-energy",
        "admin",
        "今天什么都不想做",
        clock.now(),
    );
    let inference = cognition.process_event(&inference_event);
    let estimate = inference
        .user_affect_estimate
        .clone()
        .expect("strong text should create an affect hypothesis");
    let thought = inference
        .thought
        .clone()
        .expect("care drive should create a grounded thought");

    let mut context = InitiativeContext::available(clock.now());
    context.active_web_session = true;
    context.relationship_fit = 0.60;
    context.interruption_risk = 0.02;
    context.modality_cost = 0.02;

    let mut initiative = InitiativeCoordinator::default();
    let first_initiative = initiative.simulate_affective_support(
        &estimate,
        cognition.affect_state(),
        &cognition.personality(),
        &thought,
        &context,
    );
    let unanswered_repeat = initiative.simulate_affective_support(
        &estimate,
        cognition.affect_state(),
        &cognition.personality(),
        &thought,
        &context,
    );

    let trust_before = cognition.relationship_trust();
    clock.advance(Duration::seconds(20));
    let feedback_id = "feedback-wrong-inference-1";
    let correction_event = CognitiveEvent::wrong_inference(
        feedback_id,
        "admin",
        WrongInferenceFeedback {
            estimate_id: estimate.id.clone(),
            episode_id: estimate.episode_id.clone(),
            estimate_fingerprint: estimate.estimate_fingerprint.clone(),
        },
        clock.now(),
    );
    let correction = cognition.process_event(&correction_event);
    let feedback = initiative.record_wrong_inference(
        feedback_id,
        &estimate.id,
        &estimate.episode_id,
        clock.now(),
    );
    let trust_after = cognition.relationship_trust();
    let corrected_source_reliability = cognition.source_reliability(
        estimate
            .supporting_contributions
            .first()
            .expect("selected source provenance"),
        clock.now(),
    );

    let corrected_estimate = cognition
        .estimates()
        .iter()
        .find(|candidate| candidate.id == estimate.id)
        .cloned()
        .expect("corrected estimate remains traceable");
    let corrected_thought = cognition
        .thoughts()
        .iter()
        .find(|candidate| candidate.id == thought.id)
        .cloned()
        .expect("discarded thought remains traceable");
    let mut corrected_context = context;
    corrected_context.now = clock.now();
    let after_correction = initiative.simulate_affective_support(
        &corrected_estimate,
        cognition.affect_state(),
        &cognition.personality(),
        &corrected_thought,
        &corrected_context,
    );

    LoopTrace {
        inference,
        first_initiative,
        unanswered_repeat,
        correction,
        feedback,
        after_correction,
        trust_before,
        trust_after,
        corrected_source_reliability,
    }
}

#[test]
fn inferred_sadness_to_autonomous_comfort_and_correction_is_deterministic() {
    let trace = run_loop();

    let estimate = trace
        .inference
        .user_affect_estimate
        .as_ref()
        .expect("inference estimate");
    let top = estimate.top_candidate().expect("top affect candidate");
    assert_eq!(top.label, UserAffectLabel::Sadness);
    assert_eq!(top.probability, 0.80);
    assert!(!estimate.self_report);
    assert!(
        (trace
            .inference
            .appraisal
            .as_ref()
            .expect("sadness appraisal")
            .intensity
            - 0.656)
            .abs()
            < 0.0001
    );
    assert_eq!(
        trace.inference.affect_state.emotion,
        AliaEmotionLabel::Concerned
    );
    assert!((trace.inference.affect_state.drives.care - 0.61).abs() < 0.0001);
    assert_eq!(
        trace
            .inference
            .thought
            .as_ref()
            .map(|thought| thought.fact_status),
        Some(FactStatus::Inferred)
    );
    assert!(
        (trace
            .inference
            .thought
            .as_ref()
            .expect("grounded concern thought")
            .expression_motivation
            - 0.7005)
            .abs()
            < 0.0001
    );

    assert_eq!(
        trace.first_initiative.decision.chosen_action,
        InitiativeAction::ComfortStatement
    );
    let comfort_candidate = trace
        .first_initiative
        .candidates
        .iter()
        .find(|candidate| candidate.action == InitiativeAction::ComfortStatement)
        .expect("comfort candidate");
    assert!((comfort_candidate.motive_strength - 0.8021).abs() < 0.0001);
    assert!(trace.first_initiative.decision.score.utility >= SPOKEN_SUPPORT_UTILITY);
    assert!((trace.first_initiative.decision.score.positive - 0.733392).abs() < 0.0001);
    assert!((trace.first_initiative.decision.score.penalty - 0.007600).abs() < 0.0001);
    assert!((trace.first_initiative.decision.score.utility - 0.725792).abs() < 0.0001);
    let receipt = trace
        .first_initiative
        .receipt
        .as_ref()
        .expect("eligible autonomous care should produce one mock receipt");
    assert_eq!(receipt.status, MockDeliveryStatus::Completed);
    let utterance = receipt
        .expression
        .utterance
        .as_deref()
        .expect("comfort statement text");
    assert_eq!(utterance, "我可能猜错了，不过你现在好像有点难受。我在。");
    for permission_phrase in ["授权", "允许", "需要我", "要不要", "如果你愿意"] {
        assert!(!utterance.contains(permission_phrase));
    }

    assert_eq!(
        trace.unanswered_repeat.decision.reason_code,
        "hard_stop:episode_already_addressed"
    );
    assert!(trace.unanswered_repeat.receipt.is_none());

    let corrected = trace
        .correction
        .user_affect_estimate
        .as_ref()
        .expect("correction should return the target estimate");
    assert_eq!(corrected.status, AffectEstimateStatus::Contradicted);
    assert_eq!(
        trace.after_correction.decision.reason_code,
        "hard_stop:invalid_or_expired_evidence"
    );
    assert!(trace.after_correction.receipt.is_none());
    assert!(trace.feedback.feedback_recorded);
    assert!(trace.feedback.original_delivery_preserved);
    assert_eq!(trace.trust_after, trace.trust_before);
    assert!((trace.corrected_source_reliability - 0.95).abs() < 0.0001);

    assert_eq!(trace, run_loop());
}

#[test]
fn a_single_voice_signal_stays_below_the_thought_and_speech_boundary() {
    let now = fixed_time();
    let clock = FixedClock::new(now);
    let mut cognition = CognitiveRuntime::new(clock);
    let observation = CognitiveEvent::affect_observation(
        "event-voice-only",
        "admin",
        vec![alia_server::cognition::AffectCandidate::new(
            UserAffectLabel::Sadness,
            0.99,
        )],
        vec![EvidenceModality::VoiceProsody],
        false,
        now,
    );

    let step = cognition.process_event(&observation);
    let estimate = step.user_affect_estimate.expect("bounded voice estimate");

    assert_eq!(
        estimate.top_candidate().expect("candidate").probability,
        0.58
    );
    assert!(step.thought.is_none());
    assert!(
        cognition
            .thoughts()
            .iter()
            .all(|thought| thought.status != ThoughtStatus::Active)
    );
}
