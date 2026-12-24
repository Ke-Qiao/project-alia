use crate::agent_runner::AgentRunner;
use crate::expression::ExpressionRuntime;
use crate::{
    modules::interaction::{
        cache::CacheStore, conversation::ConversationStore, persona::PersonaService,
        skills::SkillRegistry,
    },
    providers::adapter::{EmbeddingAdapter, ToolRegistry, TtsAdapter},
};
use std::sync::Arc;

/// Services used by interaction use cases, assembled explicitly by bootstrap.
/// No infrastructure registry, scheduler, STT, or lifecycle ownership is exposed here.
pub struct InteractionServices {
    pub runner: Arc<dyn AgentRunner>,
    pub deployment: Arc<crate::deployment::DeploymentManager>,
    pub tts: Arc<dyn TtsAdapter>,
    pub embedding: Arc<dyn EmbeddingAdapter>,
    pub conversation: Arc<dyn ConversationStore>,
    pub responses: Arc<super::response::ResponseCommitter>,
    pub memory: Arc<crate::modules::memory::MemoryService>,
    pub context: Arc<crate::modules::memory::context::ContextService>,
    pub cache: Arc<dyn CacheStore>,
    pub skills: Arc<SkillRegistry>,
    pub persona: Arc<PersonaService>,
    pub tools: Arc<dyn ToolRegistry>,
    pub execution: Arc<dyn crate::modules::execution::ToolExecution>,
    pub expression: Arc<ExpressionRuntime>,
    pub delivery: Arc<crate::modules::delivery::DeliveryService>,
}
