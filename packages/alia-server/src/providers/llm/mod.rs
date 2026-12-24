//! Immutable Rig model clients.
mod service;
pub use service::{LlmService, TextStream};
pub(crate) mod native;
pub(crate) mod response;
