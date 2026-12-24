//! Deterministic, side-effect-free cognition primitives.
//!
//! This module deliberately owns no database, network, LLM, or hardware integration. It turns
//! traceable cognitive events into bounded user-affect hypotheses, Alia appraisals, affect and
//! drive updates, and grounded semantic thoughts. Higher-level initiative code can consume the
//! resulting [`CognitiveStep`] without being allowed to manufacture evidence.

mod affect;
mod appraisal;
mod clock;
mod event;
mod reliability;
mod runtime;
mod thought;
mod user_affect;

pub use affect::{AffectVector, AliaAffectState, AliaEmotionLabel, DriveState, PersonalityTraits};
pub use appraisal::{AppraisalAgency, AppraisalResult, SocialMeaning};
pub use clock::{Clock, FixedClock, SystemClock};
pub use event::{
    COGNITION_CONTEXT_INPUT_VERSION, COGNITION_SEMANTIC_INPUT_VERSION, CognitiveActor,
    CognitiveEvent, CognitiveOrigin, ContextualActivity, ContextualObservation,
    ContextualObservationKind, NormalizedAffectMetadata, ObservationAddressee, SocialOpportunity,
    SocialOpportunityKind, WrongInferenceFeedback,
};
pub use reliability::{
    ModalityReliabilityAdjustment, WRONG_INFERENCE_RELIABILITY_DECAY,
    WRONG_INFERENCE_RELIABILITY_DELTA,
};
pub use runtime::{
    COGNITIVE_RUNTIME_SNAPSHOT_VERSION, CONCERN_THOUGHT_CONFIDENCE, CognitiveRuntime,
    CognitiveRuntimeSnapshot, CognitiveStep,
};
pub use thought::{FactStatus, Thought, ThoughtInitiativeKind, ThoughtKind, ThoughtStatus};
pub use user_affect::{
    AffectCandidate, AffectEstimateStatus, EvidenceModality, SupportingContribution,
    UserAffectEstimate, UserAffectLabel,
};
