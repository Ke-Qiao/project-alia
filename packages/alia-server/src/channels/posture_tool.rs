use std::sync::Arc;

use sea_orm::{DatabaseConnection, EntityTrait};

use crate::channels::{ChannelRegistry, posture};
use crate::entity::user;
use crate::providers::adapter::{ToolContext, ToolEntry, ToolResult};
use crate::tools::entry::AliaTool;

pub struct PostureReadTool {
    channels: Arc<ChannelRegistry>,
    db: DatabaseConnection,
}

impl PostureReadTool {
    async fn resolve_target(
        &self,
        args: &PostureArgs,
        ctx: &ToolContext,
    ) -> crate::error::Result<Arc<dyn crate::channels::ChannelAdapter>> {
        let account = user::Entity::find_by_id(ctx.user_id)
            .one(&self.db)
            .await?
            .filter(|account| account.status == "active")
            .ok_or(crate::error::AppError::Forbidden)?;
        posture::resolve_embedded_channel(
            &self.channels,
            ctx.user_id,
            account.role == "admin",
            args.channel_id.as_deref(),
        )
        .await
    }

    pub fn entry(
        channels: Arc<ChannelRegistry>,
        db: DatabaseConnection,
    ) -> anyhow::Result<Arc<ToolEntry>> {
        let entry = ToolEntry::from_tool(
            Self { channels, db },
            "component:embedded",
            "alia.embedded.PostureRead.v1",
            false,
            None,
        )?;
        Ok(entry
            .with_definitive_rejection(|result| !result.success)
            .with_routing_hints(
                [
                    "head posture",
                    "pitch",
                    "yaw",
                    "roll",
                    "头部姿态",
                    "俯仰",
                    "偏航",
                    "翻滚",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            ))
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PostureArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
}

#[async_trait::async_trait]
impl AliaTool for PostureReadTool {
    const NAME: &'static str = "device_posture_read";
    type Args = PostureArgs;
    fn description(&self) -> String {
        "Read measured head pitch, yaw and roll in degrees from the user's paired Pi. Sample time and freshness are included. No reading means posture is unknown.".into()
    }
    async fn check_target(&self, args: Self::Args, ctx: &ToolContext) -> anyhow::Result<()> {
        self.resolve_target(&args, ctx).await?;
        Ok(())
    }
    async fn call(&self, args: Self::Args, ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        let result = async {
            let channel = self.resolve_target(&args, ctx).await?;
            posture::read_posture(channel.as_ref()).await
        }
        .await;
        // Read failures are definite. Returning an adapter error would mark the
        // durable effect as having an unknown external outcome.
        let success = result.is_ok();
        let output = match result {
            Ok(posture) => serde_json::to_value(posture)?,
            Err(error) => serde_json::json!({ "error": error.to_string() }),
        };
        Ok(ToolResult {
            call_id: String::new(),
            success,
            output,
            display: None,
            presentation: None,
        })
    }
}
