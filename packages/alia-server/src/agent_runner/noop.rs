use super::{AgentRunner, InteractionTurnHost, RunnerInput};
use crate::modules::platform::lifecycle::ModuleLifecycle;
use async_trait::async_trait;

pub struct NoopAgentRunner;

#[async_trait]
impl ModuleLifecycle for NoopAgentRunner {
    fn name(&self) -> &'static str {
        "noop"
    }
}

#[async_trait]
impl AgentRunner for NoopAgentRunner {
    fn supports_tool_loop(&self) -> bool {
        false
    }
    async fn run(&self, _: RunnerInput, _: &mut InteractionTurnHost<'_>) -> anyhow::Result<String> {
        anyhow::bail!("tool loop is disabled (noop)")
    }
}
