use super::debug::{
    debug_component_llm_call, debug_component_text, debug_component_tool_selection,
};
use super::services::InteractionServices;
use super::streaming::{
    SentenceSpeechContext, stream_llm_response, stream_llm_response_with_sentence_tts,
};
use super::tools::{ToolSelection, run_turn};
use super::trace::AgentTrace;
use super::turn::{VoiceTurn, turn_is_interrupted};
use crate::channels::adapter::ChannelAdapter;
use crate::config::ToolsSection;
use crate::deployment::ModelBinding;
use crate::event::EventBus;
use crate::modules::delivery::transport::DeliveryTarget;
use crate::providers::adapter::{ChatMessage, ToolDefinition};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub(super) struct LlmExecutionOutcome {
    pub(super) text: String,
    pub(super) streamed: bool,
    pub(super) audio_streamed: bool,
    pub(super) used_tools: bool,
}

pub(super) fn allow_streaming_for_tools(
    tools: &[ToolDefinition],
    allow_streaming: bool,
    channel: &dyn ChannelAdapter,
) -> bool {
    allow_streaming && tools.is_empty() && channel.capabilities().streaming
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_llm_response(
    modules: &InteractionServices,
    llm: &ModelBinding,
    messages: Vec<ChatMessage>,
    tool_selection: ToolSelection,
    _session_id: Uuid,
    channel: &dyn ChannelAdapter,
    target: &DeliveryTarget,
    channel_id: &str,
    user_id: &str,
    event_bus: &EventBus,
    route: &'static str,
    audio_response: bool,
    allow_streaming: bool,
    tools_config: &ToolsSection,
    debug_output: bool,
    trace: &mut AgentTrace,
    turn: Option<&VoiceTurn>,
    sentence_speech_context: Option<SentenceSpeechContext>,
) -> anyhow::Result<LlmExecutionOutcome> {
    let admitted_turn = turn.ok_or_else(|| anyhow::anyhow!("model call has no user turn"))?;
    let available_tool_names = tool_selection
        .available_tools
        .iter()
        .map(|tool| tool.name.to_string())
        .collect::<Vec<_>>();
    let selected_tool_names = tool_selection
        .selected_tools
        .iter()
        .map(|tool| tool.name.to_string())
        .collect::<Vec<_>>();

    if !tool_selection.available_tools.is_empty()
        || !tool_selection.selected_tools.is_empty()
        || !tool_selection.preferred_tool_names.is_empty()
    {
        debug_component_tool_selection(
            debug_output,
            &tool_selection.available_tools,
            &tool_selection.selected_tools,
            &tool_selection.preferred_tool_names,
            Some((channel_id, user_id)),
        );
        trace
            .record(
                modules,
                "tool_selection",
                "tools",
                Some(route.to_string()),
                serde_json::json!({
                    "route": route,
                    "available_tools": available_tool_names.clone(),
                    "selected_tools": selected_tool_names.clone(),
                    "preferred_tools": tool_selection.preferred_tool_names.clone(),
                }),
            )
            .await;
    }

    let streamed =
        allow_streaming_for_tools(&tool_selection.selected_tools, allow_streaming, channel);
    let mode = if admitted_turn
        .speech
        .as_ref()
        .is_some_and(|plan| plan.output.native())
    {
        "native_audio"
    } else if streamed {
        "stream"
    } else if tool_selection.selected_tools.is_empty() {
        "chat"
    } else {
        "native"
    };
    debug_component_llm_call(
        debug_output,
        "llm",
        "call",
        route,
        &messages,
        Some((channel_id, user_id)),
    );
    trace.record(
        modules, "llm_call", "llm", Some(route.to_owned()),
        serde_json::json!({"route":route,"mode":mode,"messages":messages.len(),"audio_response":audio_response}),
    ).await;
    let consume: Option<crate::agent_runner::StreamDelivery<'_>> = if streamed {
        let tts_trace = super::streaming::TtsTraceContext::from_agent_trace(modules, trace);
        Some(Box::new(move |tokens| {
            Box::pin(async move {
                if audio_response {
                    stream_llm_response_with_sentence_tts(
                        modules,
                        channel,
                        target,
                        channel_id,
                        user_id,
                        event_bus,
                        tokens,
                        sentence_speech_context,
                        debug_output,
                        turn,
                        tts_trace,
                    )
                    .await
                } else {
                    let text = stream_llm_response(
                        modules,
                        channel,
                        target,
                        channel_id,
                        user_id,
                        event_bus,
                        tokens,
                        debug_output,
                        turn,
                    )
                    .await?;
                    Ok((text, false))
                }
            })
        }))
    } else {
        None
    };

    let outcome = Box::pin(run_turn(
        modules,
        llm,
        messages,
        tool_selection,
        consume,
        tools_config,
        debug_output,
        trace,
        admitted_turn,
    ))
    .await?;
    if !turn_is_interrupted(turn) {
        debug_component_text(
            debug_output,
            "llm",
            "result",
            &outcome.text,
            Some((channel_id, user_id)),
        );
    }
    trace.record(
        modules, "llm_result", "llm", Some(route.to_owned()),
        serde_json::json!({"route":route,"mode":mode, "response_chars":outcome.text.chars().count(),
            "used_tools":outcome.used_tools,"audio_streamed":outcome.audio_streamed,"interrupted":turn_is_interrupted(turn)}),
    ).await;
    Ok(LlmExecutionOutcome {
        text: outcome.text,
        streamed,
        audio_streamed: outcome.audio_streamed,
        used_tools: outcome.used_tools,
    })
}
