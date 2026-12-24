//! Test transports still pass every reply through Rig's decoder and fold.
use super::*;
use futures::future::BoxFuture;
use rig_core::{
    Model,
    driver::{Exchange, Opened, Opening, Transport},
    test_utils::{MockFrame, MockScript, MockStreamEvent},
};
use std::{future::Future, sync::Arc};

type Handler = dyn Fn(Vec<ChatMessage>) -> BoxFuture<'static, Result<TextStream>> + Send + Sync;

#[derive(Clone)]
struct ScriptTransport(Arc<Handler>);

impl Transport<MockScript> for ScriptTransport {
    fn send(&self, request: CompletionRequest, _: Exchange) -> Opening<MockFrame> {
        let handler = self.0.clone();
        Opening::new(async move {
            // Rig can group adjacent turns of the same role into one message.
            // Preserve every text boundary. Files and calls require a native fixture.
            let mut messages = Vec::new();
            let unsupported = || {
                rig_core::error::ProviderError::Response(
                    "text fixture cannot consume non-text input".into(),
                )
            };
            for message in request.chat_history {
                match message {
                    Message::System { content } => {
                        messages.push(ChatMessage::new("system", content))
                    }
                    Message::User { content } => {
                        for part in content {
                            let rig_core::message::UserContent::Text(text) = part else {
                                return Err(unsupported());
                            };
                            messages.push(ChatMessage::new("user", text.text));
                        }
                    }
                    Message::Assistant(turn) => {
                        for part in turn.content {
                            let AssistantContent::Text(text) = part else {
                                return Err(unsupported());
                            };
                            messages.push(ChatMessage::new("assistant", text.text));
                        }
                    }
                }
            }
            let mut stream = handler(messages).await.map_err(|_| {
                rig_core::error::ProviderError::Response("scripted model failed".into())
            })?;
            Ok(Opened::new(async_stream::stream! {
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(text) => yield Ok(MockFrame::Event(MockStreamEvent::Text(text))),
                        Err(_) => { yield Err(rig_core::error::ProviderError::Response("scripted model stream failed".into())); return; }
                    }
                }
                yield Ok(MockFrame::Event(MockStreamEvent::FinalResponse(rig_core::operation::Finish { reason: Some(FinishReason::Stop), ..Default::default() })));
            }))
        })
    }
}

impl LlmService {
    /// Keep the loaded profile and replace its transport with a scripted model.
    #[cfg(test)]
    pub(crate) fn with_test_model(mut self, model: impl Into<DynModel<Completion>>) -> Self {
        self.model = model.into();
        self
    }

    pub fn test_text<F, Fut>(name: &'static str, handler: F) -> Self
    where
        F: Fn(Vec<ChatMessage>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<String>> + Send + 'static,
    {
        Self::test_stream(name, move |messages| {
            let future = handler(messages);
            async move {
                let text = future.await?;
                Ok(Box::pin(futures::stream::once(async { Ok(text) })) as TextStream)
            }
        })
    }

    pub fn test_stream<F, Fut>(name: &'static str, handler: F) -> Self
    where
        F: Fn(Vec<ChatMessage>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<TextStream>> + Send + 'static,
    {
        Self::from_model(
            name,
            Model::new(
                MockScript::new(name),
                ScriptTransport(Arc::new(move |messages| Box::pin(handler(messages)))),
            ),
        )
    }
}

use crate::{
    agent_runner::{ModelTurnRequest, ModelTurnResponse, RunnerMessage},
    media::NativePart,
    modules::interaction::speech::SpeechOutput,
};

pub(super) type SpeechTest = (
    SpeechOutput,
    Arc<dyn Fn(ModelTurnRequest) -> BoxFuture<'static, Result<ModelTurnResponse>> + Send + Sync>,
);

impl LlmService {
    pub(crate) fn with_speech_test(mut self, protocol: SpeechTest, tools: bool) -> Self {
        self.speech_test = Some(protocol);
        self.combinations = vec!["text".into(), "multimodal".into()];
        if tools {
            self.combinations.push("multimodal_tools".into());
        }
        self
    }

    pub(crate) fn test_speech_output(&self) -> Option<SpeechOutput> {
        self.speech_test.as_ref().map(|(mode, _)| *mode)
    }

    pub(super) async fn test_speech_turn(
        &self,
        (mode, protocol): &SpeechTest,
        request: ModelTurnRequest,
    ) -> Result<ModelTurnResponse> {
        self.check_active()?;
        crate::media::recheck().await?;
        let parts = crate::media::current_parts()
            .context("test speech protocol requires authorized audio")?;
        crate::media::check_native_ranges(&parts)?;
        let [
            NativePart::Audio {
                data, mime_type, ..
            },
        ] = &*parts
        else {
            anyhow::bail!("test speech protocol requires a single audio part");
        };
        ensure!(
            mode.native() && mime_type == "audio/wav" && !data.is_empty(),
            "unsupported test speech protocol"
        );
        let tools = !request.tools.is_empty()
            || request
                .messages
                .iter()
                .any(|m| matches!(m, RunnerMessage::ToolResults(_)));
        let input = if tools {
            "multimodal_tools"
        } else {
            "multimodal"
        };
        let mut step = Step::begin(self, input, data.len(), request.tools.len())?;
        let response =
            tokio::time::timeout_at(step.deadline(MODEL_TIMEOUT), protocol(request)).await??;
        self.check_active()?;
        let count = response.tool_calls.len();
        let terminal = if count > 0 {
            "tool_proposal"
        } else if response.audio.is_some()
            && match mode {
                SpeechOutput::Native => response.text.is_empty(),
                SpeechOutput::NativeWithCaption => !response.text.trim().is_empty(),
                _ => false,
            }
        {
            "completed"
        } else {
            "failed"
        };
        step.finish(
            terminal,
            count,
            StepUsage {
                input_tokens: None,
                cached_input_tokens: None,
                output_tokens: None,
                cost_usd: None,
            },
        );
        Ok(response)
    }
}
