use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::channels::adapter::ChannelEvent;

/// Internal event types
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", content = "payload")]
pub enum ServerEvent {
    // Channel pipeline events
    ChannelInput(ChannelEvent),

    // Device events
    DeviceOnline {
        device_id: String,
    },
    DeviceOffline {
        device_id: String,
        reason: String,
    },
    DeviceDiscovered {
        channel_id: String,
        endpoint: String,
        device_id: Option<String>,
        device_name: Option<String>,
        status: String,
        provisioning_mode: bool,
        bind_required: bool,
        capabilities: Vec<String>,
    },

    // Plugin events
    PluginEvent {
        plugin_name: String,
        event_type: String,
        data: serde_json::Value,
    },

    // Voice events
    VoiceStateChanged {
        state: String,
    },

    // Rule events
    RuleTriggered {
        rule_id: Uuid,
        rule_name: String,
        action: String,
    },

    // Insights events
    ConversationTurnCompleted {
        channel_id: String,
        user_id: String,
        user_uuid: Uuid,
        session_id: Uuid,
    },
    InsightStarted {
        phase: String,
        trigger: String,
    },
    InsightCompleted {
        phase: String,
        nodes_created: u32,
        nodes_updated: u32,
    },

    // Scheduler events
    TaskScheduled {
        task_id: Uuid,
        task_name: String,
        next_run: DateTime<Utc>,
    },
    TaskTriggered {
        task_id: Uuid,
        user_id: Uuid,
        task_name: String,
        trigger_source: String,
    },
    TaskCompleted {
        task_id: Uuid,
        task_name: String,
        success: bool,
        duration_ms: u64,
    },
    TaskFailed {
        task_id: Uuid,
        task_name: String,
        error: String,
        retry_count: u32,
    },

    // Tool events
    ToolCallStarted {
        call_id: String,
        tool_name: String,
        source: String,
    },
    ToolCallCompleted {
        call_id: String,
        tool_name: String,
        success: bool,
        duration_ms: u64,
    },
    ToolConfirmationRequired {
        call_id: String,
        tool_name: String,
        description: String,
        timeout_sec: u32,
    },

    // Sensor events
    SensorDataIngested {
        sensor_id: String,
        source: String,
        value: serde_json::Value,
    },

    // Streaming LLM events
    StreamChunk {
        conversation_id: Uuid,
        turn_id: Uuid,
        channel_id: String,
        user_id: String,
        chunk: String,
    },
    StreamEnd {
        conversation_id: Uuid,
        turn_id: Uuid,
        channel_id: String,
        user_id: String,
    },

    // Settings events
    SettingsChanged {
        keys: Vec<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_chunk_serializes_conversation_correlation() {
        let conversation_id = Uuid::new_v4();
        let turn_id = Uuid::new_v4();
        let event = ServerEvent::StreamChunk {
            conversation_id,
            turn_id,
            channel_id: "web".to_string(),
            user_id: "user-1".to_string(),
            chunk: "hello".to_string(),
        };

        let value = serde_json::to_value(event).expect("stream event should serialize");

        assert_eq!(value["type"], "StreamChunk");
        assert_eq!(
            value["payload"]["conversation_id"],
            serde_json::json!(conversation_id)
        );
        assert_eq!(value["payload"]["turn_id"], serde_json::json!(turn_id));
        assert_eq!(value["payload"]["channel_id"], "web");
        assert_eq!(value["payload"]["user_id"], "user-1");
        assert_eq!(value["payload"]["chunk"], "hello");
    }

    #[test]
    fn stream_end_serializes_conversation_correlation() {
        let conversation_id = Uuid::new_v4();
        let turn_id = Uuid::new_v4();
        let event = ServerEvent::StreamEnd {
            conversation_id,
            turn_id,
            channel_id: "web".to_string(),
            user_id: "user-1".to_string(),
        };

        let value = serde_json::to_value(event).expect("stream event should serialize");

        assert_eq!(value["type"], "StreamEnd");
        assert_eq!(
            value["payload"]["conversation_id"],
            serde_json::json!(conversation_id)
        );
        assert_eq!(value["payload"]["turn_id"], serde_json::json!(turn_id));
        assert_eq!(value["payload"]["channel_id"], "web");
        assert_eq!(value["payload"]["user_id"], "user-1");
    }
}

/// Event bus wrapping tokio broadcast channel
#[derive(Clone)]
pub struct EventBus {
    sender: broadcast::Sender<ServerEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity);
        Self { sender }
    }

    pub fn publish(&self, event: ServerEvent) {
        // No subscribers is normal, ignore the error
        let _ = self.sender.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.sender.subscribe()
    }
}
