use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::{Arc, RwLock as StdRwLock};

use async_trait::async_trait;
use futures::Stream;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::config::{LlmProfileKind, ServerConfig};
use crate::module::builder::apply_startup_settings_to_config;
use crate::module::factory;
use crate::module::lifecycle::{ModuleContext, ModuleHealth, ModuleLifecycle};
use crate::providers::adapter::{
    ChatMessage, LlmAdapter, LlmCapabilities, LlmChatCompletion, LlmResponse, ToolDefinition,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LlmRuntimeRole {
    Default,
    Minor,
    Major,
    TranscriptCorrection,
    MemoryCapture,
    SentenceExpression,
    AffectInference,
    InitiativeOpening,
}

impl LlmRuntimeRole {
    fn module_name(self) -> &'static str {
        match self {
            Self::Default => "llm.default.runtime",
            Self::Minor => "llm.minor.runtime",
            Self::Major => "llm.major.runtime",
            Self::TranscriptCorrection => "llm.transcript_correction.runtime",
            Self::MemoryCapture => "llm.memory_capture.runtime",
            Self::SentenceExpression => "llm.sentence_expression.runtime",
            Self::AffectInference => "llm.affect_inference.runtime",
            Self::InitiativeOpening => "llm.initiative_opening.runtime",
        }
    }
}

#[derive(Clone)]
struct LlmRuntimeRoute {
    profile: Option<String>,
    adapter: Option<Arc<dyn LlmAdapter>>,
}

impl LlmRuntimeRoute {
    fn configured(profile: impl Into<String>, adapter: Arc<dyn LlmAdapter>) -> Self {
        Self {
            profile: Some(profile.into()),
            adapter: Some(adapter),
        }
    }

    fn unavailable() -> Self {
        Self {
            profile: None,
            adapter: None,
        }
    }
}

#[derive(Clone)]
struct LlmRuntimeRoutingTable {
    routes: BTreeMap<LlmRuntimeRole, LlmRuntimeRoute>,
}

impl LlmRuntimeRoutingTable {
    fn route(&self, role: LlmRuntimeRole) -> LlmRuntimeRoute {
        self.routes
            .get(&role)
            .cloned()
            .unwrap_or_else(LlmRuntimeRoute::unavailable)
    }

    fn unique_adapters(&self) -> Vec<Arc<dyn LlmAdapter>> {
        let mut adapters = Vec::<Arc<dyn LlmAdapter>>::new();
        for route in self.routes.values() {
            let Some(adapter) = &route.adapter else {
                continue;
            };
            if !adapters.iter().any(|current| Arc::ptr_eq(current, adapter)) {
                adapters.push(adapter.clone());
            }
        }
        adapters
    }
}

pub struct InitialLlmRoutes {
    pub default: (String, Arc<dyn LlmAdapter>),
    pub minor: (String, Arc<dyn LlmAdapter>),
    pub major: (String, Arc<dyn LlmAdapter>),
    pub transcript_correction: Option<(String, Arc<dyn LlmAdapter>)>,
    pub memory_capture: Option<(String, Arc<dyn LlmAdapter>)>,
    pub sentence_expression: Option<(String, Arc<dyn LlmAdapter>)>,
    pub affect_inference: (String, Arc<dyn LlmAdapter>),
    pub initiative_opening: (String, Arc<dyn LlmAdapter>),
}

impl InitialLlmRoutes {
    fn into_table(self) -> LlmRuntimeRoutingTable {
        let mut routes = BTreeMap::from([
            (
                LlmRuntimeRole::Default,
                LlmRuntimeRoute::configured(self.default.0, self.default.1),
            ),
            (
                LlmRuntimeRole::Minor,
                LlmRuntimeRoute::configured(self.minor.0, self.minor.1),
            ),
            (
                LlmRuntimeRole::Major,
                LlmRuntimeRoute::configured(self.major.0, self.major.1),
            ),
            (
                LlmRuntimeRole::AffectInference,
                LlmRuntimeRoute::configured(self.affect_inference.0, self.affect_inference.1),
            ),
            (
                LlmRuntimeRole::InitiativeOpening,
                LlmRuntimeRoute::configured(self.initiative_opening.0, self.initiative_opening.1),
            ),
        ]);
        routes.insert(
            LlmRuntimeRole::TranscriptCorrection,
            optional_route(self.transcript_correction),
        );
        routes.insert(
            LlmRuntimeRole::MemoryCapture,
            optional_route(self.memory_capture),
        );
        routes.insert(
            LlmRuntimeRole::SentenceExpression,
            optional_route(self.sentence_expression),
        );
        LlmRuntimeRoutingTable { routes }
    }
}

fn optional_route(route: Option<(String, Arc<dyn LlmAdapter>)>) -> LlmRuntimeRoute {
    route.map_or_else(LlmRuntimeRoute::unavailable, |(profile, adapter)| {
        LlmRuntimeRoute::configured(profile, adapter)
    })
}

/// Shared, atomic LLM role table. New requests clone one route from the current
/// table while in-flight requests retain their previous adapter.
pub struct LlmRuntimeRouter {
    config: StdRwLock<ServerConfig>,
    context: ModuleContext,
    table: Arc<StdRwLock<Arc<LlmRuntimeRoutingTable>>>,
    update_lock: Mutex<()>,
}

impl LlmRuntimeRouter {
    pub fn new(config: ServerConfig, context: ModuleContext, initial: InitialLlmRoutes) -> Self {
        Self {
            config: StdRwLock::new(config),
            context,
            table: Arc::new(StdRwLock::new(Arc::new(initial.into_table()))),
            update_lock: Mutex::new(()),
        }
    }

    pub fn adapter(&self, role: LlmRuntimeRole) -> Arc<dyn LlmAdapter> {
        Arc::new(RuntimeLlmAdapter {
            role,
            table: self.table.clone(),
        })
    }

    pub async fn start_current(&self) -> anyhow::Result<()> {
        let table = self.current_table();
        start_adapters(&table.unique_adapters()).await
    }

    pub async fn stop_current(&self) {
        let table = self.current_table();
        for adapter in table.unique_adapters().into_iter().rev() {
            if let Err(error) = adapter.stop().await {
                tracing::warn!(module = adapter.name(), error = ?error, "runtime LLM stop failed");
            }
        }
    }

    pub async fn apply_settings(
        &self,
        updates: &BTreeMap<String, Value>,
    ) -> anyhow::Result<Vec<String>> {
        let consumed = updates
            .keys()
            .filter(|key| is_llm_runtime_setting(key))
            .cloned()
            .collect::<Vec<_>>();
        if consumed.is_empty() {
            return Ok(Vec::new());
        }

        let _guard = self.update_lock.lock().await;
        let mut candidate = self
            .config
            .read()
            .expect("LLM runtime config lock poisoned")
            .clone();
        apply_startup_settings_to_config(&mut candidate, updates);

        if updates.keys().any(|key| llm_routes_require_rebuild(key)) {
            let next = self.prepare_table(&candidate).await?;
            start_adapters(&next.unique_adapters()).await?;
            *self.table.write().expect("LLM runtime table lock poisoned") = Arc::new(next);
        }
        *self
            .config
            .write()
            .expect("LLM runtime config lock poisoned") = candidate;

        Ok(consumed)
    }

    fn current_table(&self) -> Arc<LlmRuntimeRoutingTable> {
        self.table
            .read()
            .expect("LLM runtime table lock poisoned")
            .clone()
    }

    async fn prepare_table(&self, config: &ServerConfig) -> anyhow::Result<LlmRuntimeRoutingTable> {
        let context = ModuleContext {
            config: Arc::new(config.clone()),
            ..self.context.clone()
        };
        let mut adapters = BTreeMap::<String, Arc<dyn LlmAdapter>>::new();
        let mut routes = BTreeMap::new();

        let minor = if config.policies.routing.minor_llm_enabled {
            self.build_route(config, &context, &mut adapters, &config.llm.roles.minor)
                .await?
        } else {
            LlmRuntimeRoute::unavailable()
        };
        routes.insert(LlmRuntimeRole::Minor, minor);

        let major = if config.policies.routing.major_llm_enabled {
            self.build_route(config, &context, &mut adapters, &config.llm.roles.major)
                .await?
        } else {
            LlmRuntimeRoute::unavailable()
        };
        routes.insert(LlmRuntimeRole::Major, major);

        routes.insert(
            LlmRuntimeRole::Default,
            self.build_route(config, &context, &mut adapters, &config.llm.roles.default)
                .await?,
        );
        routes.insert(
            LlmRuntimeRole::TranscriptCorrection,
            self.build_optional_route(
                config,
                &context,
                &mut adapters,
                config.llm.roles.transcript_correction.as_deref(),
            )
            .await?,
        );
        routes.insert(
            LlmRuntimeRole::MemoryCapture,
            self.build_optional_route(
                config,
                &context,
                &mut adapters,
                config.llm.roles.memory_capture.as_deref(),
            )
            .await?,
        );
        routes.insert(
            LlmRuntimeRole::SentenceExpression,
            self.build_optional_route(
                config,
                &context,
                &mut adapters,
                config.llm.roles.sentence_expression.as_deref(),
            )
            .await?,
        );

        let affect_profile = config
            .llm
            .roles
            .affect_inference
            .as_deref()
            .unwrap_or(&config.llm.roles.minor);
        routes.insert(
            LlmRuntimeRole::AffectInference,
            self.build_route(config, &context, &mut adapters, affect_profile)
                .await?,
        );
        let initiative_profile = config
            .llm
            .roles
            .initiative_opening
            .as_deref()
            .unwrap_or(&config.llm.roles.minor);
        routes.insert(
            LlmRuntimeRole::InitiativeOpening,
            self.build_route(config, &context, &mut adapters, initiative_profile)
                .await?,
        );

        Ok(LlmRuntimeRoutingTable { routes })
    }

    async fn build_optional_route(
        &self,
        config: &ServerConfig,
        context: &ModuleContext,
        adapters: &mut BTreeMap<String, Arc<dyn LlmAdapter>>,
        profile: Option<&str>,
    ) -> anyhow::Result<LlmRuntimeRoute> {
        match profile.map(str::trim).filter(|profile| !profile.is_empty()) {
            Some(profile) => self.build_route(config, context, adapters, profile).await,
            None => Ok(LlmRuntimeRoute::unavailable()),
        }
    }

    async fn build_route(
        &self,
        config: &ServerConfig,
        context: &ModuleContext,
        adapters: &mut BTreeMap<String, Arc<dyn LlmAdapter>>,
        profile: &str,
    ) -> anyhow::Result<LlmRuntimeRoute> {
        if let Some(adapter) = adapters.get(profile) {
            return Ok(LlmRuntimeRoute::configured(profile, adapter.clone()));
        }
        if profile != "noop" {
            let profile_config = config.profiles.llm_profile(profile)?;
            if profile_config.kind != LlmProfileKind::Chat {
                anyhow::bail!("LLM profile '{profile}' is not a chat profile");
            }
            config.llm_provider_profile(&profile_config.provider)?;
        }

        let mut adapter = factory::create_llm(config, profile)?;
        adapter.init(context).await?;
        let adapter: Arc<dyn LlmAdapter> = Arc::from(adapter);
        adapters.insert(profile.to_string(), adapter.clone());
        Ok(LlmRuntimeRoute::configured(profile, adapter))
    }
}

fn is_llm_runtime_setting(key: &str) -> bool {
    key.starts_with("core.llm.roles.")
        || key.starts_with("core.profiles.llm.")
        || key.starts_with("core.providers.llm.")
        || matches!(
            key,
            "core.policies.routing.minor_llm_enabled" | "core.policies.routing.major_llm_enabled"
        )
}

fn llm_routes_require_rebuild(key: &str) -> bool {
    key.starts_with("core.llm.roles.")
        || (key.starts_with("core.profiles.llm.")
            && (key.ends_with(".provider") || key.ends_with(".kind")))
        || matches!(
            key,
            "core.policies.routing.minor_llm_enabled" | "core.policies.routing.major_llm_enabled"
        )
}

async fn start_adapters(adapters: &[Arc<dyn LlmAdapter>]) -> anyhow::Result<()> {
    let mut started = Vec::<Arc<dyn LlmAdapter>>::new();
    for adapter in adapters {
        if let Err(error) = adapter.start().await {
            for current in started.into_iter().rev() {
                let _ = current.stop().await;
            }
            return Err(error);
        }
        started.push(adapter.clone());
    }
    Ok(())
}

struct RuntimeLlmAdapter {
    role: LlmRuntimeRole,
    table: Arc<StdRwLock<Arc<LlmRuntimeRoutingTable>>>,
}

impl RuntimeLlmAdapter {
    fn route(&self) -> LlmRuntimeRoute {
        self.table
            .read()
            .expect("LLM runtime table lock poisoned")
            .route(self.role)
    }

    fn adapter(&self) -> anyhow::Result<Arc<dyn LlmAdapter>> {
        self.route()
            .adapter
            .ok_or_else(|| anyhow::anyhow!("LLM role '{}' is not configured", self.name()))
    }
}

#[async_trait]
impl ModuleLifecycle for RuntimeLlmAdapter {
    fn name(&self) -> &'static str {
        self.role.module_name()
    }

    async fn health_check(&self) -> ModuleHealth {
        match self.route().adapter {
            Some(adapter) => adapter.health_check().await,
            None => ModuleHealth::Healthy,
        }
    }

    async fn apply_settings(
        &self,
        updates: &BTreeMap<String, Value>,
    ) -> anyhow::Result<Vec<String>> {
        match self.route().adapter {
            Some(adapter) => adapter.apply_settings(updates).await,
            None => Ok(Vec::new()),
        }
    }
}

#[async_trait]
impl LlmAdapter for RuntimeLlmAdapter {
    fn runtime_provider(&self) -> String {
        self.route().adapter.map_or_else(
            || "noop_llm".to_string(),
            |adapter| adapter.runtime_provider(),
        )
    }

    fn runtime_profile(&self) -> Option<String> {
        self.route().profile
    }

    fn is_available(&self) -> bool {
        self.route()
            .adapter
            .is_some_and(|adapter| adapter.is_available())
    }

    async fn llm_capabilities(&self) -> LlmCapabilities {
        match self.route().adapter {
            Some(adapter) => adapter.llm_capabilities().await,
            None => LlmCapabilities::minimal("noop_llm"),
        }
    }

    async fn chat(&self, messages: &[ChatMessage]) -> anyhow::Result<String> {
        self.adapter()?.chat(messages).await
    }

    async fn chat_completion(&self, messages: &[ChatMessage]) -> anyhow::Result<LlmChatCompletion> {
        self.adapter()?.chat_completion(messages).await
    }

    async fn chat_with_tools(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> anyhow::Result<LlmResponse> {
        self.adapter()?.chat_with_tools(messages, tools).await
    }

    async fn chat_stream_with_tools(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
    ) -> anyhow::Result<LlmResponse> {
        self.adapter()?
            .chat_stream_with_tools(messages, tools)
            .await
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
    ) -> anyhow::Result<Pin<Box<dyn Stream<Item = anyhow::Result<String>> + Send>>> {
        self.adapter()?.chat_stream(messages).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use futures::stream;
    use sea_orm::DatabaseConnection;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::event::EventBus;
    use crate::plugins::PluginStorageService;
    use crate::providers::sensor::{SensorRegistry, SensorRegistryConfig};
    use crate::registry::ArtifactRegistry;
    use crate::settings::SettingsRegistry;

    struct LabelLlm(&'static str);

    #[async_trait]
    impl ModuleLifecycle for LabelLlm {
        fn name(&self) -> &'static str {
            self.0
        }
    }

    #[async_trait]
    impl LlmAdapter for LabelLlm {
        async fn chat(&self, _messages: &[ChatMessage]) -> anyhow::Result<String> {
            Ok(self.0.to_string())
        }

        async fn chat_stream(
            &self,
            _messages: &[ChatMessage],
        ) -> anyhow::Result<Pin<Box<dyn Stream<Item = anyhow::Result<String>> + Send>>> {
            Ok(Box::pin(stream::once(async { Ok("stream".to_string()) })))
        }
    }

    #[tokio::test]
    async fn runtime_adapter_switches_new_requests_without_invalidating_old_routes() {
        let old: Arc<dyn LlmAdapter> = Arc::new(LabelLlm("old_provider"));
        let new: Arc<dyn LlmAdapter> = Arc::new(LabelLlm("new_provider"));
        let old_table = Arc::new(LlmRuntimeRoutingTable {
            routes: BTreeMap::from([(
                LlmRuntimeRole::Major,
                LlmRuntimeRoute::configured("major", old),
            )]),
        });
        let shared = Arc::new(StdRwLock::new(old_table.clone()));
        let runtime = RuntimeLlmAdapter {
            role: LlmRuntimeRole::Major,
            table: shared.clone(),
        };

        assert_eq!(runtime.chat(&[]).await.unwrap(), "old_provider");
        assert_eq!(runtime.runtime_profile().as_deref(), Some("major"));

        *shared.write().unwrap() = Arc::new(LlmRuntimeRoutingTable {
            routes: BTreeMap::from([(
                LlmRuntimeRole::Major,
                LlmRuntimeRoute::configured("major", new),
            )]),
        });

        assert_eq!(runtime.chat(&[]).await.unwrap(), "new_provider");
        assert_eq!(
            old_table
                .route(LlmRuntimeRole::Major)
                .adapter
                .unwrap()
                .name(),
            "old_provider"
        );
    }

    #[tokio::test]
    async fn runtime_router_rebuilds_a_chat_profile_for_a_new_provider() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let config = ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap();
        let db = DatabaseConnection::Disconnected;
        let context = ModuleContext {
            db: db.clone(),
            config: Arc::new(config.clone()),
            event_bus: EventBus::new(8),
            cancel_token: CancellationToken::new(),
            settings: SettingsRegistry::new(),
            artifacts: Arc::new(ArtifactRegistry::new(db.clone())),
            plugin_storage: Arc::new(PluginStorageService::new(db)),
            sensors: Arc::new(SensorRegistry::new(SensorRegistryConfig::default())),
            scheduler: None,
            conditions: None,
            actions: None,
            conversation: None,
            memory: None,
            llm: None,
            minor_llm: None,
            major_llm: None,
            transcript_correction_llm: None,
            memory_capture_llm: None,
            sentence_expression_llm: None,
            affect_inference_llm: None,
            embedding: None,
            cache: None,
            tools: None,
            expression: None,
        };
        let fake: Arc<dyn LlmAdapter> = Arc::new(LabelLlm("initial_provider"));
        let router = LlmRuntimeRouter::new(
            config,
            context,
            InitialLlmRoutes {
                default: ("major".to_string(), fake.clone()),
                minor: ("minor".to_string(), fake.clone()),
                major: ("major".to_string(), fake.clone()),
                transcript_correction: None,
                memory_capture: None,
                sentence_expression: None,
                affect_inference: ("affect_inference".to_string(), fake.clone()),
                initiative_opening: ("initiative_opening".to_string(), fake),
            },
        );
        let major = router.adapter(LlmRuntimeRole::Major);

        let invalid = BTreeMap::from([(
            "core.profiles.llm.major.provider".to_string(),
            serde_json::json!("missing-provider"),
        )]);
        assert!(router.apply_settings(&invalid).await.is_err());
        assert_eq!(major.runtime_provider(), "initial_provider");

        let updates = BTreeMap::from([
            (
                "core.profiles.llm.major.provider".to_string(),
                serde_json::json!("anthropic"),
            ),
            (
                "core.providers.llm.anthropic.api_key".to_string(),
                serde_json::json!("test-only-key"),
            ),
        ]);
        let applied = router.apply_settings(&updates).await.unwrap();

        assert_eq!(major.runtime_provider(), "anthropic");
        assert_eq!(major.runtime_profile().as_deref(), Some("major"));
        assert!(applied.contains(&"core.profiles.llm.major.provider".to_string()));
        assert!(applied.contains(&"core.providers.llm.anthropic.api_key".to_string()));
    }

    #[test]
    fn only_route_and_provider_selection_changes_require_rebuild() {
        assert!(llm_routes_require_rebuild("core.llm.roles.major"));
        assert!(llm_routes_require_rebuild(
            "core.profiles.llm.major.provider"
        ));
        assert!(!llm_routes_require_rebuild("core.profiles.llm.major.model"));
        assert!(!llm_routes_require_rebuild(
            "core.providers.llm.deepseek.api_key"
        ));
    }

    #[test]
    fn runtime_setting_filter_is_bounded_to_llm_configuration() {
        let consumed = BTreeSet::from([
            "core.llm.roles.major",
            "core.profiles.llm.major.provider",
            "core.providers.llm.deepseek.api_key",
        ]);
        for key in consumed {
            assert!(is_llm_runtime_setting(key));
        }
        assert!(!is_llm_runtime_setting(
            "core.providers.gpt_sovits.endpoint"
        ));
    }
}
