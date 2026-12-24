//! Interaction owns model progression and admission. Execution owns durable effects.

mod noop;
#[cfg(feature = "harness-rig")]
mod rig;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::deployment::ModelBinding;
use crate::modules::platform::lifecycle::ModuleLifecycle;
use crate::providers::adapter::{ChatMessage, ToolCall, ToolDefinition, ToolResult};

pub use noop::NoopAgentRunner;
#[cfg(feature = "harness-rig")]
pub use rig::RigAgentRunner;

/// Construct the default compiled-in runner (`RigAgentRunner` when `harness-rig` is
/// enabled, otherwise `NoopAgentRunner`).
pub fn default_runner() -> Arc<dyn AgentRunner> {
    #[cfg(feature = "harness-rig")]
    {
        Arc::new(RigAgentRunner::new())
    }
    #[cfg(not(feature = "harness-rig"))]
    {
        Arc::new(NoopAgentRunner)
    }
}

/// Provider-neutral tool selection directive for a model round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Specific(Vec<String>),
}

/// Opaque protocol continuity state (such as provider reasoning blocks or
/// cryptographic thought signatures) carried only in memory across rounds of a
/// single turn. Never persisted into domain conversation storage.
#[derive(Clone)]
pub struct ModelTurnContinuity {
    pub(crate) native: Arc<rig_core::message::Message>,
    pub(crate) provenance: Option<(uuid::Uuid, usize)>,
}

impl ModelTurnContinuity {
    pub(crate) fn new(value: rig_core::message::Message) -> Self {
        Self {
            native: Arc::new(value),
            provenance: None,
        }
    }
}

impl fmt::Debug for ModelTurnContinuity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ModelTurnContinuity(..)")
    }
}

/// Correlated tool result returned to the model on the next model round.
#[derive(Debug, Clone)]
pub struct RunnerToolResult {
    pub(crate) tool_name: String,
    pub(crate) result: ToolResult,
    /// Only the host can attach a context. Runners never receive image bytes.
    pub(crate) origin: Option<crate::providers::adapter::ToolContext>,
    pub(crate) provenance: (uuid::Uuid, usize),
}

impl RunnerToolResult {
    pub fn result(&self) -> &ToolResult {
        &self.result
    }
}

/// Framework-independent multi-turn transcript item for custom runners.
#[derive(Debug, Clone)]
pub enum RunnerMessage {
    System(String),
    User(String),
    Assistant {
        text: String,
        tool_calls: Vec<ToolCall>,
        continuity: Option<ModelTurnContinuity>,
    },
    ToolResults(Vec<RunnerToolResult>),
}

impl RunnerMessage {
    /// Convert Alia domain `ChatMessage` history into initial runner messages.
    pub fn from_chat_messages(messages: &[ChatMessage]) -> anyhow::Result<Vec<Self>> {
        messages
            .iter()
            .map(|message| match message.role.as_str() {
                "system" => Ok(Self::System(message.content.clone())),
                "user" => Ok(Self::User(message.content.clone())),
                "assistant" => Ok(Self::Assistant {
                    text: message.content.clone(),
                    tool_calls: Vec::new(),
                    continuity: None,
                }),
                _ => anyhow::bail!(
                    "domain conversation history cannot contain tool protocol messages"
                ),
            })
            .collect()
    }
}

/// Provider-neutral model turn request.
#[derive(Debug, Clone)]
pub struct ModelTurnRequest {
    pub messages: Vec<RunnerMessage>,
    pub tools: Vec<ToolDefinition>,
    pub tool_choice: Option<ToolChoice>,
}

/// Provider-neutral model turn output.
#[derive(Debug, Clone)]
pub struct ModelTurnResponse {
    pub(crate) audio: Option<crate::modules::interaction::speech::NativeReply>,
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub continuity: Option<ModelTurnContinuity>,
}

pub use crate::modules::interaction::tools::{CallRef, InteractionTurnHost, ModelRound};

pub struct RunnerInput {
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolDefinition>,
    pub default_tool_choice: Option<ToolChoice>,
    pub max_tool_depth: usize,
}

/// The only model operations available to a turn. A stream is consumed under
/// the very same cancellation, binding and context checks as a buffered reply.
pub(crate) enum TurnModel<'a> {
    Buffered(Vec<ChatMessage>),
    Stream(Vec<ChatMessage>, StreamDelivery<'a>),
    Native(Vec<RunnerMessage>),
}

pub(crate) type StreamDelivery<'a> = Box<
    dyn FnOnce(
            crate::providers::llm::TextStream,
        ) -> futures::future::BoxFuture<'a, anyhow::Result<(String, bool)>>
        + Send
        + 'a,
>;

impl TurnModel<'_> {
    pub(crate) async fn send(
        self,
        llm: &ModelBinding,
        tools: Vec<ToolDefinition>,
        tool_choice: Option<ToolChoice>,
    ) -> anyhow::Result<(ModelTurnResponse, bool)> {
        let (text, audio_streamed) = match self {
            Self::Native(messages) => {
                let reply = llm
                    .generate_turn(ModelTurnRequest {
                        messages,
                        tools,
                        tool_choice,
                    })
                    .await?;
                return Ok((reply, false));
            }
            Self::Buffered(messages) => (llm.text(&messages).await?, false),
            Self::Stream(messages, consume) => consume(llm.text_stream(&messages).await?).await?,
        };
        Ok((
            ModelTurnResponse {
                audio: None,
                text,
                tool_calls: Vec::new(),
                continuity: None,
            },
            audio_streamed,
        ))
    }
}

#[async_trait]
pub trait AgentRunner: ModuleLifecycle {
    fn supports_tool_loop(&self) -> bool {
        true
    }

    async fn run(
        &self,
        input: RunnerInput,
        host: &mut InteractionTurnHost<'_>,
    ) -> anyhow::Result<String>;
}

#[cfg(test)]
pub(crate) mod tests;
