//! An onboarding edit extends a directory. The active graph and every existing
//! task come from the locked server record, never from the editor draft.
use super::{
    DeploymentConfig, DeploymentManager, DeploymentStatus, GraphPublication, PublishError,
    ServerConfig, evidence,
};
use crate::{
    config::{LlmProfileKind, LlmProviderProfileRef},
    graph,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeAction {
    Save,
    Enable,
    Prefer,
    Disable,
}

#[derive(Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AutoFlowChange {
    pub expected_version: u64,
    pub deployment: DeploymentConfig,
    pub action: ChangeAction,
    pub ids: Vec<String>,
    pub digest: Option<String>,
    #[serde(default)]
    pub approved_destinations: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifyAutoFlow {
    pub change: AutoFlowChange,
    pub id: String,
    pub combination: String,
    pub approval: String,
}

#[derive(Default, Serialize, ToSchema)]
pub struct AutoFlowPreview {
    pub digest: String,
    pub added: Vec<String>,
    pub before: String,
    pub after: String,
    pub limited: Vec<String>,
    pub destinations: Vec<String>,
    pub cost: String,
    pub references: Vec<String>,
    pub can_apply: bool,
    pub offers: BTreeMap<String, evidence::ProbeOffer>,
}

type Result<T> = std::result::Result<T, PublishError>;
fn invalid(reason: &str) -> PublishError {
    PublishError::Invalid(reason.into())
}
fn validate(config: &DeploymentConfig) -> Result<()> {
    config
        .validate()
        .map_err(|e| PublishError::Invalid(e.to_string()))
}
fn connection(config: &DeploymentConfig, id: &str) -> Result<(String, String)> {
    let profile = config
        .llm_profile(id)
        .map_err(|_| invalid("unknown deployment"))?;
    let (url, key) = config
        .llm_provider_profile(&profile.provider)
        .map_err(|_| invalid("unknown connection"))?
        .connection();
    Ok((url.to_owned(), key.to_owned()))
}

fn published(config: &DeploymentConfig) -> Result<Option<GraphPublication>> {
    if config.conversation.is_empty() {
        return Ok(None);
    }
    GraphPublication::compile(config)
        .map(Some)
        .map_err(|e| PublishError::Invalid(e.to_string()))
}
fn daily(publication: Option<&GraphPublication>) -> String {
    let Some(plan) = publication.map(|p| &p.active.plan) else {
        return String::new();
    };
    ["native_text", "native", "summarize"]
        .iter()
        .find_map(|n| plan.bindings.get(*n))
        .and_then(|b| b.preferred.as_ref().or(b.candidates.first()))
        .unwrap_or(&plan.profile)
        .clone()
}

fn capabilities(config: &DeploymentConfig, id: &str) -> Vec<String> {
    let profile = &config.profiles[id];
    let mut values = profile.combinations.clone();
    if let Some(policy) = config
        .autoflow
        .policies
        .get(id)
        .filter(|p| !p.inputs.is_empty())
    {
        values.retain(|s| s != "multimodal" && s != "office_documents");
        values.extend(policy.inputs.clone());
    }
    values.sort();
    values.dedup();
    values.sort_by_key(|item| item != "text");
    values
}

fn coverage(config: &DeploymentConfig, publication: Option<&GraphPublication>) -> BTreeSet<String> {
    let mut values = BTreeSet::new();
    let now = chrono::Utc::now().timestamp();
    if let Some(graph) = publication {
        for binding in graph.active.plan.bindings.values() {
            for id in &binding.candidates {
                let audited = config
                    .autoflow
                    .policies
                    .get(id)
                    .is_some_and(|p| p.require_evidence);
                values.extend(
                    capabilities(config, id)
                        .into_iter()
                        .filter(|name| !audited || evidence::confirmed(config, id, name, now)),
                );
            }
        }
    }
    values
}

impl DeploymentManager {
    fn basis(&self, change: &AutoFlowChange) -> Result<DeploymentConfig> {
        let guard = self.state.read().map_err(|_| PublishError::Unavailable)?;
        let current = guard.descriptor().ok_or(PublishError::Unavailable)?;
        if current.version != change.expected_version
            || change.deployment.version != current.version
        {
            return Err(PublishError::Conflict);
        }
        Ok(current.clone())
    }

    // Start with the trusted descriptor, and admit additions to named entries
    // only. A preview cannot smuggle a task, a price attestation or an adapter.
    fn additions(
        &self,
        current: &DeploymentConfig,
        change: &AutoFlowChange,
    ) -> Result<DeploymentConfig> {
        let mut candidate = current.clone();
        candidate.publication = None;
        let input = &change.deployment;
        let ids: BTreeSet<_> = change.ids.iter().collect();
        if ids.is_empty() || ids.len() > 64 || ids.len() != change.ids.len() {
            return Err(invalid("select unique deployments"));
        }
        for id in &change.ids {
            if let Some(endpoint) = input.autoflow.synthesis.get(id) {
                candidate
                    .autoflow
                    .synthesis
                    .entry(id.clone())
                    .or_insert_with(|| endpoint.clone());
                continue;
            }
            let profile = input
                .profiles
                .get(id)
                .ok_or_else(|| invalid("unknown deployment"))?;
            let provider = input
                .providers
                .get(&profile.provider)
                .ok_or_else(|| invalid("missing connection"))?;
            if !current.providers.contains_key(&profile.provider)
                && match provider.as_ref() {
                    LlmProviderProfileRef::OpenAi(p) => p.health_probe_enabled,
                    LlmProviderProfileRef::Gemini(p) => p.health_probe_enabled,
                    LlmProviderProfileRef::Anthropic(p) => p.health_probe_enabled,
                }
            {
                return Err(invalid("onboarding cannot enable background probes"));
            }
            if !current.profiles.contains_key(id)
                && (profile.request != Default::default() || !profile.provider_specific.is_empty())
            {
                return Err(invalid("onboarding requires the standard model request"));
            }
            candidate
                .providers
                .entry(profile.provider.clone())
                .or_insert_with(|| provider.clone());
            candidate
                .profiles
                .entry(id.clone())
                .or_insert_with(|| profile.clone());
            if !current.profiles.contains_key(id)
                && let Some(p) = input.autoflow.policies.get(id)
            {
                if p.cost_micros.is_some() || p.latency_ms.is_some() {
                    return Err(invalid(
                        "connection form cannot grant price or latency bounds",
                    ));
                }
                candidate.autoflow.policies.insert(id.clone(), p.clone());
            }
        }
        if &candidate != input {
            return Err(invalid(
                "onboarding may only add the selected models and connections",
            ));
        }
        validate(&candidate)?;
        for id in &change.ids {
            if !candidate.profiles.contains_key(id) {
                continue;
            }
            let (endpoint, key) = connection(&candidate, id)?;
            if !key.is_empty()
                && (candidate
                    .evidence
                    .iter()
                    .any(|e| e.credential_env == key && e.endpoint != endpoint)
                    || candidate.providers.values().any(|p| {
                        let (url, k) = p.as_ref().connection();
                        k == key && url != endpoint
                    }))
            {
                return Err(invalid("credential belongs to another destination"));
            }
            if !current.profiles.contains_key(id) {
                let policy = candidate.autoflow.policies.entry(id.clone()).or_default();
                policy.require_evidence = true;
                policy.purposes = vec![
                    if candidate.profiles[id].kind == LlmProfileKind::Chat {
                        "conversation"
                    } else {
                        "embedding"
                    }
                    .into(),
                ];
                candidate.autoflow.disabled.push(id.clone());
            }
        }
        let now = chrono::Utc::now().timestamp();
        for proof in self
            .verified
            .read()
            .map_err(|_| PublishError::Unavailable)?
            .iter()
        {
            if proof.expires_at > now
                && !candidate.evidence.contains(proof)
                && change.ids.iter().any(|id| {
                    evidence::record(
                        &candidate,
                        id,
                        &proof.combination,
                        proof.source,
                        proof.state,
                        proof.expires_at,
                    )
                    .as_ref()
                    .ok()
                        == Some(proof)
                })
            {
                candidate.evidence.push(proof.clone());
            }
        }
        Ok(candidate)
    }

    fn prepare_change(
        &self,
        actor: Uuid,
        change: &AutoFlowChange,
    ) -> Result<(AutoFlowPreview, DeploymentConfig, DeploymentConfig)> {
        use ChangeAction::*;
        let current = self.basis(change)?;
        let now = chrono::Utc::now().timestamp();
        let mut next = self.additions(&current, change)?;
        let graphs = published(&current)?;
        let before = daily(graphs.as_ref());
        let mut preview = AutoFlowPreview {
            can_apply: true,
            after: before.clone(),
            before,
            ..Default::default()
        };
        let mut enabled = current.chat_candidates();
        let mut destinations = BTreeSet::new();
        let mut voice_only = false;
        let automatic = graphs
            .as_ref()
            .is_none_or(|g| g.active.plan.bindings.values().any(|b| !b.fixed));
        if change.action == Prefer && change.ids.len() != 1 {
            return Err(invalid("choose one preferred model"));
        }
        for id in &change.ids {
            let chat = next
                .profiles
                .get(id)
                .is_some_and(|p| p.kind == LlmProfileKind::Chat);
            if change.action == Disable {
                if let Some(graphs) = &graphs {
                    preview
                        .references
                        .extend(graph::references(&graphs.active.graph, id));
                    if let Some(live) = &graphs.live {
                        preview
                            .references
                            .extend(graph::references(&live.graph, id));
                    }
                }
                for (name, task) in [
                    ("memory_capture", &next.memory_capture),
                    ("maintenance", &next.maintenance),
                    ("cache_review", &next.cache_review),
                    ("insights", &next.insights),
                    ("embedding", &next.embedding),
                ] {
                    if task.as_ref() == Some(id) {
                        preview.references.push(name.into());
                    }
                }
                if !preview.references.is_empty() {
                    preview.can_apply = false;
                    continue;
                }
                enabled.retain(|item| item != id);
                if !next.autoflow.disabled.contains(id) {
                    next.autoflow.disabled.push(id.clone());
                }
                if next.autoflow.preferred.as_ref() == Some(id) {
                    next.autoflow.preferred = None;
                }
                continue;
            }
            if !chat {
                voice_only = true;
                continue;
            }
            if change.action == Save {
                continue;
            }
            if !automatic {
                preview.limited.push(
                    "当前模型节点均为固定绑定。已保留原接线，可在检查器中选中节点预览改为自动。"
                        .into(),
                );
                continue;
            }
            let (url, _) = connection(&next, id)?;
            if !enabled.contains(id) {
                destinations.insert(url);
            }
            if next
                .autoflow
                .policies
                .get(id)
                .is_some_and(|p| p.require_evidence)
            {
                for combination in capabilities(&next, id) {
                    if evidence::confirmed(&next, id, &combination, now) {
                        continue;
                    }
                    if combination == "text" {
                        preview.can_apply = false;
                    }
                    preview.limited.push(format!(
                        "{id} 的 {combination} 组合尚未验证，这项能力暂不可用。"
                    ));
                    if !preview.offers.contains_key(id)
                        && let Some(offer) = evidence::offer(&next, id, &combination, now)
                            .map_err(|_| invalid("verification unavailable"))?
                    {
                        preview.offers.insert(id.clone(), offer);
                    }
                }
            }
            next.autoflow.disabled.retain(|item| item != id);
            if !enabled.contains(id) {
                enabled.push(id.clone());
            }
            if change.action == Prefer {
                next.autoflow.preferred = Some(id.clone());
            }
        }
        if voice_only {
            preview
                .limited
                .push("辅助服务仅登记，不会接管对话、自动朗读或启用后台任务。".into());
        }
        if enabled.is_empty() && !current.conversation.is_empty() {
            preview.can_apply = false;
            preview
                .limited
                .push("当前入口需要至少一个文字模型，请先启用替代模型。".into());
        }
        if !enabled.is_empty() && !enabled.contains(&next.conversation) {
            next.conversation = enabled[0].clone();
        }
        if enabled != current.chat_candidates() {
            next.autoflow.enabled = enabled;
        }
        next.version = current
            .version
            .checked_add(1)
            .ok_or(PublishError::Conflict)?;
        next.publication = graphs.clone();
        if preview.can_apply {
            validate(&next)?;
            // A conversion confirmation is bound to its exact model destinations.
            // Recompute it only for this approved onboarding diff. The ordinary
            // deployment PUT cannot move converters to a new destination.
            if let Some(active) = graphs.as_ref().map(|g| &g.active)
                && active.conversion_destination.is_some()
                && current.chat_candidates() != next.chat_candidates()
            {
                let proposed = super::GraphVersion::compile(
                    &next,
                    active.graph.clone(),
                    active.layout.clone(),
                )
                .map_err(|_| invalid("required conversion path is unavailable"))?;
                for (kind, node) in &proposed.plan.bindings {
                    let original = &active.plan.bindings[kind];
                    for id in node
                        .candidates
                        .iter()
                        .filter(|id| !original.candidates.contains(id))
                    {
                        if !change.ids.contains(id) {
                            return Err(invalid("unexpected conversion destination"));
                        }
                        destinations.insert(connection(&next, id)?.0);
                        preview.limited.push(format!(
                            "{kind} 可将该步骤的输入发送到 {id}，转换步骤和接线保持不变。"
                        ));
                    }
                }
                if let Some(p) = &mut next.publication {
                    p.active = proposed;
                }
            }
            next.publication = published(&next)?;
            if current.conversation.is_empty()
                && let Some(mut graphs) = next.publication.take()
            {
                // First chat only needs a direct native answer. Existing service
                // declarations do not authorize tools or synthesized speech.
                let mut graph = graph::templates(&next)["native"].clone();
                for node in &mut graph.nodes {
                    node.scope.clear();
                }
                graphs.active = super::GraphVersion::compile(&next, graph, Default::default())
                    .map_err(|_| invalid("unable to prepare the first conversation"))?;
                next.publication = Some(graphs);
            }
            if change.action != Save
                && let Some(graphs) = next.publication.as_ref()
                && let Err(error) = graph::check_required(&next, &graphs.active.plan)
            {
                preview.can_apply = false;
                preview.limited.push(error.to_string());
            }
            preview.after = daily(next.publication.as_ref());
            let extra = coverage(&next, next.publication.as_ref());
            preview.added = extra
                .difference(&coverage(&current, graphs.as_ref()))
                .cloned()
                .collect();
            if !extra.contains("text") {
                preview
                    .limited
                    .push("需要添加并启用一个文字对话模型。".into());
            }
            if !extra.contains("multimodal") {
                for (kind, label) in [
                    ("image", "图片"),
                    ("audio", "原声"),
                    ("video_audio", "有声视频"),
                    ("mixed", "混排"),
                ] {
                    if !extra.contains(kind) {
                        preview.limited.push(format!("暂不支持{label}"));
                    }
                }
            }
        }
        preview.destinations = destinations.into_iter().collect();
        preview.cost = if preview.destinations.is_empty() {
            "本次配置不会发起模型调用。"
        } else {
            "接入本身不调用模型，后续输入和输出可能按服务商费率收费。"
        }
        .into();
        let bytes = serde_json::to_vec(&(
            self.preview_nonce,
            actor,
            change.action,
            &change.ids,
            &current,
            &next,
            &preview,
        ))
        .map_err(|_| PublishError::Unavailable)?;
        preview.digest = format!("{:x}", Sha256::digest(bytes));
        Ok((preview, current, next))
    }

    pub fn preview_autoflow(
        &self,
        actor: Uuid,
        change: &AutoFlowChange,
    ) -> Result<AutoFlowPreview> {
        self.prepare_change(actor, change).map(|(p, _, _)| p)
    }

    pub fn apply_autoflow(&self, actor: Uuid, change: &AutoFlowChange) -> Result<DeploymentStatus> {
        let (preview, current, next) = self.prepare_change(actor, change)?;
        if Some(&preview.digest) != change.digest.as_ref() {
            return Err(PublishError::Conflict);
        }
        if !preview.can_apply || preview.destinations != change.approved_destinations {
            return Err(invalid(
                "review capabilities, fixed references and new destinations before applying",
            ));
        }
        self.publish_using(
            current.version,
            next,
            |path, version, next| {
                crate::config::publication::commit_bound(path, version, next, &current, None)
            },
            ServerConfig::load,
        )
    }

    pub(crate) fn verification(
        &self,
        actor: Uuid,
        body: &VerifyAutoFlow,
    ) -> Result<DeploymentConfig> {
        let (preview, current, _) = self.prepare_change(actor, &body.change)?;
        let offer = preview
            .offers
            .get(&body.id)
            .ok_or_else(|| invalid("no requested verification"))?;
        if body.change.digest.as_ref() != Some(&preview.digest)
            || offer.combination != body.combination
            || offer.approval != body.approval
        {
            return Err(PublishError::Conflict);
        }
        self.additions(&current, &body.change)
    }

    pub(crate) async fn verify_autoflow(
        &self,
        cfg: &DeploymentConfig,
        body: &VerifyAutoFlow,
    ) -> Result<()> {
        let proof = self
            .probes
            .verify(
                cfg,
                &body.id,
                &body.combination,
                &body.approval,
                chrono::Utc::now().timestamp(),
            )
            .await
            .map_err(|_| invalid("verification failed or no longer authorized"))?;
        let mut records = self
            .verified
            .write()
            .map_err(|_| PublishError::Unavailable)?;
        records.retain(|e| e.expires_at > chrono::Utc::now().timestamp());
        if !records.contains(&proof) {
            records.push(proof);
        }
        Ok(())
    }
}
