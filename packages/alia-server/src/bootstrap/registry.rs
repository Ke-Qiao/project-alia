use crate::deployment::DeploymentManager;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use futures::{FutureExt, StreamExt};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::agent_runner::AgentRunner;
use crate::expression::ExpressionRuntime;
use crate::modules::platform::lifecycle::{ModuleHealth, ModuleLifecycle};
use crate::{
    modules::{
        interaction::{
            cache::CacheService, conversation::ConversationService, persona::PersonaService,
            skills::SkillRegistry,
        },
        platform::insights::InsightService,
    },
    providers::adapter::{
        EmbeddingAdapter, RuleEvaluator, SchedulerBackend, SttAdapter, ToolRegistry, TtsAdapter,
    },
};

/// Runtime module registry — read-only after construction, shared via Arc
pub struct ModuleRegistry {
    pub(crate) cleanup: Arc<crate::modules::platform::lifecycle::RuntimeCleanup>,
    pub(crate) health_gate: Mutex<()>,
    pub(crate) health_cancel: CancellationToken,
    // AI adapters
    pub runner: Arc<dyn AgentRunner>,
    pub deployment: Arc<DeploymentManager>,
    pub stt: Arc<dyn SttAdapter>,
    pub tts: Arc<dyn TtsAdapter>,
    pub embedding: Arc<dyn EmbeddingAdapter>,
    // Intelligence core
    pub conversation: Arc<ConversationService>,
    pub responses: Arc<crate::modules::interaction::response::ResponseCommitter>,
    pub memory: Arc<crate::modules::memory::MemoryService>,
    pub context: Arc<crate::modules::memory::context::ContextService>,
    pub companion: Arc<crate::modules::companion::CompanionService>,
    pub cache: Arc<CacheService>,
    pub skills: Arc<SkillRegistry>,
    pub persona: Arc<PersonaService>,
    pub insights: Arc<InsightService>,
    // Infrastructure
    pub rule_engine: Arc<dyn RuleEvaluator>,
    pub scheduler: Arc<dyn SchedulerBackend>,
    pub tools: Arc<dyn ToolRegistry>,
    pub expression: Arc<ExpressionRuntime>,
    pub delivery: Arc<crate::modules::delivery::DeliveryService>,
    // Custom extensions
    pub extensions: Vec<Arc<dyn ModuleLifecycle>>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ModuleSettingsApplyReport {
    pub module: String,
    pub applied: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ModuleRegistry {
    /// Request dependency-ordered cleanup; a deadline retains the cleanup owner.
    pub async fn shutdown(&self) -> anyhow::Result<()> {
        self.cleanup
            .start()
            .wait_until(self.cleanup.deadline())
            .await
    }

    /// Aggregate health check for GET /health endpoint
    pub async fn health(&self) -> HashMap<String, ModuleHealth> {
        let snapshot = self.deployment.snapshot();
        let mut modules: Vec<(&str, &dyn ModuleLifecycle)> = Vec::new();
        if let Ok(active) = &snapshot {
            for (name, binding) in [
                ("model.conversation", Some(&active.conversation)),
                ("model.memory_capture", active.memory_capture.as_ref()),
                ("model.maintenance", active.maintenance.as_ref()),
                ("model.insights", active.insights.as_ref()),
                ("model.cache_review", active.cache_review.as_ref()),
            ] {
                if let Some(binding) = binding {
                    modules.push((name, binding.client.as_ref()));
                }
            }
        }
        if self.stt.enabled() {
            modules.push(("stt", self.stt.as_ref()));
        }
        if self.tts.enabled() {
            modules.push(("tts", self.tts.as_ref()));
        }
        if self.embedding.enabled() {
            modules.push(("embedding", self.embedding.as_ref()));
        }
        modules.extend([
            ("harness", self.runner.as_ref() as &dyn ModuleLifecycle),
            ("conversation", self.conversation.as_ref()),
            ("memory", self.memory.as_ref()),
            ("cache", self.cache.as_ref()),
            ("skills", self.skills.as_ref()),
            ("persona", self.persona.as_ref()),
            ("insights", self.insights.as_ref()),
            ("rule_engine", self.rule_engine.as_ref()),
            ("scheduler", self.scheduler.as_ref()),
            ("tools", self.tools.as_ref()),
        ]);
        let mut result = aggregate_health(&modules, &self.health_gate, &self.health_cancel).await;
        if snapshot.is_err() {
            result.insert(
                "deployment".into(),
                ModuleHealth::Unhealthy("model deployment unavailable".into()),
            );
        }
        result
    }

    /// Apply runtime settings to modules that support hot reload.
    pub async fn apply_settings(
        &self,
        updates: &BTreeMap<String, Value>,
    ) -> Vec<ModuleSettingsApplyReport> {
        let modules: &[&dyn ModuleLifecycle] = &[
            self.runner.as_ref(),
            self.cache.as_ref(),
            self.skills.as_ref(),
            self.insights.as_ref(),
            self.rule_engine.as_ref(),
            self.tools.as_ref(),
        ];

        let mut reports = Vec::new();
        for module in modules {
            match module.apply_settings(updates).await {
                Ok(applied) if !applied.is_empty() => reports.push(ModuleSettingsApplyReport {
                    module: module.name().to_string(),
                    applied,
                    error: None,
                }),
                Ok(_) => {}
                Err(error) => reports.push(ModuleSettingsApplyReport {
                    module: module.name().to_string(),
                    applied: Vec::new(),
                    error: Some(error.to_string()),
                }),
            }
        }

        for extension in &self.extensions {
            match extension.apply_settings(updates).await {
                Ok(applied) if !applied.is_empty() => reports.push(ModuleSettingsApplyReport {
                    module: extension.name().to_string(),
                    applied,
                    error: None,
                }),
                Ok(_) => {}
                Err(error) => reports.push(ModuleSettingsApplyReport {
                    module: extension.name().to_string(),
                    applied: Vec::new(),
                    error: Some(error.to_string()),
                }),
            }
        }

        reports
    }
}

const HEALTH_BUDGET: Duration = Duration::from_secs(6);
const HEALTH_CONCURRENCY: usize = 8;

async fn aggregate_health(
    modules: &[(&str, &dyn ModuleLifecycle)],
    gate: &Mutex<()>,
    cancel: &CancellationToken,
) -> HashMap<String, ModuleHealth> {
    let deadline = tokio::time::Instant::now() + HEALTH_BUDGET;
    let all_degraded = |reason: &str| {
        modules
            .iter()
            .map(|(name, _)| (name.to_string(), ModuleHealth::Degraded(reason.to_string())))
            .collect()
    };
    if cancel.is_cancelled() {
        return all_degraded("server is stopping");
    }
    let Ok(_admission) = gate.try_lock() else {
        return all_degraded("health check already in progress");
    };

    let mut instances: Vec<(&dyn ModuleLifecycle, Vec<&str>)> = Vec::new();
    for (name, module) in modules {
        if let Some((_, names)) = instances.iter_mut().find(|(known, _)| {
            std::ptr::addr_eq(
                *known as *const dyn ModuleLifecycle,
                *module as *const dyn ModuleLifecycle,
            )
        }) {
            names.push(name);
        } else {
            instances.push((*module, vec![name]));
        }
    }
    // Borrowed futures stay owned by this request; timeout/drop never detaches probes.
    let mut pending = Vec::with_capacity(instances.len());
    for (module, names) in instances {
        pending.push(async move {
            let health = std::panic::AssertUnwindSafe(module.health_check())
                .catch_unwind()
                .await
                .unwrap_or_else(|_| ModuleHealth::Unhealthy("health check panicked".into()));
            (names, health)
        });
    }
    let checks = futures::stream::iter(pending).buffer_unordered(HEALTH_CONCURRENCY);
    tokio::pin!(checks);
    let mut results = HashMap::new();
    let remaining_reason = loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break "server is stopping",
            _ = tokio::time::sleep_until(deadline) => break "health check timed out after 6s",
            result = checks.next() => match result {
                Some((names, health)) => {
                    for name in names { results.insert(name.to_string(), health.clone()); }
                }
                None => return results,
            }
        }
    };
    for (name, _) in modules {
        results
            .entry(name.to_string())
            .or_insert_with(|| ModuleHealth::Degraded(remaining_reason.to_string()));
    }
    results
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
