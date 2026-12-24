use crate::channels::adapter::ChannelAdapter;
use crate::providers::adapter::{ChatMessage, ToolCall, ToolDefinition, ToolResult};
use serde_json::Value;

pub(super) async fn log_channel_delivery_failure(
    channel: &dyn ChannelAdapter,
    error: anyhow::Error,
) {
    let channel_type = channel.channel_type();
    let channel_id = channel.channel_id().to_string();

    tracing::warn!(
        channel_type,
        channel_id = %channel_id,
        error = %error,
        "channel delivery failed; keeping channel enabled"
    );
    tracing::debug!(
        channel_type,
        channel_id = %channel_id,
        error = ?error,
        "channel delivery failure details"
    );
}

pub(super) fn debug_component(
    enabled: bool,
    component: &'static str,
    event: &'static str,
    channel: Option<(&str, &str)>,
) {
    if !enabled {
        return;
    }

    match channel {
        Some((channel_id, user_id)) => tracing::info!(
            target: "alia_server::debug_output",
            component,
            event,
            channel_id,
            user_id,
            "component event"
        ),
        None => tracing::info!(
            target: "alia_server::debug_output",
            component,
            event,
            "component event"
        ),
    }
}

pub(super) fn debug_component_text(
    enabled: bool,
    component: &'static str,
    event: &'static str,
    content: &str,
    channel: Option<(&str, &str)>,
) {
    if !enabled {
        tracing::debug!(
            target: "alia_server::debug_output",
            component,
            event,
            chars = content.chars().count(),
            "component text"
        );
        return;
    }

    match channel {
        Some((channel_id, user_id)) => tracing::info!(
            target: "alia_server::debug_output",
            component,
            event,
            channel_id,
            user_id,
            chars = content.chars().count(),
            "component text"
        ),
        None => tracing::info!(
            target: "alia_server::debug_output",
            component,
            event,
            chars = content.chars().count(),
            "component text"
        ),
    }
}

pub(super) fn debug_component_json(
    enabled: bool,
    component: &'static str,
    event: &'static str,
    payload: &Value,
    channel: Option<(&str, &str)>,
) {
    if !enabled {
        tracing::debug!(
            target: "alia_server::debug_output",
            component,
            event,
            fields = payload.as_object().map_or(0, |object| object.len()),
            "component json"
        );
        return;
    }

    match channel {
        Some((channel_id, user_id)) => tracing::info!(
            target: "alia_server::debug_output",
            component,
            event,
            channel_id,
            user_id,
            fields = payload.as_object().map_or(0, |object| object.len()),
            "component json"
        ),
        None => tracing::info!(
            target: "alia_server::debug_output",
            component,
            event,
            fields = payload.as_object().map_or(0, |object| object.len()),
            "component json"
        ),
    }
}

pub(super) fn debug_component_audio(
    enabled: bool,
    component: &'static str,
    event: &'static str,
    bytes: usize,
    channel: Option<(&str, &str)>,
) {
    if !enabled {
        tracing::debug!(
            target: "alia_server::debug_output",
            component,
            event,
            bytes,
            "component audio"
        );
        return;
    }

    match channel {
        Some((channel_id, user_id)) => tracing::info!(
            target: "alia_server::debug_output",
            component,
            event,
            channel_id,
            user_id,
            bytes,
            "component audio"
        ),
        None => tracing::info!(
            target: "alia_server::debug_output",
            component,
            event,
            bytes,
            "component audio"
        ),
    }
}

pub(super) fn debug_component_llm_call(
    enabled: bool,
    component: &'static str,
    event: &'static str,
    route: &'static str,
    messages: &[ChatMessage],
    channel: Option<(&str, &str)>,
) {
    if !enabled {
        tracing::debug!(
            target: "alia_server::debug_output",
            component,
            event,
            route,
            messages = messages.len(),
            "component LLM call"
        );
        return;
    }

    match channel {
        Some((channel_id, user_id)) => tracing::info!(
            target: "alia_server::debug_output",
            component,
            event,
            route,
            channel_id,
            user_id,
            messages = messages.len(),
            "component LLM call"
        ),
        None => tracing::info!(
            target: "alia_server::debug_output",
            component,
            event,
            route,
            messages = messages.len(),
            "component LLM call"
        ),
    }
}

pub(super) fn debug_component_tool_selection(
    enabled: bool,
    available_tools: &[ToolDefinition],
    selected_tools: &[ToolDefinition],
    preferred_tool_names: &[String],
    channel: Option<(&str, &str)>,
) {
    let available_tools = available_tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let selected_tools = selected_tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let preferred_tools = preferred_tool_names.join(",");

    if !enabled {
        tracing::debug!(
            target: "alia_server::debug_output",
            component = "tools",
            event = "selection",
            available_tools,
            selected_tools,
            preferred_tools,
            "component tool selection"
        );
        return;
    }

    match channel {
        Some((channel_id, user_id)) => tracing::info!(
            target: "alia_server::debug_output",
            component = "tools",
            event = "selection",
            channel_id,
            user_id,
            available_tools,
            selected_tools,
            preferred_tools,
            "component tool selection"
        ),
        None => tracing::info!(
            target: "alia_server::debug_output",
            component = "tools",
            event = "selection",
            available_tools,
            selected_tools,
            preferred_tools,
            "component tool selection"
        ),
    }
}

pub(super) fn debug_component_tool_calls(
    enabled: bool,
    depth: u32,
    calls: &[ToolCall],
    channel: Option<(&str, &str)>,
) {
    if !enabled {
        tracing::debug!(
            target: "alia_server::debug_output",
            component = "tools",
            event = "calls",
            depth,
            calls = %calls.iter().map(|call| call.tool_name.as_str()).collect::<Vec<_>>().join(","),
            "component tool calls"
        );
        return;
    }

    match channel {
        Some((channel_id, user_id)) => tracing::info!(
            target: "alia_server::debug_output",
            component = "tools",
            event = "calls",
            channel_id,
            user_id,
            depth,
            calls = %calls.iter().map(|call| call.tool_name.as_str()).collect::<Vec<_>>().join(","),
            "component tool calls"
        ),
        None => tracing::info!(
            target: "alia_server::debug_output",
            component = "tools",
            event = "calls",
            depth,
            calls = %calls.iter().map(|call| call.tool_name.as_str()).collect::<Vec<_>>().join(","),
            "component tool calls"
        ),
    }
}

pub(super) fn debug_component_tool_result(
    enabled: bool,
    tool_name: &str,
    result: &ToolResult,
    channel: Option<(&str, &str)>,
) {
    if !enabled {
        tracing::debug!(
            target: "alia_server::debug_output",
            component = "tools",
            event = "result",
            tool = tool_name,
            success = result.success,
            "component tool result"
        );
        return;
    }

    match channel {
        Some((channel_id, user_id)) => tracing::info!(
            target: "alia_server::debug_output",
            component = "tools",
            event = "result",
            channel_id,
            user_id,
            tool = tool_name,
            success = result.success,
            "component tool result"
        ),
        None => tracing::info!(
            target: "alia_server::debug_output",
            component = "tools",
            event = "result",
            tool = tool_name,
            success = result.success,
            "component tool result"
        ),
    }
}

pub(super) fn debug_component_stream_chunk(
    enabled: bool,
    chunk: &str,
    channel: Option<(&str, &str)>,
) {
    if !enabled {
        tracing::debug!(
            target: "alia_server::debug_output",
            component = "llm",
            event = "stream_chunk",
            chars = chunk.chars().count(),
            "component stream chunk"
        );
        return;
    }

    match channel {
        Some((channel_id, user_id)) => tracing::debug!(
            target: "alia_server::debug_output",
            component = "llm",
            event = "stream_chunk",
            channel_id,
            user_id,
            chars = chunk.chars().count(),
            "component stream chunk"
        ),
        None => tracing::debug!(
            target: "alia_server::debug_output",
            component = "llm",
            event = "stream_chunk",
            chars = chunk.chars().count(),
            "component stream chunk"
        ),
    }
}
