//! Server-owned capability records. A provider listing is a declaration only.
//! The adapter can veto a record but cannot turn a declaration into evidence.
use crate::config::{DeploymentConfig, LlmProviderProfileRef, OpenAiApiFamily};
use anyhow::Result;
use serde::{Deserialize, Serialize};

mod probe;
pub use probe::{ProbeOffer, ProbeRegistry, offer};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    TrustedAdapter,
    Synthetic,
    Declaration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Confirmed,
    Declared,
    Unknown,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    /// Connection identity and account reference. Never store the credential value.
    pub provider: String,
    pub credential_env: String,
    pub endpoint: String,
    pub protocol: String,
    pub mode: String,
    pub model: String,
    pub revision: String,
    pub gateway_revision: String,
    pub combination: String,
    pub source: Source,
    pub state: State,
    /// Exclusive Unix timestamp in seconds.
    pub expires_at: i64,
}

pub fn record(
    config: &DeploymentConfig,
    id: &str,
    combination: &str,
    source: Source,
    state: State,
    expires_at: i64,
) -> Result<Evidence> {
    let profile = config.llm_profile(id)?;
    let provider = config.llm_provider_profile(&profile.provider)?;
    let (endpoint, credential_env, protocol) = match provider {
        LlmProviderProfileRef::OpenAi(p) => (
            &p.base_url,
            &p.credential_env,
            match p.api_family {
                OpenAiApiFamily::ChatCompletions => "openai/v1/chat/completions".to_owned(),
                OpenAiApiFamily::Responses => "openai/v1/responses".to_owned(),
            },
        ),
        LlmProviderProfileRef::Anthropic(p) => (
            &p.base_url,
            &p.credential_env,
            format!("anthropic/v1/messages@{}", p.version),
        ),
        LlmProviderProfileRef::Gemini(p) => (
            &p.base_url,
            &p.credential_env,
            "gemini/v1beta/generateContent".to_owned(),
        ),
    };
    let policy = config.autoflow.policies.get(id);
    let revision = policy
        .map(|p| &p.revision)
        .filter(|v| !v.is_empty())
        .unwrap_or(&profile.model);
    let gateway_revision = policy
        .map(|p| &p.gateway_revision)
        .filter(|v| !v.is_empty())
        .unwrap_or(endpoint);
    let mode = if combination.ends_with("_stream") {
        "stream"
    } else if combination.starts_with("live_") || combination == "manual_av_image_text_audio" {
        "live"
    } else {
        "turn"
    };
    Ok(Evidence {
        provider: profile.provider.clone(),
        credential_env: credential_env.clone(),
        endpoint: endpoint.clone(),
        protocol,
        mode: mode.to_owned(),
        model: profile.model.clone(),
        revision: revision.clone(),
        gateway_revision: gateway_revision.clone(),
        combination: combination.to_owned(),
        source,
        state,
        expires_at,
    })
}

impl Evidence {
    fn matches(&self, key: &Self) -> bool {
        self.provider == key.provider
            && self.credential_env == key.credential_env
            && self.endpoint == key.endpoint
            && self.protocol == key.protocol
            && self.mode == key.mode
            && self.model == key.model
            && self.revision == key.revision
            && self.gateway_revision == key.gateway_revision
            && self.combination == key.combination
    }
}

fn adapter_accepts(config: &DeploymentConfig, id: &str, combination: &str) -> bool {
    let Some(profile) = config.profiles.get(id) else {
        return false;
    };
    let Ok(provider) = config.llm_provider_profile(&profile.provider) else {
        return false;
    };
    let available = match provider {
        LlmProviderProfileRef::OpenAi(_) => cfg!(feature = "llm-openai"),
        LlmProviderProfileRef::Anthropic(_) => cfg!(feature = "llm-anthropic"),
        LlmProviderProfileRef::Gemini(_) => cfg!(feature = "llm-gemini"),
    };
    let supports = |name: &str| profile.combinations.iter().any(|c| c == name);
    available
        && crate::config::validate_profile("model", profile, provider).is_ok()
        && match combination {
            "image" | "audio" | "video" | "video_audio" | "pdf" | "device_audio" | "mixed" => {
                supports("multimodal")
            }
            "office" => supports("office_documents"),
            _ => supports(combination),
        }
}

fn lookup(
    config: &DeploymentConfig,
    id: &str,
    combination: &str,
    now: i64,
    trusted_only: bool,
) -> State {
    let Ok(key) = record(
        config,
        id,
        combination,
        Source::Declaration,
        State::Unknown,
        0,
    ) else {
        return State::Unknown;
    };
    let mut state = if config.profiles[id]
        .combinations
        .iter()
        .any(|c| c == combination)
        || config
            .autoflow
            .policies
            .get(id)
            .is_some_and(|p| p.inputs.iter().any(|v| v == combination))
    {
        State::Declared
    } else {
        State::Unknown
    };
    for item in &config.evidence {
        if item.expires_at <= now
            || !item.matches(&key)
            || (trusted_only && item.source != Source::TrustedAdapter)
        {
            continue;
        }
        if item.source == Source::Declaration || item.state == State::Declared {
            if state == State::Unknown {
                state = State::Declared;
            }
            continue;
        }
        match item.state {
            State::Unsupported => return State::Unsupported,
            State::Confirmed if adapter_accepts(config, id, combination) => {
                state = State::Confirmed
            }
            _ => {}
        }
    }
    state
}

pub fn status(config: &DeploymentConfig, id: &str, combination: &str, now: i64) -> State {
    lookup(config, id, combination, now, false)
}

pub fn confirmed(config: &DeploymentConfig, id: &str, combination: &str, now: i64) -> bool {
    status(config, id, combination, now) == State::Confirmed
}

pub fn trusted(config: &DeploymentConfig, id: &str, combination: &str) -> bool {
    let now = chrono::Utc::now().timestamp();
    lookup(config, id, combination, now, true) == State::Confirmed
        && confirmed(config, id, combination, now)
}

#[cfg(all(test, feature = "llm-gemini"))]
mod tests;
