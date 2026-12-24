//! Deterministic initiative arbitration for low-risk social expression.
//!
//! Deterministic candidate generation and arbitration have no database, API,
//! LLM, or hardware dependency. The provider-neutral opening generator is a
//! separate, fail-silent stage that may phrase an already-authorized action but
//! cannot create or select one. Evidence confidence answers what Alia currently
//! believes may be true; social utility independently answers whether and how
//! strongly she should express that concern now.

mod arbiter;
mod coordinator;
mod delivery;
mod generator;
mod opening_generator;
mod scorer;
mod simulation;
mod types;
mod voice_dispatcher;

pub use arbiter::{
    DIRECT_SUPPORT_CONFIDENCE, EMOTION_LANGUAGE_CONFIDENCE, InitiativeArbiter,
    NONVERBAL_CONFIDENCE, NONVERBAL_UTILITY, QUESTION_UTILITY, SPOKEN_SUPPORT_UTILITY,
};
pub use coordinator::{
    AffectiveSupportSimulation, InitiativeCoordinator, InitiativeSimulator, MockFeedbackKind,
    MockFeedbackRecord, WRONG_INFERENCE_RELIABILITY_DELTA, WRONG_INFERENCE_RELIABILITY_TTL,
    WrongInferenceOutcome,
};
pub use delivery::{
    DeterministicExpression, MockDelivery, MockDeliveryReceipt, MockDeliveryStatus,
    render_deterministic_expression,
};
pub use generator::generate_affective_support_candidates;
pub use opening_generator::{
    INITIATIVE_OPENING_GENERATOR_VERSION, INITIATIVE_OPENING_PROMPT_VERSION,
    INITIATIVE_OPENING_SCHEMA_VERSION, INITIATIVE_OPENING_TIMEOUT, InitiativeOpeningContext,
    InitiativeOpeningDialogueAct, InitiativeOpeningGenerationFailureCode,
    InitiativeOpeningGenerationMetadata, InitiativeOpeningGenerationOutcome,
    InitiativeOpeningGenerationStatus, InitiativeOpeningGenerator, InitiativeOpeningGroundingFact,
    InitiativeOpeningRecipient, InitiativeOpeningRequest, LlmInitiativeOpeningGenerator,
    MAX_GROUNDING_FACTS, MAX_GROUNDING_REFERENCE_CHARS, MAX_GROUNDING_SUMMARY_CHARS,
    MAX_INITIATIVE_KIND_CHARS, MAX_OPENING_UTTERANCE_CHARS, MAX_OPPORTUNITY_KIND_CHARS,
    MAX_PERSONA_PROMPT_CHARS, MAX_PROVIDER_RESPONSE_BYTES, MAX_THOUGHT_SUMMARY_CHARS,
};
pub use scorer::score_candidate;
pub use simulation::{apply_wrong_inference, simulate_affective_support};
pub use types::{
    AWAKE_EVIDENCE_MAX_AGE, Candidate, ContactGapSnapshot, DecisionOutcome, DecisionReason,
    DecisionRecord, InitiativeAction, InitiativeContext, OpportunitySnapshot, RepetitionBasis,
    ScoreComponents, ScoreWeights,
};
pub use voice_dispatcher::{
    InitiativeVoiceDeliveryOutcome, InitiativeVoiceDispatcher, InitiativeVoiceRequest,
    ServerInitiativeVoiceDispatcher,
};

pub(crate) use types::{clamp_unit, is_signed_unit, is_unit};
