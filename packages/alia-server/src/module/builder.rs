use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use sea_orm::DatabaseConnection;
use serde_json::Value;
use tokio::sync::RwLock;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use crate::affective_shadow::AffectiveShadowService;
use crate::auth::JwtKeys;
use crate::channels::{ChannelAdapter, ChannelRegistry, PipelinePolicies, spawn_pipeline};
use crate::config::{LlmProfileKind, LlmProviderProfileSection, OpenAiApiFamily};
use crate::config::{MemorySection, ServerConfig};
use crate::event::EventBus;
use crate::expression::ExpressionRuntime;
use crate::initiative::{
    InitiativeOpeningGenerator, LlmInitiativeOpeningGenerator, ServerInitiativeVoiceDispatcher,
};
use crate::module::factory;
use crate::module::lifecycle::{ModuleContext, ModuleHealth, ModuleLifecycle};
use crate::module::llm_runtime::{InitialLlmRoutes, LlmRuntimeRole, LlmRuntimeRouter};
use crate::module::registry::ModuleRegistry;
use crate::plugins::PluginStorageService;
#[cfg(feature = "plugin-home-assistant")]
use crate::plugins::home_assistant::HomeAssistantPlugin;
use crate::proactive::{ProactiveCheckActionExecutor, ProactiveService};
use crate::providers::adapter::{
    CacheBackend, ConversationBackend, EmbeddingAdapter, LlmAdapter, MemoryBackend,
    PersonaProvider, SchedulerBackend, SttAdapter, ToolRegistry, TtsAdapter,
};
use crate::providers::memory::NoopMemory;
use crate::providers::sensor::{SensorRegistry, SensorRegistryConfig};
use crate::registry::ArtifactRegistry;
use crate::scheduler::ConditionRegistry;
use crate::scheduler::action::{
    ActionRegistry, EmitEventActionExecutor, LogActionExecutor, NoopActionExecutor,
    ToolCallActionExecutor,
};
use crate::scheduler::evaluators::{
    EventFieldConditionEvaluator, EventPatternConditionEvaluator, SensorConditionEvaluator,
    TimeRangeConditionEvaluator,
};
use crate::settings::SettingsRegistry;
use crate::settings::values::{
    bool_setting, f32_setting, optional_string_setting, string_setting, u64_setting, usize_setting,
};
use crate::state::AppState;
use crate::text_affect_inference::{LlmTextAffectInference, TextAffectInference};

pub(crate) fn apply_startup_settings_to_config(
    config: &mut ServerConfig,
    settings: &BTreeMap<String, Value>,
) {
    if let Some(value) = string_setting(settings, "core.modules.stt") {
        config.modules.stt = value;
    }
    if let Some(value) = string_setting(settings, "core.modules.tts") {
        config.modules.tts = value;
    }

    if let Some(value) = string_setting(settings, "core.llm.roles.minor") {
        config.llm.roles.minor = value;
    }
    if let Some(value) = string_setting(settings, "core.llm.roles.major") {
        config.llm.roles.major = value;
    }
    if let Some(value) = string_setting(settings, "core.llm.roles.default") {
        config.llm.roles.default = value;
    }
    if let Some(value) = string_setting(settings, "core.llm.roles.embedding") {
        config.llm.roles.embedding = value;
    }
    if let Some(value) = optional_string_setting(settings, "core.llm.roles.transcript_correction") {
        config.llm.roles.transcript_correction = value;
    }
    if let Some(value) = optional_string_setting(settings, "core.llm.roles.memory_capture") {
        config.llm.roles.memory_capture = value;
    }
    if let Some(value) = optional_string_setting(settings, "core.llm.roles.sentence_expression") {
        config.llm.roles.sentence_expression = value;
    }
    if let Some(value) = optional_string_setting(settings, "core.llm.roles.affect_inference") {
        config.llm.roles.affect_inference = value;
    }
    if let Some(value) = optional_string_setting(settings, "core.llm.roles.initiative_opening") {
        config.llm.roles.initiative_opening = value;
    }

    if let Some(value) = u64_setting(settings, "core.policies.routing.timeout_sec") {
        config.policies.routing.timeout_sec = value;
    }
    if let Some(value) = bool_setting(settings, "core.policies.routing.minor_llm_enabled") {
        config.policies.routing.minor_llm_enabled = value;
    }
    if let Some(value) = bool_setting(settings, "core.policies.routing.major_llm_enabled") {
        config.policies.routing.major_llm_enabled = value;
    }
    if let Some(value) = bool_setting(settings, "core.policies.memory.enabled") {
        config.policies.memory.enabled = value;
    }
    if let Some(value) = string_setting(settings, "core.policies.memory.active_embedding_profile") {
        config.policies.memory.active_embedding_profile = value;
    }
    if let Some(value) = u64_setting(settings, "core.policies.memory.graph_depth") {
        config.policies.memory.graph_depth = (value as u32).clamp(1, 4);
    }
    if let Some(value) = bool_setting(settings, "core.policies.memory.consolidation_enabled") {
        config.policies.memory.consolidation_enabled = value;
    }

    for (provider_id, provider) in &mut config.providers.llm {
        let prefix = format!("core.providers.llm.{provider_id}");
        match provider {
            LlmProviderProfileSection::OpenAi(openai) => {
                if !openai.api_key_from_env
                    && let Some(value) = string_setting(settings, &format!("{prefix}.api_key"))
                {
                    openai.api_key = value;
                }
                if let Some(value) = string_setting(settings, &format!("{prefix}.base_url")) {
                    openai.base_url = value;
                }
                if let Some(value) = string_setting(settings, &format!("{prefix}.api_family")) {
                    openai.api_family = match value.as_str() {
                        "responses" => OpenAiApiFamily::Responses,
                        _ => OpenAiApiFamily::ChatCompletions,
                    };
                }
                if let Some(value) =
                    bool_setting(settings, &format!("{prefix}.health_probe_enabled"))
                {
                    openai.health_probe_enabled = value;
                }
            }
            LlmProviderProfileSection::Anthropic(anthropic) => {
                if let Some(value) = string_setting(settings, &format!("{prefix}.api_key")) {
                    anthropic.api_key = value;
                }
                if let Some(value) = string_setting(settings, &format!("{prefix}.base_url")) {
                    anthropic.base_url = value;
                }
                if let Some(value) = string_setting(settings, &format!("{prefix}.version")) {
                    anthropic.version = value;
                }
                if let Some(value) =
                    bool_setting(settings, &format!("{prefix}.health_probe_enabled"))
                {
                    anthropic.health_probe_enabled = value;
                }
            }
            LlmProviderProfileSection::Gemini(gemini) => {
                if let Some(value) = string_setting(settings, &format!("{prefix}.api_key")) {
                    gemini.api_key = value;
                }
                if let Some(value) = string_setting(settings, &format!("{prefix}.base_url")) {
                    gemini.base_url = value;
                }
                if let Some(value) =
                    bool_setting(settings, &format!("{prefix}.health_probe_enabled"))
                {
                    gemini.health_probe_enabled = value;
                }
            }
            LlmProviderProfileSection::Noop => {}
        }
    }

    for (profile_id, profile) in &mut config.profiles.llm {
        let prefix = format!("core.profiles.llm.{profile_id}");
        if let Some(value) = string_setting(settings, &format!("{prefix}.provider")) {
            profile.provider = value;
        }
        if let Some(value) = string_setting(settings, &format!("{prefix}.kind")) {
            profile.kind = match value.as_str() {
                "chat" => LlmProfileKind::Chat,
                "embedding" => LlmProfileKind::Embedding,
                _ => profile.kind,
            };
        }
        if let Some(value) = string_setting(settings, &format!("{prefix}.model")) {
            profile.model = value;
        }
        let dimensions_key = format!("{prefix}.dimensions");
        if settings.get(&dimensions_key).is_some_and(Value::is_null) {
            profile.dimensions = None;
        } else if let Some(value) = usize_setting(settings, &dimensions_key) {
            profile.dimensions = Some(value);
        }
        if let Some(value) = f32_setting(settings, &format!("{prefix}.temperature")) {
            profile.request.temperature = value;
        }
        if let Some(value) = u64_setting(settings, &format!("{prefix}.max_output_tokens")) {
            profile.request.max_output_tokens = value.min(u32::MAX as u64) as u32;
        }
        let top_p_key = format!("{prefix}.top_p");
        if settings.get(&top_p_key).is_some_and(Value::is_null) {
            profile.request.top_p = None;
        } else if let Some(value) = f32_setting(settings, &top_p_key) {
            profile.request.top_p = Some(value);
        }
    }
}

pub struct ServerBuilder {
    config: Arc<ServerConfig>,
    db: DatabaseConnection,
    event_bus: EventBus,
    cancel_token: CancellationToken,

    // Channel adapters (multi-instance)
    channels: Vec<Box<dyn ChannelAdapter>>,

    // Provider override slots (None = use config selection). Core domain
    // systems such as memory are built in below, not selected through slots.
    minor_llm: Option<Box<dyn LlmAdapter>>,
    major_llm: Option<Box<dyn LlmAdapter>>,
    transcript_correction_llm: Option<Box<dyn LlmAdapter>>,
    memory_capture_llm: Option<Box<dyn LlmAdapter>>,
    sentence_expression_llm: Option<Box<dyn LlmAdapter>>,
    affect_inference_llm: Option<Box<dyn LlmAdapter>>,
    initiative_opening_llm: Option<Box<dyn LlmAdapter>>,
    stt: Option<Box<dyn SttAdapter>>,
    tts: Option<Box<dyn TtsAdapter>>,
    embedding: Option<Box<dyn EmbeddingAdapter>>,

    extensions: Vec<Box<dyn ModuleLifecycle>>,
}

impl ServerBuilder {
    pub fn new(
        config: Arc<ServerConfig>,
        db: DatabaseConnection,
        event_bus: EventBus,
        cancel_token: CancellationToken,
    ) -> Self {
        Self {
            config,
            db,
            event_bus,
            cancel_token,
            channels: Vec::new(),
            minor_llm: None,
            major_llm: None,
            transcript_correction_llm: None,
            memory_capture_llm: None,
            sentence_expression_llm: None,
            affect_inference_llm: None,
            initiative_opening_llm: None,
            stt: None,
            tts: None,
            embedding: None,
            extensions: Vec::new(),
        }
    }

    pub fn with_llm(mut self, llm: impl LlmAdapter + 'static) -> Self {
        self.major_llm = Some(Box::new(llm));
        self
    }

    pub fn with_minor_llm(mut self, llm: impl LlmAdapter + 'static) -> Self {
        self.minor_llm = Some(Box::new(llm));
        self
    }

    pub fn with_major_llm(mut self, llm: impl LlmAdapter + 'static) -> Self {
        self.major_llm = Some(Box::new(llm));
        self
    }

    pub fn with_transcript_correction_llm(mut self, llm: impl LlmAdapter + 'static) -> Self {
        self.transcript_correction_llm = Some(Box::new(llm));
        self
    }

    pub fn with_memory_capture_llm(mut self, llm: impl LlmAdapter + 'static) -> Self {
        self.memory_capture_llm = Some(Box::new(llm));
        self
    }

    pub fn with_sentence_expression_llm(mut self, llm: impl LlmAdapter + 'static) -> Self {
        self.sentence_expression_llm = Some(Box::new(llm));
        self
    }

    pub fn with_affect_inference_llm(mut self, llm: impl LlmAdapter + 'static) -> Self {
        self.affect_inference_llm = Some(Box::new(llm));
        self
    }

    pub fn with_initiative_opening_llm(mut self, llm: impl LlmAdapter + 'static) -> Self {
        self.initiative_opening_llm = Some(Box::new(llm));
        self
    }

    pub fn with_stt(mut self, stt: impl SttAdapter + 'static) -> Self {
        self.stt = Some(Box::new(stt));
        self
    }

    pub fn with_tts(mut self, tts: impl TtsAdapter + 'static) -> Self {
        self.tts = Some(Box::new(tts));
        self
    }

    pub fn with_embedding(mut self, emb: impl EmbeddingAdapter + 'static) -> Self {
        self.embedding = Some(Box::new(emb));
        self
    }

    pub fn with_extension(mut self, ext: impl ModuleLifecycle + 'static) -> Self {
        self.extensions.push(Box::new(ext));
        self
    }

    pub fn with_channel(mut self, channel: impl ChannelAdapter + 'static) -> Self {
        self.channels.push(Box::new(channel));
        self
    }

    pub async fn build(self) -> anyhow::Result<AppState> {
        // Create sensor registry early so tools and modules can reference it
        let sensor_registry = Arc::new(SensorRegistry::new(SensorRegistryConfig::default()));
        let channel_registry = Arc::new(ChannelRegistry::new());
        let artifact_registry = Arc::new(ArtifactRegistry::new(self.db.clone()));
        let plugin_storage = Arc::new(PluginStorageService::new(self.db.clone()));
        let settings = SettingsRegistry::new();
        settings.seed_from_config(&self.config).await;
        let settings_path = self.config.resolve_path("settings.toml");
        if let Err(e) = settings.load_persisted(&settings_path).await {
            tracing::warn!(error = %e, "failed to load persisted settings (non-fatal)");
        }
        settings.set_persist_path(settings_path).await;
        let mut effective_config = (*self.config).clone();
        let startup_settings = settings
            .all()
            .await
            .into_iter()
            .map(|(key, entry)| (key, entry.value))
            .collect::<BTreeMap<_, _>>();
        apply_startup_settings_to_config(&mut effective_config, &startup_settings);
        let config = Arc::new(effective_config);
        sensor_registry.attach_db(self.db.clone()).await?;
        sensor_registry
            .attach_artifacts(artifact_registry.clone())
            .await;

        let base_ctx = ModuleContext {
            db: self.db.clone(),
            config: config.clone(),
            event_bus: self.event_bus.clone(),
            cancel_token: self.cancel_token.clone(),
            settings: settings.clone(),
            artifacts: artifact_registry.clone(),
            plugin_storage: plugin_storage.clone(),
            sensors: sensor_registry.clone(),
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

        // Create provider adapters from config; core services are fixed below.
        let has_minor_llm_override = self.minor_llm.is_some();
        let mut minor_llm = match self.minor_llm {
            Some(llm) => llm,
            None if config.policies.routing.minor_llm_enabled => {
                factory::create_llm(&config, &config.llm.roles.minor)?
            }
            None => factory::create_llm(&config, "noop")?,
        };
        let mut major_llm = match self.major_llm {
            Some(llm) => llm,
            None if config.policies.routing.major_llm_enabled => {
                factory::create_llm(&config, &config.llm.roles.major)?
            }
            None => factory::create_llm(&config, "noop")?,
        };
        let mut transcript_correction_llm = match self.transcript_correction_llm {
            Some(llm) => Some(llm),
            None => config
                .llm
                .roles
                .transcript_correction
                .as_deref()
                .map(|profile| factory::create_llm(&config, profile))
                .transpose()?,
        };
        let mut memory_capture_llm = match self.memory_capture_llm {
            Some(llm) => Some(llm),
            None => config
                .llm
                .roles
                .memory_capture
                .as_deref()
                .map(|profile| factory::create_llm(&config, profile))
                .transpose()?,
        };
        let mut sentence_expression_llm = match self.sentence_expression_llm {
            Some(llm) => Some(llm),
            None => config
                .llm
                .roles
                .sentence_expression
                .as_deref()
                .map(|profile| factory::create_llm(&config, profile))
                .transpose()?,
        };
        let affect_inference_profile = config
            .llm
            .roles
            .affect_inference
            .clone()
            .unwrap_or_else(|| config.llm.roles.minor.clone());
        let mut affect_inference_llm = match self.affect_inference_llm {
            Some(llm) => Some(llm),
            None if affect_inference_profile == config.llm.roles.minor
                && (config.policies.routing.minor_llm_enabled || has_minor_llm_override) =>
            {
                None
            }
            None => Some(factory::create_llm(&config, &affect_inference_profile)?),
        };
        let initiative_opening_profile = config
            .llm
            .roles
            .initiative_opening
            .clone()
            .unwrap_or_else(|| config.llm.roles.minor.clone());
        let mut initiative_opening_llm = match self.initiative_opening_llm {
            Some(llm) => Some(llm),
            None if initiative_opening_profile == config.llm.roles.minor
                && (config.policies.routing.minor_llm_enabled || has_minor_llm_override) =>
            {
                None
            }
            None => Some(factory::create_llm(&config, &initiative_opening_profile)?),
        };
        let mut stt = self
            .stt
            .unwrap_or_else(|| factory::create_stt(&config.modules.stt));
        let mut tts = self
            .tts
            .unwrap_or_else(|| factory::create_tts(&config.modules.tts));
        let mut embedding = match self.embedding {
            Some(embedding) => embedding,
            None => factory::create_embedding(&config, &config.llm.roles.embedding)?,
        };
        let mut conversation: Box<dyn ConversationBackend> =
            Box::new(crate::providers::conversation::DatabaseConversationBackend::new());
        let mut memory = factory::create_memory(&config.policies.memory);
        let mut cache = factory::create_cache();
        let mut skills = factory::create_skills();
        let mut persona = factory::create_persona();
        let mut insights = factory::create_insights(config.policies.insights.enabled);
        let mut router = factory::create_router();
        let mut rule_engine = factory::create_rule_engine();

        // Build condition registry with built-in evaluators
        let condition_registry = Arc::new(ConditionRegistry::new());
        condition_registry
            .register(Arc::new(SensorConditionEvaluator::new(
                sensor_registry.clone(),
            )))
            .await;
        condition_registry
            .register(Arc::new(TimeRangeConditionEvaluator))
            .await;
        condition_registry
            .register(Arc::new(EventFieldConditionEvaluator))
            .await;
        condition_registry
            .register(Arc::new(EventPatternConditionEvaluator))
            .await;

        let action_registry = Arc::new(ActionRegistry::new());
        action_registry.register(Arc::new(LogActionExecutor)).await;
        action_registry
            .register(Arc::new(NoopActionExecutor::new("insights")))
            .await;
        action_registry
            .register(Arc::new(EmitEventActionExecutor::new(
                self.event_bus.clone(),
            )))
            .await;

        let mut scheduler =
            factory::create_scheduler(condition_registry.clone(), action_registry.clone());

        let mut tools =
            factory::create_tools_with_sensors(sensor_registry.clone(), channel_registry.clone());
        let expression_runtime = Arc::new(ExpressionRuntime::from_config(&config));
        if let Err(error) = expression_runtime.attach_db(self.db.clone()).await {
            tracing::warn!(
                error = ?error,
                "expression persistence unavailable; expression state will run in memory only"
            );
        }

        // Initialize scheduler early so other modules can reference it
        tracing::info!("initializing modules...");
        init_module(scheduler.as_mut(), &base_ctx).await;
        let scheduler: Arc<dyn SchedulerBackend> = Arc::from(scheduler);

        // Context with scheduler for modules that need it
        let ctx = ModuleContext {
            db: self.db.clone(),
            config: config.clone(),
            event_bus: self.event_bus.clone(),
            cancel_token: self.cancel_token.clone(),
            settings: settings.clone(),
            artifacts: artifact_registry.clone(),
            plugin_storage: plugin_storage.clone(),
            sensors: sensor_registry.clone(),
            scheduler: Some(scheduler.clone()),
            conditions: Some(condition_registry.clone()),
            actions: Some(action_registry.clone()),
            conversation: None, // Will be populated shortly but usually not needed in other modules init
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
            expression: Some(expression_runtime.clone()),
        };

        // Initialize remaining modules in dependency order
        init_module(embedding.as_mut(), &ctx).await;
        let embedding_arc: Arc<dyn EmbeddingAdapter> = Arc::from(embedding);
        let ctx = ModuleContext {
            embedding: Some(embedding_arc.clone()),
            ..ctx
        };
        init_module(conversation.as_mut(), &ctx).await;
        let conversation_arc: Arc<dyn ConversationBackend> = Arc::from(conversation);
        let ctx = ModuleContext {
            conversation: Some(conversation_arc.clone()),
            ..ctx
        };
        init_module(minor_llm.as_mut(), &ctx).await;
        init_module(major_llm.as_mut(), &ctx).await;
        if let Some(llm) = transcript_correction_llm.as_mut() {
            init_module(llm.as_mut(), &ctx).await;
        }
        if let Some(llm) = memory_capture_llm.as_mut() {
            init_module(llm.as_mut(), &ctx).await;
        }
        if let Some(llm) = sentence_expression_llm.as_mut() {
            init_module(llm.as_mut(), &ctx).await;
        }
        if let Some(llm) = affect_inference_llm.as_mut() {
            init_module(llm.as_mut(), &ctx).await;
        }
        if let Some(llm) = initiative_opening_llm.as_mut() {
            init_module(llm.as_mut(), &ctx).await;
        }
        let mut independent_default_llm = if config.llm.roles.default != config.llm.roles.minor
            && config.llm.roles.default != config.llm.roles.major
        {
            Some(factory::create_llm(&config, &config.llm.roles.default)?)
        } else {
            None
        };
        if let Some(llm) = independent_default_llm.as_mut() {
            init_module(llm.as_mut(), &ctx).await;
        }

        let initial_minor_llm: Arc<dyn LlmAdapter> = Arc::from(minor_llm);
        let initial_major_llm: Arc<dyn LlmAdapter> = Arc::from(major_llm);
        let initial_transcript_correction_llm: Option<Arc<dyn LlmAdapter>> =
            transcript_correction_llm.map(Arc::from);
        let initial_memory_capture_llm: Option<Arc<dyn LlmAdapter>> =
            memory_capture_llm.map(Arc::from);
        let initial_sentence_expression_llm: Option<Arc<dyn LlmAdapter>> =
            sentence_expression_llm.map(Arc::from);
        let initial_affect_inference_llm: Option<Arc<dyn LlmAdapter>> =
            affect_inference_llm.map(Arc::from);
        let initial_initiative_opening_llm: Option<Arc<dyn LlmAdapter>> =
            initiative_opening_llm.map(Arc::from);
        let initial_affect_inference_adapter = initial_affect_inference_llm
            .clone()
            .unwrap_or_else(|| initial_minor_llm.clone());
        let initial_initiative_opening_adapter = initial_initiative_opening_llm
            .clone()
            .unwrap_or_else(|| initial_minor_llm.clone());
        let initial_default_llm = if let Some(llm) = independent_default_llm {
            Arc::from(llm)
        } else if config.llm.roles.default == config.llm.roles.minor {
            initial_minor_llm.clone()
        } else {
            initial_major_llm.clone()
        };
        let llm_runtime = Arc::new(LlmRuntimeRouter::new(
            (*config).clone(),
            ctx.clone(),
            InitialLlmRoutes {
                default: (config.llm.roles.default.clone(), initial_default_llm),
                minor: (config.llm.roles.minor.clone(), initial_minor_llm),
                major: (config.llm.roles.major.clone(), initial_major_llm),
                transcript_correction: config
                    .llm
                    .roles
                    .transcript_correction
                    .clone()
                    .zip(initial_transcript_correction_llm),
                memory_capture: config
                    .llm
                    .roles
                    .memory_capture
                    .clone()
                    .zip(initial_memory_capture_llm),
                sentence_expression: config
                    .llm
                    .roles
                    .sentence_expression
                    .clone()
                    .zip(initial_sentence_expression_llm),
                affect_inference: (
                    affect_inference_profile.clone(),
                    initial_affect_inference_adapter,
                ),
                initiative_opening: (
                    initiative_opening_profile.clone(),
                    initial_initiative_opening_adapter,
                ),
            },
        ));
        let default_llm = llm_runtime.adapter(LlmRuntimeRole::Default);
        let minor_llm = llm_runtime.adapter(LlmRuntimeRole::Minor);
        let major_llm = llm_runtime.adapter(LlmRuntimeRole::Major);
        let transcript_correction_llm =
            Some(llm_runtime.adapter(LlmRuntimeRole::TranscriptCorrection));
        let memory_capture_llm = Some(llm_runtime.adapter(LlmRuntimeRole::MemoryCapture));
        let sentence_expression_llm = Some(llm_runtime.adapter(LlmRuntimeRole::SentenceExpression));
        let affect_inference_llm = Some(llm_runtime.adapter(LlmRuntimeRole::AffectInference));
        let initiative_opening_llm = Some(llm_runtime.adapter(LlmRuntimeRole::InitiativeOpening));

        let text_affect_inference: Arc<dyn TextAffectInference> =
            Arc::new(LlmTextAffectInference::new(
                affect_inference_llm
                    .as_ref()
                    .expect("runtime affect route should exist")
                    .clone(),
                affect_inference_profile,
            ));
        let initiative_opening_adapter = initiative_opening_llm
            .as_ref()
            .expect("runtime initiative route should exist")
            .clone();
        let ctx = ModuleContext {
            llm: Some(default_llm.clone()),
            minor_llm: Some(minor_llm.clone()),
            major_llm: Some(major_llm.clone()),
            transcript_correction_llm: transcript_correction_llm.clone(),
            memory_capture_llm: memory_capture_llm.clone(),
            sentence_expression_llm: sentence_expression_llm.clone(),
            affect_inference_llm: affect_inference_llm.clone(),
            ..ctx
        };
        init_module(stt.as_mut(), &ctx).await;
        init_module(tts.as_mut(), &ctx).await;
        init_module(memory.as_mut(), &ctx).await;
        let mut effective_memory_config = config.policies.memory.clone();
        if effective_memory_config.enabled
            && let Err(reason) =
                verify_memory_health(memory.as_ref(), &effective_memory_config).await
        {
            tracing::warn!(
                module = memory.name(),
                reason = %reason,
                "memory system health checks failed; disabling memory module for this server run"
            );
            effective_memory_config.enabled = false;
            memory = Box::new(NoopMemory);
        }
        let memory_arc: Arc<dyn MemoryBackend> = Arc::from(memory);
        let memory_for_ctx = effective_memory_config.enabled.then(|| memory_arc.clone());
        let ctx = ModuleContext {
            memory: memory_for_ctx,
            ..ctx
        };
        init_module(cache.as_mut(), &ctx).await;
        let cache_arc: Arc<dyn CacheBackend> = Arc::from(cache);
        let ctx = ModuleContext {
            cache: Some(cache_arc.clone()),
            ..ctx
        };
        init_module(tools.as_mut(), &ctx).await;
        let tools_arc: Arc<dyn ToolRegistry> = Arc::from(tools);
        let ctx = ModuleContext {
            tools: Some(tools_arc.clone()),
            ..ctx
        };
        action_registry
            .register(Arc::new(ToolCallActionExecutor::new(tools_arc.clone())))
            .await;

        // Initialize extensions before skills so code-backed plugin tools are
        // present when skill/tool bindings are resolved from the database.
        let mut extensions: Vec<Arc<dyn ModuleLifecycle>> = Vec::new();
        #[cfg(feature = "plugin-home-assistant")]
        let mut configured_extensions = self.extensions;
        #[cfg(not(feature = "plugin-home-assistant"))]
        let configured_extensions = self.extensions;

        #[cfg(feature = "plugin-home-assistant")]
        if config.plugins.home_assistant.enabled {
            configured_extensions.push(Box::new(HomeAssistantPlugin::new()));
        }
        #[cfg(not(feature = "plugin-home-assistant"))]
        if config.plugins.home_assistant.enabled {
            tracing::warn!(
                "home_assistant plugin is enabled in config but the plugin-home-assistant feature is disabled"
            );
        }

        for mut ext in configured_extensions {
            let name = ext.name();
            if let Err(error) = ext.init(&ctx).await {
                tracing::warn!(
                    module = name,
                    error = ?error,
                    "extension init failed; extension disabled"
                );
                continue;
            }
            extensions.push(Arc::from(ext));
        }

        init_module(skills.as_mut(), &ctx).await;
        init_module(persona.as_mut(), &ctx).await;
        let persona: Arc<dyn PersonaProvider> = Arc::from(persona);
        let initiative_opening_generator: Arc<dyn InitiativeOpeningGenerator> =
            Arc::new(LlmInitiativeOpeningGenerator::new(
                initiative_opening_adapter,
                persona.clone(),
                initiative_opening_profile,
            ));
        init_module(router.as_mut(), &ctx).await;
        init_module(insights.as_mut(), &ctx).await;
        init_module(rule_engine.as_mut(), &ctx).await;

        // Initialize channels from config + explicit with_channel() calls
        // Create channels from [[channels]] config
        for ch_cfg in &config.channels {
            if !ch_cfg.enabled() {
                tracing::info!(channel_id = ch_cfg.id(), "channel disabled, skipping");
                continue;
            }
            match factory::create_channel(ch_cfg, self.event_bus.clone()) {
                Ok(channel) => {
                    register_initialized_channel(channel, &ctx, channel_registry.as_ref()).await;
                }
                Err(error) => {
                    let channel_id = ch_cfg.id().to_string();
                    let channel_type = ch_cfg.channel_type();
                    let reason = error.to_string();
                    tracing::warn!(
                        channel_type,
                        channel_id = %channel_id,
                        error = ?error,
                        "channel creation failed; channel disabled"
                    );
                    channel_registry
                        .mark_disabled(&channel_id, channel_type, reason)
                        .await;
                }
            }
        }
        // Register explicitly added channels
        for channel in self.channels {
            register_initialized_channel(channel, &ctx, channel_registry.as_ref()).await;
        }

        // Build registry
        let registry = ModuleRegistry {
            db: self.db.clone(),
            llm: default_llm,
            minor_llm,
            major_llm,
            transcript_correction_llm,
            memory_capture_llm,
            sentence_expression_llm,
            affect_inference_llm,
            initiative_opening_llm,
            text_affect_inference,
            initiative_opening_generator,
            llm_runtime,
            stt: Arc::from(stt),
            tts: Arc::from(tts),
            embedding: embedding_arc,
            conversation: conversation_arc,
            memory: memory_arc,
            cache: cache_arc,
            skills: Arc::from(skills),
            persona,
            insights: Arc::from(insights),
            router: Arc::from(router),
            rule_engine: Arc::from(rule_engine),
            scheduler,
            tools: tools_arc,
            expression: expression_runtime,
            extensions,
        };

        // Start modules (scheduler first since it was init'd first)
        tracing::info!("starting modules...");
        start_module(registry.scheduler.as_ref()).await;
        if let Err(error) = registry.llm_runtime.start_current().await {
            tracing::warn!(error = ?error, "runtime LLM routes failed to start");
        }
        start_module(registry.stt.as_ref()).await;
        start_module(registry.tts.as_ref()).await;
        start_module(registry.embedding.as_ref()).await;
        start_module(registry.conversation.as_ref()).await;
        start_module(registry.memory.as_ref()).await;
        start_module(registry.cache.as_ref()).await;
        start_module(registry.skills.as_ref()).await;
        start_module(registry.persona.as_ref()).await;
        start_module(registry.router.as_ref()).await;
        start_module(registry.insights.as_ref()).await;
        start_module(registry.rule_engine.as_ref()).await;
        start_module(registry.tools.as_ref()).await;
        for ext in &registry.extensions {
            start_module(ext.as_ref()).await;
        }

        let initiative_voice_dispatcher = Arc::new(ServerInitiativeVoiceDispatcher::new(
            channel_registry.clone(),
            registry.tts.clone(),
        ));
        let affective_shadow = Arc::new(
            AffectiveShadowService::with_generators_and_voice_dispatcher(
                self.db.clone(),
                registry.text_affect_inference.clone(),
                registry.initiative_opening_generator.clone(),
                initiative_voice_dispatcher,
            ),
        );

        // Start channels
        for channel in channel_registry.list().await {
            let channel_id = channel.channel_id().to_string();
            if let Err(error) = channel.start().await {
                let reason = error.to_string();
                tracing::warn!(
                    channel_type = channel.channel_type(),
                    channel_id = %channel_id,
                    error = ?error,
                    "channel start failed; channel disabled"
                );
                if let Err(disable_error) = channel_registry.disable(&channel_id, reason).await {
                    tracing::warn!(
                        channel_type = channel.channel_type(),
                        channel_id = %channel_id,
                        error = ?disable_error,
                        "failed to disable channel"
                    );
                }
                continue;
            }
            tracing::info!(
                channel_type = channel.channel_type(),
                channel_id = %channel_id,
                "channel started"
            );
        }
        let _affective_shadow_worker =
            affective_shadow.spawn(self.event_bus.clone(), self.cancel_token.clone());

        // Build JWT keys
        let jwt_keys = JwtKeys::new(&config.auth.jwt_secret);

        // Start sensor auto-cleanup
        sensor_registry.spawn_cleanup_loop(self.cancel_token.clone());
        let pipeline_policies = Arc::new(RwLock::new(PipelinePolicies::new(
            config.policies.conversation.clone(),
            config.policies.tools.clone(),
            config.policies.cache.clone(),
            config.resources.cache_policy.clone(),
            effective_memory_config,
            config.policies.transcript_correction.clone(),
        )));

        let modules = Arc::new(registry);
        let proactive = Arc::new(ProactiveService::new(
            self.db.clone(),
            modules.clone(),
            self.event_bus.clone(),
            settings.clone(),
            pipeline_policies.clone(),
            config.server.debug_output,
        ));
        action_registry
            .register(Arc::new(ProactiveCheckActionExecutor::new(
                proactive.clone(),
            )))
            .await;

        let state = AppState {
            db: self.db,
            channels: channel_registry,
            event_bus: self.event_bus,
            affective_shadow,
            affective_lab_previews: crate::api::affective_lab::AffectiveLabPreviewStore::new(),
            artifacts: artifact_registry,
            plugin_storage,
            proactive,
            modules,
            sensors: sensor_registry,
            conditions: condition_registry,
            actions: action_registry,
            config,
            jwt_keys: Arc::new(jwt_keys),
            settings,
            pipeline_policies: pipeline_policies.clone(),
            cancel_token: self.cancel_token,
        };

        let runtime_settings = state
            .settings
            .all()
            .await
            .into_iter()
            .filter(|(_, entry)| {
                !entry
                    .schema
                    .as_ref()
                    .is_some_and(|schema| schema.requires_restart)
            })
            .map(|(key, entry)| (key, entry.value))
            .collect();
        for report in state.modules.apply_settings(&runtime_settings).await {
            if let Some(error) = report.error {
                tracing::warn!(
                    module = %report.module,
                    error = %error,
                    "failed to apply persisted runtime settings"
                );
            }
        }
        let applied_pipeline_settings = state
            .pipeline_policies
            .write()
            .await
            .apply_settings(&runtime_settings);
        if !applied_pipeline_settings.is_empty() {
            tracing::debug!(
                applied = ?applied_pipeline_settings,
                "persisted pipeline settings applied"
            );
        }

        // Spawn the Channel → AI Pipeline processing loop
        spawn_pipeline(
            &state.event_bus,
            state.modules.clone(),
            state.channels.clone(),
            state.sensors.clone(),
            state.cancel_token.clone(),
            state.config.server.debug_output,
            pipeline_policies,
        );

        Ok(state)
    }
}

async fn init_module(module: &mut dyn ModuleLifecycle, ctx: &ModuleContext) {
    let name = module.name();
    if let Err(error) = module.init(ctx).await {
        tracing::warn!(
            module = name,
            error = %error,
            "module init failed; continuing in degraded mode"
        );
        tracing::debug!(
            module = name,
            error = ?error,
            "module init failure details"
        );
    }
}

async fn verify_memory_health(
    module: &dyn ModuleLifecycle,
    config: &MemorySection,
) -> Result<(), String> {
    let attempts = config.health_check_attempts.max(1);
    let delay = Duration::from_millis(config.health_check_interval_ms);

    for attempt in 1..=attempts {
        match module.health_check().await {
            ModuleHealth::Healthy => return Ok(()),
            ModuleHealth::Degraded(reason) => {
                tracing::warn!(
                    module = module.name(),
                    attempt,
                    attempts,
                    reason = %reason,
                    "memory system health check degraded; keeping memory enabled"
                );
                return Ok(());
            }
            ModuleHealth::Unhealthy(reason) => {
                tracing::warn!(
                    module = module.name(),
                    attempt,
                    attempts,
                    reason = %reason,
                    "memory system health check failed"
                );
                if attempt == attempts {
                    return Err(reason);
                }
                if !delay.is_zero() {
                    sleep(delay).await;
                }
            }
        }
    }

    Err("memory system health check failed".to_string())
}

async fn start_module(module: &dyn ModuleLifecycle) {
    let name = module.name();
    if let Err(error) = module.start().await {
        tracing::warn!(
            module = name,
            error = %error,
            "module start failed; continuing in degraded mode"
        );
        tracing::debug!(
            module = name,
            error = ?error,
            "module start failure details"
        );
    }
}

async fn register_initialized_channel(
    mut channel: Box<dyn ChannelAdapter>,
    ctx: &ModuleContext,
    channel_registry: &ChannelRegistry,
) {
    let channel_type = channel.channel_type();
    let channel_id = channel.channel_id().to_string();

    if let Err(error) = channel.init(ctx).await {
        let reason = error.to_string();
        tracing::warn!(
            channel_type,
            channel_id = %channel_id,
            error = ?error,
            "channel init failed; channel disabled"
        );
        channel_registry
            .mark_disabled(&channel_id, channel_type, reason)
            .await;
        return;
    }

    let channel: Arc<dyn ChannelAdapter> = Arc::from(channel);
    if let Err(error) = channel_registry.register(channel).await {
        let reason = error.to_string();
        tracing::warn!(
            channel_type,
            channel_id = %channel_id,
            error = ?error,
            "channel registration failed; channel disabled"
        );
        channel_registry
            .mark_disabled(&channel_id, channel_type, reason)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;

    #[test]
    fn startup_settings_override_restart_required_router_and_llm_config() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut config = ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap();
        config.llm.roles.sentence_expression = Some("sentence_expression".to_string());
        config
            .profiles
            .llm
            .get_mut("initiative_opening")
            .unwrap()
            .kind = LlmProfileKind::Embedding;
        let settings = BTreeMap::from([
            (
                "core.policies.routing.minor_llm_enabled".to_string(),
                json!(false),
            ),
            ("core.policies.memory.enabled".to_string(), json!(true)),
            (
                "core.policies.memory.active_embedding_profile".to_string(),
                json!("generic.embedding.768.cosine.v1"),
            ),
            ("core.policies.memory.graph_depth".to_string(), json!(3)),
            (
                "core.policies.memory.consolidation_enabled".to_string(),
                json!(false),
            ),
            ("core.modules.stt".to_string(), json!("noop")),
            ("core.modules.tts".to_string(), json!("noop")),
            ("core.llm.roles.default".to_string(), json!("major")),
            ("core.llm.roles.embedding".to_string(), json!("embedding")),
            (
                "core.llm.roles.affect_inference".to_string(),
                json!("minor"),
            ),
            (
                "core.llm.roles.initiative_opening".to_string(),
                json!("initiative_opening"),
            ),
            ("core.llm.roles.sentence_expression".to_string(), json!("")),
            (
                "core.profiles.llm.initiative_opening.provider".to_string(),
                json!("anthropic"),
            ),
            (
                "core.profiles.llm.initiative_opening.kind".to_string(),
                json!("chat"),
            ),
            (
                "core.profiles.llm.initiative_opening.model".to_string(),
                json!("dummy-opening-model"),
            ),
            (
                "core.profiles.llm.initiative_opening.max_output_tokens".to_string(),
                json!(1024),
            ),
            (
                "core.profiles.llm.embedding.dimensions".to_string(),
                json!(1536),
            ),
        ]);

        apply_startup_settings_to_config(&mut config, &settings);

        assert_eq!(config.modules.stt, "noop");
        assert_eq!(config.modules.tts, "noop");
        assert_eq!(config.llm.roles.sentence_expression, None);
        assert_eq!(config.llm.roles.affect_inference.as_deref(), Some("minor"));
        assert_eq!(
            config.llm.roles.initiative_opening.as_deref(),
            Some("initiative_opening")
        );
        assert!(!config.policies.routing.minor_llm_enabled);
        let initiative_opening = &config.profiles.llm["initiative_opening"];
        assert_eq!(initiative_opening.provider, "anthropic");
        assert_eq!(initiative_opening.kind, LlmProfileKind::Chat);
        assert_eq!(initiative_opening.model, "dummy-opening-model");
        assert_eq!(initiative_opening.request.max_output_tokens, 1024);
        assert_eq!(config.profiles.llm["embedding"].dimensions, Some(1536));
        assert!(config.policies.memory.enabled);
        assert_eq!(
            config.policies.memory.active_embedding_profile,
            "generic.embedding.768.cosine.v1"
        );
        assert_eq!(config.policies.memory.graph_depth, 3);
        assert!(!config.policies.memory.consolidation_enabled);
    }

    #[test]
    fn startup_settings_override_registered_llm_provider_families() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut config = ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap();
        let settings = BTreeMap::from([
            (
                "core.providers.llm.local_openai.api_key".to_string(),
                json!("dummy-openai-compatible-key"),
            ),
            (
                "core.providers.llm.local_openai.base_url".to_string(),
                json!("http://openai-compatible.invalid/v1"),
            ),
            (
                "core.providers.llm.local_openai.api_family".to_string(),
                json!("responses"),
            ),
            (
                "core.providers.llm.anthropic.api_key".to_string(),
                json!("dummy-anthropic-key"),
            ),
            (
                "core.providers.llm.anthropic.base_url".to_string(),
                json!("http://anthropic.invalid/v1"),
            ),
            (
                "core.providers.llm.gemini.api_key".to_string(),
                json!("dummy-gemini-key"),
            ),
            (
                "core.providers.llm.gemini.base_url".to_string(),
                json!("http://gemini.invalid/v1beta"),
            ),
        ]);

        apply_startup_settings_to_config(&mut config, &settings);

        match config.providers.llm.get("local_openai").unwrap() {
            LlmProviderProfileSection::OpenAi(provider) => {
                assert_eq!(provider.api_key, "dummy-openai-compatible-key");
                assert_eq!(provider.base_url, "http://openai-compatible.invalid/v1");
                assert_eq!(provider.api_family, OpenAiApiFamily::Responses);
            }
            other => panic!("expected OpenAI-compatible provider, got {other:?}"),
        }
        match config.providers.llm.get("anthropic").unwrap() {
            LlmProviderProfileSection::Anthropic(provider) => {
                assert_eq!(provider.api_key, "dummy-anthropic-key");
                assert_eq!(provider.base_url, "http://anthropic.invalid/v1");
            }
            other => panic!("expected Anthropic provider, got {other:?}"),
        }
        match config.providers.llm.get("gemini").unwrap() {
            LlmProviderProfileSection::Gemini(provider) => {
                assert_eq!(provider.api_key, "dummy-gemini-key");
                assert_eq!(provider.base_url, "http://gemini.invalid/v1beta");
            }
            other => panic!("expected Gemini provider, got {other:?}"),
        }
    }

    #[test]
    fn environment_injected_provider_key_wins_over_persisted_settings() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut config = ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap();
        let LlmProviderProfileSection::OpenAi(provider) =
            config.providers.llm.get_mut("local_openai").unwrap()
        else {
            panic!("local_openai should use the OpenAI-compatible provider");
        };
        provider.api_key = "dummy-environment-key".to_string();
        provider.api_key_from_env = true;

        let settings = BTreeMap::from([(
            "core.providers.llm.local_openai.api_key".to_string(),
            json!("dummy-persisted-key"),
        )]);

        apply_startup_settings_to_config(&mut config, &settings);

        let LlmProviderProfileSection::OpenAi(provider) =
            config.providers.llm.get("local_openai").unwrap()
        else {
            panic!("local_openai should use the OpenAI-compatible provider");
        };
        assert_eq!(provider.api_key, "dummy-environment-key");
        assert!(provider.api_key_from_env);
    }
}
