use std::sync::atomic::{AtomicBool, Ordering};

use super::{AgentRunner, InteractionTurnHost, RunnerInput};
use crate::modules::platform::lifecycle::{ModuleHealth, ModuleLifecycle};
use anyhow::ensure;
use async_trait::async_trait;

pub struct RigAgentRunner {
    stopped: AtomicBool,
}

impl RigAgentRunner {
    pub fn new() -> Self {
        Self {
            stopped: AtomicBool::new(false),
        }
    }
}

impl Default for RigAgentRunner {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ModuleLifecycle for RigAgentRunner {
    fn name(&self) -> &'static str {
        "rig"
    }

    async fn start(&self) -> anyhow::Result<()> {
        self.stopped.store(false, Ordering::Release);
        Ok(())
    }

    async fn stop(&self) -> anyhow::Result<()> {
        self.stopped.store(true, Ordering::Release);
        Ok(())
    }

    async fn health_check(&self) -> ModuleHealth {
        if self.stopped.load(Ordering::Acquire) {
            return ModuleHealth::Unhealthy("agent runner stopped".into());
        }
        ModuleHealth::Healthy
    }
}

#[async_trait]
impl AgentRunner for RigAgentRunner {
    async fn run(
        &self,
        input: RunnerInput,
        host: &mut InteractionTurnHost<'_>,
    ) -> anyhow::Result<String> {
        ensure!(
            !self.stopped.load(Ordering::Acquire),
            "agent runner is stopped"
        );
        host.run_steps(input).await
    }
}
