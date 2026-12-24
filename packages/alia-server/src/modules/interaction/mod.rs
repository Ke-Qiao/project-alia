//! Conversation use cases and bounded turn supervision. Channels supply I/O contracts;
//! this module owns generation, cancellation, context and response orchestration.
pub(crate) mod admission;
pub mod cache;
mod context;
mod debug;
mod delivery;
mod dialogue_policy;
mod error_notice;
mod expression;
mod generation;
pub(crate) mod graph_run;
pub mod initiative;
#[cfg(test)]
mod integration_tests;
mod llm;
pub mod persistence;
pub(crate) mod plan;
pub mod policy;
pub mod prompt;
pub mod response;
mod runtime;
mod services;
pub(crate) mod speech;
pub mod streaming;
mod supervision;
pub mod tools;
mod trace;
mod turn;
pub mod turn_detector;
mod voice;
pub mod voice_input;
pub mod web;

pub use policy::{InteractionPolicies, SharedInteractionPolicies};
pub use runtime::spawn_interaction;
pub(crate) use runtime::spawn_interaction_with_web;
pub use services::InteractionServices;

pub mod conversation;
pub mod persona;
pub mod skills;
