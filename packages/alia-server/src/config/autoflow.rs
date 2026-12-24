//! Limits are operator policy. Empty enablement never opts background profiles into chat.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    DeploymentConfig, LiveConfig, LlmProfileKind,
    deployment::{valid_id, valid_model, validate_endpoint},
};

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AutoFlow {
    pub enabled: Vec<String>,
    pub disabled: Vec<String>,
    pub preferred: Option<String>,
    pub policies: BTreeMap<String, ProfilePolicy>,
    /// Additional verified manual Live transports, never HTTP chat clients.
    pub live: Vec<LiveConfig>,
    /// Passive directory. Registration must not reconfigure a running voice worker.
    pub synthesis: BTreeMap<String, String>,
    pub voice: Option<String>,
    pub local_only: bool,
    pub max_cost_micros: Option<u64>,
    pub preference: Option<Preference>,
    pub simultaneous: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Preference {
    Cost,
    Latency,
}

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ProfilePolicy {
    pub revision: String,
    pub gateway_revision: String,
    pub inputs: Vec<String>,
    pub context_tokens: Option<u32>,
    /// Certified upper bound for a full request including its reserved output.
    pub cost_micros: Option<u64>,
    pub latency_ms: Option<u32>,
    /// A restricted profile cannot be promoted into another task by a graph.
    pub purposes: Vec<String>,
    /// Set by onboarding. Capability evidence must continue matching at admission.
    pub require_evidence: bool,
}

impl AutoFlow {
    pub(crate) fn empty(&self) -> bool {
        self == &Self::default()
    }
    pub(crate) fn validate(&self, config: &DeploymentConfig) -> Result<()> {
        let mut seen = BTreeSet::new();
        ensure!(
            self.enabled.len() <= 128 && self.live.len() <= 32,
            "deployment.autoflow too many candidates"
        );
        for id in self.enabled.iter().chain(&self.disabled) {
            ensure!(
                valid_id(id)
                    && seen.insert(id)
                    && (config.profiles.contains_key(id) || self.synthesis.contains_key(id)),
                "deployment.autoflow unknown or duplicate id"
            );
        }
        for id in &self.enabled {
            ensure!(
                config.llm_profile(id)?.kind == LlmProfileKind::Chat
                    && config.allows(id, "conversation"),
                "deployment.autoflow profile not approved for chat"
            );
        }
        for (id, endpoint) in &self.synthesis {
            ensure!(
                valid_id(id) && !config.profiles.contains_key(id),
                "invalid synthesis id"
            );
            validate_endpoint("deployment.autoflow.synthesis", endpoint)?;
        }
        ensure!(
            self.preferred
                .as_ref()
                .is_none_or(|id| config.chat_candidates().contains(id)),
            "invalid deployment.autoflow.preferred"
        );
        ensure!(
            self.voice.as_deref().is_none_or(valid_id),
            "invalid deployment.autoflow.voice"
        );
        for (id, policy) in &self.policies {
            let profile = config.llm_profile(id)?;
            ensure!(
                (policy.revision.is_empty() || valid_model(&policy.revision))
                    && (policy.gateway_revision.is_empty()
                        || valid_model(&policy.gateway_revision))
                    && policy.context_tokens != Some(0)
                    && policy.latency_ms != Some(0),
                "invalid deployment.autoflow revision or limit"
            );
            ensure!(
                policy.purposes.iter().all(|p| matches!(
                    p.as_str(),
                    "conversation"
                        | "memory_capture"
                        | "maintenance"
                        | "cache_review"
                        | "insights"
                        | "embedding"
                )),
                "invalid profile purpose"
            );
            ensure!(
                policy.inputs.iter().all(|p| matches!(
                    p.as_str(),
                    "image"
                        | "audio"
                        | "video"
                        | "video_audio"
                        | "pdf"
                        | "office"
                        | "device_audio"
                        | "mixed"
                )) && (policy.inputs.is_empty()
                    || profile.combinations.iter().any(|c| c == "multimodal")),
                "invalid deployment.autoflow input combination"
            );
        }
        Ok(())
    }
}

impl DeploymentConfig {
    pub fn allows(&self, id: &str, purpose: &str) -> bool {
        !self.autoflow.disabled.iter().any(|x| x == id)
            && self
                .autoflow
                .policies
                .get(id)
                .is_none_or(|p| p.purposes.is_empty() || p.purposes.iter().any(|s| s == purpose))
    }
    pub fn chat_candidates(&self) -> Vec<String> {
        let ids = if self.autoflow.enabled.is_empty() {
            std::slice::from_ref(&self.conversation)
        } else {
            &self.autoflow.enabled
        };
        ids.iter()
            .filter(|id| !id.is_empty() && self.allows(id, "conversation"))
            .cloned()
            .collect()
    }
    pub fn live_candidates(&self) -> Vec<String> {
        self.live
            .iter()
            .chain(&self.autoflow.live)
            .map(|l| l.provider.clone())
            .collect()
    }
}
