use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::AffectiveLabelInput;
use crate::cognition::{
    AffectCandidate, CognitiveEvent, CognitiveStep, EvidenceModality, NormalizedAffectMetadata,
    SupportingContribution, UserAffectLabel,
};
use crate::error::{AppError, Result};
use crate::text_affect_inference::{
    MAX_RECENT_TURNS, TextAffectClaimAuthority, TextAffectContextTurn, TextAffectInferenceOutcome,
    TextAffectInferenceRequest, TextAffectInferenceStatus, TextAffectTurnRole,
};

const CONTRACT_VERSION: &str = "affective-lab-observation-v1";
const MAX_TEXT_CHARS: usize = 4_000;
const MULTISOURCE_CAP: f32 = 0.85;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AffectiveLabOriginInput {
    OperatorSimulation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AffectiveLabChannelInput {
    Web,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecentTurnActorInput {
    User,
    Assistant,
    Initiative,
    Tool,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecentTurnOriginInput {
    UserInput,
    AssistantResponse,
    Initiative,
    Tool,
    OperatorSimulation,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UserUtteranceInput {
    pub utterance_id: String,
    pub text: String,
    pub origin: AffectiveLabOriginInput,
    pub channel: AffectiveLabChannelInput,
    pub occurred_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum ObservationFeatureValueInput {
    Boolean(bool),
    Number(f64),
    Text(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ObservationFeatureInput {
    pub name: String,
    pub value: Option<ObservationFeatureValueInput>,
    pub confidence: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct VadSegmentInput {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AcousticEventInput {
    pub event: String,
    pub confidence: f32,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProsodyEvidenceInput {
    pub name: String,
    pub value: f32,
    pub confidence: Option<f32>,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TranscriptEvidenceInput {
    pub text: String,
    pub semantic_label: Option<AffectiveLabelInput>,
    pub confidence: Option<f32>,
    pub target: Option<String>,
    pub context: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ObservationEvidenceInput {
    RecentUserTurn {
        evidence_id: String,
        origin: AffectiveLabOriginInput,
        provider: String,
        observed_at: DateTime<Utc>,
        received_at: DateTime<Utc>,
        valid_until: DateTime<Utc>,
        quality: f32,
        correlation_group: String,
        message_id: String,
        turn_id: String,
        actor: RecentTurnActorInput,
        turn_origin: RecentTurnOriginInput,
        channel: AffectiveLabChannelInput,
        text: String,
    },
    BehavioralObservation {
        evidence_id: String,
        origin: AffectiveLabOriginInput,
        provider: String,
        observed_at: DateTime<Utc>,
        received_at: DateTime<Utc>,
        valid_until: DateTime<Utc>,
        quality: f32,
        correlation_group: String,
        summary: String,
        features: Vec<ObservationFeatureInput>,
    },
    SensorObservation {
        evidence_id: String,
        origin: AffectiveLabOriginInput,
        provider: String,
        observed_at: DateTime<Utc>,
        received_at: DateTime<Utc>,
        valid_until: DateTime<Utc>,
        quality: f32,
        correlation_group: String,
        features: Vec<ObservationFeatureInput>,
    },
    AudioObservation {
        evidence_id: String,
        origin: AffectiveLabOriginInput,
        provider: String,
        observed_at: DateTime<Utc>,
        received_at: DateTime<Utc>,
        valid_until: DateTime<Utc>,
        quality: f32,
        correlation_group: String,
        clip_id: String,
        speaker_match_confidence: f32,
        vad_segments: Vec<VadSegmentInput>,
        acoustic_events: Vec<AcousticEventInput>,
        prosody: Vec<ProsodyEvidenceInput>,
        transcript_evidence: Vec<TranscriptEvidenceInput>,
    },
    ProviderAffectAssertion {
        evidence_id: String,
        origin: AffectiveLabOriginInput,
        provider: String,
        observed_at: DateTime<Utc>,
        received_at: DateTime<Utc>,
        valid_until: DateTime<Utc>,
        quality: f32,
        correlation_group: String,
        label: AffectiveLabelInput,
        probability: f32,
        derived_from: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ObservationBundleInput {
    pub bundle_id: String,
    pub subject_user_id: String,
    pub origin: AffectiveLabOriginInput,
    pub evaluated_at: DateTime<Utc>,
    pub evidence: Vec<ObservationEvidenceInput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceTraceStatus {
    Present,
    Missing,
    Expired,
    Excluded,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct EvidenceSourceStatusTrace {
    pub kind: String,
    pub status: EvidenceTraceStatus,
    pub evidence_ids: Vec<String>,
    pub reason_codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct EvidenceObservationTrace {
    pub evidence_id: String,
    pub kind: String,
    pub status: EvidenceTraceStatus,
    pub origin: String,
    pub provider: String,
    pub observed_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub valid_until: DateTime<Utc>,
    pub quality: f32,
    pub correlation_group: String,
    pub modalities: Vec<String>,
    pub summary: Option<String>,
    #[schema(value_type = Object)]
    pub facts: Value,
    pub reason_codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct EvidenceHypothesisTrace {
    pub label: String,
    pub probability: f32,
    pub selected: bool,
    pub source_evidence_ids: Vec<String>,
    pub reason_codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct EvidenceCorrelationTrace {
    pub correlation_group: String,
    pub provider: String,
    pub evidence_ids: Vec<String>,
    pub counted_once: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct EvidenceContributionTrace {
    pub evidence_id: String,
    pub provider: String,
    pub correlation_group: String,
    pub label: String,
    pub raw_probability: f32,
    pub quality: f32,
    pub recency_decay: f32,
    pub effective_contribution: f32,
    pub independent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct EvidenceFusionTrace {
    pub selected_label: Option<String>,
    pub selected_probability: Option<f32>,
    pub source_cap: f32,
    pub independent_sources: usize,
    pub conflict: bool,
    pub conflicting_evidence_ids: Vec<String>,
    pub correlation_groups: Vec<EvidenceCorrelationTrace>,
    pub contributions: Vec<EvidenceContributionTrace>,
    pub reason_codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AffectiveEvidenceTrace {
    pub contract_version: String,
    pub source_status: Vec<EvidenceSourceStatusTrace>,
    pub observations: Vec<EvidenceObservationTrace>,
    pub hypotheses: Vec<EvidenceHypothesisTrace>,
    pub fusion: EvidenceFusionTrace,
}

#[derive(Clone)]
pub(crate) struct PreparedSignal {
    pub event: CognitiveEvent,
    pub evidence_trace: AffectiveEvidenceTrace,
    pub evaluation_time: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct EvidenceMeta {
    evidence_id: String,
    kind: &'static str,
    provider: String,
    observed_at: DateTime<Utc>,
    received_at: DateTime<Utc>,
    valid_until: DateTime<Utc>,
    quality: f32,
    declared_correlation_group: String,
    correlation_group: String,
}

#[derive(Debug, Clone)]
struct CandidateContribution {
    evidence_id: String,
    observation_kind: String,
    provider: String,
    source_key: String,
    correlation_group: String,
    feature_keys: Vec<String>,
    label: String,
    domain_label: Option<UserAffectLabel>,
    raw_probability: f32,
    quality: f32,
    recency_decay: f32,
    effective_contribution: f32,
    modality: EvidenceModality,
    source_cap: f32,
    user_authority: bool,
    derived: bool,
    observed_at: DateTime<Utc>,
    valid_until: DateTime<Utc>,
    provenance_refs: BTreeSet<String>,
    derived_from: Vec<String>,
}

#[derive(Debug, Clone)]
struct EvidenceSourceIdentity {
    kind: &'static str,
    modality: EvidenceModality,
    source_key: String,
    correlation_group: String,
    feature_keys: Vec<String>,
}

#[derive(Debug, Clone)]
struct EligibleRawSource {
    identity: EvidenceSourceIdentity,
    quality: f32,
    recency_decay: f32,
    observed_at: DateTime<Utc>,
    valid_until: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct FusedEstimateMetadata {
    observed_at: DateTime<Utc>,
    valid_until: DateTime<Utc>,
    supporting_evidence_refs: Vec<String>,
    conflicting_evidence_refs: Vec<String>,
    supporting_contributions: Vec<SupportingContribution>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObservationBundleSemanticRequest {
    pub evidence_id: String,
    pub request: TextAffectInferenceRequest,
}

pub(crate) fn prepare_user_utterance(
    user_id: &str,
    input: &UserUtteranceInput,
) -> Result<PreparedSignal> {
    validate_identifier("signal.user_utterance.utterance_id", &input.utterance_id)?;
    validate_text("signal.user_utterance.text", &input.text)?;
    validate_time_order(
        "signal.user_utterance",
        input.occurred_at,
        input.received_at,
        input.received_at,
    )?;

    let event = CognitiveEvent::semantic_user_text(
        format!("affective-lab:user-utterance:{}", input.utterance_id),
        user_id,
        input.text.trim(),
        input.occurred_at,
    )
    .with_channel_id("web")
    .with_evidence_refs(vec![input.utterance_id.clone()]);
    let default_valid_until = input
        .occurred_at
        .checked_add_signed(Duration::hours(2))
        .unwrap_or(input.received_at);
    let observation = EvidenceObservationTrace {
        evidence_id: input.utterance_id.clone(),
        kind: "user_utterance".to_string(),
        status: EvidenceTraceStatus::Present,
        origin: "operator_simulation".to_string(),
        provider: "web_operator".to_string(),
        observed_at: input.occurred_at,
        received_at: input.received_at,
        valid_until: default_valid_until,
        quality: 1.0,
        correlation_group: input.utterance_id.clone(),
        modalities: vec!["text".to_string()],
        summary: Some(input.text.trim().to_string()),
        facts: json!({
            "channel": "web",
            "text": input.text.trim(),
        }),
        reason_codes: vec!["authenticated_current_user_utterance".to_string()],
    };

    Ok(PreparedSignal {
        event,
        evidence_trace: trace_with_observations(vec![observation]),
        evaluation_time: input.received_at,
    })
}

/// Selects the single current utterance for semantic inference and bounds its
/// discourse context. Callers must validate the bundle before invoking the
/// provider so malformed evidence never consumes a model call.
pub(crate) fn observation_bundle_semantic_request(
    input: &ObservationBundleInput,
) -> Option<ObservationBundleSemanticRequest> {
    struct EligibleTurn<'a> {
        evidence_id: &'a str,
        observed_at: DateTime<Utc>,
        received_at: DateTime<Utc>,
        input_index: usize,
        role: TextAffectTurnRole,
        text: &'a str,
    }

    let mut seen_message_ids = BTreeSet::new();
    let mut seen_turn_ids = BTreeSet::new();
    let mut turns = Vec::new();
    for (input_index, evidence) in input.evidence.iter().enumerate() {
        let ObservationEvidenceInput::RecentUserTurn {
            evidence_id,
            observed_at,
            received_at,
            valid_until,
            message_id,
            turn_id,
            actor,
            turn_origin,
            text,
            ..
        } = evidence
        else {
            continue;
        };
        let unique_message = seen_message_ids.insert(message_id.clone());
        let unique_turn = seen_turn_ids.insert(turn_id.clone());
        if input.evaluated_at >= *valid_until || !unique_message || !unique_turn {
            continue;
        }
        let role = match (actor, turn_origin) {
            (RecentTurnActorInput::User, RecentTurnOriginInput::UserInput) => {
                TextAffectTurnRole::User
            }
            _ => continue,
        };
        turns.push(EligibleTurn {
            evidence_id,
            observed_at: *observed_at,
            received_at: *received_at,
            input_index,
            role,
            text,
        });
    }

    turns.sort_by_key(|turn| (turn.observed_at, turn.received_at, turn.input_index));
    let target_index = turns
        .iter()
        .rposition(|turn| turn.role == TextAffectTurnRole::User)?;
    let target = &turns[target_index];
    let context_start = target_index.saturating_sub(MAX_RECENT_TURNS);
    let recent_turns = turns[context_start..target_index]
        .iter()
        .map(|turn| TextAffectContextTurn {
            role: turn.role,
            text: turn.text.trim().to_string(),
        })
        .collect();
    Some(ObservationBundleSemanticRequest {
        evidence_id: target.evidence_id.to_string(),
        request: TextAffectInferenceRequest {
            user_text: target.text.trim().to_string(),
            recent_turns,
        },
    })
}

pub(crate) fn prepare_observation_bundle(
    user_id: &str,
    input: &ObservationBundleInput,
) -> Result<PreparedSignal> {
    prepare_observation_bundle_with_semantic(user_id, input, None)
}

pub(crate) fn prepare_observation_bundle_with_semantic(
    user_id: &str,
    input: &ObservationBundleInput,
    semantic: Option<(
        &ObservationBundleSemanticRequest,
        &TextAffectInferenceOutcome,
    )>,
) -> Result<PreparedSignal> {
    validate_identifier("signal.observation_bundle.bundle_id", &input.bundle_id)?;
    validate_identifier(
        "signal.observation_bundle.subject_user_id",
        &input.subject_user_id,
    )?;
    if input.subject_user_id != user_id && input.subject_user_id != "current_user" {
        return Err(AppError::Validation(
            "signal.observation_bundle.subject_user_id must identify the authenticated user"
                .to_string(),
        ));
    }
    if input.evidence.is_empty() {
        return Err(AppError::Validation(
            "signal.observation_bundle.evidence cannot be empty".to_string(),
        ));
    }

    let mut observations = Vec::with_capacity(input.evidence.len());
    let mut contributions = Vec::new();
    let mut seen_message_ids = BTreeSet::new();
    let mut seen_turn_ids = BTreeSet::new();
    let mut evidence_sources = BTreeMap::<String, EvidenceSourceIdentity>::new();
    for evidence in &input.evidence {
        let meta = evidence_meta(evidence);
        validate_evidence_meta(&meta, input.evaluated_at)?;
        let source = EvidenceSourceIdentity {
            kind: meta.kind,
            modality: primary_modality(evidence),
            source_key: format!("{}:{}", meta.kind, meta.provider),
            correlation_group: meta.correlation_group.clone(),
            feature_keys: evidence_feature_keys(evidence),
        };
        if evidence_sources
            .insert(meta.evidence_id.clone(), source)
            .is_some()
        {
            return Err(AppError::Validation(format!(
                "duplicate evidence_id: {}",
                meta.evidence_id
            )));
        }
    }

    // Assertions are evaluated after every raw input so `derived_from` eligibility is independent
    // of request ordering.
    let mut ordered_evidence = input.evidence.iter().collect::<Vec<_>>();
    ordered_evidence.sort_by_key(|evidence| {
        matches!(
            evidence,
            ObservationEvidenceInput::ProviderAffectAssertion { .. }
        )
    });
    let mut eligible_raw_sources = BTreeMap::<String, EligibleRawSource>::new();
    for evidence in ordered_evidence {
        let meta = evidence_meta(evidence);
        let status = if input.evaluated_at >= meta.valid_until {
            EvidenceTraceStatus::Expired
        } else {
            EvidenceTraceStatus::Present
        };
        let decay = recency_decay(&meta, input.evaluated_at);
        let mut reason_codes = Vec::new();
        if status == EvidenceTraceStatus::Expired {
            reason_codes.push("evidence_expired".to_string());
        }

        let (mut observation, mut evidence_contributions) = match evidence {
            ObservationEvidenceInput::RecentUserTurn {
                message_id,
                turn_id,
                actor,
                turn_origin,
                channel: _,
                text,
                ..
            } => {
                validate_identifier("evidence.message_id", message_id)?;
                validate_identifier("evidence.turn_id", turn_id)?;
                validate_text("evidence.text", text)?;
                let real_user_turn = *actor == RecentTurnActorInput::User
                    && *turn_origin == RecentTurnOriginInput::UserInput;
                let unique_message = seen_message_ids.insert(message_id.clone());
                let unique_turn = seen_turn_ids.insert(turn_id.clone());
                let included = status == EvidenceTraceStatus::Present
                    && real_user_turn
                    && unique_message
                    && unique_turn;
                if !real_user_turn {
                    reason_codes.push("not_a_real_user_turn".to_string());
                }
                if !unique_message || !unique_turn {
                    reason_codes.push("duplicate_real_user_turn".to_string());
                }
                let trace_status = if status == EvidenceTraceStatus::Expired {
                    status
                } else if included {
                    EvidenceTraceStatus::Present
                } else {
                    EvidenceTraceStatus::Excluded
                };
                let semantic_outcome = semantic
                    .filter(|(request, _)| included && request.evidence_id == meta.evidence_id);
                let mut contributions = Vec::new();
                if let Some((request, outcome)) = semantic_outcome {
                    let actionable_claims =
                        outcome.actionable_current_user_claims().collect::<Vec<_>>();
                    if actionable_claims.is_empty() {
                        reason_codes.push(
                            if outcome.status == TextAffectInferenceStatus::Inferred {
                                "semantic_claims_non_actionable".to_string()
                            } else {
                                format!(
                                    "semantic_text_affect_inference_{}",
                                    semantic_inference_status_name(outcome.status)
                                )
                            },
                        );
                    } else {
                        reason_codes.push("semantic_text_affect_inference_applied".to_string());
                    }
                    for claim in actionable_claims {
                        let user_authority =
                            claim.authority == TextAffectClaimAuthority::ExplicitSelfReport;
                        if user_authority {
                            reason_codes.push("authenticated_recent_user_self_report".to_string());
                        }
                        let mut value = contribution(
                            &meta,
                            claim.label,
                            claim.raw_probability,
                            decay,
                            EvidenceModality::Text,
                            claim.source_cap,
                        );
                        // The semantic service's deterministic final C is the evidence strength;
                        // observation quality and recency remain independent normalization terms.
                        value.effective_contribution =
                            claim.confidence(outcome.uncertainty) * meta.quality * decay;
                        let authority = semantic_authority_name(claim.authority);
                        value.observation_kind = "semantic_text_inference".to_string();
                        value.provider = outcome.metadata.provider.clone();
                        value.source_key = format!(
                            "semantic_text_inference:{}:{authority}",
                            outcome.metadata.provider
                        );
                        value.user_authority = user_authority;
                        value.feature_keys = vec![
                            "text_semantics".to_string(),
                            authority.to_string(),
                            format!("label:{}", affect_label_name(claim.label)),
                        ];
                        // Dialogue context may disambiguate semantics, but it is not promoted to
                        // supporting user evidence. Only the selected current user turn carries
                        // provenance and this normalized semantic source counts exactly once.
                        value.derived = false;
                        value.derived_from = vec![request.evidence_id.clone()];
                        contributions.push(value);
                    }
                } else if included {
                    reason_codes.push("semantic_text_affect_inference_not_run".to_string());
                }
                (
                    observation_trace(
                        &meta,
                        trace_status,
                        vec!["text".to_string()],
                        Some(text.trim().to_string()),
                        json!({
                            "message_id": message_id,
                            "turn_id": turn_id,
                            "actor": actor,
                            "turn_origin": turn_origin,
                            "channel": "web",
                            "text": text.trim(),
                            "semantic_inference": semantic_outcome.map(|(_, outcome)| json!({
                                "status": semantic_inference_status_name(outcome.status),
                                "engine": outcome.metadata.evaluator,
                                "profile": outcome.metadata.profile,
                                "provider": outcome.metadata.provider,
                                "model": outcome.metadata.model,
                            })),
                        }),
                        reason_codes.clone(),
                    ),
                    contributions,
                )
            }
            ObservationEvidenceInput::BehavioralObservation {
                summary, features, ..
            } => {
                validate_text("evidence.summary", summary)?;
                validate_features(features, FeatureKind::Behavioral)?;
                let candidates = if status == EvidenceTraceStatus::Present {
                    behavioral_candidates(features)
                } else {
                    Vec::new()
                };
                let mut contributions = candidates
                    .into_iter()
                    .map(|(label, probability)| {
                        contribution(
                            &meta,
                            label,
                            probability,
                            decay,
                            EvidenceModality::Face,
                            0.55,
                        )
                    })
                    .collect::<Vec<_>>();
                set_contribution_feature_keys(&mut contributions, feature_keys(features));
                if has_behavioral_ambiguity(features) && status == EvidenceTraceStatus::Present {
                    contributions.push(non_domain_contribution(
                        &meta,
                        "thinking",
                        0.34,
                        decay,
                        EvidenceModality::Face,
                        0.55,
                    ));
                    contributions.push(non_domain_contribution(
                        &meta,
                        "distraction",
                        0.24,
                        decay,
                        EvidenceModality::Face,
                        0.55,
                    ));
                    reason_codes.push("ambiguous_behavior_keeps_alternatives".to_string());
                }
                (
                    observation_trace(
                        &meta,
                        status,
                        vec!["behavioral".to_string(), "vision".to_string()],
                        Some(summary.trim().to_string()),
                        json!({ "features": features }),
                        reason_codes.clone(),
                    ),
                    contributions,
                )
            }
            ObservationEvidenceInput::SensorObservation { features, .. } => {
                validate_features(features, FeatureKind::Sensor)?;
                let candidates = if status == EvidenceTraceStatus::Present {
                    sensor_candidates(features)
                } else {
                    Vec::new()
                };
                let contributions = candidates
                    .into_iter()
                    .map(|(label, probability)| {
                        contribution(
                            &meta,
                            label,
                            probability,
                            decay,
                            EvidenceModality::Presence,
                            0.35,
                        )
                    })
                    .collect::<Vec<_>>();
                let mut contributions = contributions;
                set_contribution_feature_keys(&mut contributions, feature_keys(features));
                reason_codes.push("sensor_evidence_is_contextual".to_string());
                if status == EvidenceTraceStatus::Present
                    && meta.quality >= 0.50
                    && boolean_feature_strength(features, &["user_present"]) >= 0.50
                {
                    reason_codes.push("user_present_is_presence_gate".to_string());
                }
                if boolean_feature_strength(
                    features,
                    &["interaction_rate_reduced", "interaction_rhythm_reduced"],
                ) > 0.0
                {
                    reason_codes
                        .push("interaction_rate_reduced_contributes_to_affect_fusion".to_string());
                }
                (
                    observation_trace(
                        &meta,
                        status,
                        vec!["sensor".to_string(), "presence".to_string()],
                        None,
                        json!({ "features": features }),
                        reason_codes.clone(),
                    ),
                    contributions,
                )
            }
            ObservationEvidenceInput::AudioObservation {
                clip_id,
                speaker_match_confidence,
                vad_segments,
                acoustic_events,
                prosody,
                transcript_evidence,
                ..
            } => {
                validate_identifier("evidence.clip_id", clip_id)?;
                validate_unit(
                    "evidence.speaker_match_confidence",
                    *speaker_match_confidence,
                )?;
                validate_audio(vad_segments, acoustic_events, prosody, transcript_evidence)?;
                let speaker_gate = *speaker_match_confidence;
                let candidates = if status == EvidenceTraceStatus::Present {
                    audio_candidates(acoustic_events, prosody, transcript_evidence)
                } else {
                    Vec::new()
                };
                let mut contributions = candidates
                    .into_iter()
                    .map(|(label, probability)| {
                        contribution(
                            &meta,
                            label,
                            probability * speaker_gate,
                            decay,
                            EvidenceModality::VoiceProsody,
                            0.58,
                        )
                    })
                    .collect::<Vec<_>>();
                set_contribution_feature_keys(
                    &mut contributions,
                    audio_feature_keys(acoustic_events, prosody, transcript_evidence),
                );
                let mut modalities = Vec::new();
                if !vad_segments.is_empty() {
                    modalities.push("vad".to_string());
                    reason_codes.push("vad_segments_only_mark_audio_activity".to_string());
                }
                if !acoustic_events.is_empty() {
                    modalities.push("acoustic_event".to_string());
                }
                if !prosody.is_empty() {
                    modalities.push("voice_prosody".to_string());
                }
                if !transcript_evidence.is_empty() {
                    modalities.push("stt_semantic".to_string());
                }
                if modalities.len() > 1 {
                    reason_codes.push("audio_derivatives_share_correlation_group".to_string());
                }
                if meta.declared_correlation_group != meta.correlation_group {
                    reason_codes.push("audio_correlation_derived_from_origin_and_clip".to_string());
                }
                if speaker_gate < 0.50 {
                    reason_codes.push("speaker_match_low".to_string());
                }
                (
                    observation_trace(
                        &meta,
                        status,
                        modalities,
                        None,
                        json!({
                            "clip_id": clip_id,
                            "speaker_match_confidence": speaker_match_confidence,
                            "vad_segments": vad_segments,
                            "acoustic_events": acoustic_events,
                            "prosody": prosody,
                            "transcript_evidence": transcript_evidence,
                        }),
                        reason_codes.clone(),
                    ),
                    contributions,
                )
            }
            ObservationEvidenceInput::ProviderAffectAssertion {
                label,
                probability,
                derived_from,
                ..
            } => {
                validate_unit("evidence.probability", *probability)?;
                if derived_from.is_empty() {
                    return Err(AppError::Validation(
                        "evidence.derived_from cannot be empty for provider_affect_assertion"
                            .to_string(),
                    ));
                }
                let mut derived_sources = Vec::with_capacity(derived_from.len());
                for evidence_id in derived_from {
                    let source = evidence_sources.get(evidence_id).ok_or_else(|| {
                        AppError::Validation(format!(
                            "evidence.derived_from references unknown evidence_id: {evidence_id}"
                        ))
                    })?;
                    if source.kind == "provider_affect_assertion" {
                        return Err(AppError::Validation(
                            "provider_affect_assertion must derive from raw evidence".to_string(),
                        ));
                    }
                    let eligible = eligible_raw_sources.get(evidence_id).ok_or_else(|| {
                        AppError::Validation(format!(
                            "evidence.derived_from references raw evidence that is expired, excluded, or not affect-eligible: {evidence_id}"
                        ))
                    })?;
                    derived_sources.push((evidence_id, eligible));
                }
                let (_, derived_source) = derived_sources
                    .first()
                    .expect("non-empty derived sources were validated");
                if derived_sources.iter().any(|(_, source)| {
                    source.identity.correlation_group != derived_source.identity.correlation_group
                }) {
                    return Err(AppError::Validation(
                        "provider_affect_assertion derived_from must share one canonical correlation group in observation v1"
                            .to_string(),
                    ));
                }
                let modality = derived_source.identity.modality;
                let cap = derived_sources
                    .iter()
                    .map(|(_, source)| source_cap(source.identity.modality))
                    .fold(source_cap(modality), f32::min);
                let inherited_quality = derived_sources
                    .iter()
                    .map(|(_, source)| source.quality)
                    .fold(meta.quality, f32::min);
                let inherited_decay = derived_sources
                    .iter()
                    .map(|(_, source)| source.recency_decay)
                    .fold(decay, f32::min);
                let inherited_valid_until = derived_sources
                    .iter()
                    .map(|(_, source)| source.valid_until)
                    .fold(meta.valid_until, DateTime::min);
                let inherited_observed_at = derived_sources
                    .iter()
                    .map(|(_, source)| source.observed_at)
                    .fold(meta.observed_at, DateTime::max);
                let canonical_group = derived_source.identity.correlation_group.clone();
                let mut inherited_source_keys = derived_sources
                    .iter()
                    .map(|(_, source)| source.identity.source_key.clone())
                    .collect::<BTreeSet<_>>();
                let inherited_source_key = if inherited_source_keys.len() == 1 {
                    inherited_source_keys
                        .pop_first()
                        .expect("one inherited source key")
                } else {
                    format!(
                        "derived:{}",
                        inherited_source_keys
                            .into_iter()
                            .collect::<Vec<_>>()
                            .join("+")
                    )
                };
                let inherited_feature_keys = derived_sources
                    .iter()
                    .flat_map(|(_, source)| source.identity.feature_keys.iter().cloned())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>();
                let mut provenance_refs = derived_from.iter().cloned().collect::<BTreeSet<_>>();
                provenance_refs.insert(meta.evidence_id.clone());
                let contributions = if status == EvidenceTraceStatus::Present {
                    let mut value = contribution_with_effective_bounds(
                        &meta,
                        (*label).into(),
                        *probability,
                        inherited_quality,
                        inherited_decay,
                        modality,
                        cap,
                        inherited_observed_at,
                        inherited_valid_until,
                    );
                    value.source_key = inherited_source_key;
                    value.correlation_group = canonical_group.clone();
                    value.feature_keys = inherited_feature_keys;
                    value.provenance_refs = provenance_refs;
                    value.derived = true;
                    value.derived_from = derived_from.clone();
                    vec![value]
                } else {
                    Vec::new()
                };
                reason_codes.push("provider_assertion_is_derived_evidence".to_string());
                reason_codes.push("derived_assertion_inherits_source_correlation".to_string());
                reason_codes
                    .push("derived_assertion_inherits_strictest_quality_and_ttl".to_string());
                let mut assertion_meta = meta.clone();
                assertion_meta.correlation_group = canonical_group.clone();
                (
                    observation_trace(
                        &assertion_meta,
                        status,
                        vec!["provider_affect_assertion".to_string()],
                        None,
                        json!({
                            "label": label,
                            "probability": probability,
                            "derived_from": derived_from,
                            "canonical_correlation_group": canonical_group,
                            "effective_quality": inherited_quality,
                            "effective_recency_decay": inherited_decay,
                            "effective_valid_until": inherited_valid_until,
                        }),
                        reason_codes.clone(),
                    ),
                    contributions,
                )
            }
        };

        observation.reason_codes.sort();
        observation.reason_codes.dedup();
        if !matches!(
            evidence,
            ObservationEvidenceInput::ProviderAffectAssertion { .. }
        ) && observation.status == EvidenceTraceStatus::Present
            && evidence_contributions.iter().any(|contribution| {
                contribution.effective_contribution > 0.0
                    && contribution.domain_label != Some(UserAffectLabel::Unknown)
            })
        {
            let identity = evidence_sources
                .get(evidence_id(evidence))
                .expect("validated evidence identity exists")
                .clone();
            eligible_raw_sources.insert(
                evidence_id(evidence).to_string(),
                EligibleRawSource {
                    identity,
                    quality: meta.quality,
                    recency_decay: decay,
                    observed_at: meta.observed_at,
                    valid_until: meta.valid_until,
                },
            );
        }
        observations.push(observation);
        contributions.append(&mut evidence_contributions);
    }

    let (
        hypotheses,
        mut fusion,
        candidates,
        modalities,
        authenticated_self_report,
        estimate_metadata,
    ) = fuse_contributions(&contributions);
    fusion.correlation_groups = correlation_traces(&observations, &contributions);
    let mut event = CognitiveEvent::affect_observation(
        format!("affective-lab:observation-bundle:{}", input.bundle_id),
        user_id,
        candidates,
        modalities,
        authenticated_self_report,
        input.evaluated_at,
    )
    .with_channel_id("web");
    if let Some(metadata) = estimate_metadata {
        let normalized = NormalizedAffectMetadata {
            source_cap: fusion.source_cap,
            independent_sources: fusion.independent_sources,
            observed_at: metadata.observed_at,
            valid_until: metadata.valid_until,
            supporting_evidence_refs: metadata.supporting_evidence_refs.clone(),
            conflicting_evidence_refs: metadata.conflicting_evidence_refs,
            supporting_contributions: metadata.supporting_contributions,
        };
        event = event
            .with_evidence_refs(metadata.supporting_evidence_refs)
            .with_normalized_affect_metadata(normalized);
    }

    Ok(PreparedSignal {
        event,
        evidence_trace: AffectiveEvidenceTrace {
            contract_version: CONTRACT_VERSION.to_string(),
            source_status: source_statuses(&observations),
            observations,
            hypotheses,
            fusion,
        },
        evaluation_time: input.evaluated_at,
    })
}

pub(crate) fn prepare_legacy_user_text(
    user_id: &str,
    text: &str,
    evaluation_time: DateTime<Utc>,
) -> Result<PreparedSignal> {
    validate_text("signal.text", text)?;
    let evidence_id = "affective-lab:legacy-user-text".to_string();
    let event = CognitiveEvent::user_text(
        "affective-lab:signal:v1",
        user_id,
        text.trim(),
        evaluation_time,
    )
    .with_channel_id("web")
    .with_evidence_refs(vec![evidence_id.clone()]);
    let observation = EvidenceObservationTrace {
        evidence_id: evidence_id.clone(),
        kind: "user_utterance".to_string(),
        status: EvidenceTraceStatus::Present,
        origin: "legacy_api".to_string(),
        provider: "web".to_string(),
        observed_at: evaluation_time,
        received_at: evaluation_time,
        valid_until: evaluation_time,
        quality: 1.0,
        correlation_group: evidence_id,
        modalities: vec!["text".to_string()],
        summary: Some(text.trim().to_string()),
        facts: json!({ "text": text.trim() }),
        reason_codes: vec!["legacy_user_text_compatibility".to_string()],
    };
    Ok(PreparedSignal {
        event,
        evidence_trace: trace_with_observations(vec![observation]),
        evaluation_time,
    })
}

pub(crate) fn prepare_legacy_observation(
    user_id: &str,
    label: AffectiveLabelInput,
    probability: f32,
    legacy_modalities: Vec<String>,
    evaluation_time: DateTime<Utc>,
) -> Result<PreparedSignal> {
    validate_unit("signal.probability", probability)?;
    let evidence_id = "affective-lab:legacy-provider-assertion".to_string();
    let bounded_probability = probability.min(0.55);
    let event = CognitiveEvent::affect_observation(
        "affective-lab:signal:v1",
        user_id,
        vec![AffectCandidate::new(label.into(), bounded_probability)],
        vec![EvidenceModality::ProviderAssertion],
        false,
        evaluation_time,
    )
    .with_channel_id("web")
    .with_evidence_refs(vec![evidence_id.clone()]);
    let observation = EvidenceObservationTrace {
        evidence_id: evidence_id.clone(),
        kind: "legacy_provider_assertion".to_string(),
        status: EvidenceTraceStatus::Present,
        origin: "legacy_api".to_string(),
        provider: "legacy_affective_lab".to_string(),
        observed_at: evaluation_time,
        received_at: evaluation_time,
        valid_until: evaluation_time,
        quality: 1.0,
        correlation_group: evidence_id.clone(),
        modalities: legacy_modalities,
        summary: None,
        facts: json!({
            "label": label,
            "probability": probability,
        }),
        reason_codes: vec![
            "legacy_observation_treated_as_single_provider_assertion".to_string(),
            "legacy_modalities_not_counted_as_independent".to_string(),
        ],
    };
    let observations = vec![observation];
    let mut source_status = source_statuses(&observations);
    if let Some(legacy) = source_status
        .iter_mut()
        .find(|source| source.kind == "legacy_provider_assertion")
    {
        legacy
            .reason_codes
            .push("legacy_v1_compatibility".to_string());
    }
    Ok(PreparedSignal {
        event,
        evidence_trace: AffectiveEvidenceTrace {
            contract_version: CONTRACT_VERSION.to_string(),
            source_status,
            observations,
            hypotheses: vec![EvidenceHypothesisTrace {
                label: affect_label_name(label.into()).to_string(),
                probability: bounded_probability,
                selected: true,
                source_evidence_ids: vec![evidence_id.clone()],
                reason_codes: vec!["single_provider_assertion_cap".to_string()],
            }],
            fusion: EvidenceFusionTrace {
                selected_label: Some(affect_label_name(label.into()).to_string()),
                selected_probability: Some(bounded_probability),
                source_cap: 0.55,
                independent_sources: 1,
                conflict: false,
                conflicting_evidence_ids: Vec::new(),
                correlation_groups: vec![EvidenceCorrelationTrace {
                    correlation_group: evidence_id.clone(),
                    provider: "legacy_affective_lab".to_string(),
                    evidence_ids: vec![evidence_id.clone()],
                    counted_once: true,
                }],
                contributions: vec![EvidenceContributionTrace {
                    evidence_id,
                    provider: "legacy_affective_lab".to_string(),
                    correlation_group: "affective-lab:legacy-provider-assertion".to_string(),
                    label: affect_label_name(label.into()).to_string(),
                    raw_probability: probability,
                    quality: 1.0,
                    recency_decay: 1.0,
                    effective_contribution: bounded_probability,
                    independent: true,
                }],
                reason_codes: vec!["single_legacy_provider_assertion".to_string()],
            },
        },
        evaluation_time,
    })
}

pub(crate) fn finalize_evidence_trace(trace: &mut AffectiveEvidenceTrace, step: &CognitiveStep) {
    for hypothesis in &mut trace.hypotheses {
        hypothesis.selected = false;
    }
    let Some(estimate) = step.user_affect_estimate.as_ref() else {
        trace.fusion.selected_label = None;
        trace.fusion.selected_probability = None;
        if !trace
            .fusion
            .reason_codes
            .iter()
            .any(|reason| reason == "no_affect_hypothesis")
        {
            trace
                .fusion
                .reason_codes
                .push("no_affect_hypothesis".to_string());
        }
        return;
    };

    for observation in trace.observations.iter_mut().filter(|observation| {
        matches!(
            observation.kind.as_str(),
            "user_utterance" | "legacy_provider_assertion"
        )
    }) {
        observation.valid_until = estimate.valid_until;
    }
    if trace
        .observations
        .iter()
        .any(|observation| observation.kind == "user_utterance")
    {
        trace.fusion.source_cap = if estimate.self_report { 0.95 } else { 0.80 };
        trace.fusion.independent_sources = 1;
        let source = trace
            .observations
            .iter()
            .find(|observation| observation.kind == "user_utterance")
            .expect("user utterance observation exists");
        trace.fusion.correlation_groups = vec![EvidenceCorrelationTrace {
            correlation_group: source.correlation_group.clone(),
            provider: source.provider.clone(),
            evidence_ids: vec![source.evidence_id.clone()],
            counted_once: true,
        }];
        trace.fusion.contributions = estimate
            .candidates
            .iter()
            .map(|candidate| EvidenceContributionTrace {
                evidence_id: source.evidence_id.clone(),
                provider: source.provider.clone(),
                correlation_group: source.correlation_group.clone(),
                label: affect_label_name(candidate.label).to_string(),
                raw_probability: candidate.probability,
                quality: source.quality,
                recency_decay: 1.0,
                effective_contribution: candidate.probability,
                independent: true,
            })
            .collect();
        trace.fusion.reason_codes = vec![if estimate.self_report {
            "authenticated_user_self_report_cap_0_95".to_string()
        } else {
            "user_text_inference_cap_0_80".to_string()
        }];
    }

    let top = estimate.top_candidate();
    for candidate in &estimate.candidates {
        let label = affect_label_name(candidate.label).to_string();
        let selected = top.is_some_and(|top| top.label == candidate.label);
        if let Some(hypothesis) = trace
            .hypotheses
            .iter_mut()
            .find(|hypothesis| hypothesis.label == label)
        {
            hypothesis.probability = candidate.probability;
            hypothesis.selected = selected;
            if hypothesis.source_evidence_ids.is_empty() {
                hypothesis.source_evidence_ids = estimate.evidence_refs.clone();
            }
        } else {
            trace.hypotheses.push(EvidenceHypothesisTrace {
                label,
                probability: candidate.probability,
                selected,
                source_evidence_ids: estimate.evidence_refs.clone(),
                reason_codes: vec!["cognition_estimate".to_string()],
            });
        }
    }
    trace.hypotheses.sort_by(|left, right| {
        right
            .probability
            .total_cmp(&left.probability)
            .then_with(|| left.label.cmp(&right.label))
    });
    trace.fusion.selected_label =
        top.map(|candidate| affect_label_name(candidate.label).to_string());
    trace.fusion.selected_probability = top.map(|candidate| candidate.probability);
}

fn trace_with_observations(observations: Vec<EvidenceObservationTrace>) -> AffectiveEvidenceTrace {
    AffectiveEvidenceTrace {
        contract_version: CONTRACT_VERSION.to_string(),
        source_status: source_statuses(&observations),
        observations,
        hypotheses: Vec::new(),
        fusion: EvidenceFusionTrace {
            selected_label: None,
            selected_probability: None,
            source_cap: 0.0,
            independent_sources: 0,
            conflict: false,
            conflicting_evidence_ids: Vec::new(),
            correlation_groups: Vec::new(),
            contributions: Vec::new(),
            reason_codes: vec!["direct_user_utterance".to_string()],
        },
    }
}

fn source_statuses(observations: &[EvidenceObservationTrace]) -> Vec<EvidenceSourceStatusTrace> {
    const SOURCE_KINDS: [&str; 5] = [
        "recent_user_turn",
        "behavioral_observation",
        "sensor_observation",
        "audio_observation",
        "provider_affect_assertion",
    ];
    let mut result = Vec::with_capacity(SOURCE_KINDS.len() + 1);
    for kind in SOURCE_KINDS {
        let matching = observations
            .iter()
            .filter(|observation| observation.kind == kind)
            .collect::<Vec<_>>();
        let status = if matching.is_empty() {
            EvidenceTraceStatus::Missing
        } else if matching
            .iter()
            .any(|observation| observation.status == EvidenceTraceStatus::Present)
        {
            EvidenceTraceStatus::Present
        } else if matching
            .iter()
            .all(|observation| observation.status == EvidenceTraceStatus::Expired)
        {
            EvidenceTraceStatus::Expired
        } else {
            EvidenceTraceStatus::Excluded
        };
        result.push(EvidenceSourceStatusTrace {
            kind: kind.to_string(),
            status,
            evidence_ids: matching
                .iter()
                .map(|observation| observation.evidence_id.clone())
                .collect(),
            reason_codes: matching
                .iter()
                .flat_map(|observation| observation.reason_codes.iter().cloned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
        });
    }
    for observation in observations
        .iter()
        .filter(|observation| !SOURCE_KINDS.contains(&observation.kind.as_str()))
    {
        result.push(EvidenceSourceStatusTrace {
            kind: observation.kind.clone(),
            status: observation.status,
            evidence_ids: vec![observation.evidence_id.clone()],
            reason_codes: observation.reason_codes.clone(),
        });
    }
    result
}

pub(crate) fn has_fresh_user_presence(trace: &AffectiveEvidenceTrace, now: DateTime<Utc>) -> bool {
    trace.observations.iter().any(|observation| {
        observation.kind == "sensor_observation"
            && observation.status == EvidenceTraceStatus::Present
            && observation.received_at <= now
            && now < observation.valid_until
            && observation.quality >= 0.50
            && observation
                .facts
                .get("features")
                .and_then(Value::as_array)
                .is_some_and(|features| {
                    features.iter().any(|feature| {
                        feature
                            .get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|name| name.eq_ignore_ascii_case("user_present"))
                            && feature.get("value").and_then(Value::as_bool) == Some(true)
                            && feature
                                .get("confidence")
                                .and_then(Value::as_f64)
                                .unwrap_or(1.0)
                                >= 0.50
                    })
                })
    })
}

fn evidence_meta(evidence: &ObservationEvidenceInput) -> EvidenceMeta {
    match evidence {
        ObservationEvidenceInput::RecentUserTurn {
            evidence_id,
            provider,
            observed_at,
            received_at,
            valid_until,
            quality,
            correlation_group,
            ..
        } => EvidenceMeta {
            evidence_id: evidence_id.clone(),
            kind: "recent_user_turn",
            provider: provider.clone(),
            observed_at: *observed_at,
            received_at: *received_at,
            valid_until: *valid_until,
            quality: *quality,
            declared_correlation_group: correlation_group.clone(),
            correlation_group: correlation_group.clone(),
        },
        ObservationEvidenceInput::BehavioralObservation {
            evidence_id,
            provider,
            observed_at,
            received_at,
            valid_until,
            quality,
            correlation_group,
            ..
        } => EvidenceMeta {
            evidence_id: evidence_id.clone(),
            kind: "behavioral_observation",
            provider: provider.clone(),
            observed_at: *observed_at,
            received_at: *received_at,
            valid_until: *valid_until,
            quality: *quality,
            declared_correlation_group: correlation_group.clone(),
            correlation_group: correlation_group.clone(),
        },
        ObservationEvidenceInput::SensorObservation {
            evidence_id,
            provider,
            observed_at,
            received_at,
            valid_until,
            quality,
            correlation_group,
            ..
        } => EvidenceMeta {
            evidence_id: evidence_id.clone(),
            kind: "sensor_observation",
            provider: provider.clone(),
            observed_at: *observed_at,
            received_at: *received_at,
            valid_until: *valid_until,
            quality: *quality,
            declared_correlation_group: correlation_group.clone(),
            correlation_group: correlation_group.clone(),
        },
        ObservationEvidenceInput::AudioObservation {
            evidence_id,
            origin,
            provider,
            observed_at,
            received_at,
            valid_until,
            quality,
            correlation_group,
            clip_id,
            ..
        } => EvidenceMeta {
            evidence_id: evidence_id.clone(),
            kind: "audio_observation",
            provider: provider.clone(),
            observed_at: *observed_at,
            received_at: *received_at,
            valid_until: *valid_until,
            quality: *quality,
            declared_correlation_group: correlation_group.clone(),
            correlation_group: canonical_audio_correlation_group(*origin, clip_id),
        },
        ObservationEvidenceInput::ProviderAffectAssertion {
            evidence_id,
            provider,
            observed_at,
            received_at,
            valid_until,
            quality,
            correlation_group,
            ..
        } => EvidenceMeta {
            evidence_id: evidence_id.clone(),
            kind: "provider_affect_assertion",
            provider: provider.clone(),
            observed_at: *observed_at,
            received_at: *received_at,
            valid_until: *valid_until,
            quality: *quality,
            declared_correlation_group: correlation_group.clone(),
            correlation_group: correlation_group.clone(),
        },
    }
}

fn canonical_audio_correlation_group(origin: AffectiveLabOriginInput, clip_id: &str) -> String {
    let origin = match origin {
        AffectiveLabOriginInput::OperatorSimulation => "operator_simulation",
    };
    format!("audio:{origin}:{}", clip_id.trim())
}

fn evidence_id(evidence: &ObservationEvidenceInput) -> &str {
    match evidence {
        ObservationEvidenceInput::RecentUserTurn { evidence_id, .. }
        | ObservationEvidenceInput::BehavioralObservation { evidence_id, .. }
        | ObservationEvidenceInput::SensorObservation { evidence_id, .. }
        | ObservationEvidenceInput::AudioObservation { evidence_id, .. }
        | ObservationEvidenceInput::ProviderAffectAssertion { evidence_id, .. } => evidence_id,
    }
}

fn primary_modality(evidence: &ObservationEvidenceInput) -> EvidenceModality {
    match evidence {
        ObservationEvidenceInput::RecentUserTurn { .. } => EvidenceModality::Text,
        ObservationEvidenceInput::BehavioralObservation { .. } => EvidenceModality::Face,
        ObservationEvidenceInput::SensorObservation { .. } => EvidenceModality::Presence,
        ObservationEvidenceInput::AudioObservation { .. } => EvidenceModality::VoiceProsody,
        ObservationEvidenceInput::ProviderAffectAssertion { .. } => {
            EvidenceModality::ProviderAssertion
        }
    }
}

fn evidence_feature_keys(evidence: &ObservationEvidenceInput) -> Vec<String> {
    match evidence {
        ObservationEvidenceInput::RecentUserTurn { .. } => {
            vec!["text_affect_semantic_inference".to_string()]
        }
        ObservationEvidenceInput::BehavioralObservation { features, .. }
        | ObservationEvidenceInput::SensorObservation { features, .. } => feature_keys(features),
        ObservationEvidenceInput::AudioObservation {
            acoustic_events,
            prosody,
            transcript_evidence,
            ..
        } => audio_feature_keys(acoustic_events, prosody, transcript_evidence),
        ObservationEvidenceInput::ProviderAffectAssertion { label, .. } => {
            vec![format!(
                "provider_assertion:{}",
                affect_label_name((*label).into())
            )]
        }
    }
}

fn feature_keys(features: &[ObservationFeatureInput]) -> Vec<String> {
    features
        .iter()
        .map(|feature| feature.name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn audio_feature_keys(
    acoustic_events: &[AcousticEventInput],
    prosody: &[ProsodyEvidenceInput],
    transcript_evidence: &[TranscriptEvidenceInput],
) -> Vec<String> {
    let mut keys = BTreeSet::new();
    keys.extend(acoustic_events.iter().filter_map(|event| {
        let name = event.event.trim().to_ascii_lowercase();
        (!name.is_empty()).then(|| format!("acoustic:{name}"))
    }));
    keys.extend(prosody.iter().filter_map(|feature| {
        let name = feature.name.trim().to_ascii_lowercase();
        (!name.is_empty()).then(|| format!("prosody:{name}"))
    }));
    keys.extend(transcript_evidence.iter().map(|transcript| {
        transcript.semantic_label.map_or_else(
            || "transcript:semantic".to_string(),
            |label| format!("transcript:{}", affect_label_name(label.into())),
        )
    }));
    keys.into_iter().collect()
}

fn set_contribution_feature_keys(
    contributions: &mut [CandidateContribution],
    feature_keys: Vec<String>,
) {
    for contribution in contributions {
        contribution.feature_keys = feature_keys.clone();
    }
}

fn validate_evidence_meta(meta: &EvidenceMeta, evaluated_at: DateTime<Utc>) -> Result<()> {
    validate_identifier("evidence.evidence_id", &meta.evidence_id)?;
    validate_identifier("evidence.provider", &meta.provider)?;
    validate_identifier(
        "evidence.correlation_group",
        &meta.declared_correlation_group,
    )?;
    validate_unit("evidence.quality", meta.quality)?;
    validate_time_order(
        "evidence",
        meta.observed_at,
        meta.received_at,
        meta.valid_until,
    )?;
    if meta.received_at > evaluated_at {
        return Err(AppError::Validation(format!(
            "evidence {} was received after observation_bundle.evaluated_at",
            meta.evidence_id
        )));
    }
    Ok(())
}

fn validate_time_order(
    path: &str,
    observed_at: DateTime<Utc>,
    received_at: DateTime<Utc>,
    valid_until: DateTime<Utc>,
) -> Result<()> {
    if received_at < observed_at {
        return Err(AppError::Validation(format!(
            "{path}.received_at must not precede observed_at"
        )));
    }
    if valid_until < received_at {
        return Err(AppError::Validation(format!(
            "{path}.valid_until must not precede received_at"
        )));
    }
    Ok(())
}

fn validate_identifier(path: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(AppError::Validation(format!("{path} cannot be empty")));
    }
    Ok(())
}

fn validate_text(path: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(AppError::Validation(format!("{path} cannot be empty")));
    }
    if value.chars().count() > MAX_TEXT_CHARS {
        return Err(AppError::Validation(format!(
            "{path} must be at most {MAX_TEXT_CHARS} characters"
        )));
    }
    Ok(())
}

fn validate_unit(path: &str, value: f32) -> Result<()> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(AppError::Validation(format!(
            "{path} must be a finite number between 0 and 1"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
enum FeatureKind {
    Behavioral,
    Sensor,
}

fn validate_features(features: &[ObservationFeatureInput], kind: FeatureKind) -> Result<()> {
    for feature in features {
        validate_identifier("evidence.features[].name", &feature.name)?;
        if let Some(confidence) = feature.confidence {
            validate_unit("evidence.features[].confidence", confidence)?;
        }
        let name = feature.name.trim().to_ascii_lowercase();
        let expected_boolean = match kind {
            FeatureKind::Behavioral => matches!(
                name.as_str(),
                "gaze_fixed"
                    | "fixed_gaze"
                    | "motion_reduced"
                    | "movement_reduced"
                    | "prolonged_stillness"
                    | "tears_visible"
                    | "crying_visible"
                    | "seated_at_desk"
            ),
            FeatureKind::Sensor => matches!(
                name.as_str(),
                "user_present"
                    | "interaction_rate_reduced"
                    | "interaction_rhythm_reduced"
                    | "user_awake"
                    | "motion_detected"
            ),
        };
        let expected_non_negative_number = match kind {
            FeatureKind::Behavioral => name == "duration_seconds",
            FeatureKind::Sensor => matches!(name.as_str(), "distance_meters" | "ambient_light_lux"),
        };
        if expected_boolean
            && !matches!(
                feature.value,
                Some(ObservationFeatureValueInput::Boolean(_))
            )
        {
            return Err(AppError::Validation(format!(
                "known feature {} requires a boolean value",
                feature.name
            )));
        }
        if expected_non_negative_number {
            let Some(ObservationFeatureValueInput::Number(value)) = feature.value.as_ref() else {
                return Err(AppError::Validation(format!(
                    "known feature {} requires a numeric value",
                    feature.name
                )));
            };
            if !value.is_finite() || *value < 0.0 {
                return Err(AppError::Validation(format!(
                    "known feature {} must be a finite non-negative number",
                    feature.name
                )));
            }
        }
    }
    Ok(())
}

fn validate_audio(
    vad_segments: &[VadSegmentInput],
    acoustic_events: &[AcousticEventInput],
    prosody: &[ProsodyEvidenceInput],
    transcript_evidence: &[TranscriptEvidenceInput],
) -> Result<()> {
    for segment in vad_segments {
        if segment.end_ms <= segment.start_ms {
            return Err(AppError::Validation(
                "evidence.vad_segments[].end_ms must be after start_ms".to_string(),
            ));
        }
    }
    for event in acoustic_events {
        validate_identifier("evidence.acoustic_events[].event", &event.event)?;
        validate_unit("evidence.acoustic_events[].confidence", event.confidence)?;
        if event.end_ms <= event.start_ms {
            return Err(AppError::Validation(
                "evidence.acoustic_events[].end_ms must be after start_ms".to_string(),
            ));
        }
    }
    for feature in prosody {
        validate_identifier("evidence.prosody[].name", &feature.name)?;
        if !feature.value.is_finite() {
            return Err(AppError::Validation(
                "evidence.prosody[].value must be finite".to_string(),
            ));
        }
        if let Some(confidence) = feature.confidence {
            validate_unit("evidence.prosody[].confidence", confidence)?;
        }
        match feature.name.trim().to_ascii_lowercase().as_str() {
            "low_energy" | "slowed_speech" | "slow_speech" | "tense_voice" | "tension"
            | "high_arousal" => validate_unit("evidence.prosody[].value", feature.value)?,
            "speech_rate_words_per_minute" if !(0.0..=400.0).contains(&feature.value) => {
                return Err(AppError::Validation(
                    "evidence.prosody[].value for speech_rate_words_per_minute must be between 0 and 400"
                        .to_string(),
                ));
            }
            _ => {}
        }
        if matches!((feature.start_ms, feature.end_ms), (Some(start), Some(end)) if end <= start) {
            return Err(AppError::Validation(
                "evidence.prosody[].end_ms must be after start_ms".to_string(),
            ));
        }
    }
    for transcript in transcript_evidence {
        validate_text("evidence.transcript_evidence[].text", &transcript.text)?;
        if let Some(confidence) = transcript.confidence {
            validate_unit("evidence.transcript_evidence[].confidence", confidence)?;
        }
    }
    Ok(())
}

fn observation_trace(
    meta: &EvidenceMeta,
    status: EvidenceTraceStatus,
    modalities: Vec<String>,
    summary: Option<String>,
    facts: Value,
    reason_codes: Vec<String>,
) -> EvidenceObservationTrace {
    EvidenceObservationTrace {
        evidence_id: meta.evidence_id.clone(),
        kind: meta.kind.to_string(),
        status,
        origin: "operator_simulation".to_string(),
        provider: meta.provider.clone(),
        observed_at: meta.observed_at,
        received_at: meta.received_at,
        valid_until: meta.valid_until,
        quality: meta.quality,
        correlation_group: meta.correlation_group.clone(),
        modalities,
        summary,
        facts,
        reason_codes,
    }
}

fn semantic_inference_status_name(status: TextAffectInferenceStatus) -> &'static str {
    match status {
        TextAffectInferenceStatus::Inferred => "inferred",
        TextAffectInferenceStatus::NoEvidence => "no_evidence",
        TextAffectInferenceStatus::TimedOut => "timed_out",
        TextAffectInferenceStatus::InvalidOutput => "invalid_output",
        TextAffectInferenceStatus::Unavailable => "unavailable",
    }
}

fn semantic_authority_name(authority: TextAffectClaimAuthority) -> &'static str {
    match authority {
        TextAffectClaimAuthority::ExplicitSelfReport => "explicit_self_report",
        TextAffectClaimAuthority::ImplicitInference => "implicit_inference",
        TextAffectClaimAuthority::QuotedReport => "quoted_report",
        TextAffectClaimAuthority::ThirdPartyReport => "third_party_report",
    }
}

fn behavioral_candidates(features: &[ObservationFeatureInput]) -> Vec<(UserAffectLabel, f32)> {
    let gaze_fixed = boolean_feature_strength(features, &["gaze_fixed", "fixed_gaze"]);
    let motion_reduced = boolean_feature_strength(
        features,
        &["motion_reduced", "movement_reduced", "prolonged_stillness"],
    );
    let tears = boolean_feature_strength(features, &["tears_visible", "crying_visible"]);
    if tears >= 0.40 {
        return vec![
            (UserAffectLabel::Sadness, 0.52 * tears),
            (UserAffectLabel::Anxiety, 0.30 * tears),
            (UserAffectLabel::Unknown, 0.22 * tears),
        ];
    }
    if gaze_fixed >= 0.40 || motion_reduced >= 0.40 {
        let feature_strength = if gaze_fixed >= 0.40 && motion_reduced >= 0.40 {
            (gaze_fixed + motion_reduced) / 2.0
        } else {
            gaze_fixed.max(motion_reduced) * 0.82
        };
        let duration_strength = numeric_feature_value(features, &["duration_seconds"])
            .map_or(1.0, |seconds| (seconds / 180.0).clamp(0.25, 1.0));
        let stability = feature_strength * duration_strength;
        return vec![
            (UserAffectLabel::Sadness, 0.43 * stability),
            (UserAffectLabel::Fatigue, 0.38 * stability),
            (UserAffectLabel::Unknown, 0.26 * stability.max(0.50)),
        ];
    }
    vec![(UserAffectLabel::Unknown, 0.18)]
}

fn has_behavioral_ambiguity(features: &[ObservationFeatureInput]) -> bool {
    boolean_feature_strength(
        features,
        &[
            "gaze_fixed",
            "fixed_gaze",
            "motion_reduced",
            "movement_reduced",
            "prolonged_stillness",
        ],
    ) >= 0.40
}

fn sensor_candidates(features: &[ObservationFeatureInput]) -> Vec<(UserAffectLabel, f32)> {
    let interaction_reduction = boolean_feature_strength(
        features,
        &["interaction_rate_reduced", "interaction_rhythm_reduced"],
    );
    if interaction_reduction >= 0.40 {
        return vec![
            (UserAffectLabel::Fatigue, 0.24 * interaction_reduction),
            (UserAffectLabel::Sadness, 0.18 * interaction_reduction),
            (UserAffectLabel::Unknown, 0.16 * interaction_reduction),
        ];
    }
    Vec::new()
}

fn audio_candidates(
    acoustic_events: &[AcousticEventInput],
    prosody: &[ProsodyEvidenceInput],
    transcript_evidence: &[TranscriptEvidenceInput],
) -> Vec<(UserAffectLabel, f32)> {
    let mut candidates = BTreeMap::<UserAffectLabel, f32>::new();
    for event in acoustic_events {
        let confidence = event.confidence;
        match event.event.trim().to_ascii_lowercase().as_str() {
            "sigh" | "sighing" => {
                merge_candidate(&mut candidates, UserAffectLabel::Fatigue, 0.44 * confidence);
                merge_candidate(&mut candidates, UserAffectLabel::Sadness, 0.30 * confidence);
                merge_candidate(&mut candidates, UserAffectLabel::Unknown, 0.22 * confidence);
            }
            "laughter" | "laugh" => {
                merge_candidate(
                    &mut candidates,
                    UserAffectLabel::Positive,
                    0.55 * confidence,
                );
                merge_candidate(&mut candidates, UserAffectLabel::Unknown, 0.25 * confidence);
            }
            "crying" | "sob" | "sobbing" => {
                merge_candidate(&mut candidates, UserAffectLabel::Sadness, 0.70 * confidence);
                merge_candidate(&mut candidates, UserAffectLabel::Anxiety, 0.42 * confidence);
                merge_candidate(&mut candidates, UserAffectLabel::Fatigue, 0.28 * confidence);
            }
            _ => {}
        }
    }
    for feature in prosody {
        let confidence = feature.confidence.unwrap_or(1.0);
        let unit_strength = feature.value.clamp(0.0, 1.0) * confidence;
        match feature.name.trim().to_ascii_lowercase().as_str() {
            "low_energy" => {
                merge_candidate(
                    &mut candidates,
                    UserAffectLabel::Fatigue,
                    0.34 * unit_strength,
                );
                merge_candidate(
                    &mut candidates,
                    UserAffectLabel::Sadness,
                    0.24 * unit_strength,
                );
            }
            "slowed_speech" | "slow_speech" => {
                merge_candidate(
                    &mut candidates,
                    UserAffectLabel::Fatigue,
                    0.32 * unit_strength,
                );
            }
            "speech_rate_words_per_minute" => {
                let slow_rate_strength = ((120.0 - feature.value) / 80.0).clamp(0.0, 1.0);
                merge_candidate(
                    &mut candidates,
                    UserAffectLabel::Fatigue,
                    0.32 * slow_rate_strength * confidence,
                );
            }
            "tense_voice" | "tension" => {
                merge_candidate(
                    &mut candidates,
                    UserAffectLabel::Anxiety,
                    0.38 * unit_strength,
                );
            }
            "high_arousal" => {
                merge_candidate(
                    &mut candidates,
                    UserAffectLabel::Frustration,
                    0.34 * unit_strength,
                );
            }
            _ => {}
        }
    }
    for transcript in transcript_evidence {
        if let Some(label) = transcript.semantic_label {
            merge_candidate(
                &mut candidates,
                label.into(),
                transcript.confidence.unwrap_or(0.65).min(0.80),
            );
        }
    }
    candidates.into_iter().collect()
}

fn boolean_feature_strength(features: &[ObservationFeatureInput], names: &[&str]) -> f32 {
    features
        .iter()
        .filter(|feature| {
            names
                .iter()
                .any(|name| feature.name.trim().eq_ignore_ascii_case(name))
                && matches!(
                    feature.value,
                    Some(ObservationFeatureValueInput::Boolean(true))
                )
        })
        .map(|feature| feature.confidence.unwrap_or(1.0))
        .fold(0.0, f32::max)
}

fn numeric_feature_value(features: &[ObservationFeatureInput], names: &[&str]) -> Option<f32> {
    features.iter().find_map(|feature| {
        if !names
            .iter()
            .any(|name| feature.name.trim().eq_ignore_ascii_case(name))
        {
            return None;
        }
        match feature.value.as_ref() {
            Some(ObservationFeatureValueInput::Number(value)) if value.is_finite() => {
                Some(*value as f32)
            }
            _ => None,
        }
    })
}

fn merge_candidate(
    candidates: &mut BTreeMap<UserAffectLabel, f32>,
    label: UserAffectLabel,
    probability: f32,
) {
    candidates
        .entry(label)
        .and_modify(|current| *current = current.max(probability))
        .or_insert(probability);
}

fn recency_decay(meta: &EvidenceMeta, evaluated_at: DateTime<Utc>) -> f32 {
    if evaluated_at <= meta.observed_at {
        return 1.0;
    }
    if evaluated_at >= meta.valid_until {
        return 0.0;
    }
    let lifetime = (meta.valid_until - meta.observed_at).num_milliseconds();
    let age = (evaluated_at - meta.observed_at).num_milliseconds();
    if lifetime <= 0 {
        0.0
    } else {
        (1.0 - age as f32 / lifetime as f32).clamp(0.0, 1.0)
    }
}

fn contribution(
    meta: &EvidenceMeta,
    label: UserAffectLabel,
    raw_probability: f32,
    recency_decay: f32,
    modality: EvidenceModality,
    source_cap: f32,
) -> CandidateContribution {
    contribution_with_effective_bounds(
        meta,
        label,
        raw_probability,
        meta.quality,
        recency_decay,
        modality,
        source_cap,
        meta.observed_at,
        meta.valid_until,
    )
}

#[allow(clippy::too_many_arguments)]
fn contribution_with_effective_bounds(
    meta: &EvidenceMeta,
    label: UserAffectLabel,
    raw_probability: f32,
    effective_quality: f32,
    recency_decay: f32,
    modality: EvidenceModality,
    source_cap: f32,
    observed_at: DateTime<Utc>,
    valid_until: DateTime<Utc>,
) -> CandidateContribution {
    let effective =
        raw_probability.clamp(0.0, 1.0).min(source_cap) * effective_quality * recency_decay;
    CandidateContribution {
        evidence_id: meta.evidence_id.clone(),
        observation_kind: meta.kind.to_string(),
        provider: meta.provider.clone(),
        source_key: format!("{}:{}", meta.kind, meta.provider),
        correlation_group: meta.correlation_group.clone(),
        feature_keys: Vec::new(),
        label: affect_label_name(label).to_string(),
        domain_label: Some(label),
        raw_probability,
        quality: effective_quality,
        recency_decay,
        effective_contribution: effective.clamp(0.0, 1.0),
        modality,
        source_cap,
        user_authority: false,
        derived: false,
        observed_at,
        valid_until,
        provenance_refs: BTreeSet::from([meta.evidence_id.clone()]),
        derived_from: Vec::new(),
    }
}

fn non_domain_contribution(
    meta: &EvidenceMeta,
    label: &str,
    raw_probability: f32,
    recency_decay: f32,
    modality: EvidenceModality,
    source_cap: f32,
) -> CandidateContribution {
    let mut value = contribution(
        meta,
        UserAffectLabel::Unknown,
        raw_probability,
        recency_decay,
        modality,
        source_cap,
    );
    value.label = label.to_string();
    value.domain_label = None;
    value
}

fn fuse_contributions(
    contributions: &[CandidateContribution],
) -> (
    Vec<EvidenceHypothesisTrace>,
    EvidenceFusionTrace,
    Vec<AffectCandidate>,
    Vec<EvidenceModality>,
    bool,
    Option<FusedEstimateMetadata>,
) {
    // A correlation group may produce VAD, prosody, acoustic and STT derivatives. For each
    // hypothesis, only its strongest derivative may represent that group.
    let mut group_max = BTreeMap::<(String, String), &CandidateContribution>::new();
    for contribution in contributions {
        if contribution.effective_contribution <= 0.0 {
            continue;
        }
        let key = (
            contribution.label.clone(),
            contribution.correlation_group.clone(),
        );
        match group_max.get(&key) {
            Some(existing)
                if existing.effective_contribution >= contribution.effective_contribution => {}
            _ => {
                group_max.insert(key, contribution);
            }
        }
    }

    // Continuous samples from the same provider are not independent either. Keep the strongest
    // correlation group per provider/source kind and label.
    let mut source_max = BTreeMap::<(String, String), &CandidateContribution>::new();
    for ((label, _), contribution) in &group_max {
        let key = (label.clone(), contribution.source_key.clone());
        match source_max.get(&key) {
            Some(existing)
                if existing.effective_contribution >= contribution.effective_contribution => {}
            _ => {
                source_max.insert(key, contribution);
            }
        }
    }

    let mut labels = group_max
        .values()
        .map(|contribution| contribution.label.clone())
        .collect::<BTreeSet<_>>();
    let mut hypotheses = Vec::new();
    let mut domain_candidates = Vec::new();
    let mut fused_by_label = BTreeMap::<String, f32>::new();
    let mut sources_by_label = BTreeMap::<String, BTreeSet<String>>::new();
    let mut modalities_by_label = BTreeMap::<String, BTreeSet<EvidenceModality>>::new();
    let mut evidence_by_label = BTreeMap::<String, BTreeSet<String>>::new();
    let mut authority_by_label = BTreeMap::<String, bool>::new();

    for label in std::mem::take(&mut labels) {
        let selected = source_max
            .iter()
            .filter(|((candidate_label, _), _)| candidate_label == &label)
            .map(|((_, source_key), contribution)| (source_key, *contribution))
            .collect::<Vec<_>>();
        let independent_sources = selected
            .iter()
            .map(|(source_key, _)| (*source_key).clone())
            .collect::<BTreeSet<_>>();
        let independent_source_count = independent_sources.len();
        let user_authority = selected
            .iter()
            .any(|(_, contribution)| contribution.user_authority);
        let cap = if independent_source_count >= 2 {
            MULTISOURCE_CAP
        } else {
            selected
                .iter()
                .map(|(_, contribution)| contribution.source_cap)
                .fold(0.0, f32::max)
        };
        let fused_probability = 1.0
            - selected.iter().fold(1.0, |remaining, (_, contribution)| {
                remaining * (1.0 - contribution.effective_contribution)
            });
        let consensus_bonus = 0.04 * independent_source_count.saturating_sub(1) as f32;
        let probability = (fused_probability + consensus_bonus)
            .min(cap)
            .clamp(0.0, 1.0);
        fused_by_label.insert(label.clone(), probability);
        sources_by_label.insert(label.clone(), independent_sources);
        modalities_by_label.insert(
            label.clone(),
            selected
                .iter()
                .map(|(_, contribution)| contribution.modality)
                .collect(),
        );
        let source_evidence_ids = selected
            .iter()
            .flat_map(|(_, contribution)| contribution.provenance_refs.iter().cloned())
            .collect::<BTreeSet<_>>();
        evidence_by_label.insert(label.clone(), source_evidence_ids.clone());
        authority_by_label.insert(label.clone(), user_authority);
        let domain_label = selected
            .iter()
            .find_map(|(_, contribution)| contribution.domain_label);
        if let Some(domain_label) = domain_label {
            domain_candidates.push(AffectCandidate::new(domain_label, probability));
        }
        hypotheses.push(EvidenceHypothesisTrace {
            label,
            probability,
            selected: false,
            source_evidence_ids: source_evidence_ids.into_iter().collect(),
            reason_codes: vec![if user_authority {
                "active_user_self_report_has_priority".to_string()
            } else if independent_source_count >= 2 {
                "independent_sources_fused_with_bounded_consensus".to_string()
            } else {
                "single_source_bounded".to_string()
            }],
        });
    }
    hypotheses.sort_by(|left, right| {
        authority_by_label
            .get(&right.label)
            .copied()
            .unwrap_or(false)
            .cmp(
                &authority_by_label
                    .get(&left.label)
                    .copied()
                    .unwrap_or(false),
            )
            .then_with(|| right.probability.total_cmp(&left.probability))
            .then_with(|| left.label.cmp(&right.label))
    });
    let authenticated_self_report = authority_by_label.values().any(|authority| *authority);
    if authenticated_self_report {
        domain_candidates.retain(|candidate| {
            authority_by_label
                .get(affect_label_name(candidate.label))
                .copied()
                .unwrap_or(false)
        });
    }
    domain_candidates.sort_by(|left, right| {
        right
            .probability
            .total_cmp(&left.probability)
            .then_with(|| left.label.cmp(&right.label))
    });

    let selected_label = domain_candidates
        .first()
        .map(|candidate| affect_label_name(candidate.label).to_string());
    let selected_probability = domain_candidates
        .first()
        .map(|candidate| candidate.probability);
    for hypothesis in &mut hypotheses {
        hypothesis.selected = selected_label
            .as_ref()
            .is_some_and(|selected| selected == &hypothesis.label);
    }
    let independent_sources = selected_label
        .as_ref()
        .and_then(|label| sources_by_label.get(label))
        .map_or(0, BTreeSet::len);
    let source_cap = if independent_sources >= 2 {
        MULTISOURCE_CAP
    } else {
        selected_label
            .as_ref()
            .and_then(|label| {
                source_max
                    .iter()
                    .filter(|((candidate_label, _), _)| candidate_label == label)
                    .map(|(_, contribution)| contribution.source_cap)
                    .max_by(f32::total_cmp)
            })
            .unwrap_or(0.0)
    };
    let positive = fused_by_label.get("positive").copied().unwrap_or(0.0);
    let neutral = fused_by_label.get("neutral").copied().unwrap_or(0.0);
    let negative_label = ["sadness", "anxiety", "frustration", "fatigue"]
        .into_iter()
        .max_by(|left, right| {
            fused_by_label
                .get(*left)
                .copied()
                .unwrap_or(0.0)
                .total_cmp(&fused_by_label.get(*right).copied().unwrap_or(0.0))
        });
    let negative = negative_label
        .and_then(|label| fused_by_label.get(label))
        .copied()
        .unwrap_or(0.0);
    let conflict = (positive >= 0.25 || neutral >= 0.50) && negative >= 0.25;
    let conflicting_evidence_ids = if conflict {
        let mut ids = evidence_by_label
            .get("positive")
            .cloned()
            .unwrap_or_default();
        ids.extend(
            evidence_by_label
                .get("neutral")
                .cloned()
                .unwrap_or_default(),
        );
        if let Some(label) = negative_label {
            ids.extend(evidence_by_label.get(label).cloned().unwrap_or_default());
        }
        ids.into_iter().collect()
    } else {
        Vec::new()
    };
    let modalities = selected_label
        .as_ref()
        .and_then(|label| modalities_by_label.get(label))
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect::<Vec<_>>();

    let counted = source_max
        .values()
        .map(|contribution| {
            (
                contribution.label.clone(),
                contribution.source_key.clone(),
                contribution.correlation_group.clone(),
                contribution.evidence_id.clone(),
            )
        })
        .collect::<BTreeSet<_>>();
    let contribution_traces = contributions
        .iter()
        .map(|contribution| EvidenceContributionTrace {
            evidence_id: contribution.evidence_id.clone(),
            provider: contribution.provider.clone(),
            correlation_group: contribution.correlation_group.clone(),
            label: contribution.label.clone(),
            raw_probability: contribution.raw_probability,
            quality: contribution.quality,
            recency_decay: contribution.recency_decay,
            effective_contribution: contribution.effective_contribution,
            independent: !contribution.derived
                && contribution.effective_contribution > 0.0
                && counted.contains(&(
                    contribution.label.clone(),
                    contribution.source_key.clone(),
                    contribution.correlation_group.clone(),
                    contribution.evidence_id.clone(),
                )),
        })
        .collect();
    let mut reason_codes = vec!["correlated_derivatives_counted_once".to_string()];
    if independent_sources >= 2 {
        reason_codes.push("independent_multisource_cap_0_85".to_string());
        reason_codes.push("bounded_independent_source_consensus_bonus".to_string());
    } else if independent_sources == 1 {
        reason_codes.push("single_source_cap_applied".to_string());
    } else {
        reason_codes.push("no_affect_hypothesis".to_string());
    }
    if conflict {
        reason_codes.push("cross_source_conflict".to_string());
    }

    let estimate_metadata = selected_label.as_ref().and_then(|selected_label| {
        let supporting = source_max
            .iter()
            .filter(|((label, _), contribution)| {
                label == selected_label && contribution.effective_contribution > 0.0
            })
            .map(|(_, contribution)| *contribution)
            .collect::<Vec<_>>();
        let observed_at = supporting
            .iter()
            .map(|contribution| contribution.observed_at)
            .max()?;
        let valid_until = supporting
            .iter()
            .map(|contribution| contribution.valid_until)
            .min()?;
        let supporting_evidence_refs = supporting
            .iter()
            .flat_map(|contribution| contribution.provenance_refs.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let supporting_contributions = supporting
            .iter()
            .map(|contribution| SupportingContribution {
                evidence_id: contribution.evidence_id.clone(),
                observation_kind: contribution.observation_kind.clone(),
                provider: contribution.provider.clone(),
                source_key: contribution.source_key.clone(),
                correlation_group: contribution.correlation_group.clone(),
                feature_keys: contribution.feature_keys.clone(),
                modality: contribution.modality,
                effective_contribution: contribution.effective_contribution,
                source_cap: contribution.source_cap,
                derived_from: contribution.derived_from.clone(),
            })
            .collect();
        Some(FusedEstimateMetadata {
            observed_at,
            valid_until,
            supporting_evidence_refs,
            conflicting_evidence_refs: conflicting_evidence_ids.clone(),
            supporting_contributions,
        })
    });

    (
        hypotheses,
        EvidenceFusionTrace {
            selected_label,
            selected_probability,
            source_cap,
            independent_sources,
            conflict,
            conflicting_evidence_ids,
            correlation_groups: Vec::new(),
            contributions: contribution_traces,
            reason_codes,
        },
        domain_candidates,
        modalities,
        authenticated_self_report,
        estimate_metadata,
    )
}

fn correlation_traces(
    observations: &[EvidenceObservationTrace],
    contributions: &[CandidateContribution],
) -> Vec<EvidenceCorrelationTrace> {
    let mut groups = BTreeMap::<String, (BTreeSet<String>, BTreeSet<String>)>::new();
    for observation in observations {
        let (providers, evidence_ids) = groups
            .entry(observation.correlation_group.clone())
            .or_default();
        providers.insert(observation.provider.clone());
        evidence_ids.insert(observation.evidence_id.clone());
    }
    // A derived provider assertion may declare its own group, but fusion binds it to the raw
    // evidence group. Recording both makes that effective correlation auditable.
    for contribution in contributions {
        let (providers, evidence_ids) = groups
            .entry(contribution.correlation_group.clone())
            .or_default();
        providers.insert(contribution.provider.clone());
        evidence_ids.insert(contribution.evidence_id.clone());
    }
    groups
        .into_iter()
        .map(
            |(correlation_group, (providers, evidence_ids))| EvidenceCorrelationTrace {
                correlation_group,
                provider: providers.into_iter().collect::<Vec<_>>().join(","),
                evidence_ids: evidence_ids.into_iter().collect(),
                counted_once: true,
            },
        )
        .collect()
}

fn source_cap(modality: EvidenceModality) -> f32 {
    match modality {
        EvidenceModality::Text => 0.80,
        EvidenceModality::UserSelfReport => 0.95,
        EvidenceModality::VoiceProsody => 0.58,
        EvidenceModality::Face | EvidenceModality::Posture => 0.55,
        EvidenceModality::Presence | EvidenceModality::InteractionRhythm => 0.35,
        EvidenceModality::ProviderAssertion => 0.55,
        EvidenceModality::Mock => 0.85,
        EvidenceModality::Other => 0.35,
    }
}

fn affect_label_name(label: UserAffectLabel) -> &'static str {
    match label {
        UserAffectLabel::Sadness => "sadness",
        UserAffectLabel::Anxiety => "anxiety",
        UserAffectLabel::Frustration => "frustration",
        UserAffectLabel::Fatigue => "fatigue",
        UserAffectLabel::Positive => "positive",
        UserAffectLabel::Neutral => "neutral",
        UserAffectLabel::Unknown => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use serde_json::json;

    use super::*;
    use crate::cognition::{CognitiveRuntime, FixedClock};
    use crate::text_affect_inference::{
        TextAffectClaim, TextAffectClaimPolarity, TextAffectInferenceMetadata,
        TextAffectReasonCode, TextAffectSpeechAct, TextAffectSubject,
    };

    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 7, 21, 9, 30, 0)
            .single()
            .expect("valid fixed time")
    }

    fn bundle(value: Value) -> ObservationBundleInput {
        serde_json::from_value(value).expect("valid observation bundle")
    }

    fn semantic_outcome(
        status: TextAffectInferenceStatus,
        subject: TextAffectSubject,
        speech_act: TextAffectSpeechAct,
        candidates: Vec<TextAffectClaim>,
        uncertainty: f32,
    ) -> TextAffectInferenceOutcome {
        TextAffectInferenceOutcome {
            status,
            subject,
            speech_act,
            candidates,
            uncertainty,
            reason_codes: vec![TextAffectReasonCode::ImplicitFailureOrHelplessness],
            evidence_spans: Vec::new(),
            metadata: TextAffectInferenceMetadata {
                schema_version: "text-affect-inference-v1".to_string(),
                prompt_version: "test-prompt-v1".to_string(),
                evaluator: "static_test_inference".to_string(),
                profile: "test".to_string(),
                provider: "test".to_string(),
                model: Some("static".to_string()),
                latency_ms: 3,
            },
        }
    }

    fn semantic_claim(
        subject: TextAffectSubject,
        label: UserAffectLabel,
        polarity: TextAffectClaimPolarity,
        authority: TextAffectClaimAuthority,
        raw_probability: f32,
    ) -> TextAffectClaim {
        TextAffectClaim {
            subject,
            label,
            polarity,
            authority,
            raw_probability,
            source_cap: authority.source_cap(polarity),
        }
    }

    fn meta(
        evidence_id: &str,
        kind: &'static str,
        provider: &str,
        correlation_group: &str,
        observed_at: DateTime<Utc>,
        valid_until: DateTime<Utc>,
    ) -> EvidenceMeta {
        EvidenceMeta {
            evidence_id: evidence_id.to_string(),
            kind,
            provider: provider.to_string(),
            observed_at,
            received_at: observed_at,
            valid_until,
            quality: 1.0,
            declared_correlation_group: correlation_group.to_string(),
            correlation_group: correlation_group.to_string(),
        }
    }

    fn audio_bundle(speaker_match_confidence: f32) -> ObservationBundleInput {
        ObservationBundleInput {
            bundle_id: format!("audio-speaker-{speaker_match_confidence}"),
            subject_user_id: "admin".to_string(),
            origin: AffectiveLabOriginInput::OperatorSimulation,
            evaluated_at: at(),
            evidence: vec![ObservationEvidenceInput::AudioObservation {
                evidence_id: "audio-speaker-gate".to_string(),
                origin: AffectiveLabOriginInput::OperatorSimulation,
                provider: "simulated_audio_pipeline".to_string(),
                observed_at: at() - Duration::minutes(1),
                received_at: at() - Duration::minutes(1),
                valid_until: at() + Duration::minutes(9),
                quality: 1.0,
                correlation_group: "clip-speaker-gate".to_string(),
                clip_id: "clip-speaker-gate".to_string(),
                speaker_match_confidence,
                vad_segments: vec![VadSegmentInput {
                    start_ms: 0,
                    end_ms: 4_000,
                }],
                acoustic_events: vec![AcousticEventInput {
                    event: "crying".to_string(),
                    confidence: 1.0,
                    start_ms: 500,
                    end_ms: 3_500,
                }],
                prosody: Vec::new(),
                transcript_evidence: Vec::new(),
            }],
        }
    }

    #[test]
    fn visual_staring_keeps_multiple_hypotheses_below_single_source_cap() {
        let input = bundle(json!({
            "bundle_id": "visual-staring",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "behavioral_observation",
                "evidence_id": "camera-1",
                "origin": "operator_simulation",
                "provider": "simulated_camera",
                "observed_at": "2026-07-21T09:27:00Z",
                "received_at": "2026-07-21T09:27:01Z",
                "valid_until": "2026-07-21T09:37:00Z",
                "quality": 0.9,
                "correlation_group": "camera-frame-series-1",
                "summary": "用户持续发呆约三分钟，动作明显减少，目光固定",
                "features": [
                    {"name": "gaze_fixed", "value": true, "confidence": 0.82},
                    {"name": "motion_reduced", "value": true, "confidence": 0.76},
                    {"name": "duration_seconds", "value": 180}
                ]
            }]
        }));

        let prepared = prepare_observation_bundle("admin", &input).expect("bundle prepares");
        assert_eq!(prepared.evidence_trace.fusion.independent_sources, 1);
        assert_eq!(prepared.evidence_trace.fusion.source_cap, 0.55);
        assert!(
            prepared
                .evidence_trace
                .hypotheses
                .iter()
                .any(|hypothesis| hypothesis.label == "sadness")
        );
        assert!(
            prepared
                .evidence_trace
                .hypotheses
                .iter()
                .any(|hypothesis| hypothesis.label == "fatigue")
        );
        assert!(
            prepared
                .evidence_trace
                .hypotheses
                .iter()
                .any(|hypothesis| hypothesis.label == "thinking")
        );
        assert!(
            prepared
                .evidence_trace
                .hypotheses
                .iter()
                .all(|hypothesis| hypothesis.probability <= 0.55)
        );
    }

    #[test]
    fn non_user_recent_turn_is_traced_but_excluded_from_inference() {
        let input = bundle(json!({
            "bundle_id": "assistant-excluded",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "recent_user_turn",
                "evidence_id": "message-assistant",
                "origin": "operator_simulation",
                "provider": "conversation_history",
                "observed_at": "2026-07-21T09:29:00Z",
                "received_at": "2026-07-21T09:29:00Z",
                "valid_until": "2026-07-21T10:29:00Z",
                "quality": 1.0,
                "correlation_group": "turn-assistant",
                "message_id": "message-assistant",
                "turn_id": "turn-assistant",
                "actor": "assistant",
                "turn_origin": "assistant_response",
                "channel": "web",
                "text": "我很难过"
            }]
        }));

        let prepared = prepare_observation_bundle("admin", &input).expect("bundle prepares");
        assert!(prepared.evidence_trace.hypotheses.is_empty());
        assert_eq!(
            prepared.evidence_trace.observations[0].status,
            EvidenceTraceStatus::Excluded
        );
        assert!(
            prepared.evidence_trace.observations[0]
                .reason_codes
                .iter()
                .any(|reason| reason == "not_a_real_user_turn")
        );
    }

    #[test]
    fn semantic_request_uses_only_latest_and_earlier_real_user_turns() {
        let input = bundle(json!({
            "bundle_id": "semantic-selection",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [
                {
                    "kind": "recent_user_turn",
                    "evidence_id": "turn-user-earlier",
                    "origin": "operator_simulation",
                    "provider": "conversation_history",
                    "observed_at": "2026-07-21T09:27:00Z",
                    "received_at": "2026-07-21T09:27:00Z",
                    "valid_until": "2026-07-21T10:27:00Z",
                    "quality": 1.0,
                    "correlation_group": "turn-user-earlier",
                    "message_id": "message-user-earlier",
                    "turn_id": "turn-user-earlier",
                    "actor": "user",
                    "turn_origin": "user_input",
                    "channel": "web",
                    "text": "这门课越来越难了"
                },
                {
                    "kind": "recent_user_turn",
                    "evidence_id": "turn-assistant",
                    "origin": "operator_simulation",
                    "provider": "conversation_history",
                    "observed_at": "2026-07-21T09:28:00Z",
                    "received_at": "2026-07-21T09:28:00Z",
                    "valid_until": "2026-07-21T10:28:00Z",
                    "quality": 1.0,
                    "correlation_group": "turn-assistant",
                    "message_id": "message-assistant-context",
                    "turn_id": "turn-assistant-context",
                    "actor": "assistant",
                    "turn_origin": "assistant_response",
                    "channel": "web",
                    "text": "是哪一部分最卡住？"
                },
                {
                    "kind": "recent_user_turn",
                    "evidence_id": "turn-user-current",
                    "origin": "operator_simulation",
                    "provider": "conversation_history",
                    "observed_at": "2026-07-21T09:30:00Z",
                    "received_at": "2026-07-21T09:30:00Z",
                    "valid_until": "2026-07-21T10:30:00Z",
                    "quality": 1.0,
                    "correlation_group": "turn-user-current",
                    "message_id": "message-user-current",
                    "turn_id": "turn-user-current",
                    "actor": "user",
                    "turn_origin": "user_input",
                    "channel": "web",
                    "text": "什么都学不会了"
                }
            ]
        }));

        let semantic = observation_bundle_semantic_request(&input).expect("semantic request");
        assert_eq!(semantic.evidence_id, "turn-user-current");
        assert_eq!(semantic.request.user_text, "什么都学不会了");
        assert_eq!(
            semantic.request.recent_turns,
            vec![TextAffectContextTurn {
                role: TextAffectTurnRole::User,
                text: "这门课越来越难了".to_string(),
            }]
        );

        let no_semantic =
            prepare_observation_bundle("admin", &input).expect("bundle prepares without model");
        assert!(no_semantic.evidence_trace.hypotheses.is_empty());
        assert_eq!(
            no_semantic.evidence_trace.observations[1].status,
            EvidenceTraceStatus::Excluded
        );

        let outcome = semantic_outcome(
            TextAffectInferenceStatus::Inferred,
            TextAffectSubject::CurrentUser,
            TextAffectSpeechAct::ImplicitSignal,
            vec![semantic_claim(
                TextAffectSubject::CurrentUser,
                UserAffectLabel::Frustration,
                TextAffectClaimPolarity::Affirmed,
                TextAffectClaimAuthority::ImplicitInference,
                0.93,
            )],
            0.18,
        );
        let prepared =
            prepare_observation_bundle_with_semantic("admin", &input, Some((&semantic, &outcome)))
                .expect("semantic bundle prepares");
        assert_eq!(
            prepared.evidence_trace.fusion.selected_label.as_deref(),
            Some("frustration")
        );
        assert_eq!(
            prepared.evidence_trace.fusion.selected_probability,
            Some(0.80)
        );
        let contribution = &prepared.evidence_trace.fusion.contributions[0];
        assert_eq!(contribution.provider, "test");
        let supporting = prepared
            .event
            .payload
            .pointer("/affect_observation/normalized_fusion/supporting_contributions/0")
            .expect("semantic supporting contribution");
        assert_eq!(
            supporting.get("source_key").and_then(Value::as_str),
            Some("semantic_text_inference:test:implicit_inference")
        );
        assert_eq!(supporting["derived_from"], json!(["turn-user-current"]));
        assert_eq!(prepared.event.evidence_refs, vec!["turn-user-current"]);
        assert!(contribution.independent);
        assert_eq!(
            prepared.evidence_trace.observations[2]
                .facts
                .pointer("/semantic_inference/status")
                .and_then(Value::as_str),
            Some("inferred")
        );
    }

    #[test]
    fn semantic_failure_and_non_actionable_claims_never_fall_back_to_keywords() {
        let input = bundle(json!({
            "bundle_id": "semantic-fail-closed",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "recent_user_turn",
                "evidence_id": "turn-fail-closed",
                "origin": "operator_simulation",
                "provider": "conversation_history",
                "observed_at": "2026-07-21T09:30:00Z",
                "received_at": "2026-07-21T09:30:00Z",
                "valid_until": "2026-07-21T10:30:00Z",
                "quality": 1.0,
                "correlation_group": "turn-fail-closed",
                "message_id": "message-fail-closed",
                "turn_id": "turn-fail-closed",
                "actor": "user",
                "turn_origin": "user_input",
                "channel": "web",
                "text": "我太难过了，什么都学不会了"
            }]
        }));

        let unavailable = semantic_outcome(
            TextAffectInferenceStatus::Unavailable,
            TextAffectSubject::Unclear,
            TextAffectSpeechAct::NoAffect,
            Vec::new(),
            1.0,
        );
        let semantic = observation_bundle_semantic_request(&input).expect("semantic request");
        let failed = prepare_observation_bundle_with_semantic(
            "admin",
            &input,
            Some((&semantic, &unavailable)),
        )
        .expect("failed semantic bundle remains valid");
        assert!(failed.evidence_trace.hypotheses.is_empty());
        assert!(
            failed.evidence_trace.observations[0]
                .reason_codes
                .contains(&"semantic_text_affect_inference_unavailable".to_string())
        );

        let non_actionable = semantic_outcome(
            TextAffectInferenceStatus::Inferred,
            TextAffectSubject::Mixed,
            TextAffectSpeechAct::Mixed,
            vec![
                semantic_claim(
                    TextAffectSubject::Other,
                    UserAffectLabel::Sadness,
                    TextAffectClaimPolarity::Affirmed,
                    TextAffectClaimAuthority::ThirdPartyReport,
                    0.95,
                ),
                semantic_claim(
                    TextAffectSubject::CurrentUser,
                    UserAffectLabel::Frustration,
                    TextAffectClaimPolarity::Negated,
                    TextAffectClaimAuthority::ExplicitSelfReport,
                    0.95,
                ),
            ],
            0.05,
        );
        let filtered = prepare_observation_bundle_with_semantic(
            "admin",
            &input,
            Some((&semantic, &non_actionable)),
        )
        .expect("non-actionable semantic bundle remains valid");
        assert!(filtered.evidence_trace.hypotheses.is_empty());
        assert!(filtered.evidence_trace.fusion.contributions.is_empty());
    }

    #[test]
    fn audio_derivatives_share_one_independent_source() {
        let input = bundle(json!({
            "bundle_id": "audio-correlated",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "audio_observation",
                "evidence_id": "audio-1",
                "origin": "operator_simulation",
                "provider": "simulated_audio_pipeline",
                "observed_at": "2026-07-21T09:29:00Z",
                "received_at": "2026-07-21T09:29:01Z",
                "valid_until": "2026-07-21T09:39:00Z",
                "quality": 0.9,
                "correlation_group": "clip-1",
                "clip_id": "clip-1",
                "speaker_match_confidence": 0.95,
                "vad_segments": [{"start_ms": 0, "end_ms": 5000}],
                "acoustic_events": [{"event": "crying", "confidence": 0.9, "start_ms": 1200, "end_ms": 4000}],
                "prosody": [{"name": "low_energy", "value": 0.8, "confidence": 0.9, "start_ms": 0, "end_ms": 5000}],
                "transcript_evidence": [{"text": "真是受够了", "semantic_label": "frustration", "confidence": 0.78}]
            }]
        }));

        let prepared = prepare_observation_bundle("admin", &input).expect("bundle prepares");
        assert_eq!(prepared.evidence_trace.fusion.independent_sources, 1);
        assert_eq!(prepared.evidence_trace.fusion.source_cap, 0.58);
        assert!(
            prepared
                .evidence_trace
                .fusion
                .selected_probability
                .is_some_and(|probability| probability <= 0.58)
        );
        assert_eq!(
            prepared.evidence_trace.observations[0].modalities,
            vec!["vad", "acoustic_event", "voice_prosody", "stt_semantic"]
        );
    }

    #[test]
    fn same_input_produces_identical_trace() {
        let input = bundle(json!({
            "bundle_id": "deterministic",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "sensor_observation",
                "evidence_id": "sensor-1",
                "origin": "operator_simulation",
                "provider": "presence_registry",
                "observed_at": "2026-07-21T09:29:00Z",
                "received_at": "2026-07-21T09:29:00Z",
                "valid_until": "2026-07-21T09:39:00Z",
                "quality": 0.8,
                "correlation_group": "sensor-1",
                "features": [
                    {"name": "user_present", "value": true, "confidence": 0.98},
                    {"name": "interaction_rate_reduced", "value": true, "confidence": 0.7}
                ]
            }]
        }));

        let first = prepare_observation_bundle("admin", &input).expect("first trace");
        let second = prepare_observation_bundle("admin", &input).expect("second trace");
        assert_eq!(
            serde_json::to_value(&first.evidence_trace).expect("serialize first"),
            serde_json::to_value(&second.evidence_trace).expect("serialize second")
        );
        assert_eq!(first.evaluation_time, at());
        let reason_codes = &first.evidence_trace.observations[0].reason_codes;
        assert!(
            reason_codes
                .iter()
                .any(|reason| reason == "user_present_is_presence_gate")
        );
        assert!(
            reason_codes.iter().any(|reason| {
                reason == "interaction_rate_reduced_contributes_to_affect_fusion"
            })
        );
    }

    #[test]
    fn provider_assertion_inherits_camera_correlation_and_is_not_double_counted() {
        let input = bundle(json!({
            "bundle_id": "camera-derived-assertion",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [
                {
                    "kind": "behavioral_observation",
                    "evidence_id": "camera-raw",
                    "origin": "operator_simulation",
                    "provider": "simulated_camera",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "camera-frame-1",
                    "summary": "目光固定，动作减少",
                    "features": [
                        {"name": "gaze_fixed", "value": true, "confidence": 0.9},
                        {"name": "motion_reduced", "value": true, "confidence": 0.9}
                    ]
                },
                {
                    "kind": "provider_affect_assertion",
                    "evidence_id": "camera-derived",
                    "origin": "operator_simulation",
                    "provider": "vision_affect_model",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:02Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "provider-declared-different-group",
                    "label": "sadness",
                    "probability": 0.99,
                    "derived_from": ["camera-raw"]
                }
            ]
        }));

        let prepared = prepare_observation_bundle("admin", &input).expect("bundle prepares");
        assert_eq!(prepared.evidence_trace.fusion.independent_sources, 1);
        assert_eq!(prepared.evidence_trace.fusion.source_cap, 0.55);
        let sadness = prepared
            .evidence_trace
            .hypotheses
            .iter()
            .find(|hypothesis| hypothesis.label == "sadness")
            .expect("sadness hypothesis");
        assert!(sadness.probability <= 0.55);
        let derived = prepared
            .evidence_trace
            .fusion
            .contributions
            .iter()
            .find(|contribution| contribution.evidence_id == "camera-derived")
            .expect("derived contribution");
        assert_eq!(derived.correlation_group, "camera-frame-1");
        assert!(!derived.independent);
    }

    #[test]
    fn provider_assertion_rejects_a_dangling_derived_from_reference() {
        let input = bundle(json!({
            "bundle_id": "dangling-derived-from",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "provider_affect_assertion",
                "evidence_id": "derived-only",
                "origin": "operator_simulation",
                "provider": "vision_affect_model",
                "observed_at": "2026-07-21T09:29:00Z",
                "received_at": "2026-07-21T09:29:00Z",
                "valid_until": "2026-07-21T09:39:00Z",
                "quality": 1.0,
                "correlation_group": "derived-only",
                "label": "sadness",
                "probability": 0.54,
                "derived_from": ["missing-camera-evidence"]
            }]
        }));

        assert!(matches!(
            prepare_observation_bundle("admin", &input),
            Err(AppError::Validation(message)) if message.contains("unknown evidence_id")
        ));
    }

    #[test]
    fn evidence_is_expired_at_its_valid_until_boundary() {
        let input = bundle(json!({
            "bundle_id": "expiry-boundary",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "behavioral_observation",
                "evidence_id": "camera-expired",
                "origin": "operator_simulation",
                "provider": "simulated_camera",
                "observed_at": "2026-07-21T09:20:00Z",
                "received_at": "2026-07-21T09:20:01Z",
                "valid_until": "2026-07-21T09:30:00Z",
                "quality": 1.0,
                "correlation_group": "camera-expired",
                "summary": "目光固定",
                "features": [{"name": "gaze_fixed", "value": true, "confidence": 0.9}]
            }]
        }));

        let prepared = prepare_observation_bundle("admin", &input).expect("bundle prepares");
        assert_eq!(
            prepared.evidence_trace.observations[0].status,
            EvidenceTraceStatus::Expired
        );
        assert!(prepared.evidence_trace.hypotheses.is_empty());
        assert_eq!(
            prepared
                .evidence_trace
                .source_status
                .iter()
                .find(|source| source.kind == "behavioral_observation")
                .map(|source| source.status),
            Some(EvidenceTraceStatus::Expired)
        );
    }

    #[test]
    fn negated_self_report_is_audited_without_overriding_sensor_evidence() {
        let input = bundle(json!({
            "bundle_id": "self-report-conflict",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [
                {
                    "kind": "recent_user_turn",
                    "evidence_id": "user-denial",
                    "origin": "operator_simulation",
                    "provider": "conversation_history",
                    "observed_at": "2026-07-21T09:29:50Z",
                    "received_at": "2026-07-21T09:29:50Z",
                    "valid_until": "2026-07-21T10:29:50Z",
                    "quality": 1.0,
                    "correlation_group": "turn-user-denial",
                    "message_id": "message-user-denial",
                    "turn_id": "turn-user-denial",
                    "actor": "user",
                    "turn_origin": "user_input",
                    "channel": "web",
                    "text": "我不难过，我没事"
                },
                {
                    "kind": "audio_observation",
                    "evidence_id": "audio-crying",
                    "origin": "operator_simulation",
                    "provider": "simulated_audio_pipeline",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 0.9,
                    "correlation_group": "clip-crying",
                    "clip_id": "clip-crying",
                    "speaker_match_confidence": 0.95,
                    "vad_segments": [{"start_ms": 0, "end_ms": 5000}],
                    "acoustic_events": [{"event": "crying", "confidence": 0.9, "start_ms": 500, "end_ms": 4500}],
                    "prosody": [],
                    "transcript_evidence": []
                }
            ]
        }));

        let outcome = semantic_outcome(
            TextAffectInferenceStatus::Inferred,
            TextAffectSubject::CurrentUser,
            TextAffectSpeechAct::Denial,
            vec![semantic_claim(
                TextAffectSubject::CurrentUser,
                UserAffectLabel::Sadness,
                TextAffectClaimPolarity::Negated,
                TextAffectClaimAuthority::ExplicitSelfReport,
                0.98,
            )],
            0.05,
        );
        let semantic = observation_bundle_semantic_request(&input).expect("semantic request");
        let prepared =
            prepare_observation_bundle_with_semantic("admin", &input, Some((&semantic, &outcome)))
                .expect("bundle prepares");
        assert_eq!(
            prepared.evidence_trace.fusion.selected_label.as_deref(),
            Some("sadness")
        );
        assert!(!prepared.evidence_trace.fusion.conflict);
        assert!(
            prepared
                .evidence_trace
                .fusion
                .contributions
                .iter()
                .all(|contribution| contribution.evidence_id == "audio-crying")
        );
        assert!(
            prepared.evidence_trace.observations[0]
                .reason_codes
                .iter()
                .any(|reason| reason == "semantic_claims_non_actionable")
        );

        let mut cognition = CognitiveRuntime::new(FixedClock::new(at()));
        let step = cognition.process_event(&prepared.event);
        let estimate = step.user_affect_estimate.expect("sensor estimate");
        assert!(!estimate.self_report);
        assert_eq!(
            estimate.top_candidate().map(|candidate| candidate.label),
            Some(UserAffectLabel::Sadness)
        );
        assert_eq!(
            estimate
                .top_candidate()
                .map(|candidate| candidate.probability),
            prepared.evidence_trace.fusion.selected_probability
        );
        assert!(
            estimate
                .top_candidate()
                .is_some_and(|candidate| candidate.probability < 0.95)
        );
        assert_eq!(estimate.evidence_refs, vec!["audio-crying".to_string()]);
        assert!(step.thought.is_none());
    }

    #[test]
    fn vad_segments_alone_do_not_classify_emotion() {
        let input = bundle(json!({
            "bundle_id": "vad-only",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "audio_observation",
                "evidence_id": "vad-only",
                "origin": "operator_simulation",
                "provider": "simulated_vad",
                "observed_at": "2026-07-21T09:29:00Z",
                "received_at": "2026-07-21T09:29:00Z",
                "valid_until": "2026-07-21T09:39:00Z",
                "quality": 1.0,
                "correlation_group": "clip-vad-only",
                "clip_id": "clip-vad-only",
                "speaker_match_confidence": 1.0,
                "vad_segments": [{"start_ms": 100, "end_ms": 900}],
                "acoustic_events": [],
                "prosody": [],
                "transcript_evidence": []
            }]
        }));

        let prepared = prepare_observation_bundle("admin", &input).expect("bundle prepares");
        assert!(prepared.evidence_trace.hypotheses.is_empty());
        assert!(prepared.evidence_trace.fusion.contributions.is_empty());
        assert_eq!(
            prepared.evidence_trace.observations[0].modalities,
            vec!["vad"]
        );
    }

    #[test]
    fn repeated_camera_frames_and_multiple_features_stay_one_source() {
        let first = meta(
            "camera-frame-1",
            "behavioral_observation",
            "simulated_camera",
            "camera-series-1",
            at() - Duration::minutes(2),
            at() + Duration::minutes(8),
        );
        let second = meta(
            "camera-frame-2",
            "behavioral_observation",
            "simulated_camera",
            "camera-series-2",
            at() - Duration::minutes(1),
            at() + Duration::minutes(9),
        );
        let contributions = vec![
            contribution(
                &first,
                UserAffectLabel::Sadness,
                0.43,
                recency_decay(&first, at()),
                EvidenceModality::Face,
                0.55,
            ),
            contribution(
                &second,
                UserAffectLabel::Sadness,
                0.43,
                recency_decay(&second, at()),
                EvidenceModality::Face,
                0.55,
            ),
        ];

        let (_, fusion, _, _, _, _) = fuse_contributions(&contributions);
        assert_eq!(fusion.independent_sources, 1);
        assert_eq!(fusion.source_cap, 0.55);
        assert!(
            fusion
                .selected_probability
                .is_some_and(|value| value <= 0.55)
        );

        let features = vec![
            ObservationFeatureInput {
                name: "gaze_fixed".to_string(),
                value: Some(ObservationFeatureValueInput::Boolean(true)),
                confidence: Some(0.9),
            },
            ObservationFeatureInput {
                name: "motion_reduced".to_string(),
                value: Some(ObservationFeatureValueInput::Boolean(true)),
                confidence: Some(0.9),
            },
        ];
        assert_eq!(
            behavioral_candidates(&features)
                .into_iter()
                .find(|(label, _)| *label == UserAffectLabel::Sadness)
                .map(|(_, probability)| probability),
            Some(0.43 * 0.9)
        );
    }

    #[test]
    fn audio_event_and_stt_responsibilities_map_to_expected_candidates() {
        let acoustic_cases = [
            ("sigh", UserAffectLabel::Fatigue),
            ("laughter", UserAffectLabel::Positive),
            ("crying", UserAffectLabel::Sadness),
        ];
        for (event, expected) in acoustic_cases {
            let candidates = audio_candidates(
                &[AcousticEventInput {
                    event: event.to_string(),
                    confidence: 1.0,
                    start_ms: 0,
                    end_ms: 1_000,
                }],
                &[],
                &[],
            );
            assert!(
                candidates.iter().any(|(label, _)| *label == expected),
                "{event} should support {expected:?}"
            );
        }

        let transcript_candidates = audio_candidates(
            &[],
            &[],
            &[TranscriptEvidenceInput {
                text: "真是受够了".to_string(),
                semantic_label: Some(AffectiveLabelInput::Frustration),
                confidence: Some(0.78),
                target: Some("situation".to_string()),
                context: Some("work".to_string()),
            }],
        );
        assert!(
            transcript_candidates
                .iter()
                .any(|(label, _)| *label == UserAffectLabel::Frustration)
        );

        let high =
            prepare_observation_bundle("admin", &audio_bundle(1.0)).expect("high speaker match");
        let low =
            prepare_observation_bundle("admin", &audio_bundle(0.10)).expect("low speaker match");
        assert!(
            high.evidence_trace
                .fusion
                .selected_probability
                .expect("high probability")
                > low
                    .evidence_trace
                    .fusion
                    .selected_probability
                    .expect("low probability")
        );
        assert!(
            low.evidence_trace.observations[0]
                .reason_codes
                .iter()
                .any(|reason| reason == "speaker_match_low")
        );
    }

    #[test]
    fn recency_decay_is_linear_and_replayable_with_the_fixed_clock() {
        let evidence = meta(
            "decay",
            "behavioral_observation",
            "simulated_camera",
            "decay",
            at() - Duration::minutes(10),
            at() + Duration::minutes(10),
        );
        assert!((recency_decay(&evidence, at()) - 0.50).abs() < 0.0001);
        assert_eq!(recency_decay(&evidence, evidence.observed_at), 1.0);
        assert_eq!(recency_decay(&evidence, evidence.valid_until), 0.0);
    }

    #[test]
    fn ordinary_sitting_observation_is_recorded_without_a_support_thought() {
        let input = ObservationBundleInput {
            bundle_id: "ordinary-sitting".to_string(),
            subject_user_id: "admin".to_string(),
            origin: AffectiveLabOriginInput::OperatorSimulation,
            evaluated_at: at(),
            evidence: vec![ObservationEvidenceInput::BehavioralObservation {
                evidence_id: "camera-sitting".to_string(),
                origin: AffectiveLabOriginInput::OperatorSimulation,
                provider: "simulated_camera".to_string(),
                observed_at: at() - Duration::minutes(1),
                received_at: at() - Duration::minutes(1),
                valid_until: at() + Duration::minutes(9),
                quality: 0.95,
                correlation_group: "camera-sitting".to_string(),
                summary: "用户坐在桌前".to_string(),
                features: vec![ObservationFeatureInput {
                    name: "seated_at_desk".to_string(),
                    value: Some(ObservationFeatureValueInput::Boolean(true)),
                    confidence: Some(0.98),
                }],
            }],
        };

        let prepared = prepare_observation_bundle("admin", &input).expect("bundle prepares");
        assert_eq!(
            prepared.evidence_trace.fusion.selected_label.as_deref(),
            Some("unknown")
        );
        assert_eq!(
            prepared.evidence_trace.observations[0].summary.as_deref(),
            Some("用户坐在桌前")
        );
        let mut cognition = CognitiveRuntime::new(FixedClock::new(at()));
        let step = cognition.process_event(&prepared.event);
        assert_eq!(
            step.user_affect_estimate
                .as_ref()
                .and_then(|estimate| estimate.top_candidate())
                .map(|candidate| candidate.label),
            Some(UserAffectLabel::Unknown)
        );
        assert!(step.thought.is_none());
    }

    #[test]
    fn historical_self_report_keeps_normalized_strength_and_source_time_window() {
        let input = bundle(json!({
            "bundle_id": "historical-self-report",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "recent_user_turn",
                "evidence_id": "historical-self-report-evidence",
                "origin": "operator_simulation",
                "provider": "conversation_history",
                "observed_at": "2026-07-21T09:00:00Z",
                "received_at": "2026-07-21T09:00:01Z",
                "valid_until": "2026-07-21T10:00:00Z",
                "quality": 0.8,
                "correlation_group": "turn-historical-self-report",
                "message_id": "message-historical-self-report",
                "turn_id": "turn-historical-self-report",
                "actor": "user",
                "turn_origin": "user_input",
                "channel": "web",
                "text": "我现在很难过"
            }]
        }));

        let outcome = semantic_outcome(
            TextAffectInferenceStatus::Inferred,
            TextAffectSubject::CurrentUser,
            TextAffectSpeechAct::ExplicitSelfReport,
            vec![semantic_claim(
                TextAffectSubject::CurrentUser,
                UserAffectLabel::Sadness,
                TextAffectClaimPolarity::Affirmed,
                TextAffectClaimAuthority::ExplicitSelfReport,
                0.95,
            )],
            0.10,
        );
        let semantic = observation_bundle_semantic_request(&input).expect("semantic request");
        let prepared =
            prepare_observation_bundle_with_semantic("admin", &input, Some((&semantic, &outcome)))
                .expect("bundle prepares");
        let fused_probability = prepared
            .evidence_trace
            .fusion
            .selected_probability
            .expect("fused self report");
        let contribution = &prepared.evidence_trace.fusion.contributions[0];
        assert!((fused_probability - contribution.effective_contribution).abs() < 0.0001);
        assert!((fused_probability - 0.36).abs() < 0.0001);

        let mut cognition = CognitiveRuntime::new(FixedClock::new(at()));
        let estimate = cognition
            .process_event(&prepared.event)
            .user_affect_estimate
            .expect("domain estimate");
        assert!(
            estimate.self_report,
            "authority remains distinct from strength"
        );
        assert_eq!(
            estimate
                .top_candidate()
                .map(|candidate| candidate.probability),
            Some(fused_probability)
        );
        assert_eq!(
            estimate.observed_at,
            Utc.with_ymd_and_hms(2026, 7, 21, 9, 0, 0)
                .single()
                .expect("valid timestamp")
        );
        assert_eq!(
            estimate.valid_until,
            Utc.with_ymd_and_hms(2026, 7, 21, 10, 0, 0)
                .single()
                .expect("valid timestamp")
        );
        assert_eq!(
            estimate.evidence_refs,
            vec!["historical-self-report-evidence".to_string()]
        );
    }

    #[test]
    fn independent_same_modality_providers_raise_only_the_normalizer_cap() {
        let input = bundle(json!({
            "bundle_id": "independent-cameras",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [
                {
                    "kind": "behavioral_observation",
                    "evidence_id": "camera-a",
                    "origin": "operator_simulation",
                    "provider": "camera_provider_a",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "camera-a-frame",
                    "summary": "动作减少且目光固定",
                    "features": [
                        {"name": "gaze_fixed", "value": true, "confidence": 1.0},
                        {"name": "motion_reduced", "value": true, "confidence": 1.0}
                    ]
                },
                {
                    "kind": "behavioral_observation",
                    "evidence_id": "camera-b",
                    "origin": "operator_simulation",
                    "provider": "camera_provider_b",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "camera-b-frame",
                    "summary": "另一独立视角也看到动作减少且目光固定",
                    "features": [
                        {"name": "gaze_fixed", "value": true, "confidence": 1.0},
                        {"name": "motion_reduced", "value": true, "confidence": 1.0}
                    ]
                }
            ]
        }));

        let prepared = prepare_observation_bundle("admin", &input).expect("bundle prepares");
        assert_eq!(prepared.evidence_trace.fusion.independent_sources, 2);
        assert_eq!(prepared.evidence_trace.fusion.source_cap, MULTISOURCE_CAP);
        let trace_probability = prepared
            .evidence_trace
            .fusion
            .selected_probability
            .expect("selected probability");
        assert!(trace_probability > 0.55);

        let mut cognition = CognitiveRuntime::new(FixedClock::new(at()));
        let estimate = cognition
            .process_event(&prepared.event)
            .user_affect_estimate
            .expect("domain estimate");
        assert_eq!(
            estimate
                .top_candidate()
                .map(|candidate| candidate.probability),
            Some(trace_probability)
        );
        assert_eq!(
            estimate.evidence_refs,
            vec!["camera-a".to_string(), "camera-b".to_string()]
        );
    }

    #[test]
    fn same_audio_clip_gets_one_canonical_group_despite_declared_groups() {
        let input = bundle(json!({
            "bundle_id": "canonical-audio",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [
                {
                    "kind": "audio_observation",
                    "evidence_id": "canonical-acoustic",
                    "origin": "operator_simulation",
                    "provider": "acoustic_classifier",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "caller-group-a",
                    "clip_id": "shared-clip",
                    "speaker_match_confidence": 1.0,
                    "vad_segments": [],
                    "acoustic_events": [{"event": "crying", "confidence": 0.9, "start_ms": 0, "end_ms": 1000}],
                    "prosody": [],
                    "transcript_evidence": []
                },
                {
                    "kind": "audio_observation",
                    "evidence_id": "canonical-prosody",
                    "origin": "operator_simulation",
                    "provider": "prosody_classifier",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "caller-group-b",
                    "clip_id": "shared-clip",
                    "speaker_match_confidence": 1.0,
                    "vad_segments": [],
                    "acoustic_events": [],
                    "prosody": [{"name": "low_energy", "value": 1.0, "confidence": 1.0}],
                    "transcript_evidence": []
                }
            ]
        }));

        let prepared = prepare_observation_bundle("admin", &input).expect("bundle prepares");
        let canonical = "audio:operator_simulation:shared-clip";
        assert_eq!(prepared.evidence_trace.fusion.independent_sources, 1);
        assert!(
            prepared
                .evidence_trace
                .observations
                .iter()
                .all(|observation| observation.correlation_group == canonical)
        );
        assert_eq!(
            prepared
                .evidence_trace
                .fusion
                .correlation_groups
                .iter()
                .find(|group| group.correlation_group == canonical)
                .map(|group| group.evidence_ids.len()),
            Some(2)
        );
    }

    #[test]
    fn provider_assertion_cannot_revive_expired_or_unrelated_raw_evidence() {
        let expired = bundle(json!({
            "bundle_id": "expired-derived",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [
                {
                    "kind": "behavioral_observation",
                    "evidence_id": "expired-camera",
                    "origin": "operator_simulation",
                    "provider": "camera",
                    "observed_at": "2026-07-21T09:20:00Z",
                    "received_at": "2026-07-21T09:20:01Z",
                    "valid_until": "2026-07-21T09:30:00Z",
                    "quality": 1.0,
                    "correlation_group": "expired-frame",
                    "summary": "目光固定",
                    "features": [{"name": "gaze_fixed", "value": true, "confidence": 1.0}]
                },
                {
                    "kind": "provider_affect_assertion",
                    "evidence_id": "revived-assertion",
                    "origin": "operator_simulation",
                    "provider": "vision_model",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "new-group",
                    "label": "sadness",
                    "probability": 0.99,
                    "derived_from": ["expired-camera"]
                }
            ]
        }));
        assert!(matches!(
            prepare_observation_bundle("admin", &expired),
            Err(AppError::Validation(message)) if message.contains("expired, excluded, or not affect-eligible")
        ));

        let unrelated = bundle(json!({
            "bundle_id": "unrelated-derived",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [
                {
                    "kind": "behavioral_observation",
                    "evidence_id": "camera-source",
                    "origin": "operator_simulation",
                    "provider": "camera",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "camera-frame",
                    "summary": "目光固定",
                    "features": [{"name": "gaze_fixed", "value": true, "confidence": 1.0}]
                },
                {
                    "kind": "audio_observation",
                    "evidence_id": "audio-source",
                    "origin": "operator_simulation",
                    "provider": "acoustic",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "audio-frame",
                    "clip_id": "audio-frame",
                    "speaker_match_confidence": 1.0,
                    "vad_segments": [],
                    "acoustic_events": [{"event": "crying", "confidence": 1.0, "start_ms": 0, "end_ms": 1000}],
                    "prosody": [],
                    "transcript_evidence": []
                },
                {
                    "kind": "provider_affect_assertion",
                    "evidence_id": "cross-group-assertion",
                    "origin": "operator_simulation",
                    "provider": "fusion_model",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "declared",
                    "label": "sadness",
                    "probability": 0.99,
                    "derived_from": ["camera-source", "audio-source"]
                }
            ]
        }));
        assert!(matches!(
            prepare_observation_bundle("admin", &unrelated),
            Err(AppError::Validation(message)) if message.contains("one canonical correlation group")
        ));
    }

    #[test]
    fn provider_assertion_inherits_strict_bounds_and_full_provenance() {
        let input = bundle(json!({
            "bundle_id": "strict-derived",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [
                {
                    "kind": "behavioral_observation",
                    "evidence_id": "strict-camera",
                    "origin": "operator_simulation",
                    "provider": "camera",
                    "observed_at": "2026-07-21T09:20:00Z",
                    "received_at": "2026-07-21T09:20:01Z",
                    "valid_until": "2026-07-21T09:31:00Z",
                    "quality": 0.4,
                    "correlation_group": "strict-frame",
                    "summary": "目光固定",
                    "features": [{"name": "gaze_fixed", "value": true, "confidence": 1.0}]
                },
                {
                    "kind": "provider_affect_assertion",
                    "evidence_id": "strict-derived",
                    "origin": "operator_simulation",
                    "provider": "vision_model",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "ignored-declared-group",
                    "label": "sadness",
                    "probability": 0.99,
                    "derived_from": ["strict-camera"]
                }
            ]
        }));

        let prepared = prepare_observation_bundle("admin", &input).expect("bundle prepares");
        let derived = prepared
            .evidence_trace
            .fusion
            .contributions
            .iter()
            .find(|contribution| contribution.evidence_id == "strict-derived")
            .expect("derived contribution");
        assert_eq!(derived.quality, 0.4);
        assert!(derived.recency_decay < 0.10);
        assert!(!derived.independent);
        let hypothesis = prepared
            .evidence_trace
            .hypotheses
            .iter()
            .find(|hypothesis| hypothesis.label == "sadness")
            .expect("sadness hypothesis");
        assert!(
            hypothesis
                .source_evidence_ids
                .contains(&"strict-camera".to_string())
        );
        assert!(
            hypothesis
                .source_evidence_ids
                .contains(&"strict-derived".to_string())
        );

        let mut cognition = CognitiveRuntime::new(FixedClock::new(at()));
        let estimate = cognition
            .process_event(&prepared.event)
            .user_affect_estimate
            .expect("estimate");
        assert_eq!(
            estimate.valid_until,
            Utc.with_ymd_and_hms(2026, 7, 21, 9, 31, 0)
                .single()
                .expect("valid timestamp")
        );
        assert_eq!(
            estimate.evidence_refs,
            vec!["strict-camera".to_string(), "strict-derived".to_string()]
        );
        assert_eq!(estimate.estimate_fingerprint.len(), 64);
        let supporting = estimate
            .supporting_contributions
            .first()
            .expect("selected source contribution");
        assert_eq!(supporting.evidence_id, "strict-derived");
        assert_eq!(supporting.observation_kind, "provider_affect_assertion");
        assert_eq!(supporting.provider, "vision_model");
        assert_eq!(supporting.source_key, "behavioral_observation:camera");
        assert_eq!(supporting.correlation_group, "strict-frame");
        assert_eq!(supporting.feature_keys, vec!["gaze_fixed"]);
        assert_eq!(supporting.modality, EvidenceModality::Face);
        assert_eq!(supporting.derived_from, vec!["strict-camera"]);
    }

    #[test]
    fn presence_gate_requires_fresh_typed_true_evidence() {
        let true_presence = bundle(json!({
            "bundle_id": "true-presence",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "sensor_observation",
                "evidence_id": "presence-true",
                "origin": "operator_simulation",
                "provider": "presence_registry",
                "observed_at": "2026-07-21T09:29:00Z",
                "received_at": "2026-07-21T09:29:01Z",
                "valid_until": "2026-07-21T09:39:00Z",
                "quality": 0.9,
                "correlation_group": "presence-reading",
                "features": [{"name": "user_present", "value": true, "confidence": 0.9}]
            }]
        }));
        let prepared = prepare_observation_bundle("admin", &true_presence).expect("true presence");
        assert!(has_fresh_user_presence(&prepared.evidence_trace, at()));
        assert!(
            prepared.evidence_trace.observations[0]
                .reason_codes
                .contains(&"user_present_is_presence_gate".to_string())
        );

        let false_presence = bundle(json!({
            "bundle_id": "false-presence",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "sensor_observation",
                "evidence_id": "presence-false",
                "origin": "operator_simulation",
                "provider": "presence_registry",
                "observed_at": "2026-07-21T09:29:00Z",
                "received_at": "2026-07-21T09:29:01Z",
                "valid_until": "2026-07-21T09:39:00Z",
                "quality": 0.9,
                "correlation_group": "presence-reading",
                "features": [{"name": "user_present", "value": false, "confidence": 0.9}]
            }]
        }));
        let prepared =
            prepare_observation_bundle("admin", &false_presence).expect("false presence");
        assert!(!has_fresh_user_presence(&prepared.evidence_trace, at()));
        assert!(
            !prepared.evidence_trace.observations[0]
                .reason_codes
                .contains(&"user_present_is_presence_gate".to_string())
        );

        let missing_value = bundle(json!({
            "bundle_id": "missing-presence-value",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [{
                "kind": "sensor_observation",
                "evidence_id": "presence-missing",
                "origin": "operator_simulation",
                "provider": "presence_registry",
                "observed_at": "2026-07-21T09:29:00Z",
                "received_at": "2026-07-21T09:29:01Z",
                "valid_until": "2026-07-21T09:39:00Z",
                "quality": 0.9,
                "correlation_group": "presence-reading",
                "features": [{"name": "user_present", "confidence": 0.9}]
            }]
        }));
        assert!(matches!(
            prepare_observation_bundle("admin", &missing_value),
            Err(AppError::Validation(message)) if message.contains("requires a boolean value")
        ));
    }

    #[test]
    fn feature_confidence_and_prosody_value_calibrate_strength() {
        let low_confidence = vec![ObservationFeatureInput {
            name: "gaze_fixed".to_string(),
            value: Some(ObservationFeatureValueInput::Boolean(true)),
            confidence: Some(0.5),
        }];
        let high_confidence = vec![ObservationFeatureInput {
            name: "gaze_fixed".to_string(),
            value: Some(ObservationFeatureValueInput::Boolean(true)),
            confidence: Some(1.0),
        }];
        let sadness = |features: &[ObservationFeatureInput]| {
            behavioral_candidates(features)
                .into_iter()
                .find(|(label, _)| *label == UserAffectLabel::Sadness)
                .map(|(_, probability)| probability)
                .expect("sadness candidate")
        };
        assert!(sadness(&high_confidence) > sadness(&low_confidence));

        let prosody_probability = |value| {
            audio_candidates(
                &[],
                &[ProsodyEvidenceInput {
                    name: "low_energy".to_string(),
                    value,
                    confidence: Some(1.0),
                    start_ms: None,
                    end_ms: None,
                }],
                &[],
            )
            .into_iter()
            .find(|(label, _)| *label == UserAffectLabel::Fatigue)
            .map(|(_, probability)| probability)
            .expect("fatigue candidate")
        };
        assert!(prosody_probability(0.9) > prosody_probability(0.1));
    }

    #[test]
    fn vad_only_and_zero_strength_inputs_are_not_supporting_estimate_refs() {
        let input = bundle(json!({
            "bundle_id": "supporting-refs",
            "subject_user_id": "admin",
            "origin": "operator_simulation",
            "evaluated_at": "2026-07-21T09:30:00Z",
            "evidence": [
                {
                    "kind": "audio_observation",
                    "evidence_id": "vad-boundary-only",
                    "origin": "operator_simulation",
                    "provider": "vad",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "declared-vad",
                    "clip_id": "supporting-clip",
                    "speaker_match_confidence": 1.0,
                    "vad_segments": [{"start_ms": 0, "end_ms": 1000}],
                    "acoustic_events": [],
                    "prosody": [],
                    "transcript_evidence": []
                },
                {
                    "kind": "audio_observation",
                    "evidence_id": "crying-support",
                    "origin": "operator_simulation",
                    "provider": "acoustic",
                    "observed_at": "2026-07-21T09:29:00Z",
                    "received_at": "2026-07-21T09:29:01Z",
                    "valid_until": "2026-07-21T09:39:00Z",
                    "quality": 1.0,
                    "correlation_group": "declared-acoustic",
                    "clip_id": "supporting-clip",
                    "speaker_match_confidence": 1.0,
                    "vad_segments": [],
                    "acoustic_events": [{"event": "crying", "confidence": 1.0, "start_ms": 0, "end_ms": 1000}],
                    "prosody": [],
                    "transcript_evidence": []
                }
            ]
        }));

        let prepared = prepare_observation_bundle("admin", &input).expect("bundle prepares");
        let mut cognition = CognitiveRuntime::new(FixedClock::new(at()));
        let estimate = cognition
            .process_event(&prepared.event)
            .user_affect_estimate
            .expect("estimate");
        assert!(
            estimate
                .evidence_refs
                .contains(&"crying-support".to_string())
        );
        assert!(
            !estimate
                .evidence_refs
                .contains(&"vad-boundary-only".to_string())
        );
    }
}
