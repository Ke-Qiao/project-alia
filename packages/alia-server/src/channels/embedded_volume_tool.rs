use std::sync::Arc;

use crate::channels::adapter::{ChannelAction, ChannelAdapter};
use crate::channels::posture;
use crate::channels::registry::ChannelRegistry;
use crate::providers::adapter::{ToolContext, ToolEntry, ToolResult};

pub struct EmbeddedVolumeTool {
    channels: Arc<ChannelRegistry>,
}

impl EmbeddedVolumeTool {
    pub fn new(channels: Arc<ChannelRegistry>) -> Self {
        Self { channels }
    }
}

impl EmbeddedVolumeTool {
    pub fn entry(self) -> anyhow::Result<Arc<ToolEntry>> {
        let revision = "alia.builtin.EmbeddedVolumeTool";
        ToolEntry::from_tool(
            self,
            "component:embedded".to_string(),
            revision,
            false,
            None,
        )
        .map(|entry| {
            entry.with_routing_hints(vec![
                "pi".to_string(),
                "raspberry".to_string(),
                "mic".to_string(),
                "microphone".to_string(),
                "microphone volume".to_string(),
                "capture volume".to_string(),
                "speaker".to_string(),
                "speaker volume".to_string(),
                "playback volume".to_string(),
                "audio volume".to_string(),
                "voice volume".to_string(),
                "set volume".to_string(),
                "adjust volume".to_string(),
                "louder".to_string(),
                "quieter".to_string(),
                "volume".to_string(),
                "麦克风".to_string(),
                "麦克風".to_string(),
                "麥克風".to_string(),
                "话筒".to_string(),
                "話筒".to_string(),
                "拾音".to_string(),
                "收音".to_string(),
                "输入音量".to_string(),
                "輸入音量".to_string(),
                "喇叭".to_string(),
                "扬声器".to_string(),
                "揚聲器".to_string(),
                "播放音量".to_string(),
                "音量".to_string(),
                "声音".to_string(),
                "聲音".to_string(),
                "语音".to_string(),
                "語音".to_string(),
                "设置音量".to_string(),
                "設定音量".to_string(),
                "调整音量".to_string(),
                "調整音量".to_string(),
                "调整".to_string(),
                "調整".to_string(),
                "调大".to_string(),
                "調大".to_string(),
                "调小".to_string(),
                "調小".to_string(),
                "放大".to_string(),
                "小声".to_string(),
                "小聲".to_string(),
            ])
        })
    }

    /// A device named by the model must belong to the caller even when the
    /// request came from another channel. Never guess from the global registry.
    async fn resolve_target(
        &self,
        args: &EmbeddedVolumeToolArgs,
        ctx: &ToolContext,
    ) -> anyhow::Result<Arc<dyn ChannelAdapter>> {
        if matches!(args.operation, VolumeOperation::Set) {
            anyhow::ensure!(
                args.capture_volume.is_some() || args.playback_volume.is_some(),
                "set operation requires capture_volume or playback_volume"
            );
        }
        let id = args
            .channel_id
            .as_deref()
            .or(ctx.channel_id.as_deref())
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("an explicit embedded channel is required"))?;
        let channel =
            posture::resolve_embedded_channel(&self.channels, ctx.user_id, false, Some(id))
                .await
                .map_err(|_| anyhow::anyhow!("embedded volume target unavailable"))?;
        // The account lookup can suspend while a channel is retired or replaced.
        anyhow::ensure!(
            !ctx.user_id.is_nil()
                && channel
                    .authenticated_owner()
                    .await
                    .is_ok_and(|owner| owner == ctx.user_id)
                && self
                    .channels
                    .get(id)
                    .await
                    .is_some_and(|current| Arc::ptr_eq(&current, &channel)),
            "embedded volume target unavailable"
        );
        Ok(channel)
    }

    pub async fn execute(
        &self,
        arguments: EmbeddedVolumeToolArgs,
        ctx: &ToolContext,
    ) -> anyhow::Result<ToolResult> {
        let operation = arguments.operation;
        let channel = self.resolve_target(&arguments, ctx).await?;
        let action = match operation {
            VolumeOperation::Get => ChannelAction {
                name: "get_volume".into(),
                params: serde_json::json!({}),
            },
            VolumeOperation::Set => ChannelAction {
                name: "set_volume".into(),
                params: serde_json::json!({"capture_volume":arguments.capture_volume,"playback_volume":arguments.playback_volume}),
            },
        };

        let output = channel.execute_action(action).await?;
        Ok(ToolResult {
            presentation: None,
            call_id: String::new(),
            success: true,
            display: Some(display_volume_result(operation, &output)),
            output,
        })
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmbeddedVolumeToolArgs {
    pub operation: VolumeOperation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[schemars(range(min = 0, max = 8))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_volume: Option<f64>,
    #[schemars(range(min = 0, max = 8))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playback_volume: Option<f64>,
}

#[async_trait::async_trait]
impl crate::tools::entry::AliaTool for EmbeddedVolumeTool {
    const NAME: &'static str = "embedded_volume_control";
    type Args = EmbeddedVolumeToolArgs;
    fn description(&self) -> String {
        "Get or set microphone capture volume and speaker playback volume for an alia-embedded channel. Use this when the user asks to make the Pi mic/speaker louder, quieter, or adjust voice/audio volume.".to_string()
    }
    async fn check_target(&self, args: Self::Args, ctx: &ToolContext) -> anyhow::Result<()> {
        self.resolve_target(&args, ctx).await.map(|_| ())
    }
    async fn call(&self, args: Self::Args, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        self.execute(args, ctx).await
    }
}

fn display_volume_result(operation: VolumeOperation, output: &serde_json::Value) -> String {
    let capture = output
        .get("capture_volume")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or_default();
    let playback = output
        .get("playback_volume")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or_default();
    match operation {
        VolumeOperation::Set => {
            format!("Updated embedded volume: mic {capture:.2}, speaker {playback:.2}")
        }
        _ => format!("Embedded volume: mic {capture:.2}, speaker {playback:.2}"),
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum VolumeOperation {
    Get,
    Set,
}

#[cfg(test)]
mod tests;
