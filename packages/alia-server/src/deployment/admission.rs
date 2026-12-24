//! One local decision for each published model node. This module only examines
//! metadata and prebuilt instances. It never opens a provider connection.
use super::{DeploymentConfig, DeploymentSnapshot, ModelBinding, evidence};
use crate::config::Preference;
use anyhow::ensure;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PartKind {
    Text,
    Image,
    Audio,
    Video,
    VideoAudio,
    Pdf,
    Office,
    DeviceAudio,
}

impl PartKind {
    fn label(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::VideoAudio => "video_audio",
            Self::Pdf => "pdf",
            Self::Office => "office",
            Self::DeviceAudio => "device_audio",
        }
    }
}

#[derive(Default, Clone, Debug)]
pub struct TurnDemand {
    pub owner: String,
    pub persona: String,
    pub session: String,
    pub parts: Vec<PartKind>,
    pub history: Vec<PartKind>,
    pub bytes: usize,
    pub text_chars: usize,
    pub tools: bool,
    pub tool_images: bool,
    pub voice: Option<String>,
    pub deadline: Option<Instant>,
    pub allowed: Option<Vec<String>>,
    pub local_only: bool,
    pub max_cost_micros: Option<u64>,
    pub output_tokens: u32,
}

impl TurnDemand {
    fn media(&self) -> BTreeSet<PartKind> {
        self.parts
            .iter()
            .chain(&self.history)
            .copied()
            .filter(|p| *p != PartKind::Text)
            .collect()
    }
    fn summary(&self) -> Vec<String> {
        let mut summary: Vec<_> = self
            .history
            .iter()
            .map(|k| format!("history/{}", k.label()))
            .collect();
        summary.extend(self.parts.iter().map(|k| k.label().to_owned()));
        if self.tools {
            summary.push("tools".into());
        }
        if self.tool_images {
            summary.push("tool_images".into());
        }
        if self.voice.is_some() {
            summary.push("voice".into());
        }
        summary
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Decision {
    pub node: String,
    pub version: u64,
    pub requirements: Vec<String>,
    pub excluded: BTreeMap<String, String>,
    pub selected: String,
    pub reason: String,
    pub retries: u8,
    pub generation: Uuid,
}

#[derive(Debug, Serialize, thiserror::Error)]
#[error("no eligible deployment for {node}")]
pub struct SelectionError {
    pub node: String,
    pub excluded: BTreeMap<String, String>,
}

#[derive(PartialEq, Eq, Hash)]
struct SessionKey {
    owner: String,
    persona: String,
    session: String,
    node: String,
    media: BTreeSet<PartKind>,
    tools: bool,
    voice: bool,
}
#[derive(PartialEq, Eq, Hash)]
struct HealthKey {
    endpoint: String,
    protocol: String,
    model: String,
    revision: String,
    mapping: String,
    account: String,
}

#[derive(Default)]
struct State {
    continuity: HashMap<SessionKey, String>,
    cooldown: HashMap<HealthKey, Instant>,
    revoked_before: HashMap<String, u64>,
}

pub(super) struct AdmissionState {
    state: Mutex<State>,
    voices: BTreeSet<String>,
}

impl AdmissionState {
    pub(super) fn new(voices: BTreeSet<String>) -> Self {
        Self {
            state: Default::default(),
            voices,
        }
    }

    // Ordinary publication never invalidates a lease. Explicit revocation is
    // monotonic, including across a later re-enable of the same profile ID.
    pub(super) fn updated(&self, old: &DeploymentConfig, new: &DeploymentConfig) {
        let mut state = self.state.lock().unwrap();
        for id in old.profiles.keys() {
            if !new.allows(id, "conversation") || !new.profiles.contains_key(id) {
                state.revoked_before.insert(id.clone(), new.version);
            }
        }
        for id in old.live_candidates() {
            if !new.live_candidates().contains(&id) {
                state
                    .revoked_before
                    .insert(format!("live/{id}"), new.version);
            }
        }
    }
}

fn loopback(endpoint: &str) -> bool {
    rig_reqwest::reqwest::Url::parse(endpoint)
        .ok()
        .is_some_and(|url| {
            url.host_str().is_some_and(|host| {
                host == "localhost"
                    || host
                        .trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            })
        })
}

type Selected = Result<Arc<DeploymentSnapshot>, SelectionError>;

impl DeploymentSnapshot {
    pub(crate) fn media_revision(&self, id: &str) -> (&str, &str, &str) {
        let Some(cfg) = &self.descriptor else {
            return ("", "", "");
        };
        let Some(profile) = cfg.profiles.get(id) else {
            return ("", "", "");
        };
        let policy = cfg.autoflow.policies.get(id);
        (
            &profile.provider,
            policy.map(|p| p.revision.as_str()).unwrap_or_default(),
            policy
                .map(|p| p.gateway_revision.as_str())
                .unwrap_or_default(),
        )
    }

    pub fn requested_voice(&self) -> Option<&str> {
        self.descriptor.as_ref()?.autoflow.voice.as_deref()
    }
    pub fn check_authority(&self) -> anyhow::Result<()> {
        let id = if self.decision.as_ref().is_some_and(|d| d.node == "live") {
            let binding = self
                .live
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("missing Live transport"))?;
            binding.check_active()?;
            format!("live/{}", binding.provider)
        } else {
            self.conversation.check_credential()?;
            self.conversation.profile.clone()
        };
        ensure!(
            self.admission
                .state
                .lock()
                .unwrap()
                .revoked_before
                .get(&id)
                .is_none_or(|v| self.version >= *v),
            "model authorization revoked"
        );
        Ok(())
    }

    fn health_key(&self, id: &str, live: bool) -> Option<HealthKey> {
        if live {
            let b = self.live_models.get(id)?;
            return Some(HealthKey {
                endpoint: b.endpoint.clone(),
                protocol: "live".into(),
                model: b.model.clone(),
                revision: String::new(),
                mapping: String::new(),
                account: b.credential_env.clone(),
            });
        }
        let b = self.models.get(id)?;
        let p = self.descriptor.as_ref()?.autoflow.policies.get(id);
        Some(HealthKey {
            endpoint: b.endpoint.clone(),
            protocol: b.protocol.clone(),
            model: b.model.clone(),
            revision: p.map(|p| p.revision.clone()).unwrap_or_default(),
            mapping: p.map(|p| p.gateway_revision.clone()).unwrap_or_default(),
            account: b.credential_env.clone(),
        })
    }

    pub fn cooldown(&self, now: Instant) {
        let live = self.decision.as_ref().is_some_and(|d| d.node == "live");
        let id = self
            .decision
            .as_ref()
            .map(|d| d.selected.as_str())
            .unwrap_or(&self.conversation.profile);
        if let Some(key) = self.health_key(id, live) {
            let mut state = self.admission.state.lock().unwrap();
            state.cooldown.retain(|_, end| *end > now);
            state.cooldown.insert(key, now + Duration::from_secs(30));
        }
    }

    pub fn select_turn(self: &Arc<Self>, demand: &TurnDemand, now: Instant) -> Selected {
        if self.descriptor.is_none() {
            return Ok(self.clone());
        }
        let node = match &self.graph {
            Some(g) if g.mode == "composite" => "summarize",
            Some(g) if g.bindings.contains_key("native_text") && demand.media().is_empty() => {
                "native_text"
            }
            _ => "native",
        };
        self.select_node(node, demand, now)
    }

    pub fn select_node(
        self: &Arc<Self>,
        node: &str,
        demand: &TurnDemand,
        now: Instant,
    ) -> Selected {
        self.choose(node, demand, now, None)
    }

    /// Only the local, pre-dispatch guard calls this. Once a step is reserved
    /// there is no retry API on the transport or the execution plan.
    pub(crate) fn select_again(self: &Arc<Self>, demand: &TurnDemand, now: Instant) -> Selected {
        let prior = self.decision.as_ref().ok_or_else(|| SelectionError {
            node: "native".into(),
            excluded: BTreeMap::new(),
        })?;
        if prior.retries != 0
            || prior.node == "live"
            || self.check_authority().is_err()
            || self
                .graph
                .as_ref()
                .and_then(|g| g.bindings.get(&prior.node))
                .is_none_or(|b| b.fixed)
        {
            return Err(SelectionError {
                node: prior.node.clone(),
                excluded: prior.excluded.clone(),
            });
        }
        self.choose(&prior.node, demand, now, Some(&prior.selected))
    }

    fn choose(
        self: &Arc<Self>,
        node: &str,
        d: &TurnDemand,
        now: Instant,
        failed: Option<&str>,
    ) -> Selected {
        let mut error = SelectionError {
            node: node.into(),
            excluded: BTreeMap::new(),
        };
        let live = node == "live";
        let graph = if live { &self.live_graph } else { &self.graph };
        let Some((cfg, graph)) = self.descriptor.as_ref().zip(graph.as_ref()) else {
            return Err(error);
        };
        let Some(binding) = graph.bindings.get(node) else {
            return Err(error);
        };
        let local_only = cfg.autoflow.local_only || d.local_only;
        // Include services that can receive this turn, even before its first
        // model step. Maintenance and insights are separate background tasks.
        let auxiliaries = [&cfg.embedding, &cfg.memory_capture, &cfg.cache_review];
        let tts = graph.steps.contains_key("tts");
        let remote_auxiliary = local_only
            && ((tts && !loopback(&cfg.gpt_sovits.endpoint))
                || auxiliaries.into_iter().flatten().any(|id| {
                    let provider = &cfg.profiles[id].provider;
                    !loopback(cfg.providers[provider].as_ref().connection().0)
                }));
        let media = d.media();
        let key = SessionKey {
            owner: d.owner.clone(),
            persona: d.persona.clone(),
            session: d.session.clone(),
            node: node.into(),
            media: media.clone(),
            tools: d.tools,
            voice: d.voice.is_some(),
        };
        let mut state = self.admission.state.lock().unwrap();
        let previous = state.continuity.get(&key);
        let mut eligible = Vec::new();
        for (order, id) in binding.candidates.iter().enumerate() {
            let policy = cfg.autoflow.policies.get(id).filter(|_| !live);
            let revoked = if live {
                format!("live/{id}")
            } else {
                id.clone()
            };
            let reject = || -> Result<Uuid, &'static str> {
                if Some(id.as_str()) == failed {
                    return Err("zero_effect");
                }
                if d.deadline.is_some_and(|end| now >= end) {
                    return Err("deadline");
                }
                if d.allowed.as_ref().is_some_and(|a| !a.contains(id)) {
                    return Err("destination");
                }
                if state
                    .revoked_before
                    .get(&revoked)
                    .is_some_and(|v| *v > self.version)
                {
                    return Err("authorization");
                }
                let health = self.health_key(id, live).ok_or("unavailable")?;
                if state.cooldown.get(&health).is_some_and(|end| *end > now) {
                    return Err("cooldown");
                }
                if remote_auxiliary || local_only && !loopback(&health.endpoint) {
                    return Err("local_only");
                }
                if let Some(limit) = d
                    .max_cost_micros
                    .into_iter()
                    .chain(cfg.autoflow.max_cost_micros)
                    .min()
                {
                    let amount = policy.and_then(|p| p.cost_micros).ok_or("budget_unknown")?;
                    if tts || auxiliaries.into_iter().any(Option::is_some) {
                        return Err("budget_unknown");
                    }
                    // Every converter and the final model must satisfy the
                    // same per-call ceiling. Their step count is shared.
                    if amount
                        .checked_mul(u64::from(graph.budget))
                        .is_none_or(|n| n > limit)
                    {
                        return Err("budget");
                    }
                }
                if live {
                    let b = self.live_models.get(id).ok_or("unavailable")?;
                    if (!media.is_disjoint(&BTreeSet::from([
                        PartKind::Video,
                        PartKind::Image,
                        PartKind::VideoAudio,
                    ])) && !b.audiovisual)
                        // Manual activity supports interruption only. A config
                        // claim cannot upgrade the adapter to simultaneous I/O.
                        || cfg.autoflow.simultaneous
                        || (d.tools && !b.tools)
                    {
                        return Err("combination");
                    }
                    b.check_active().map_err(|_| "authorization")?;
                    return Ok(b.generation);
                }
                let b = self.models.get(id).ok_or("unavailable")?;
                if !cfg.allows(id, "conversation") || b.check_credential().is_err() {
                    return Err("authorization");
                }
                if let Some(voice) = d.voice.as_deref()
                    && (cfg.tts.is_none()
                        || !graph.steps.contains_key("tts")
                        || !self.admission.voices.contains(voice))
                {
                    return Err("voice");
                }
                if d.output_tokens > b.max_output_tokens
                    || policy.and_then(|p| p.context_tokens).is_some_and(|n| {
                        // Reserve the complete configured output and a conservative
                        // byte upper bound, without a remote tokenizer or embedder.
                        d.text_chars
                            .saturating_mul(4)
                            .saturating_add(d.bytes)
                            .saturating_add(b.max_output_tokens as usize)
                            > n as usize
                    })
                {
                    return Err("context");
                }
                let forced = cfg.profiles[id]
                    .request
                    .tool_choice
                    .as_deref()
                    .is_some_and(|c| !matches!(c, "none" | "auto"));
                if (d.tools || d.tool_images || forced)
                    && (graph.budget < 2 || !graph.scope.iter().any(|s| s == "tools"))
                {
                    return Err("tools");
                }
                check_combination(cfg, b, d, &media, node)?;
                Ok(b.generation)
            };
            match reject() {
                Err(reason) => {
                    error.excluded.insert(id.clone(), reason.into());
                }
                Ok(generation) => {
                    let preferred = binding.preferred.as_ref() == Some(id);
                    let continuity = previous == Some(id);
                    let metric = match cfg.autoflow.preference {
                        Some(Preference::Cost) => {
                            policy.and_then(|p| p.cost_micros).unwrap_or(u64::MAX)
                        }
                        Some(Preference::Latency) => policy
                            .and_then(|p| p.latency_ms)
                            .map(u64::from)
                            .unwrap_or(u64::MAX),
                        None => 0,
                    };
                    eligible.push(((!preferred, metric, !continuity, order, id), generation));
                }
            }
        }
        let Some(((not_preferred, metric, not_previous, _, id), generation)) =
            eligible.into_iter().min_by_key(|(key, _)| *key)
        else {
            return Err(error);
        };
        let reason = if binding.fixed {
            "fixed"
        } else if !not_preferred {
            "preferred"
        } else if metric != u64::MAX && cfg.autoflow.preference.is_some() {
            if cfg.autoflow.preference == Some(Preference::Cost) {
                "cost"
            } else {
                "latency"
            }
        } else if !not_previous {
            "continuity"
        } else {
            "published_order"
        };
        if !key.session.is_empty() && (live || !self.models[id].stopped_locally()) {
            if state.continuity.len() >= 4096 {
                state.continuity.clear();
            }
            state.continuity.insert(key, id.clone());
        }
        drop(state);
        let mut selected = (**self).clone();
        selected.decision = Some(Decision {
            node: node.into(),
            version: self.version,
            requirements: d.summary(),
            excluded: error.excluded,
            selected: id.clone(),
            reason: reason.into(),
            retries: failed.is_some() as u8,
            generation,
        });
        if live {
            selected.live = Some(self.live_models[id].clone());
            Arc::make_mut(selected.live_graph.as_mut().unwrap()).profile = id.clone();
        } else {
            selected.conversation = self.models[id].clone();
            if cfg
                .autoflow
                .policies
                .get(id)
                .is_some_and(|p| p.require_evidence)
            {
                // Optional tool and streaming paths consult the bound client
                // later. Freeze only the modes proven at this admission.
                let at = chrono::Utc::now().timestamp();
                Arc::make_mut(&mut selected.conversation)
                    .combinations
                    .retain(|mode| {
                        !mode.ends_with("_tools")
                            && !mode.ends_with("_stream")
                            && !matches!(mode.as_str(), "tool_images" | "device_audio_transcript")
                            || evidence::confirmed(cfg, id, mode, at)
                    });
            }
            Arc::make_mut(selected.graph.as_mut().unwrap()).profile = id.clone();
        }
        Ok(Arc::new(selected))
    }
}

fn check_combination(
    cfg: &DeploymentConfig,
    b: &ModelBinding,
    d: &TurnDemand,
    media: &BTreeSet<PartKind>,
    node: &str,
) -> Result<(), &'static str> {
    let id = &b.profile;
    let policy = cfg.autoflow.policies.get(id);
    let require = policy.is_some_and(|p| p.require_evidence);
    let now = chrono::Utc::now().timestamp();
    let confirmed = |name: &str| !require || evidence::confirmed(cfg, id, name, now);
    let has = |name: &str| b.combinations.iter().any(|s| s == name);
    let native = !media.is_empty() && node != "summarize";
    if !has("text") || !confirmed("text") {
        return Err("combination");
    }
    if native {
        if !has("multimodal") || media.contains(&PartKind::Office) && !has("office_documents") {
            return Err("combination");
        }
        if let Some(policy) = policy.filter(|p| !p.inputs.is_empty()) {
            let input = |name: &str| policy.inputs.iter().any(|v| v == name) && confirmed(name);
            if media.len() > 1
                && (!input("mixed")
                    || (require && media != &BTreeSet::from([PartKind::Image, PartKind::Audio])))
            {
                return Err("combination");
            }
            for kind in media {
                if !input(kind.label()) && !(*kind == PartKind::DeviceAudio && input("audio")) {
                    return Err("combination");
                }
            }
        } else if !confirmed("multimodal") {
            return Err("combination");
        }
    }
    let forced = cfg.profiles[id]
        .request
        .tool_choice
        .as_deref()
        .is_some_and(|c| !matches!(c, "none" | "auto"));
    if (d.tools || d.tool_images || forced)
        && (!b.supports_tools(native)
            || !confirmed(if native {
                "multimodal_tools"
            } else {
                "text_tools"
            }))
    {
        return Err("combination");
    }
    if d.tool_images && !(has("tool_images") && confirmed("tool_images")) {
        return Err("combination");
    }
    Ok(())
}
