//! The complete model deployment. Validation is pure and runs before any adapter is built.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{
    EasyTurnSection, GptSovitsProviderSection, LlmProfileKind, LlmProfileSection,
    LlmProviderProfileRef, LlmProviderProfileSection, LlmRequestOptionsSection, OpenAiApiFamily,
    WhisperCppProviderSection,
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DeploymentConfig {
    #[schema(minimum = 1)]
    pub version: u64,
    /// Server-owned. Only a checked graph publication can replace these records.
    #[schema(ignore)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publication: Option<crate::deployment::GraphPublication>,
    #[serde(default, skip_serializing_if = "super::AutoFlow::empty")]
    pub autoflow: super::AutoFlow,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<crate::deployment::evidence::Evidence>,
    pub conversation: String,
    /// Separate, opt-in voice transport. Never inferred from a chat profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<LiveConfig>,
    pub memory_capture: Option<String>,
    pub maintenance: Option<String>,
    pub insights: Option<String>,
    pub cache_review: Option<String>,
    pub embedding: Option<String>,
    pub stt: Option<String>,
    pub tts: Option<String>,
    #[serde(deserialize_with = "unique_map")]
    pub providers: BTreeMap<String, LlmProviderProfileSection>,
    #[serde(deserialize_with = "unique_map")]
    pub profiles: BTreeMap<String, LlmProfileSection>,
    #[serde(default)]
    pub easy_turn: EasyTurnSection,
    #[serde(default)]
    pub whisper_cpp: WhisperCppProviderSection,
    #[serde(default)]
    pub gpt_sovits: GptSovitsProviderSection,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LiveConfig {
    pub provider: String,
    pub model: String,
    /// Verified on this endpoint and model together. No translation or automatic VAD.
    pub combination: String,
    #[serde(default)]
    pub tools: bool,
}

impl LiveConfig {
    pub(crate) fn valid_model(model: &str) -> bool {
        valid_id(model) && !model.to_ascii_lowercase().contains("translat")
    }
}

// JSON maps normally discard the earlier entry. Reject duplicate IDs just as TOML does.
fn unique_map<'de, D, T>(deserializer: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Unique<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Unique<T> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map of unique deployment IDs")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut entries = BTreeMap::new();
            while let Some((key, value)) = map.next_entry()? {
                if entries.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate deployment ID"));
                }
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_map(Unique(std::marker::PhantomData))
}

impl DeploymentConfig {
    pub fn llm_profile(&self, id: &str) -> Result<&LlmProfileSection> {
        self.profiles
            .get(id)
            .with_context(|| format!("deployment.profiles.{id} is missing"))
    }

    pub fn llm_provider_profile(&self, id: &str) -> Result<LlmProviderProfileRef<'_>> {
        self.providers
            .get(id)
            .map(LlmProviderProfileSection::as_ref)
            .with_context(|| format!("deployment.providers.{id} is missing"))
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=i64::MAX as u64).contains(&self.version),
            "deployment.version must be a positive TOML integer"
        );
        for (id, provider) in &self.providers {
            ensure!(valid_id(id), "deployment.providers contains an invalid ID");
            let path = format!("deployment.providers.{id}");
            validate_provider(&path, provider.as_ref())?;
        }
        self.autoflow.validate(self)?;
        ensure!(
            self.live.is_some() || self.autoflow.live.is_empty(),
            "Live candidates require an enabled entry"
        );
        let mut live_ids = BTreeSet::new();
        for live in self.live.iter().chain(&self.autoflow.live) {
            ensure!(live_ids.insert(&live.provider), "duplicate Live provider");
            let LlmProviderProfileRef::Gemini(provider) =
                self.llm_provider_profile(&live.provider)?
            else {
                anyhow::bail!("deployment.live requires a Gemini provider");
            };
            ensure!(
                LiveConfig::valid_model(&live.model)
                    && matches!(
                        live.combination.as_str(),
                        "manual_av_image_text_audio" | "manual_voice_audio"
                    ),
                "deployment.live requires a verified manual voice or audiovisual combination"
            );
            let origin = rig_reqwest::reqwest::Url::parse(&provider.base_url)?;
            ensure!(
                origin.path() == "/" && !provider.health_probe_enabled,
                "deployment.live requires an origin without a path or HTTP probe"
            );
        }
        for (id, profile) in &self.profiles {
            ensure!(valid_id(id), "deployment.profiles contains an invalid ID");
            let path = format!("deployment.profiles.{id}");
            ensure!(valid_id(&profile.provider), "{path}.provider is invalid");
            let provider = self
                .llm_provider_profile(&profile.provider)
                .with_context(|| format!("{path}.provider is missing"))?;
            validate_profile(&path, profile, provider)?;
        }
        ensure!(
            !self.conversation.is_empty()
                || (self.autoflow.enabled.is_empty()
                    && self.publication.is_none()
                    && self.live.is_none()),
            "deployment.conversation required for an active graph"
        );
        for (task, id, kind) in [
            (
                "conversation",
                (!self.conversation.is_empty()).then_some(&self.conversation),
                LlmProfileKind::Chat,
            ),
            (
                "memory_capture",
                self.memory_capture.as_ref(),
                LlmProfileKind::Chat,
            ),
            (
                "maintenance",
                self.maintenance.as_ref(),
                LlmProfileKind::Chat,
            ),
            ("insights", self.insights.as_ref(), LlmProfileKind::Chat),
            (
                "cache_review",
                self.cache_review.as_ref(),
                LlmProfileKind::Chat,
            ),
            (
                "embedding",
                self.embedding.as_ref(),
                LlmProfileKind::Embedding,
            ),
        ] {
            let Some(id) = id else { continue };
            ensure!(valid_id(id), "deployment.{task} is not a valid profile ID");
            ensure!(
                self.allows(id, task),
                "deployment.{task} purpose not allowed"
            );
            let profile = self
                .llm_profile(id)
                .with_context(|| format!("deployment.{task} references missing profile {id}"))?;
            ensure!(
                profile.kind == kind,
                "deployment.{task} requires a {kind:?} profile"
            );
        }
        ensure!(
            matches!(self.stt.as_deref(), None | Some("whisper_cpp")),
            "deployment.stt requires whisper_cpp"
        );
        ensure!(
            matches!(self.tts.as_deref(), None | Some("gpt_sovits")),
            "deployment.tts requires gpt_sovits"
        );
        validate_endpoint("deployment.easy_turn.endpoint", &self.easy_turn.endpoint)?;
        ensure!(
            (1..=120_000).contains(&self.easy_turn.timeout_ms),
            "deployment.easy_turn.timeout_ms must be 1..120000"
        );
        ensure!(
            (1..=16).contains(&self.easy_turn.max_concurrency),
            "deployment.easy_turn.max_concurrency must be 1..16"
        );
        validate_endpoint(
            "deployment.whisper_cpp.endpoint",
            &self.whisper_cpp.endpoint,
        )?;
        ensure!(
            valid_model(&self.whisper_cpp.model),
            "deployment.whisper_cpp.model is invalid"
        );
        ensure!(
            (1..=300).contains(&self.whisper_cpp.request_timeout_sec),
            "deployment.whisper_cpp.request_timeout_sec must be 1..300"
        );
        validate_tts(&self.gpt_sovits)
    }
}

pub(super) fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
        && !matches!(id, "." | "..")
}

pub(super) fn valid_model(id: &str) -> bool {
    (1..=256).contains(&id.len())
        && id.split('/').all(|segment| {
            !matches!(segment, "" | "." | "..")
                && segment.bytes().all(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, b'_' | b'-' | b'.' | b':' | b'@' | b'+')
                })
        })
}

pub(crate) fn validate_provider(path: &str, provider: LlmProviderProfileRef<'_>) -> Result<()> {
    if let LlmProviderProfileRef::Anthropic(p) = provider {
        ensure!(p.version == "2023-06-01", "{path}.version is unsupported");
    }
    let (url, credential) = provider.connection();
    let local = validate_endpoint(&format!("{path}.base_url"), url)?;
    ensure!(
        (local && credential.is_empty())
            || credential
                .strip_prefix("ALIA_MODEL_")
                .is_some_and(|suffix| {
                    !suffix.is_empty()
                        && suffix
                            .bytes()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
                }),
        "{path}.credential_env must name an ALIA_MODEL_ environment variable (empty is local only)"
    );
    Ok(())
}

pub(super) fn validate_endpoint(path: &str, endpoint: &str) -> Result<bool> {
    let url =
        rig_reqwest::reqwest::Url::parse(endpoint).with_context(|| format!("{path} is invalid"))?;
    let local = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    ensure!(
        endpoint.len() <= 2048
            && !endpoint.contains(['\\', '@'])
            && !endpoint.contains(char::is_whitespace)
            && (url.scheme() == "https" || (url.scheme() == "http" && local))
            && url.host_str().is_some()
            && url.port() != Some(0)
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "{path} requires HTTPS or loopback HTTP without credentials, query or fragment"
    );
    Ok(local)
}

pub(crate) fn validate_profile(
    path: &str,
    profile: &LlmProfileSection,
    provider: LlmProviderProfileRef<'_>,
) -> Result<()> {
    ensure!(valid_model(&profile.model), "{path}.model is invalid");
    // No adapter currently needs extra deployment parameters. Do not forward an
    // open-ended map that can override the model, media, tools or token limits.
    ensure!(
        profile.provider_specific.is_empty(),
        "{path}.provider_specific cannot override protocol parameters"
    );
    let options = &profile.request;
    if profile.kind == LlmProfileKind::Embedding {
        ensure!(
            matches!(provider, LlmProviderProfileRef::OpenAi(_)),
            "{path}.provider does not support embeddings"
        );
        ensure!(
            profile
                .dimensions
                .is_some_and(|d| (1..=16_000).contains(&d)),
            "{path}.dimensions must be 1..16000"
        );
        ensure!(
            profile.combinations.is_empty(),
            "{path}.combinations must be empty for embeddings"
        );
        ensure!(
            *options == LlmRequestOptionsSection::default(),
            "{path}.request is only available for chat"
        );
        return Ok(());
    }
    ensure!(
        profile.dimensions.is_none(),
        "{path}.dimensions is only available for embeddings"
    );
    let mut combinations = BTreeSet::new();
    for value in &profile.combinations {
        ensure!(
            combinations.insert(value.as_str()),
            "{path}.combinations contains a duplicate"
        );
        match value.as_str() {
            "text" | "text_stream" | "text_tools" => {}
            "multimodal"
            | "multimodal_stream"
            | "multimodal_tools"
            | "device_audio_transcript"
            | "office_documents"
                if matches!(provider, LlmProviderProfileRef::Gemini(_)) => {}
            "tool_images" => match provider {
                LlmProviderProfileRef::Gemini(_) | LlmProviderProfileRef::Anthropic(_) => {}
                LlmProviderProfileRef::OpenAi(p) => ensure!(
                    p.api_family == OpenAiApiFamily::Responses,
                    "{path}.combinations tool_images is unsupported for chat completions"
                ),
            },
            _ => anyhow::bail!("{path}.combinations contains an unsupported protocol combination"),
        }
    }
    ensure!(
        combinations.contains("text"),
        "{path}.combinations requires text"
    );
    ensure!(
        !combinations.contains("tool_images")
            || combinations.contains("text_tools")
            || combinations.contains("multimodal_tools"),
        "{path}.combinations tool_images requires a tool combination"
    );
    ensure!(
        !combinations.contains("device_audio_transcript") || combinations.contains("multimodal"),
        "{path}.combinations device_audio_transcript requires multimodal"
    );
    ensure!(
        !combinations.contains("office_documents") || combinations.contains("multimodal"),
        "{path}.combinations office_documents requires multimodal"
    );
    let request = format!("{path}.request");
    ensure!(
        (1..=65_536).contains(&options.max_output_tokens),
        "{request}.max_output_tokens must be 1..65536"
    );
    let anthropic = matches!(provider, LlmProviderProfileRef::Anthropic(_));
    let max_temperature = if anthropic { 1.0 } else { 2.0 };
    ensure!(
        (0.0..=max_temperature).contains(&options.temperature),
        "{request}.temperature is out of range"
    );
    ensure!(
        options.top_p.is_none_or(|v| (0.0..=1.0).contains(&v)),
        "{request}.top_p is out of range"
    );
    for (name, value) in [
        ("presence_penalty", options.presence_penalty),
        ("frequency_penalty", options.frequency_penalty),
    ] {
        if let Some(value) = value {
            ensure!(
                matches!(provider, LlmProviderProfileRef::OpenAi(p) if p.api_family == OpenAiApiFamily::ChatCompletions)
                    && (-2.0..=2.0).contains(&value),
                "{request}.{name} is unsupported or out of range"
            );
        }
    }
    ensure!(
        options.stop_sequences.len() <= 4
            && options
                .stop_sequences
                .iter()
                .all(|s| (1..=1024).contains(&s.len())),
        "{request}.stop_sequences exceeds the limit"
    );
    if let Some(choice) = &options.tool_choice {
        ensure!(
            choice == "none"
                || combinations.contains("text_tools")
                || combinations.contains("multimodal_tools"),
            "{request}.tool_choice requires a tool combination"
        );
        crate::tools::entry::validate_tool_name(choice)
            .with_context(|| format!("{request}.tool_choice is invalid"))?;
    }
    ensure!(
        !anthropic || !options.json_mode || options.json_schema.is_some(),
        "{request}.json_mode requires json_schema for Anthropic"
    );
    if let Some(name) = &options.json_schema_name {
        ensure!(
            options.json_schema.is_some() && valid_id(name) && name.len() <= 64,
            "{request}.json_schema_name requires a schema and a valid name"
        );
    }
    if let Some(schema) = &options.json_schema {
        ensure!(
            schema.is_object()
                && serde_json::to_vec(schema)?.len() <= 128 * 1024
                && jsonschema::meta::validator_for(schema).is_ok_and(|v| v.is_valid(schema)),
            "{request}.json_schema is invalid or too large"
        );
    }
    Ok(())
}

fn validate_tts(tts: &GptSovitsProviderSection) -> Result<()> {
    validate_endpoint("deployment.gpt_sovits.endpoint", &tts.endpoint)?;
    ensure!(
        (1..=300).contains(&tts.request_timeout_sec),
        "deployment.gpt_sovits.request_timeout_sec must be 1..300"
    );
    ensure!(
        (1..=tts.request_timeout_sec).contains(&tts.stream_idle_timeout_sec),
        "deployment.gpt_sovits.stream_idle_timeout_sec exceeds request timeout"
    );
    for (name, low, high, limit) in [
        (
            "speed_factor",
            tts.min_speed_factor,
            tts.max_speed_factor,
            4.0,
        ),
        ("temperature", tts.min_temperature, tts.max_temperature, 2.0),
        ("top_p", tts.min_top_p, tts.max_top_p, 1.0),
        (
            "repetition_penalty",
            tts.min_repetition_penalty,
            tts.max_repetition_penalty,
            4.0,
        ),
        (
            "fragment_interval",
            tts.min_fragment_interval,
            tts.max_fragment_interval,
            10.0,
        ),
    ] {
        ensure!(
            low >= 0.0
                && low <= high
                && high <= limit
                && (low > 0.0 || matches!(name, "fragment_interval" | "temperature")),
            "deployment.gpt_sovits min/max {name} is out of range"
        );
    }
    ensure!(
        (0.0..=12.0).contains(&tts.max_pitch_shift_semitones),
        "deployment.gpt_sovits.max_pitch_shift_semitones is out of range"
    );
    Ok(())
}
