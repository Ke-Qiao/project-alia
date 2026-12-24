//! Embedding adapters for text embedding.
//!
//! Available implementations:
//! - `OpenAiEmbedding`: OpenAI embedding models

pub(crate) mod profile_store;

#[cfg(feature = "embed-openai")]
pub mod openai;

#[cfg(feature = "embed-openai")]
pub use openai::OpenAiEmbedding;

use crate::modules::platform::lifecycle::{ModuleHealth, ModuleLifecycle};
use crate::providers::adapter::EmbeddingAdapter;
use async_trait::async_trait;

pub struct DisabledEmbedding;

#[async_trait]
impl ModuleLifecycle for DisabledEmbedding {
    fn name(&self) -> &'static str {
        "disabled_embedding"
    }
    async fn health_check(&self) -> ModuleHealth {
        ModuleHealth::Degraded("deployment.embedding disabled".into())
    }
}

#[async_trait]
impl EmbeddingAdapter for DisabledEmbedding {
    fn enabled(&self) -> bool {
        false
    }
    async fn embed(&self, _: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        anyhow::bail!("deployment.embedding disabled")
    }

    fn dimension(&self) -> usize {
        0
    }
}
