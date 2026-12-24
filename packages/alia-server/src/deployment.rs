//! A task leases one immutable deployment. Only publication replaces the shared pointer.
//! No network traffic or remote weight changes are allowed during preparation.
use std::{
    collections::{BTreeMap, HashMap},
    ops::Deref,
    path::PathBuf,
    sync::{Arc, RwLock},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    bootstrap::factory,
    config::{DeploymentConfig, LlmProviderProfileRef, OpenAiApiFamily, ServerConfig},
    graph::{self, CompiledGraph, GraphDefinition, Layout},
    providers::llm::LlmService,
};

mod admission;
pub mod evidence;
mod onboarding;
use admission::AdmissionState;
pub use admission::{Decision, PartKind, SelectionError, TurnDemand};
pub use onboarding::{AutoFlowChange, AutoFlowPreview, ChangeAction, VerifyAutoFlow};

/// Everything needed to reopen one published graph without consulting the current catalog.
/// On admission the plan is independently compiled and checked, never trusted from storage.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphVersion {
    pub version: u64,
    pub graph: GraphDefinition,
    pub layout: Layout,
    pub plan: CompiledGraph,
    /// Confirmation of lossy conversion is specific to its destination.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversion_destination: Option<String>,
}

impl GraphVersion {
    pub(crate) fn destination(
        config: &DeploymentConfig,
        plan: &CompiledGraph,
    ) -> Result<Option<String>> {
        if plan.mode != "composite" && !plan.steps.contains_key("journal") {
            return Ok(None);
        }
        if plan
            .bindings
            .values()
            .any(|b| b.candidates.iter().any(|id| id != &plan.profile))
        {
            let mut targets = BTreeMap::new();
            for (kind, binding) in &plan.bindings {
                let mut entries = Vec::new();
                for id in &binding.candidates {
                    let p = config.llm_profile(id)?;
                    entries.push((id, &p.provider, &p.model, &config.providers[&p.provider]));
                }
                targets.insert(kind, entries);
            }
            return Ok(Some(format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&targets)?)
            )));
        }
        let profile = config.llm_profile(&plan.profile)?;
        let provider = config
            .providers
            .get(&profile.provider)
            .context("provider unavailable")?;
        let bytes =
            serde_json::to_vec(&(&plan.profile, &profile.provider, &profile.model, provider))?;
        Ok(Some(format!("{:x}", Sha256::digest(bytes))))
    }

    fn compile(config: &DeploymentConfig, graph: GraphDefinition, layout: Layout) -> Result<Self> {
        graph::validate_draft(&graph, &layout)
            .map_err(|_| anyhow::anyhow!("unsafe graph or layout"))?;
        let plan = graph::compile(&graph, config)
            .map_err(|_| anyhow::anyhow!("graph is incompatible with this deployment"))?;
        Ok(Self {
            version: config.version,
            conversion_destination: Self::destination(config, &plan)?,
            graph,
            layout,
            plan,
        })
    }
}

/// Both entry points share the deployment version. History contains the displaced
/// graph at each change, indexed by the unique generation being superseded.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphPublication {
    pub revision: u64,
    pub active: GraphVersion,
    pub live: Option<GraphVersion>,
    pub selected_live: bool,
    pub history: Vec<GraphVersion>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GraphDraft {
    pub version: u64,
    pub revision: u64,
    pub graph: GraphDefinition,
    pub layout: Layout,
}

impl GraphPublication {
    const HISTORY: usize = 32;

    fn compile(config: &DeploymentConfig) -> Result<Self> {
        let stored = config.publication.as_ref();
        let (graph, layout) = stored
            .map(|p| (p.active.graph.clone(), p.active.layout.clone()))
            .unwrap_or_else(|| {
                let mut entry = graph::default_graph(config);
                if config.autoflow.empty() {
                    // A pre-AutoFlow installation explicitly assigned this task.
                    // Preserve it when its first graph version is materialized.
                    for node in entry.nodes.iter_mut().filter(|n| n.kind == "native") {
                        node.auto = false;
                        node.profile = Some(config.conversation.clone());
                    }
                }
                (entry, Layout::default())
            });
        let active = GraphVersion::compile(config, graph, layout)?;
        ensure!(
            stored.is_none_or(|p| p.active.conversion_destination == active.conversion_destination),
            "composite destination changed; publish a non-converting graph first, then confirm the new destination"
        );
        ensure!(
            active.plan.mode != "live"
                && (active.plan.profile == config.conversation
                    || !config.autoflow.enabled.is_empty()),
            "deployment.conversation must match the published turn graph"
        );
        let live = if config.live.is_some() {
            let (definition, layout) = stored
                .and_then(|p| p.live.as_ref())
                .map(|record| (record.graph.clone(), record.layout.clone()))
                .or_else(|| {
                    graph::default_live(config).map(|mut g| {
                        if config.autoflow.empty() {
                            for node in g.nodes.iter_mut().filter(|n| n.kind == "live") {
                                node.auto = false;
                                node.profile = config.live.as_ref().map(|l| l.provider.clone());
                            }
                        }
                        (g, Layout::default())
                    })
                })
                .context("missing Live graph")?;
            let record = GraphVersion::compile(config, definition, layout)?;
            ensure!(record.plan.mode == "live", "expected a Live graph");
            Some(record)
        } else {
            None
        };
        let history = stored.map(|p| p.history.clone()).unwrap_or_default();
        ensure!(history.len() <= Self::HISTORY, "too many archived graphs");
        let mut previous = config.version;
        for item in &history {
            ensure!(
                item.version > 0
                    && item.version < previous
                    && graph::validate_draft(&item.graph, &item.layout).is_ok(),
                "invalid graph history"
            );
            previous = item.version;
        }
        Ok(Self {
            revision: stored.map_or(0, |p| p.revision),
            selected_live: live.is_some() && stored.is_some_and(|p| p.selected_live),
            active,
            live,
            history,
        })
    }

    pub(crate) fn draft(&self) -> GraphDraft {
        let selected = self
            .live
            .as_ref()
            .filter(|_| self.selected_live)
            .unwrap_or(&self.active);
        GraphDraft {
            version: selected.version,
            revision: self.revision,
            graph: selected.graph.clone(),
            layout: selected.layout.clone(),
        }
    }
}

#[derive(Clone)]
pub struct ModelBinding {
    pub version: u64,
    pub generation: Uuid,
    pub profile: String,
    pub protocol: String,
    pub endpoint: String,
    pub model: String,
    pub credential_env: String,
    pub combinations: Vec<String>,
    pub max_output_tokens: u32,
    pub client: Arc<LlmService>,
}

impl Deref for ModelBinding {
    type Target = LlmService;
    fn deref(&self) -> &Self::Target {
        &self.client
    }
}

impl ModelBinding {
    pub fn supports_tools(&self, native: bool) -> bool {
        let mode = if native {
            "multimodal_tools"
        } else {
            "text_tools"
        };
        self.combinations.iter().any(|name| name == mode)
    }

    pub fn supports_stream(&self, native: bool) -> bool {
        let mode = if native {
            "multimodal_stream"
        } else {
            "text_stream"
        };
        self.combinations.iter().any(|name| name == mode)
    }

    #[cfg(test)]
    fn injected(version: u64, client: Arc<LlmService>) -> Self {
        Self {
            version,
            generation: Uuid::new_v4(),
            profile: "injected".into(),
            protocol: "in-process".into(),
            endpoint: String::new(),
            model: client.name().into(),
            credential_env: String::new(),
            combinations: client.combinations().to_vec(),
            max_output_tokens: 4096,
            client,
        }
    }
}

/// Immutable Live binding. A publication never moves an in-flight websocket.
pub struct LiveBinding {
    pub version: u64,
    pub generation: Uuid,
    pub endpoint: String,
    pub model: String,
    pub provider: String,
    pub audiovisual: bool,
    pub tools: bool,
    pub(crate) credential_env: String,
    pub(crate) credential_digest: [u8; 32],
}

impl LiveBinding {
    pub(crate) fn check_active(&self) -> Result<()> {
        ensure!(
            crate::providers::realtime::credential_digest(&self.credential_env)?
                == self.credential_digest,
            "live credential changed"
        );
        Ok(())
    }

    fn prepare(config: &DeploymentConfig, live: &crate::config::LiveConfig) -> Result<Arc<Self>> {
        let LlmProviderProfileRef::Gemini(provider) =
            config.llm_provider_profile(&live.provider)?
        else {
            anyhow::bail!("invalid live provider");
        };
        Ok(Arc::new(Self {
            version: config.version,
            generation: Uuid::new_v4(),
            endpoint: provider.base_url.trim_end_matches('/').into(),
            model: live.model.clone(),
            tools: live.tools,
            provider: live.provider.clone(),
            audiovisual: live.combination != "manual_voice_audio",
            credential_env: provider.credential_env.clone(),
            credential_digest: crate::providers::realtime::credential_digest(
                &provider.credential_env,
            )?,
        }))
    }
}

#[derive(Clone)]
pub struct DeploymentSnapshot {
    pub models: BTreeMap<String, Arc<ModelBinding>>,
    pub decision: Option<Decision>,
    live_models: BTreeMap<String, Arc<LiveBinding>>,
    admission: Arc<AdmissionState>,
    pub graph: Option<Arc<CompiledGraph>>,
    pub graph_definition: Option<Arc<GraphDefinition>>,
    pub live_graph: Option<Arc<CompiledGraph>>,
    pub live_definition: Option<Arc<GraphDefinition>>,
    pub live: Option<Arc<LiveBinding>>,
    pub version: u64,
    pub conversation: Arc<ModelBinding>,
    pub memory_capture: Option<Arc<ModelBinding>>,
    pub maintenance: Option<Arc<ModelBinding>>,
    pub insights: Option<Arc<ModelBinding>>,
    pub cache_review: Option<Arc<ModelBinding>>,
    descriptor: Option<Arc<DeploymentConfig>>,
}

impl DeploymentSnapshot {
    pub(crate) fn synthesis_requested(&self, enabled: bool) -> bool {
        // Injected test deployments select the adapter directly.
        self.graph
            .as_ref()
            .map_or(enabled, |plan| plan.steps.contains_key("tts"))
    }

    fn prepare(
        config: &DeploymentConfig,
        mut overrides: HashMap<String, Arc<LlmService>>,
        admission: Arc<AdmissionState>,
    ) -> Result<Self> {
        config.validate()?;
        let graphs = GraphPublication::compile(config)?;
        if let Some(saved) = &config.publication {
            // Older plans have no candidate table. Re-derive it from the same
            // wiring only after validating every persisted field and digest.
            let mut checked = graphs.clone();
            if saved.active.plan.bindings.is_empty() {
                checked.active.plan.bindings.clear();
            }
            if saved
                .live
                .as_ref()
                .is_some_and(|g| g.plan.bindings.is_empty())
                && let Some(live) = &mut checked.live
            {
                live.plan.bindings.clear();
            }
            ensure!(
                saved == &checked,
                "published graph or plan does not match its deployment"
            );
        }
        let mut instances = HashMap::<String, Arc<ModelBinding>>::new();
        let mut bind = |id: &str| -> Result<Arc<ModelBinding>> {
            if let Some(found) = instances.get(id) {
                return Ok(found.clone());
            }
            let profile = config.llm_profile(id)?;
            let (protocol, endpoint, credential_env) =
                match config.llm_provider_profile(&profile.provider)? {
                    LlmProviderProfileRef::OpenAi(p) => (
                        match p.api_family {
                            OpenAiApiFamily::ChatCompletions => "openai/v1/chat/completions",
                            OpenAiApiFamily::Responses => "openai/v1/responses",
                        }
                        .to_owned(),
                        &p.base_url,
                        &p.credential_env,
                    ),
                    LlmProviderProfileRef::Anthropic(p) => (
                        format!("anthropic/v1/messages@{}", p.version),
                        &p.base_url,
                        &p.credential_env,
                    ),
                    LlmProviderProfileRef::Gemini(p) => (
                        "gemini/v1beta/generateContent".to_owned(),
                        &p.base_url,
                        &p.credential_env,
                    ),
                };
            let client = match overrides.remove(id) {
                Some(client) => client,
                None => Arc::from(factory::create_llm(config, id).with_context(|| {
                    format!("deployment.profiles.{id} could not construct client")
                })?),
            };
            let binding = Arc::new(ModelBinding {
                version: config.version,
                generation: Uuid::new_v4(),
                profile: id.into(),
                protocol,
                endpoint: endpoint.clone(),
                credential_env: credential_env.clone(),
                model: profile.model.clone(),
                combinations: profile
                    .combinations
                    .iter()
                    .filter(|mode| client.combinations().contains(mode))
                    .cloned()
                    .collect(),
                max_output_tokens: profile.request.max_output_tokens,
                client,
            });
            instances.insert(id.into(), binding.clone());
            Ok(binding)
        };
        let mut models = BTreeMap::new();
        let conversation = bind(&graphs.active.plan.profile)?;
        models.insert(conversation.profile.clone(), conversation.clone());
        for node in graphs.active.plan.bindings.values() {
            for id in &node.candidates {
                if !models.contains_key(id) {
                    models.insert(id.clone(), bind(id)?);
                }
            }
        }
        let mut live_models = BTreeMap::new();
        for live in config.live.iter().chain(&config.autoflow.live) {
            live_models.insert(live.provider.clone(), LiveBinding::prepare(config, live)?);
        }
        let snapshot = Self {
            version: config.version,
            live: graphs
                .live
                .as_ref()
                .and_then(|v| live_models.get(&v.plan.profile))
                .cloned(),
            models,
            live_models,
            admission,
            decision: None,
            conversation,
            graph: Some(Arc::new(graphs.active.plan)),
            graph_definition: Some(Arc::new(graphs.active.graph)),
            live_graph: graphs.live.as_ref().map(|v| Arc::new(v.plan.clone())),
            live_definition: graphs.live.map(|v| Arc::new(v.graph)),
            memory_capture: config
                .memory_capture
                .as_deref()
                .map(&mut bind)
                .transpose()?,
            maintenance: config.maintenance.as_deref().map(&mut bind).transpose()?,
            insights: config.insights.as_deref().map(&mut bind).transpose()?,
            cache_review: config.cache_review.as_deref().map(&mut bind).transpose()?,
            descriptor: Some(Arc::new(config.clone())),
        };
        ensure!(
            overrides.is_empty(),
            "injected client must have an explicit task binding"
        );
        Ok(snapshot)
    }
}

#[derive(Clone, Serialize, utoipa::ToSchema, Debug)]
pub struct DeploymentStatus {
    pub committed_version: Option<u64>,
    pub active_version: Option<u64>,
    pub generation: Option<Uuid>,
    pub last_failure: Option<String>,
    /// Complete, validated declaration. Credentials are environment references only.
    pub deployment: Option<DeploymentConfig>,
}

#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error("deployment.version does not match the expected version")]
    Conflict,
    #[error("{0}")]
    Invalid(String),
    #[error("deployment could not be committed")]
    Commit,
    #[error("deployment is unavailable pending recovery")]
    Unavailable,
}

struct Active {
    // A connection-only install has no executable graph or model endpoint.
    directory: Option<DeploymentConfig>,
    snapshot: Option<Arc<DeploymentSnapshot>>,
    committed: Option<u64>,
    failure: Option<String>,
}

impl Active {
    fn prepare(
        config: &DeploymentConfig,
        overrides: HashMap<String, Arc<LlmService>>,
        admission: Arc<AdmissionState>,
    ) -> Result<Self> {
        if config.conversation.is_empty() {
            config.validate()?;
            ensure!(
                overrides.is_empty(),
                "a model override needs an enabled task"
            );
            return Ok(Self {
                directory: Some(config.clone()),
                committed: Some(config.version),
                snapshot: None,
                failure: None,
            });
        }
        DeploymentSnapshot::prepare(config, overrides, admission).map(Self::new)
    }

    fn descriptor(&self) -> Option<&DeploymentConfig> {
        self.directory
            .as_ref()
            .or_else(|| self.snapshot.as_ref()?.descriptor.as_deref())
    }

    fn new(snapshot: DeploymentSnapshot) -> Self {
        Self {
            directory: None,
            committed: Some(snapshot.version),
            snapshot: Some(Arc::new(snapshot)),
            failure: None,
        }
    }

    fn status(&self) -> DeploymentStatus {
        let current = self.snapshot.as_deref();
        DeploymentStatus {
            committed_version: self.committed,
            active_version: current.map(|s| s.version),
            generation: current.map(|s| s.conversation.generation),
            last_failure: self.failure.clone(),
            deployment: self.descriptor().cloned().map(|mut d| {
                // The deployment API owns bindings only. Graphs have their own
                // optimistic revision and must pass a fresh compilation preview.
                d.publication = None;
                d
            }),
        }
    }

    fn reject(&mut self, reason: PublishError) -> Result<DeploymentStatus, PublishError> {
        self.failure = Some(reason.to_string());
        Err(reason)
    }
}

pub struct DeploymentManager {
    admission: Arc<AdmissionState>,
    probes: evidence::ProbeRegistry,
    verified: RwLock<Vec<evidence::Evidence>>,
    path: PathBuf,
    state: RwLock<Active>,
    pub(crate) publisher: Arc<tokio::sync::Mutex<()>>,
    pub(crate) preview_nonce: Uuid,
}

impl DeploymentManager {
    pub fn new(config: &ServerConfig, overrides: HashMap<String, Arc<LlmService>>) -> Result<Self> {
        let admission = Arc::new(AdmissionState::new(
            config.profiles.voice.keys().cloned().collect(),
        ));
        let active = Active::prepare(&config.deployment, overrides, admission.clone())?;
        Ok(Self {
            admission,
            probes: Default::default(),
            verified: Default::default(),
            path: config.config_path.clone(),
            state: RwLock::new(active),
            publisher: Arc::default(),
            preview_nonce: Uuid::new_v4(),
        })
    }

    pub fn snapshot(&self) -> Result<Arc<DeploymentSnapshot>> {
        self.state
            .read()
            .ok()
            .and_then(|s| s.snapshot.clone())
            .context("deployment unavailable")
    }

    pub fn status(&self) -> Result<DeploymentStatus, PublishError> {
        Ok(self
            .state
            .read()
            .map_err(|_| PublishError::Unavailable)?
            .status())
    }

    pub fn publish(
        &self,
        expected: u64,
        mut candidate: DeploymentConfig,
    ) -> Result<DeploymentStatus, PublishError> {
        // Graph checks run before preparation. Report their public validation
        // diagnostic through the same status path, never the candidate itself.
        let invalid = |message| {
            self.state
                .write()
                .map_err(|_| PublishError::Unavailable)?
                .reject(PublishError::Invalid(message))
        };
        if candidate.publication.is_some() {
            return invalid("graph changes require a graph preview".into());
        }
        let current = self.snapshot().map_err(|_| PublishError::Unavailable)?;
        if let Some(record) = current.descriptor.as_ref() {
            if candidate
                .profiles
                .keys()
                .any(|id| !record.profiles.contains_key(id))
            {
                return invalid("new profiles require an onboarding preview".into());
            }
            if candidate.evidence != record.evidence
                || record.autoflow.policies.iter().any(|(id, policy)| {
                    policy.require_evidence
                        && (candidate.autoflow.policies.get(id).is_none_or(|p| {
                            // Administrators can set bounds, but changing the identity,
                            // scope or evidence of an approved model needs a new preview.
                            let mut allowed = policy.clone();
                            allowed.cost_micros = p.cost_micros;
                            allowed.latency_ms = p.latency_ms;
                            allowed.context_tokens = p.context_tokens;
                            p != &allowed
                        }) || record.profiles.get(id) != candidate.profiles.get(id)
                            || record.providers.get(&record.profiles[id].provider)
                                != candidate.providers.get(&record.profiles[id].provider)
                            || record.autoflow.disabled.contains(id)
                                != candidate.autoflow.disabled.contains(id))
                })
            {
                return invalid(
                    "verified connections and capability evidence require an onboarding preview"
                        .into(),
                );
            }
        }
        // Recompile the existing wiring and keep the inactive history.
        // A deployment edit cannot restore a draft or its old credentials.
        candidate.publication = current
            .descriptor
            .as_ref()
            .and_then(|d| d.publication.clone());
        let compiled = candidate
            .validate()
            .and_then(|_| GraphPublication::compile(&candidate))
            .and_then(|graphs| {
                graph::check_required(&candidate, &graphs.active.plan)?;
                Ok(graphs)
            });
        match compiled {
            Ok(graphs) if candidate.publication.is_some() => candidate.publication = Some(graphs),
            Ok(_) => {}
            Err(error) => return invalid(error.to_string()),
        }
        self.publish_using(
            expected,
            candidate,
            |path, version, next| {
                crate::config::publication::commit_bound(
                    path,
                    version,
                    next,
                    current.descriptor.as_ref().context("missing deployment")?,
                    None,
                )
            },
            ServerConfig::load,
        )
    }

    pub(crate) fn graph_state(
        &self,
    ) -> Result<(DeploymentConfig, GraphPublication, GraphDraft), PublishError> {
        let current = self.snapshot().map_err(|_| PublishError::Unavailable)?;
        let config = current
            .descriptor
            .as_deref()
            .cloned()
            .ok_or(PublishError::Unavailable)?;
        let graphs = match &config.publication {
            Some(graphs) => graphs.clone(),
            None => GraphPublication::compile(&config).map_err(|_| PublishError::Unavailable)?,
        };
        let draft = crate::config::publication::graph_draft(&self.path, &graphs)
            .map_err(|_| PublishError::Unavailable)?;
        Ok((config, graphs, draft))
    }

    pub(crate) fn save_graph(
        &self,
        expected: &DeploymentConfig,
        draft: &GraphDraft,
        next: &GraphDraft,
    ) -> Result<(), PublishError> {
        crate::config::publication::save_graph_draft(&self.path, expected, draft, next)
            .map_err(|e| e.downcast::<PublishError>().unwrap_or(PublishError::Commit))
    }

    pub(crate) fn publish_graph(
        &self,
        current: &DeploymentConfig,
        draft: &GraphDraft,
        item: GraphVersion,
    ) -> Result<(), PublishError> {
        let mut candidate = current.clone();
        let mut publication = match &current.publication {
            Some(p) => p.clone(),
            None => GraphPublication::compile(current).map_err(|_| PublishError::Unavailable)?,
        };
        candidate.version = current
            .version
            .checked_add(1)
            .ok_or(PublishError::Conflict)?;
        publication.revision = draft
            .revision
            .checked_add(1)
            .ok_or(PublishError::Conflict)?;
        publication.selected_live = item.plan.mode == "live";
        let displaced = if publication.selected_live {
            publication
                .live
                .replace(item)
                .ok_or(PublishError::Conflict)?
        } else {
            candidate.conversation = item.plan.profile.clone();
            std::mem::replace(&mut publication.active, item)
        };
        publication.history.insert(0, displaced);
        publication.history.truncate(GraphPublication::HISTORY);
        candidate.publication = Some(publication);
        let compiled = GraphPublication::compile(&candidate)
            .map_err(|e| PublishError::Invalid(e.to_string()))?;
        let selected = |p: &GraphPublication| {
            if p.selected_live {
                p.live.as_ref().map(|v| v.plan.clone())
            } else {
                Some(p.active.plan.clone())
            }
        };
        if candidate.publication.as_ref().and_then(selected) != selected(&compiled) {
            return Err(PublishError::Conflict);
        }
        graph::check_required(&candidate, &compiled.active.plan)
            .map_err(|e| PublishError::Invalid(e.to_string()))?;
        candidate.publication = Some(compiled);
        self.publish_using(
            current.version,
            candidate,
            |path, version, next| {
                crate::config::publication::commit_bound(path, version, next, current, Some(draft))
            },
            ServerConfig::load,
        )
        .map(|_| ())
    }

    fn publish_using(
        &self,
        expected: u64,
        candidate: DeploymentConfig,
        commit: impl FnOnce(&std::path::Path, u64, &DeploymentConfig) -> Result<()>,
        reload: impl FnOnce(&std::path::Path) -> Result<ServerConfig>,
    ) -> Result<DeploymentStatus, PublishError> {
        let prepared = Active::prepare(&candidate, HashMap::new(), self.admission.clone());
        let mut state = self.state.write().map_err(|_| PublishError::Unavailable)?;
        let ready = match prepared {
            Ok(value) => value,
            Err(error) => return state.reject(PublishError::Invalid(error.to_string())),
        };
        let Some(active) = state.descriptor() else {
            return state.reject(PublishError::Unavailable);
        };
        if self.path.as_os_str().is_empty() {
            return state.reject(PublishError::Unavailable);
        }
        let retry = candidate == *active
            && (expected == active.version || expected.checked_add(1) == Some(active.version));
        if !retry
            && (active.version != expected || expected.checked_add(1) != Some(candidate.version))
        {
            return state.reject(PublishError::Conflict);
        }
        // Existing device and vector workers own these ports. A partial hot swap would
        // mix two embedding spaces or change a live speaker. Reject it before commit.
        if !same_ports(active, &candidate) {
            return state.reject(PublishError::Invalid(
                "deployment service change requires drained workers and restart".into(),
            ));
        }
        // A local match can be stale after another publisher commits. A retry
        // never writes, but still reconciles the authoritative record below.
        let result = if retry {
            Ok(())
        } else {
            commit(&self.path, expected, &candidate)
        };
        let conflict = result.as_ref().err().is_some_and(|e| {
            matches!(
                e.downcast_ref::<PublishError>(),
                Some(PublishError::Conflict)
            )
        });
        // Even an error may be a durable commit. Reconcile while admission is closed.
        let disk = reload(&self.path).ok().map(|v| v.deployment);
        if disk.as_ref() == Some(&candidate) {
            if retry {
                state.failure = None;
                return Ok(state.status());
            }
            self.admission.updated(active, &candidate);
            *state = ready;
            if conflict {
                return state.reject(PublishError::Conflict);
            }
            return Ok(state.status());
        }
        if result.is_err() && disk.as_ref() == Some(active) {
            return state.reject(if conflict {
                PublishError::Conflict
            } else {
                PublishError::Commit
            });
        }
        // A separate publisher may have won the file lock. Reconcile its whole
        // deployment before admitting another task on this instance.
        if let Some(ref winner) = disk
            && winner.version > active.version
            && same_ports(active, winner)
            && let Ok(recovered) = Active::prepare(winner, HashMap::new(), self.admission.clone())
        {
            self.admission.updated(active, winner);
            *state = recovered;
            return state.reject(PublishError::Conflict);
        }
        state.committed = disk.as_ref().map(|d| d.version);
        state.directory = None;
        state.snapshot = None;
        state.reject(PublishError::Unavailable)
    }

    #[cfg(test)]
    pub(crate) fn injected(conversation: Arc<LlmService>) -> Self {
        let admission = Arc::new(AdmissionState::new(Default::default()));
        let snapshot = DeploymentSnapshot {
            decision: None,
            models: BTreeMap::new(),
            live_models: BTreeMap::new(),
            admission: admission.clone(),
            graph: None,
            graph_definition: None,
            live_graph: None,
            live_definition: None,
            version: 1,
            live: None,
            conversation: Arc::new(ModelBinding::injected(1, conversation)),
            memory_capture: None,
            maintenance: None,
            insights: None,
            cache_review: None,
            descriptor: None,
        };
        Self {
            admission,
            probes: Default::default(),
            verified: Default::default(),
            path: PathBuf::new(),
            state: RwLock::new(Active::new(snapshot)),
            publisher: Arc::default(),
            preview_nonce: Uuid::new_v4(),
        }
    }
}

fn same_ports(a: &DeploymentConfig, b: &DeploymentConfig) -> bool {
    if a.stt != b.stt
        || a.tts != b.tts
        || a.easy_turn != b.easy_turn
        || a.whisper_cpp != b.whisper_cpp
        || a.gpt_sovits != b.gpt_sovits
        || a.embedding != b.embedding
    {
        return false;
    }
    let Some(id) = &a.embedding else { return true };
    let profile = &a.profiles[id];
    b.profiles.get(id) == Some(profile)
        && a.providers.get(&profile.provider) == b.providers.get(&profile.provider)
}

/// Validate all configured transports without starting any worker or calling a remote service.
pub fn preflight(config: &ServerConfig) -> Result<()> {
    DeploymentManager::new(config, HashMap::new())?;
    factory::create_turn_detector(&config.deployment.easy_turn)?;
    factory::create_stt(&config.deployment)?;
    factory::create_tts(config)?;
    factory::create_embedding(&config.deployment)?;
    Ok(())
}

#[cfg(all(test, feature = "llm-openai"))]
mod tests {
    use super::*;
    use crate::config::commit_deployment;
    use std::{fs, sync::Barrier};

    struct Install(PathBuf);
    impl Install {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("alia-publication-{}", Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            let path = dir.join("server.toml");
            fs::write(&path, include_bytes!("../../../config/server.example.toml")).unwrap();
            Self(path)
        }
        fn config(&self) -> ServerConfig {
            ServerConfig::load(&self.0).unwrap()
        }
        fn open(&self) -> DeploymentManager {
            DeploymentManager::new(&self.config(), HashMap::new()).unwrap()
        }
        fn next(&self, model: &str) -> DeploymentConfig {
            let mut next = self.config().deployment;
            next.version += 1;
            next.profiles.get_mut(&next.conversation).unwrap().model = model.into();
            next
        }
    }
    impl Drop for Install {
        fn drop(&mut self) {
            fs::remove_dir_all(self.0.parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn p1_07_policy_limits_precedence_and_revocation_before_retry() {
        use crate::config::{Preference, ProfilePolicy};
        use tokio::time::Instant;
        let install = Install::new();
        let mut config = install.config().deployment;
        let mut second = config.profiles["chat"].clone();
        second.model = "second".into();
        config.profiles.insert("b".into(), second);
        config.autoflow.enabled = vec!["chat".into(), "b".into()];
        for (id, cost, latency) in [("chat", 20, 10), ("b", 10, 20)] {
            config.autoflow.policies.insert(
                id.into(),
                ProfilePolicy {
                    cost_micros: Some(cost),
                    latency_ms: Some(latency),
                    ..Default::default()
                },
            );
        }
        let admission = Arc::new(AdmissionState::new(Default::default()));
        let prepare = |c: &DeploymentConfig| {
            Arc::new(DeploymentSnapshot::prepare(c, HashMap::new(), admission.clone()).unwrap())
        };
        let now = Instant::now();
        let d = TurnDemand::default();
        let select = |c: &DeploymentConfig| prepare(c).select_turn(&d, now).unwrap();
        assert_eq!(select(&config).conversation.profile, "chat");
        config.autoflow.preference = Some(Preference::Cost);
        assert_eq!(select(&config).conversation.profile, "b");
        config.autoflow.preference = Some(Preference::Latency);
        assert_eq!(select(&config).conversation.profile, "chat");
        config.autoflow.preferred = Some("b".into());
        let held = select(&config);
        assert_eq!(held.conversation.profile, "b");
        let budget = u64::from(held.graph.as_ref().unwrap().budget);
        let mut capped = TurnDemand {
            max_cost_micros: Some(10 * budget),
            ..d.clone()
        };
        let exact = held.select_turn(&capped, now).unwrap();
        assert_eq!(exact.decision.as_ref().unwrap().excluded["chat"], "budget");
        let mut private = config.clone();
        private.autoflow.local_only = true;
        private.embedding = Some("vector".into());
        private.profiles.insert("vector".into(), serde_json::from_value(serde_json::json!({
            "kind":"embedding", "provider":"remote", "model":"vector", "dimensions":32, "combinations":[]
        })).unwrap());
        private.providers.insert("remote".into(), serde_json::from_value(serde_json::json!({
            "type":"openai", "base_url":"https://cloud.invalid/v1", "credential_env":"ALIA_MODEL_UNUSED_FIXTURE"
        })).unwrap());
        let blocked = prepare(&private).select_turn(&d, now).err().unwrap();
        assert_eq!(blocked.excluded["b"], "local_only");
        private.profiles.get_mut("vector").unwrap().provider = "local".into();
        assert!(prepare(&private).select_turn(&d, now).is_ok());
        assert_eq!(
            prepare(&private)
                .select_turn(&capped, now)
                .err()
                .unwrap()
                .excluded["b"],
            "budget_unknown"
        );
        capped.max_cost_micros = Some(10 * budget - 1);
        assert!(held.select_turn(&capped, now).is_err());
        assert!(
            held.select_turn(
                &TurnDemand {
                    deadline: Some(now),
                    ..d.clone()
                },
                now
            )
            .is_err()
        );
        let mut revoked = config.clone();
        revoked.version += 1;
        revoked.autoflow.enabled = vec!["chat".into()];
        revoked.autoflow.preferred = None;
        revoked.autoflow.disabled.push("b".into());
        admission.updated(&config, &revoked);
        assert!(held.check_authority().is_err());
        assert!(held.select_again(&d, now).is_err());
        assert_eq!(select(&revoked).conversation.profile, "chat");
    }

    #[test]
    #[cfg(feature = "llm-gemini")]
    fn p0_07_conversion_targets_extend_only_after_exact_consent() {
        let install = Install::new();
        let mut server = install.config();
        let mut config: DeploymentConfig = serde_json::from_value(serde_json::json!({
            "version":1,"conversation":"a","autoflow":{"enabled":["a"]},
            "providers":{
                "alpha":{"type":"gemini","base_url":"http://127.0.0.1:1","credential_env":""},
                "beta":{"type":"gemini","base_url":"http://127.0.0.1:2","credential_env":""}
            },
            "profiles":{
                "a":{"provider":"alpha","model":"A","combinations":["text","multimodal"]},
                "b":{"provider":"beta","model":"B","combinations":["text"]}
            }
        }))
        .unwrap();
        let mut publication = GraphPublication::compile(&config).unwrap();
        let mut graph = graph::templates(&config)["composite"].clone();
        graph.confirmed = true;
        publication.active =
            GraphVersion::compile(&config, graph.clone(), Layout::default()).unwrap();
        let original = publication.active.conversion_destination.clone();
        config.publication = Some(publication);
        server.deployment = config;
        let manager = DeploymentManager::new(&server, HashMap::new()).unwrap();
        let actor = Uuid::new_v4();
        let mut change = AutoFlowChange {
            expected_version: 1,
            deployment: manager.status().unwrap().deployment.unwrap(),
            action: ChangeAction::Enable,
            ids: vec!["b".into()],
            digest: None,
            approved_destinations: vec![],
        };
        let preview = manager.preview_autoflow(actor, &change).unwrap();
        assert!(preview.can_apply);
        assert_eq!(preview.destinations, ["http://127.0.0.1:2"]);
        assert!(preview.limited.iter().any(|v| v.contains("summarize")));
        change.digest = Some(preview.digest);
        assert!(matches!(
            manager.apply_autoflow(actor, &change),
            Err(PublishError::Invalid(_))
        ));
        assert_eq!(manager.snapshot().unwrap().version, 1);
        // Exercise the same commit against a fresh isolated installation.
        let mut document: toml::Value =
            toml::from_str(&fs::read_to_string(&install.0).unwrap()).unwrap();
        document["deployment"] = toml::Value::try_from(&server.deployment).unwrap();
        fs::write(&install.0, toml::to_string(&document).unwrap()).unwrap();
        change.approved_destinations = preview.destinations;
        manager.apply_autoflow(actor, &change).unwrap();
        let active = install.open().graph_state().unwrap().1.active;
        assert_eq!(active.graph, graph);
        assert_ne!(active.conversion_destination, original);
        assert_eq!(active.plan.bindings["summarize"].candidates, ["a", "b"]);
        assert_eq!(active.plan.bindings["transcribe"].candidates, ["a"]);
    }

    #[test]
    fn p0_08_only_verified_optional_modes_reach_dispatch() {
        let install = Install::new();
        let mut config = install.config().deployment;
        config
            .autoflow
            .policies
            .entry("chat".into())
            .or_default()
            .require_evidence = true;
        let text = evidence::record(
            &config,
            "chat",
            "text",
            evidence::Source::TrustedAdapter,
            evidence::State::Confirmed,
            chrono::Utc::now().timestamp() + 3600,
        )
        .unwrap();
        config.evidence.push(text);
        let prepared = Arc::new(
            DeploymentSnapshot::prepare(
                &config,
                HashMap::new(),
                Arc::new(AdmissionState::new(Default::default())),
            )
            .unwrap(),
        );
        let now = tokio::time::Instant::now();
        let selected = prepared.select_turn(&TurnDemand::default(), now).unwrap();
        assert!(!selected.conversation.supports_stream(false));
        assert!(!selected.conversation.supports_tools(false));
        assert!(
            prepared
                .select_turn(
                    &TurnDemand {
                        tools: true,
                        ..Default::default()
                    },
                    now
                )
                .is_err()
        );
        assert!(Arc::ptr_eq(
            &prepared.conversation.client,
            &selected.conversation.client
        ));
    }

    #[test]
    fn p5_05_partial_graph_commits_recover_the_entire_record_or_keep_the_draft() {
        use crate::config::publication::testing::{Stage, fail_once};
        for stage in [
            Stage::FileSync,
            Stage::MarkerDurable,
            Stage::Published,
            Stage::MarkerRemoved,
        ] {
            let install = Install::new();
            let manager = install.open();
            let (active, _, draft) = manager.graph_state().unwrap();
            let mut edited = draft.clone();
            edited.revision += 1;
            edited.layout.zoom = 1.5;
            edited.graph.budget = 7;
            manager.save_graph(&active, &draft, &edited).unwrap();
            let candidate =
                GraphVersion::compile(&active, edited.graph.clone(), edited.layout.clone())
                    .unwrap();
            let _guard = fail_once(&install.0, stage);
            let outcome = manager.publish_graph(&active, &edited, candidate.clone());
            let restarted = install.open();
            let (disk, publication, reopened) = restarted.graph_state().unwrap();
            assert_eq!(manager.snapshot().unwrap().version, disk.version);
            assert_eq!(reopened.graph, edited.graph);
            assert_eq!(reopened.layout, edited.layout);
            if stage == Stage::FileSync {
                assert!(matches!(outcome, Err(PublishError::Commit)));
                assert_eq!(disk.version, 1);
                assert!(disk.publication.is_none());
                assert_eq!(reopened.revision, edited.revision);
                assert_ne!(publication.active.plan.digest, candidate.plan.digest);
            } else {
                outcome.unwrap();
                assert_eq!(disk.version, 2);
                assert_eq!(publication.active.plan, candidate.plan);
                assert_eq!(publication.active.version, 2);
                assert_eq!(publication.history[0].version, 1);
                assert_eq!(reopened.revision, edited.revision + 1);
                let mut invalid = install.config();
                invalid
                    .deployment
                    .publication
                    .as_mut()
                    .unwrap()
                    .active
                    .plan
                    .budget = 9;
                assert!(DeploymentManager::new(&invalid, HashMap::new()).is_err());
            }
        }
    }

    #[test]
    fn p5_05_file_lock_serializes_drafts_and_identical_publications_between_managers() {
        let install = Install::new();
        let first = install.open();
        let second = install.open();
        let (active, graphs, draft) = first.graph_state().unwrap();
        let mut edited = draft.clone();
        edited.revision += 1;
        edited.graph.budget = 5;
        first.save_graph(&active, &draft, &edited).unwrap();
        assert!(matches!(
            second.save_graph(&active, &draft, &edited),
            Err(PublishError::Conflict)
        ));
        assert!(matches!(
            second.publish_graph(&active, &draft, graphs.active),
            Err(PublishError::Conflict)
        ));
        assert_eq!(install.config().deployment.version, 1);
        let candidate =
            GraphVersion::compile(&active, edited.graph.clone(), edited.layout.clone()).unwrap();
        let barrier = Barrier::new(2);
        let outcomes = std::thread::scope(|scope| {
            let publish = |manager: &DeploymentManager| {
                barrier.wait();
                manager.publish_graph(&active, &edited, candidate.clone())
            };
            let left = scope.spawn({
                let manager = &first;
                move || publish(manager)
            });
            let right = scope.spawn({
                let manager = &second;
                move || publish(manager)
            });
            [left.join().unwrap(), right.join().unwrap()]
        });
        assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(
            outcomes
                .iter()
                .filter(|r| matches!(r, Err(PublishError::Conflict)))
                .count(),
            1
        );
        for manager in [&first, &second, &install.open()] {
            let snapshot = manager.snapshot().unwrap();
            assert_eq!(snapshot.version, 2);
            assert_eq!(snapshot.graph.as_deref(), Some(&candidate.plan));
        }
    }

    #[test]
    fn p5_02_live_and_office_require_verified_protocol_combinations() {
        let mut config = Install::new().config().deployment;
        let profile = config.profiles.get_mut("chat").unwrap();
        profile.combinations.push("office_documents".into());
        assert!(config.validate().is_err());
        config.providers.insert(
            "local".into(),
            serde_json::from_value(serde_json::json!(
                {"type":"gemini","base_url":"http://127.0.0.1:4356","credential_env":""}
            ))
            .unwrap(),
        );
        assert!(config.validate().is_err());
        config
            .profiles
            .get_mut("chat")
            .unwrap()
            .combinations
            .push("multimodal".into());
        config.validate().unwrap();
        config.live = Some(crate::config::LiveConfig {
            provider: "local".into(),
            model: "live-endpoint-v2".into(),
            tools: false,
            combination: "audio_translation".into(),
        });
        assert!(config.validate().is_err());
        config.live.as_mut().unwrap().combination = "manual_av_image_text_audio".into();
        config.validate().unwrap();
        for id in ["audio-translation", "models/nested", "../", ""] {
            config.live.as_mut().unwrap().model = id.into();
            assert!(config.validate().is_err());
        }
    }

    #[test]
    fn p0_04_construction_commit_uncertainty_and_release() {
        let install = Install::new();
        let manager = install.open();
        let first = manager.snapshot().unwrap();
        let old = Arc::downgrade(&first.conversation.client);
        let next = install.next("replacement");
        let mut invalid = next.clone();
        if let crate::config::LlmProviderProfileSection::OpenAi(p) =
            invalid.providers.get_mut("local").unwrap()
        {
            p.credential_env = format!(
                "ALIA_MODEL_{}",
                Uuid::new_v4().simple().to_string().to_uppercase()
            );
        }
        assert!(matches!(
            manager.publish(1, invalid),
            Err(PublishError::Invalid(_))
        ));
        assert!(matches!(
            manager.publish_using(
                1,
                next.clone(),
                |_, _, _| anyhow::bail!("before commit"),
                ServerConfig::load
            ),
            Err(PublishError::Commit)
        ));
        assert!(Arc::ptr_eq(&first, &manager.snapshot().unwrap()));
        assert_eq!(install.config().deployment.version, 1);
        let status = manager
            .publish_using(
                1,
                next.clone(),
                |path, expected, value| {
                    commit_deployment(path, expected, value)?;
                    anyhow::bail!("lost acknowledgement before pointer swap")
                },
                ServerConfig::load,
            )
            .unwrap();
        assert_eq!(
            (status.committed_version, status.active_version),
            (Some(2), Some(2))
        );
        assert_eq!(
            manager.publish(1, next).unwrap().generation,
            status.generation
        );
        assert!(old.upgrade().is_some());
        drop(first);
        assert!(old.upgrade().is_none());
        assert_eq!(
            install.open().snapshot().unwrap().conversation.model,
            "replacement"
        );
        let third = install.next("after-interrupt");
        assert!(matches!(
            manager.publish_using(2, third, commit_deployment, |_| anyhow::bail!(
                "read unavailable"
            )),
            Err(PublishError::Unavailable)
        ));
        assert!(manager.snapshot().is_err());
        assert_eq!(manager.status().unwrap().active_version, None);
        assert_eq!(
            install.open().snapshot().unwrap().conversation.model,
            "after-interrupt"
        );
    }

    #[test]
    fn p0_04_distinct_managers_recover_the_winning_record() {
        let install = Install::new();
        let first = install.open();
        let other = install.open();
        let winner = install.next("winner");
        let loser = install.next("loser");
        first.publish(1, winner.clone()).unwrap();
        assert!(matches!(
            other.publish(1, loser),
            Err(PublishError::Conflict)
        ));
        assert_eq!(other.status().unwrap().deployment, Some(winner));
        assert_eq!(other.snapshot().unwrap().conversation.model, "winner");
        assert_eq!(
            install.open().snapshot().unwrap().conversation.model,
            "winner"
        );
    }

    #[test]
    fn p0_04_two_writers_one_commit_and_one_generation() {
        let install = Install::new();
        let manager = install.open();
        let barrier = Barrier::new(3);
        let a = install.next("candidate-a");
        let b = install.next("candidate-b");
        let results = std::thread::scope(|scope| {
            let writer = |candidate| {
                barrier.wait();
                manager.publish(1, candidate)
            };
            let left = scope.spawn(move || writer(a));
            let right = scope.spawn(move || writer(b));
            barrier.wait();
            [left.join().unwrap(), right.join().unwrap()]
        });
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|r| matches!(r, Err(PublishError::Conflict)))
                .count(),
            1
        );
        let restart = install.open().snapshot().unwrap();
        let active = manager.snapshot().unwrap();
        assert_eq!(active.version, 2);
        assert_eq!(active.conversation.model, restart.conversation.model);
        assert_ne!(
            active.conversation.generation,
            restart.conversation.generation
        );
    }

    #[test]
    fn p0_02_bad_candidates_have_identical_cold_and_online_errors() {
        let install = Install::new();
        let manager = install.open();
        let current = manager.snapshot().unwrap();
        for (field, value, location) in [
            (
                "conversation",
                serde_json::json!("missing"),
                "deployment.conversation",
            ),
            ("stt", serde_json::json!("unknown"), "deployment.stt"),
            (
                "embedding",
                serde_json::json!("chat"),
                "deployment.embedding",
            ),
            (
                "combinations",
                serde_json::json!(["text", "multimodal"]),
                "deployment.profiles.chat.combinations",
            ),
            (
                "combinations",
                serde_json::json!(["text", "image", "silent_video", "audio"]),
                "deployment.profiles.chat.combinations",
            ),
            (
                "provider_specific",
                serde_json::json!({"model":"hijack"}),
                "deployment.profiles.chat.provider_specific",
            ),
            (
                "request",
                serde_json::json!({"max_output_tokens":65537}),
                "deployment.profiles.chat.request.max_output_tokens",
            ),
        ] {
            let mut value_config = serde_json::to_value(install.next("invalid")).unwrap();
            if matches!(field, "conversation" | "stt" | "embedding") {
                value_config[field] = value;
            } else {
                value_config["profiles"]["chat"][field] = value;
            }
            let candidate: DeploymentConfig = serde_json::from_value(value_config).unwrap();
            let mut cold = install.config();
            cold.deployment = candidate.clone();
            let cold = DeploymentManager::new(&cold, HashMap::new())
                .err()
                .unwrap()
                .to_string();
            let online = manager.publish(1, candidate).unwrap_err().to_string();
            assert_eq!(cold, online);
            assert!(online.contains(location), "{location}");
            assert!(Arc::ptr_eq(&current, &manager.snapshot().unwrap()));
            assert_eq!(install.config().deployment.version, 1);
        }
    }
}
