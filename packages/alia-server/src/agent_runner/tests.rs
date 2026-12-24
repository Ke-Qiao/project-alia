use super::*;
#[cfg(feature = "harness-rig")]
use crate::modules::platform::lifecycle::ModuleHealth;

/// A custom runner using only the public, provider-neutral port.
pub(crate) struct NeutralRunner;

impl ModuleLifecycle for NeutralRunner {
    fn name(&self) -> &'static str {
        "neutral-test"
    }
}

#[async_trait]
impl AgentRunner for NeutralRunner {
    async fn run(
        &self,
        input: RunnerInput,
        host: &mut InteractionTurnHost<'_>,
    ) -> anyhow::Result<String> {
        host.run_steps(input).await
    }
}

#[cfg(feature = "harness-rig")]
#[tokio::test]
async fn configured_runner_lifecycle() {
    assert!(!NoopAgentRunner.supports_tool_loop());
    let rig = RigAgentRunner::new();
    assert!(rig.supports_tool_loop());
    rig.stop().await.unwrap();
    assert!(matches!(
        rig.health_check().await,
        ModuleHealth::Unhealthy(_)
    ));
    rig.start().await.unwrap();
    assert!(matches!(rig.health_check().await, ModuleHealth::Healthy));
}
