//! One model service for profile lifecycle and Rig completion requests.
//! The host authorizes native media and tool receipts anew for each model round.
use std::{
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use crate::modules::interaction::plan::{RateLimits, Step, StepUsage};
use crate::providers::Credential;
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use futures::{Stream, StreamExt};
use rig_core::{
    DynModel,
    completion::{CompletionRequest, CompletionResponse, FinishReason},
    message::{AssistantContent, Message},
    operation::Completion,
    streaming::{CompletionStream, Item, StreamEvent},
};
use serde_json::Value;

use crate::{
    config::{LlmProfileSection, LlmProviderProfileRef, LlmRequestOptionsSection, OpenAiApiFamily},
    modules::platform::lifecycle::{ModuleHealth, ModuleLifecycle},
    providers::adapter::{ChatMessage, ToolCall},
};

pub type TextStream = Pin<Box<dyn Stream<Item = Result<String>> + Send>>;
pub const MODEL_TIMEOUT: Duration = Duration::from_secs(60);
pub const MAX_TEXT_BYTES: usize = 256 * 1024;

#[derive(Clone)]
enum Api {
    Chat,
    Responses,
    Anthropic { version: String },
    Gemini,
}

struct Config {
    api: Api,
    credential: Credential,
    base_url: String,
    model: String,
    request: LlmRequestOptionsSection,
    probe: bool,
}

pub struct LlmService {
    #[cfg(test)]
    speech_test: Option<fixture::SpeechTest>,
    pub(crate) limits: RateLimits,
    name: &'static str,
    combinations: Vec<String>,
    config: Option<Arc<Config>>,
    model: DynModel<Completion>,
    stopped: Arc<AtomicBool>,
    lifecycle: Option<Box<dyn ModuleLifecycle>>,
}

impl LlmService {
    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn combinations(&self) -> &[String] {
        &self.combinations
    }

    pub fn from_model(name: &'static str, model: impl Into<DynModel<Completion>>) -> Self {
        Self {
            name,
            combinations: vec!["text".into(), "text_stream".into(), "text_tools".into()],
            config: None,
            model: model.into(),
            stopped: Arc::new(AtomicBool::new(false)),
            limits: RateLimits::default(),
            lifecycle: None,
            #[cfg(test)]
            speech_test: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_tool_calling(mut self, supported: bool) -> Self {
        if !supported {
            self.combinations.retain(|c| !c.ends_with("_tools"));
        }
        self
    }

    /// Lifecycle ownership is independent of the model transport (also useful for local models).
    pub fn with_lifecycle(mut self, lifecycle: Box<dyn ModuleLifecycle>) -> Self {
        self.lifecycle = Some(lifecycle);
        self
    }

    pub fn from_profile(
        id: &str,
        profile: &LlmProfileSection,
        provider: LlmProviderProfileRef<'_>,
    ) -> Result<Self> {
        ensure!(
            profile.kind == crate::config::LlmProfileKind::Chat,
            "LLM service requires a chat profile"
        );
        crate::config::validate_provider(
            &format!("deployment.providers.{}", profile.provider),
            provider,
        )?;
        crate::config::validate_profile(&format!("deployment.profiles.{id}"), profile, provider)?;
        let (name, api, reference, base_url, probe) = match provider {
            LlmProviderProfileRef::OpenAi(config) => {
                ensure!(cfg!(feature = "llm-openai"), "profile requires llm-openai");
                (
                    "openai",
                    match config.api_family {
                        OpenAiApiFamily::ChatCompletions => Api::Chat,
                        OpenAiApiFamily::Responses => Api::Responses,
                    },
                    &config.credential_env,
                    config.base_url.clone(),
                    config.health_probe_enabled,
                )
            }
            LlmProviderProfileRef::Anthropic(config) => {
                ensure!(
                    cfg!(feature = "llm-anthropic"),
                    "profile requires llm-anthropic"
                );
                (
                    "anthropic",
                    Api::Anthropic {
                        version: config.version.clone(),
                    },
                    &config.credential_env,
                    config.base_url.clone(),
                    config.health_probe_enabled,
                )
            }
            LlmProviderProfileRef::Gemini(config) => {
                ensure!(cfg!(feature = "llm-gemini"), "profile requires llm-gemini");
                (
                    "gemini",
                    Api::Gemini,
                    &config.credential_env,
                    config.base_url.clone(),
                    config.health_probe_enabled,
                )
            }
        };
        let config = Config {
            api,
            credential: Credential::resolve(reference).with_context(|| {
                format!("deployment.providers.{}.credential_env", profile.provider)
            })?,
            base_url,
            model: profile.model.clone(),
            request: profile.request.clone(),
            probe,
        };
        let model = build_model(&config, &profile.combinations)
            .with_context(|| format!("deployment.profiles.{id}.combinations"))?;
        Ok(Self {
            name,
            combinations: profile.combinations.clone(),
            config: Some(Arc::new(config)),
            model,
            stopped: Arc::new(AtomicBool::new(false)),
            limits: RateLimits::default(),
            lifecycle: None,
            #[cfg(test)]
            speech_test: None,
        })
    }

    pub(crate) fn check_credential(&self) -> Result<()> {
        if let Some(config) = &self.config {
            config.credential.check()?;
        }
        Ok(())
    }

    pub(crate) fn check_active(&self) -> Result<()> {
        Self::check_instance(&self.stopped, self.config.as_deref())
    }

    /// A client override cannot expand the deployment's grants or silently
    /// send a turn to another protocol, version or endpoint.
    pub(crate) fn check_binding(
        &self,
        binding: &crate::deployment::ModelBinding,
        mode: &str,
    ) -> Result<()> {
        ensure!(
            std::ptr::eq(binding.client.as_ref(), self),
            "model changed during the turn"
        );
        ensure!(
            binding.combinations.iter().any(|name| name == mode)
                && self.combinations.iter().any(|name| name == mode),
            "model combination is not bound to this turn"
        );
        #[cfg(test)]
        if binding.protocol == "in-process" {
            return Ok(());
        }
        let Some(config) = &self.config else {
            ensure!(
                !mode.starts_with("multimodal"),
                "native input requires a configured wire"
            );
            return Ok(());
        };
        let protocol_matches = match &config.api {
            Api::Chat => binding.protocol == "openai/v1/chat/completions",
            Api::Responses => binding.protocol == "openai/v1/responses",
            Api::Anthropic { version } => {
                binding.protocol.strip_prefix("anthropic/v1/messages@") == Some(version.as_str())
            }
            Api::Gemini => binding.protocol == "gemini/v1beta/generateContent",
        };
        ensure!(
            protocol_matches
                && config.model == binding.model
                && config.base_url == binding.endpoint
                && config.credential.reference == binding.credential_env
                && config.request.max_output_tokens == binding.max_output_tokens,
            "model transport does not match the turn binding"
        );
        Ok(())
    }

    fn check_instance(stopped: &AtomicBool, config: Option<&Config>) -> Result<()> {
        ensure!(!stopped.load(Ordering::Acquire), "model service is stopped");
        if let Some(config) = config {
            config.credential.check()?;
        }
        Ok(())
    }

    fn request_model(
        &self,
        request: &mut CompletionRequest,
        streaming: bool,
    ) -> Result<(&DynModel<Completion>, Step)> {
        use rig_core::message::{
            DocumentSourceKind, ImageMediaType, ToolResultContent, UserContent,
        };
        self.check_active()?;
        super::native::attach(
            request,
            self.config
                .as_ref()
                .is_some_and(|c| matches!(c.api, Api::Gemini)),
        )?;
        // Tool receipts are User messages in Rig. Replaying a receipt still
        // requires a tool combination even when this round advertises no tools.
        let mut tools = !request.tools.is_empty() || request.tool_choice.is_some();
        let mut media = false;
        for message in &request.chat_history {
            if let Message::User { content } = message {
                for part in content {
                    match part {
                        UserContent::Text(_) => (),
                        UserContent::Document(doc)
                            if doc.media_type
                                == Some(rig_core::message::DocumentMediaType::TXT)
                                && matches!(doc.data, DocumentSourceKind::String(_)) =>
                        {
                            ()
                        }
                        UserContent::ToolResult(result) => {
                            tools = true;
                            for part in &result.content {
                                if let ToolResultContent::Image(image) = part {
                                    ensure!(
                                        self.combinations.iter().any(|c| c == "tool_images"),
                                        "deployment profile lacks required combination tool_images"
                                    );
                                    ensure!(
                                        matches!(
                                            image.media_type,
                                            Some(
                                                ImageMediaType::JPEG
                                                    | ImageMediaType::PNG
                                                    | ImageMediaType::WEBP
                                            )
                                        ) && matches!(image.data, DocumentSourceKind::Base64(_)),
                                        "unsupported inline tool image"
                                    );
                                }
                            }
                        }
                        _ => media = true,
                    }
                }
            }
        }
        let required = match (media, tools, streaming) {
            (true, true, _) => "multimodal_tools",
            (true, false, true) => "multimodal_stream",
            (true, false, false) => "multimodal",
            (false, true, _) => "text_tools",
            (false, false, true) => "text_stream",
            (false, false, false) => "text",
        };
        ensure!(
            self.combinations.iter().any(|name| name == required),
            "deployment profile lacks required combination {required}"
        );
        if let Some(config) = &self.config {
            ensure!(
                request.model.is_none()
                    && request.additional_params.is_none()
                    && request.provider_options.is_empty()
                    && request.temperature.is_none()
                    && request.options.is_default()
                    && request.documents.is_empty()
                    && request.output_schema.is_none(),
                "controlled model request fields cannot be overridden"
            );
            if matches!(config.api, Api::Gemini) {
                use rig_core::providers::gemini::extension::{
                    GeminiExt, GeminiOptions, ResponseModality,
                };
                // GenerateContent is text-only on output, even for an audio prompt.
                request.provider_options.insert::<GeminiExt>(
                    &GeminiOptions::new().response_modalities([ResponseModality::Text]),
                )?;
            }
            let limit = u64::from(config.request.max_output_tokens);
            ensure!(
                request
                    .max_tokens
                    .is_none_or(|value| value > 0 && value <= limit),
                "model request token budget exceeded"
            );
            request.max_tokens = Some(request.max_tokens.unwrap_or(limit));
            request.temperature = Some(config.request.temperature as f64);
            request.options.top_p = config.request.top_p.map(f64::from);
            request.options.stop = config.request.stop_sequences.clone();
            request.output_schema = config
                .request
                .json_schema
                .clone()
                .map(|mut schema| {
                    // Rig reads the OpenAI response schema's name from its title.
                    if matches!(config.api, Api::Chat | Api::Responses) {
                        let object = schema
                            .as_object_mut()
                            .context("OpenAI response schema must be an object")?;
                        object.insert(
                            "title".into(),
                            Value::String(
                                config
                                    .request
                                    .json_schema_name
                                    .clone()
                                    .unwrap_or_else(|| "alia_response".into()),
                            ),
                        );
                    }
                    serde_json::from_value(schema).context("invalid response schema")
                })
                .transpose()?;
            let mut params = serde_json::Map::new();
            if let Some(value) = config.request.presence_penalty {
                params.insert("presence_penalty".into(), value.into());
            }
            if let Some(value) = config.request.frequency_penalty {
                params.insert("frequency_penalty".into(), value.into());
            }
            if config.request.json_mode && request.output_schema.is_none() {
                match config.api {
                    Api::Chat => {
                        params.insert(
                            "response_format".into(),
                            serde_json::json!({"type":"json_object"}),
                        );
                    }
                    Api::Responses => {
                        params
                            .entry("text")
                            .or_insert_with(|| serde_json::json!({}))
                            .as_object_mut()
                            .context("Responses text options must be an object")?
                            .insert("format".into(), serde_json::json!({"type":"json_object"}));
                    }
                    Api::Gemini => {
                        params.insert(
                            "generationConfig".into(),
                            serde_json::json!({"responseMimeType":"application/json"}),
                        );
                    }
                    Api::Anthropic { .. } => {
                        anyhow::bail!("Anthropic JSON output requires json_schema")
                    }
                }
            }
            request.additional_params = (!params.is_empty()).then_some(Value::Object(params));
        }
        request.record_telemetry_content = false;
        request.accept_unknown_finish_reasons = false;
        let bytes = serde_json::to_vec(&request)?.len();
        ensure!(
            bytes <= 4 * 1024 * 1024,
            "model request byte budget exceeded"
        );
        let step = Step::begin(self, required, bytes, request.tools.len())?;
        Ok((&self.model, step))
    }

    async fn completion(&self, mut request: CompletionRequest) -> Result<CompletionResponse> {
        crate::media::recheck().await?;
        let (model, mut step) = self.request_model(&mut request, false)?;
        let response = tokio::time::timeout_at(step.deadline(MODEL_TIMEOUT), model.call(request))
            .await
            .inspect_err(|_| step.timed_out())
            .context("model deadline exceeded")?
            .inspect_err(|error| observe_provider_error(&mut step, error))?;
        self.check_active()?;
        finish_step(&mut step, &response, false)?;
        Ok(response)
    }

    async fn completion_stream(
        &self,
        mut request: CompletionRequest,
    ) -> Result<(CompletionStream, Step)> {
        crate::media::recheck().await?;
        let (model, step) = self.request_model(&mut request, true)?;
        Ok((model.stream(request)?, step))
    }

    /// Only the authorized evidence verifier supplies these synthetic inputs.
    pub(crate) async fn synthetic_probe(&self, prompt: &str) -> Result<(String, Option<f64>)> {
        let response = self
            .completion(text_request(&[ChatMessage::new("user", prompt)])?)
            .await?;
        Ok((
            response.text(),
            response.usage.cost.as_ref().map(|cost| cost.total),
        ))
    }

    /// A stopped local instance has made no request. Changed credentials are
    /// intentionally excluded from this signal and always fail authorization.
    pub(crate) fn stopped_locally(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub async fn text(&self, messages: &[ChatMessage]) -> Result<String> {
        let response = self.completion(text_request(messages)?).await?;
        Ok(response.text())
    }

    pub async fn text_stream(&self, messages: &[ChatMessage]) -> Result<TextStream> {
        let (mut stream, mut step) = self.completion_stream(text_request(messages)?).await?;
        let deadline = step.deadline(MODEL_TIMEOUT);
        // The delivery supervisor may poll this stream long after admission.
        // Keep the same immutable instance guards through the final frame.
        let config = self.config.clone();
        let stopped = self.stopped.clone();
        Ok(Box::pin(async_stream::try_stream! {
            let mut bytes = 0usize;
            loop {
                Self::check_instance(&stopped, config.as_deref())?;
                let Some(item) = tokio::time::timeout_at(deadline, stream.next()).await.inspect_err(|_| step.timed_out()).context("model deadline exceeded")? else { break; };
                Self::check_instance(&stopped, config.as_deref())?;
                step.first_event();
                match item.inspect_err(|error| observe_provider_error(&mut step, error))? {
                    Item::Event(StreamEvent::Text { text, .. }) => {
                        if text.len() > MAX_TEXT_BYTES.saturating_sub(bytes) { Err(anyhow::anyhow!("model text byte budget exceeded"))?; }
                        bytes += text.len();
                        yield text;
                    }
                    Item::Event(StreamEvent::Start { kind: rig_core::streaming::PartKind::ToolCall, .. }) => Err(anyhow::anyhow!("text task returned a tool call"))?,
                    Item::Unknown(_) => Err(anyhow::anyhow!("unsupported provider stream event"))?,
                    _ => {}
                }
            }
            let response = tokio::time::timeout_at(deadline, stream.finish()).await.inspect_err(|_| step.timed_out()).context("model deadline exceeded")?.inspect_err(|error| observe_provider_error(&mut step, error))?;
            Self::check_instance(&stopped, config.as_deref())?;
            finish_step(&mut step, &response, false)?;
        }))
    }

    pub(crate) async fn stream_rig_turn(
        &self,
        request: CompletionRequest,
    ) -> Result<CompletionResponse> {
        let (mut stream, mut step) = self.completion_stream(request).await?;
        let deadline = step.deadline(MODEL_TIMEOUT);
        while let Some(item) = tokio::time::timeout_at(deadline, stream.next())
            .await
            .inspect_err(|_| step.timed_out())
            .context("model deadline exceeded")?
        {
            self.check_active()?;
            step.first_event();
            if matches!(
                item.inspect_err(|error| observe_provider_error(&mut step, error))?,
                Item::Unknown(_)
            ) {
                anyhow::bail!("unsupported provider stream event");
            }
        }
        let response = tokio::time::timeout_at(deadline, stream.finish())
            .await
            .inspect_err(|_| step.timed_out())
            .context("model deadline exceeded")?
            .inspect_err(|error| observe_provider_error(&mut step, error))?;
        self.check_active()?;
        finish_step(&mut step, &response, true)?;
        Ok(response)
    }

    /// A model step bound to the Interaction host that admitted the round.
    pub(crate) async fn generate_turn(
        &self,
        turn_request: crate::agent_runner::ModelTurnRequest,
    ) -> Result<crate::agent_runner::ModelTurnResponse> {
        use crate::agent_runner::{ModelTurnContinuity, ModelTurnResponse, RunnerMessage};
        use rig_core::message::UserContent;

        ensure!(
            !turn_request.messages.is_empty(),
            "tool run requires an initial prompt"
        );
        #[cfg(test)]
        if let Some(protocol) = &self.speech_test {
            return self.test_speech_turn(protocol, turn_request).await;
        }
        let mut history = Vec::with_capacity(turn_request.messages.len());
        for message in turn_request.messages {
            match message {
                RunnerMessage::System(content) => history.push(Message::system(content)),
                RunnerMessage::User(content) => history.push(Message::user(content)),
                RunnerMessage::Assistant {
                    text,
                    tool_calls,
                    continuity,
                } => {
                    if let Some(state) = continuity {
                        history.push((*state.native).clone());
                    } else {
                        ensure!(
                            tool_calls.is_empty(),
                            "tool calls require their original model response"
                        );
                        history.push(Message::assistant(text));
                    }
                }
                RunnerMessage::ToolResults(results) => {
                    let Some(Message::Assistant(assistant)) = history.last() else {
                        anyhow::bail!("tool results require the original assistant message");
                    };
                    ensure!(
                        !results.is_empty() && results.len() == assistant.tool_calls().count(),
                        "incomplete tool results batch"
                    );
                    let mut receipts = results
                        .into_iter()
                        .map(|entry| (entry.result.call_id.clone(), entry))
                        .collect::<std::collections::HashMap<_, _>>();
                    let mut parts = Vec::with_capacity(receipts.len());
                    for call in assistant.tool_calls() {
                        let entry = receipts
                            .remove(call.id.wire().as_ref())
                            .context("tool result does not match its call")?;
                        ensure!(
                            call.function.name.as_str() == entry.tool_name,
                            "tool result name mismatch"
                        );
                        ensure!(
                            entry.result.presentation.is_none()
                                || (entry.result.success && entry.origin.is_some()),
                            "native result lacks execution provenance"
                        );
                        let content =
                            presentation_to_rig_content(entry.result.model_presentation())?;
                        let result = if entry.result.success {
                            call.result(content)
                        } else {
                            call.error_result(content)
                        };
                        parts.push(UserContent::ToolResult(result));
                    }
                    history.push(Message::User { content: parts });
                }
            }
        }

        let mut request = CompletionRequest::new(Message::user("Continue."));
        request.chat_history = history;
        request.tools = turn_request
            .tools
            .iter()
            .map(to_rig_tool_definition)
            .collect::<Result<Vec<_>>>()?;
        request.tool_choice = turn_request
            .tool_choice
            .map(to_rig_tool_choice)
            .transpose()?;

        let response = self.stream_rig_turn(request).await?;
        Ok(ModelTurnResponse {
            audio: None,
            text: response.text(),
            tool_calls: response_tool_calls(&response),
            continuity: response.message().map(ModelTurnContinuity::new),
        })
    }

    pub async fn default_tool_choice(&self) -> Result<Option<crate::agent_runner::ToolChoice>> {
        use crate::agent_runner::ToolChoice;
        let Some(value) = self
            .config
            .as_ref()
            .and_then(|config| config.request.tool_choice.as_deref())
        else {
            return Ok(None);
        };
        Ok(Some(match value {
            "auto" => ToolChoice::Auto,
            "none" => ToolChoice::None,
            "required" | "any" => ToolChoice::Required,
            name => {
                crate::tools::entry::validate_tool_name(name)?;
                ToolChoice::Specific(vec![name.to_string()])
            }
        }))
    }
}

pub(crate) fn response_tool_calls(response: &CompletionResponse) -> Vec<ToolCall> {
    response
        .tool_calls()
        .map(|call| ToolCall {
            call_id: call.id.to_string(),
            tool_name: call.function.name.to_string(),
            arguments: Value::Object(call.function.arguments.clone()),
        })
        .collect()
}

pub(crate) fn to_rig_tool_choice(
    choice: crate::agent_runner::ToolChoice,
) -> Result<rig_core::message::ToolChoice> {
    use crate::agent_runner::ToolChoice;
    use rig_core::message::{ToolChoice as RigChoice, ToolName};
    Ok(match choice {
        ToolChoice::Auto => RigChoice::Auto,
        ToolChoice::None => RigChoice::None,
        ToolChoice::Required => RigChoice::Required,
        ToolChoice::Specific(names) => RigChoice::Specific {
            function_names: names
                .into_iter()
                .map(ToolName::new)
                .collect::<std::result::Result<Vec<_>, _>>()?,
        },
    })
}

pub(crate) fn to_rig_tool_definition(
    tool: &crate::providers::adapter::ToolDefinition,
) -> Result<rig_core::completion::ToolDefinition> {
    Ok(rig_core::completion::ToolDefinition::new(
        rig_core::message::ToolName::new(tool.name.clone())?,
        tool.description.clone(),
        tool.parameters.clone(),
    ))
}

pub(crate) fn presentation_to_rig_content(
    presentation: crate::tools::entry::ToolPresentation,
) -> Result<Vec<rig_core::message::ToolResultContent>> {
    use crate::tools::entry::ToolContentPart;
    use rig_core::message::{ImageMediaType, MimeType, ToolResultContent};

    let mut out = Vec::with_capacity(presentation.as_parts().len().max(1));
    for part in presentation.into_parts() {
        out.push(match part {
            ToolContentPart::Text { text } => ToolResultContent::text(text),
            ToolContentPart::Json { value } => ToolResultContent::json(value),
            ToolContentPart::ImageBase64 { data, mime_type } => {
                let media = ImageMediaType::from_mime_type(mime_type.as_str());
                ToolResultContent::image_base64(data, media, None)
            }
        });
    }
    if out.is_empty() {
        anyhow::bail!("empty native tool result");
    }
    Ok(out)
}

pub fn text_request(messages: &[ChatMessage]) -> Result<CompletionRequest> {
    // Domain user_id binds persisted source identity in this user's conversation.
    // It is not a provider author/tool name and never becomes native protocol metadata.
    let mut request = CompletionRequest::new(Message::user("Continue."));
    if !messages.is_empty() {
        request.chat_history = messages
            .iter()
            .map(|message| match message.role.as_str() {
                "system" => Ok(Message::system(&message.content)),
                "user" => Ok(Message::user(&message.content)),
                "assistant" => Ok(Message::assistant(&message.content)),
                _ => anyhow::bail!(
                    "domain conversation history cannot contain tool protocol messages"
                ),
            })
            .collect::<Result<_>>()?;
    }
    Ok(request)
}

fn observe_provider_error(step: &mut Step, error: &rig_core::ProviderError) {
    if error
        .provider_response_status()
        .is_some_and(|status| status.as_u16() == 429)
    {
        step.rate_limited();
    } else if error
        .provider_response_status()
        .is_some_and(|s| matches!(s.as_u16(), 408 | 504))
    {
        step.timed_out();
    }
}

fn finish_step(step: &mut Step, response: &CompletionResponse, allow_tools: bool) -> Result<()> {
    let proposals = response
        .choice
        .iter()
        .filter(|c| matches!(c, AssistantContent::ToolCall(_)))
        .count();
    let valid = validate_response(response).and_then(|()| {
        ensure!(
            allow_tools
                || (proposals == 0 && response.finish_reason() != Some(FinishReason::ToolCalls)),
            "text task returned a tool call"
        );
        Ok(())
    });
    let terminal = match response.finish_reason() {
        _ if response.aborted.is_some() => "cancelled",
        Some(FinishReason::Length) => "truncated",
        Some(FinishReason::ContentFilter) => "refused",
        _ if valid.is_err() => "failed",
        _ if proposals > 0 => "tool_proposal",
        _ => "completed",
    };
    step.finish(
        terminal,
        proposals,
        StepUsage {
            input_tokens: response.usage.input_tokens,
            cached_input_tokens: response.usage.cached_input_tokens,
            output_tokens: response.usage.output_tokens,
            cost_usd: response.usage.cost.as_ref().map(|cost| cost.total),
        },
    );
    valid
}

pub fn validate_response(response: &CompletionResponse) -> Result<()> {
    ensure!(
        response.error.is_none() && response.aborted.is_none(),
        "model response did not complete successfully"
    );
    ensure!(
        matches!(
            response.finish_reason(),
            Some(FinishReason::Stop | FinishReason::ToolCalls)
        ),
        "model response has no successful terminal"
    );
    let mut ids = std::collections::HashSet::new();
    let gemini = response.origin.api.as_str() == "gemini.generate_content";
    for content in &response.choice {
        ensure!(
            matches!(
                content,
                AssistantContent::Text(_)
                    | AssistantContent::Reasoning(_)
                    | AssistantContent::ToolCall(_)
            ),
            "unexpected model output part"
        );
        if gemini {
            // Rig would omit malformed signatures on replay. Stop before any
            // proposal leaves the model service, including parallel batches.
            use base64::{Engine, engine::general_purpose::STANDARD};
            let item = content
                .native_item()
                .context("missing native GenerateContent part")?;
            ensure!(
                item.get("inlineData").is_none() && item.get("fileData").is_none(),
                "unexpected media in text output"
            );
            if let Some(signature) = item.get("thoughtSignature") {
                ensure!(
                    signature
                        .as_str()
                        .is_some_and(|s| !s.is_empty() && STANDARD.decode(s).is_ok()),
                    "invalid model protocol signature"
                );
            }
            if let AssistantContent::ToolCall(call) = content {
                let model = &response.origin.model;
                let original = item
                    .get("functionCall")
                    .context("missing native function call")?;
                if let Some(id) = original.get("id") {
                    ensure!(
                        id.as_str() == Some(call.id.wire().as_ref()),
                        "changed model call identity"
                    );
                }
                if ids.is_empty()
                    && rig_core::providers::gemini::completion::requires_tool_call_id(model)
                    && model.trim_start_matches("models/").starts_with("gemini-")
                {
                    ensure!(
                        item.get("thoughtSignature").is_some(),
                        "missing model protocol signature"
                    );
                }
            }
        }
        if let AssistantContent::ToolCall(call) = content {
            ensure!(
                call.function.invalid_arguments.is_none(),
                "invalid tool arguments"
            );
            ensure!(
                !call.id.wire().trim().is_empty(),
                "empty tool call identity"
            );
            ensure!(ids.insert(call.id.wire()), "duplicate tool call identity");
            ensure!(!call.function.name.trim().is_empty(), "empty tool name");
        }
    }
    let text = response.text();
    // GenerateContent explicitly requests TEXT. Other text protocols can
    // deliberately return a blank text part, which P1 records as silence.
    // Reasoning alone and a tool terminal without calls are never answers.
    let text_terminal = response.finish_reason() == Some(FinishReason::Stop)
        && response
            .choice
            .iter()
            .any(|part| matches!(part, AssistantContent::Text(_)))
        && (!gemini || !text.trim().is_empty());
    ensure!(
        !ids.is_empty() || text_terminal,
        "model terminal lacks the requested text or tool calls"
    );
    ensure!(
        text.len() <= MAX_TEXT_BYTES,
        "model text byte budget exceeded"
    );
    Ok(())
}

#[cfg(any(
    feature = "llm-openai",
    feature = "llm-anthropic",
    feature = "llm-gemini"
))]
fn http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .timeout(MODEL_TIMEOUT)
        .build()?)
}

#[cfg(any(
    feature = "llm-openai",
    feature = "llm-anthropic",
    feature = "llm-gemini"
))]
fn build_model(config: &Config, combinations: &[String]) -> Result<DynModel<Completion>> {
    let url = reqwest::Url::parse(&config.base_url).context("invalid model endpoint")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "invalid model endpoint"
    );
    ensure!(
        !config.model.trim().is_empty() && config.request.max_output_tokens > 0,
        "invalid model profile"
    );
    // Protocol evidence and explicit declarations grant combinations. The
    // actual Rig wire can only veto them if replay would downgrade a part.
    let verify = |wire: &dyn rig_core::completion::ReplayTarget| -> Result<()> {
        let replay = wire.accepts(wire.model());
        if combinations
            .iter()
            .any(|name| name.starts_with("multimodal"))
        {
            use rig_core::{
                completion::Media,
                message::{Audio, AudioMediaType, DocumentSourceKind},
            };
            ensure!(
                matches!(config.api, Api::Gemini) && replay.user_images,
                "unverified native input protocol"
            );
            // Replay replaces an unsupported part with a text description.
            // Check the inline forms used by native::attach before accepting a profile.
            for format in [AudioMediaType::WAV, AudioMediaType::MP3] {
                let audio = Audio {
                    data: DocumentSourceKind::Base64(String::new()),
                    media_type: Some(format),
                };
                ensure!(
                    wire.encodes(wire.model(), Media::Audio(&audio)),
                    "adapter would discard user audio"
                );
            }
        }
        for name in combinations {
            match name.as_str() {
                "tool_images" => ensure!(
                    replay.tools && replay.tool_result_images,
                    "adapter would move or discard a tool image"
                ),
                "text_tools" | "multimodal_tools" => {
                    ensure!(replay.tools, "adapter would discard tools")
                }
                _ => (),
            }
        }
        Ok(())
    };
    let http = rig_reqwest::ReqwestClient::from(http_client()?);
    Ok(match &config.api {
        Api::Chat | Api::Responses => {
            let provider =
                rig_core::providers::openai::OpenAIConfig::new(config.credential.value.clone())
                    .with_base_url(config.base_url.clone())
                    .connect(http);
            match config.api {
                Api::Chat => {
                    let model = provider.chat(&config.model);
                    verify(&model.wire)?;
                    model.erase()
                }
                _ => {
                    let model = provider.responses(&config.model);
                    verify(&model.wire)?;
                    model.erase()
                }
            }
        }
        Api::Anthropic { version } => {
            let mut provider = rig_core::providers::anthropic::wire::AnthropicConfig::new(
                config.credential.value.clone(),
            )
            .with_base_url(config.base_url.clone());
            provider.version = version.clone();
            let model = provider.connect(http).completion(&config.model);
            verify(&model.wire)?;
            model.erase()
        }
        Api::Gemini => {
            let root = config
                .base_url
                .trim_end_matches('/')
                .strip_suffix("/v1beta")
                .unwrap_or(config.base_url.trim_end_matches('/'));
            let model =
                rig_core::providers::gemini::GeminiConfig::new(config.credential.value.clone())
                    .with_base_url(root)
                    .connect(http)
                    .completion(&config.model);
            verify(&model.wire)?;
            rig_core::driver::Model::new(
                super::native::DocumentWire {
                    inner: model.wire,
                    office: combinations.iter().any(|s| s == "office_documents"),
                },
                model.transport,
            )
            .erase()
        }
    })
}
#[cfg(not(any(
    feature = "llm-openai",
    feature = "llm-anthropic",
    feature = "llm-gemini"
)))]
fn build_model(_: &Config, _: &[String]) -> Result<DynModel<Completion>> {
    anyhow::bail!("no model transport enabled")
}

#[async_trait]
impl ModuleLifecycle for LlmService {
    fn name(&self) -> &'static str {
        self.name
    }
    async fn init(&mut self) -> Result<()> {
        if let Some(owner) = &mut self.lifecycle {
            owner.init().await?;
        }
        Ok(())
    }
    async fn start(&self) -> Result<()> {
        if let Some(owner) = &self.lifecycle {
            owner.start().await?;
        }
        self.stopped.store(false, Ordering::Release);
        Ok(())
    }
    async fn stop(&self) -> Result<()> {
        self.stopped.store(true, Ordering::Release);
        if let Some(owner) = &self.lifecycle {
            owner.stop().await?;
        }
        Ok(())
    }
    async fn health_check(&self) -> ModuleHealth {
        if self.stopped.load(Ordering::Acquire) {
            return ModuleHealth::Unhealthy("model service stopped".into());
        }
        let Some(config) = &self.config else {
            return match &self.lifecycle {
                Some(owner) => owner.health_check().await,
                None => ModuleHealth::Healthy,
            };
        };
        if config.credential.check().is_err() {
            return ModuleHealth::Unhealthy("model credential unavailable".into());
        }
        if !config.probe {
            return ModuleHealth::Degraded("live model probe disabled".into());
        }
        let health = probe(config).await;
        if self.check_active().is_err() {
            return ModuleHealth::Unhealthy("model instance no longer available".into());
        }
        health
    }
}

#[cfg(any(
    feature = "llm-openai",
    feature = "llm-anthropic",
    feature = "llm-gemini"
))]
async fn probe(config: &Config) -> ModuleHealth {
    let client = match http_client() {
        Ok(client) => client,
        Err(_) => return ModuleHealth::Degraded("model probe client unavailable".into()),
    };
    let endpoint = format!(
        "{}/models/{}",
        config.base_url.trim_end_matches('/'),
        config.model
    );
    let request = client.get(endpoint).timeout(Duration::from_secs(5));
    let request = if config.credential.value.is_empty() {
        request
    } else {
        match &config.api {
            Api::Chat | Api::Responses => request.bearer_auth(&config.credential.value),
            Api::Anthropic { version } => request
                .header("x-api-key", &config.credential.value)
                .header("anthropic-version", version),
            Api::Gemini => request.header("x-goog-api-key", &config.credential.value),
        }
    };
    match request.send().await {
        Ok(response) if response.status().is_success() => ModuleHealth::Healthy,
        Ok(_) => ModuleHealth::Degraded("model probe rejected".into()),
        Err(_) => ModuleHealth::Degraded("model probe request failed".into()),
    }
}
#[cfg(not(any(
    feature = "llm-openai",
    feature = "llm-anthropic",
    feature = "llm-gemini"
)))]
async fn probe(_: &Config) -> ModuleHealth {
    ModuleHealth::Unhealthy("no model transport enabled".into())
}

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests;

#[cfg(all(
    test,
    any(
        feature = "llm-openai",
        feature = "llm-anthropic",
        feature = "llm-gemini"
    )
))]
mod http_tests;
