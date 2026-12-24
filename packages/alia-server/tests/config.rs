use std::path::Path;

use alia_server::config::{
    DeploymentConfig, LlmProfileKind, LlmProviderProfileRef, MemoryCaptureMode, ServerConfig,
    commit_deployment, load_config_with_fragments,
};

#[test]
fn retired_expression_process_configuration_is_rejected() {
    let error = toml::from_str::<alia_server::config::ResourcesSection>(
        "external_expression_plugins_dir = 'plugins'",
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unknown field `external_expression_plugins_dir`")
    );
}

#[test]
fn approved_animation_catalog_is_local_empty_by_default_and_validated_on_load() {
    use alia_core::embodiment::motion::{MotionAnimationAsset, motion_animation_sha256};
    use alia_server::config::ChannelConfig;
    struct TemporaryConfig(std::path::PathBuf);
    impl Drop for TemporaryConfig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = TemporaryConfig(
        std::env::temp_dir().join(format!("alia-approved-assets-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir_all(&root.0).unwrap();
    let path = root.0.join("server.toml");
    let mut value: toml::Value =
        toml::from_str(include_str!("../../../config/server.example.toml")).unwrap();
    std::fs::write(&path, toml::to_string(&value).unwrap()).unwrap();
    let config = ServerConfig::load(&path).unwrap();
    assert!(
        matches!(&config.channels[0], ChannelConfig::Embedded { approved_animations, .. } if approved_animations.is_empty())
    );
    let content = b"frames\n0 0 0\n";
    let asset = MotionAnimationAsset {
        file: "reviewed.anim".into(),
        version: 1,
        sha256: motion_animation_sha256(content),
        bytes: content.len() as u32,
    };
    let approved = toml::Value::try_from(&asset).unwrap();
    value["channels"][0]["approved_animations"] = toml::Value::Array(vec![approved.clone()]);
    std::fs::write(&path, toml::to_string(&value).unwrap()).unwrap();
    let config = ServerConfig::load(&path).unwrap();
    assert!(
        matches!(&config.channels[0], ChannelConfig::Embedded { approved_animations, .. } if approved_animations == &[asset])
    );
    value["channels"][0]["approved_animations"] =
        toml::Value::Array(vec![approved.clone(), approved]);
    std::fs::write(&path, toml::to_string(&value).unwrap()).unwrap();
    assert!(ServerConfig::load(&path).is_err());
    value["channels"][0]["approved_animations"] =
        toml::Value::Array(vec![toml::Value::Table(toml::Table::from_iter([
            ("file".into(), toml::Value::String("reviewed.anim".into())),
            ("version".into(), toml::Value::Integer(0)),
            ("sha256".into(), toml::Value::String("a".repeat(64))),
            ("bytes".into(), toml::Value::Integer(10)),
        ]))]);
    std::fs::write(&path, toml::to_string(&value).unwrap()).unwrap();
    assert!(ServerConfig::load(&path).is_err());
}

#[test]
fn duplex_hold_budget_defaults_and_explicit_bounds_are_checked_during_deserialization() {
    use alia_server::config::PoliciesSection;
    assert_eq!(PoliciesSection::default().duplex.hold_budget_ms, 60_000);
    assert_eq!(
        toml::from_str::<PoliciesSection>("")
            .unwrap()
            .duplex
            .hold_budget_ms,
        60_000
    );
    assert_eq!(
        toml::from_str::<PoliciesSection>("[duplex]")
            .unwrap()
            .duplex
            .hold_budget_ms,
        60_000
    );
    for budget in [1, 3_000, 60_000, 120_000] {
        let value =
            toml::from_str::<PoliciesSection>(&format!("[duplex]\nhold_budget_ms = {budget}"))
                .unwrap();
        assert_eq!(value.duplex.hold_budget_ms, budget);
    }
    for invalid in ["0", "120001", "-1", "60000.5", "\"60000\""] {
        assert!(
            toml::from_str::<PoliciesSection>(&format!("[duplex]\nhold_budget_ms = {invalid}"))
                .is_err()
        );
    }
}

#[test]
fn duplex_voice_interruption_is_disabled_unless_explicitly_enabled() {
    use alia_server::config::PoliciesSection;
    assert!(!PoliciesSection::default().duplex.barge_in_enabled);
    for content in ["", "[duplex]", "[duplex]\nbarge_in_enabled = false"] {
        assert!(
            !toml::from_str::<PoliciesSection>(content)
                .unwrap()
                .duplex
                .barge_in_enabled
        );
    }
    assert!(
        toml::from_str::<PoliciesSection>("[duplex]\nbarge_in_enabled = true")
            .unwrap()
            .duplex
            .barge_in_enabled
    );
    for invalid in ["0", "1", "\"false\""] {
        assert!(
            toml::from_str::<PoliciesSection>(&format!("[duplex]\nbarge_in_enabled = {invalid}"))
                .is_err()
        );
    }
}

#[test]
fn loads_config_fragments_recursively_in_sorted_order() {
    let root = std::env::temp_dir().join(format!(
        "alia-config-fragments-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let config_path = root.join("server.toml");
    let fragment_dir = root.join("server.d");
    let nested_dir = fragment_dir.join("plugins");

    std::fs::create_dir_all(&nested_dir).unwrap();
    std::fs::write(
        &config_path,
        r#"
value = "base"

[server]
port = 1234
host = "127.0.0.1"
"#,
    )
    .unwrap();
    std::fs::write(
        fragment_dir.join("20-second.toml"),
        r#"
value = "second"

[server]
port = 2345
"#,
    )
    .unwrap();
    std::fs::write(fragment_dir.join("10-first.toml"), "value = \"first\"\n").unwrap();
    std::fs::write(nested_dir.join("30-plugin.toml"), "value = \"plugin\"\n").unwrap();
    std::fs::write(fragment_dir.join("ignore.md"), "ignored = true\n").unwrap();

    let loaded = load_config_with_fragments(&config_path).unwrap();
    let loaded: toml::Value = loaded.parse().unwrap();
    assert_eq!(loaded["value"].as_str(), Some("plugin"));
    assert_eq!(loaded["server"]["host"].as_str(), Some("127.0.0.1"));
    assert_eq!(loaded["server"]["port"].as_integer(), Some(2345));
    assert!(loaded.get("ignored").is_none());

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn parses_split_example_config() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config = ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap();

    assert_eq!(config.modules.runner_name(), "rig");
    let d = &config.deployment;
    assert_eq!(d.version, 1);
    assert_eq!(d.conversation, "chat");
    assert!(d.memory_capture.is_none() && d.maintenance.is_none());
    assert!(d.insights.is_none() && d.cache_review.is_none());
    assert!(d.embedding.is_none() && d.stt.is_none() && d.tts.is_none());
    assert!(!d.easy_turn.enabled);
    assert_eq!(d.profiles.len(), 1);
    assert_eq!(d.providers.len(), 1);
    let chat = d.llm_profile(&d.conversation).unwrap();
    assert_eq!(chat.provider, "local");
    assert_eq!(chat.model, "qwen2.5-7b-instruct");
    assert_eq!(chat.kind, LlmProfileKind::Chat);
    assert_eq!(chat.request.max_output_tokens, 4096);
    assert_eq!(chat.combinations, ["text", "text_stream", "text_tools"]);
    let LlmProviderProfileRef::OpenAi(provider) = d.llm_provider_profile("local").unwrap() else {
        panic!("expected local OpenAI-compatible endpoint")
    };
    assert_eq!(provider.base_url, "http://127.0.0.1:1234/v1");
    assert!(provider.credential_env.is_empty());
    assert_eq!(d.whisper_cpp.endpoint, "http://localhost:8080");
    assert_eq!(d.gpt_sovits.endpoint, "http://localhost:9880/tts");
    assert_eq!(d.gpt_sovits.max_speed_factor, 1.15);
    assert_eq!(d.gpt_sovits.max_pitch_shift_semitones, 2.0);
    let default_voice = &config.profiles.voice[&config.profiles.default_voice];
    assert_eq!(default_voice.language, "zh");
    assert!(default_voice.provider_specific.contains_key("speed_factor"));
    assert_eq!(config.policies.conversation.max_context_messages, 20);
    assert!(config.policies.affect.enabled);
    assert_eq!(config.policies.affect.baseline_arousal, 0.35);
    assert_eq!(config.policies.affect.baseline_trust, 0.55);
    assert_eq!(config.policies.affect.session_appraisal_ttl_sec, 900);
    assert_eq!(
        config.policies.affect.relationship_appraisal_ttl_sec,
        7_776_000
    );
    assert!(config.policies.affect.relationship_persistence_enabled);
    assert!(!config.policies.affect.persist_relationship_evidence);
    assert!(config.policies.affect.relationship_profile_enabled);
    assert_eq!(config.policies.affect.max_active_appraisal_events, 64);
    assert!(config.policies.regulation.enabled);
    assert_eq!(config.policies.regulation.max_negative_expression, 0.15);
    assert_eq!(
        config.policies.memory.capture_mode,
        MemoryCaptureMode::LlmSelected
    );
    assert_eq!(config.policies.memory.capture_timeout_sec, 3);
    assert_eq!(config.policies.memory.capture_min_confidence, 0.65);
    assert!(config.policies.memory.sensitive_filter_enabled);
    assert_eq!(
        config.policies.memory.retrieval_layers,
        vec![
            "core".to_string(),
            "preference".to_string(),
            "relationship".to_string(),
            "episodic".to_string()
        ]
    );
    assert_eq!(config.policies.memory.max_injected_memory_chars, 1200);
    assert!(
        config
            .policies
            .insights
            .memory_consolidation_prompt
            .contains("consolidate a user's memory store")
    );
    assert!(
        config
            .policies
            .insights
            .memory_extraction_prompt
            .contains("durable user memories")
    );
    assert!(config.policies.expression.enabled);
    assert_eq!(config.policies.expression.default_style, "gentle");
    assert!(config.profiles.expression_styles.contains_key("gentle"));
    assert_eq!(
        config
            .profiles
            .expression_styles
            .get("cheerful")
            .and_then(|style| style.voice_profile.as_deref()),
        Some("default")
    );
    assert!(config.policies.tools.indexed_search_enabled);
    assert_eq!(config.policies.tools.indexed_search_min_similarity, 0.3);
    assert!(
        config
            .policies
            .tools
            .indexed_search_refresh_missing_embeddings
    );
    assert_eq!(config.resources.skills_dir.as_deref(), Some("../skills"));
    assert!(
        config
            .resources
            .cache_policy
            .dynamic_query_keywords
            .contains(&"latest".to_string())
    );
    assert!(config.resources.appraisal_lexicons.contains_key("zh"));
    assert!(config.resources.appraisal_lexicons.contains_key("en"));
    assert!(
        config.resources.appraisal_lexicons["en"]
            .support_need
            .contains(&"anxious".to_string())
    );
}

struct Base(std::path::PathBuf);
impl Base {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("alia-config-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.canonicalize().unwrap().join("server.toml");
        std::fs::write(&path, include_str!("../../../config/server.example.toml")).unwrap();
        Self(path)
    }

    fn deployment(&self) -> DeploymentConfig {
        let loaded = ServerConfig::load(&self.0).unwrap();
        assert_eq!(loaded.config_path, self.0);
        loaded.deployment
    }
}
impl Drop for Base {
    fn drop(&mut self) {
        std::fs::remove_dir_all(self.0.parent().unwrap()).unwrap();
    }
}

#[test]
fn deployment_openapi_schema_matches_tagged_provider_wire_objects() {
    use serde_json::json;
    use utoipa::OpenApi;

    #[derive(OpenApi)]
    #[openapi(components(schemas(DeploymentConfig)))]
    struct DeploymentDoc;

    let mut schema = serde_json::to_value(DeploymentDoc::openapi()).unwrap();
    schema["$ref"] = json!("#/components/schemas/DeploymentConfig");
    let validator = jsonschema::validator_for(&schema).unwrap();
    let base = Base::new();
    let mut document = serde_json::to_value(base.deployment()).unwrap();
    for tag in ["openai", "anthropic", "gemini"] {
        document["providers"]["local"] = json!({
            "type": tag,
            "base_url": "http://127.0.0.1:9/v1",
            "credential_env": ""
        });
        let deployment: DeploymentConfig = serde_json::from_value(document.clone()).unwrap();
        validator.validate(&document).unwrap();
        validator
            .validate(&serde_json::to_value(deployment).unwrap())
            .unwrap();
        for field in ["type", "credential_env", "base_url"] {
            let mut missing = document.clone();
            missing["providers"]["local"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            assert!(!validator.is_valid(&missing));
            assert!(serde_json::from_value::<DeploymentConfig>(missing).is_err());
        }
        for (field, value) in [
            ("type", "unknown"),
            ("api_key", "plaintext"),
            ("api_family", "unknown"),
        ] {
            let mut invalid = document.clone();
            invalid["providers"]["local"][field] = json!(value);
            assert!(!validator.is_valid(&invalid));
            assert!(serde_json::from_value::<DeploymentConfig>(invalid).is_err());
        }
    }
}

#[test]
fn tool_images_require_an_explicit_tool_combination_and_a_suitable_wire_protocol() {
    use serde_json::json;
    let mut d = Base::new().deployment();
    for (provider, allowed) in [
        (
            json!({"type":"openai","api_family":"chat_completions"}),
            false,
        ),
        (json!({"type":"openai","api_family":"responses"}), true),
        (json!({"type":"anthropic"}), true),
        (json!({"type":"gemini"}), true),
    ] {
        let mut wire = provider.clone();
        wire["base_url"] = json!("http://127.0.0.1:9/v1");
        wire["credential_env"] = json!("");
        d.providers
            .insert("local".into(), serde_json::from_value(wire).unwrap());
        for (tools, expected) in [
            (None, false),
            (Some("text_tools"), allowed),
            (Some("multimodal_tools"), provider["type"] == "gemini"),
        ] {
            let profile = d.profiles.get_mut("chat").unwrap();
            profile.combinations = ["text", "tool_images"]
                .into_iter()
                .chain(tools)
                .map(str::to_owned)
                .collect();
            let result = d.validate();
            assert_eq!(
                result.is_ok(),
                expected,
                "{provider:?}, {tools:?}, {result:?}"
            );
            if let Err(error) = result {
                assert!(
                    error
                        .to_string()
                        .contains("deployment.profiles.chat.combinations")
                );
            }
        }
    }
}

#[test]
fn invalid_combinations_budgets_and_protected_fields_fail_before_publication_and_on_load() {
    use serde_json::json;
    let base = Base::new();
    let original = std::fs::read_to_string(&base.0).unwrap();
    let mut next = base.deployment();
    next.version += 1;
    let valid = serde_json::to_value(next).unwrap();
    for (pointer, bad, field) in [
        ("/version", json!(0), "deployment.version"),
        ("/conversation", json!("missing"), "deployment.conversation"),
        (
            "/memory_capture",
            json!("missing"),
            "deployment.memory_capture",
        ),
        ("/maintenance", json!("missing"), "deployment.maintenance"),
        ("/insights", json!("missing"), "deployment.insights"),
        ("/cache_review", json!("missing"), "deployment.cache_review"),
        ("/embedding", json!("chat"), "deployment.embedding"),
        ("/stt", json!("wrong"), "deployment.stt"),
        ("/tts", json!("wrong"), "deployment.tts"),
        (
            "/easy_turn/timeout_ms",
            json!(0),
            "deployment.easy_turn.timeout_ms",
        ),
        (
            "/whisper_cpp/request_timeout_sec",
            json!(3600),
            "deployment.whisper_cpp.request_timeout_sec",
        ),
        (
            "/gpt_sovits/min_speed_factor",
            json!(2.0),
            "deployment.gpt_sovits",
        ),
        (
            "/profiles/chat/provider",
            json!("missing"),
            "deployment.profiles.chat.provider",
        ),
        (
            "/profiles/chat/model",
            json!("../escape"),
            "deployment.profiles.chat.model",
        ),
        (
            "/profiles/chat/combinations",
            json!(["text", "text"]),
            "deployment.profiles.chat.combinations",
        ),
        (
            "/profiles/chat/combinations",
            json!(["image", "video", "audio"]),
            "deployment.profiles.chat.combinations",
        ),
        (
            "/profiles/chat/combinations",
            json!(["text", "multimodal"]),
            "deployment.profiles.chat.combinations",
        ),
        (
            "/profiles/chat/combinations",
            json!(["text", "video_without_audio"]),
            "deployment.profiles.chat.combinations",
        ),
        (
            "/profiles/chat/provider_specific",
            json!({"model":"override"}),
            "deployment.profiles.chat.provider_specific",
        ),
        (
            "/profiles/chat/provider_specific",
            json!({"generationConfig":{"maxOutputTokens":9}}),
            "deployment.profiles.chat.provider_specific",
        ),
        (
            "/profiles/chat/request/max_output_tokens",
            json!(65537),
            "deployment.profiles.chat.request.max_output_tokens",
        ),
        (
            "/profiles/chat/request/temperature",
            json!(-0.01),
            "deployment.profiles.chat.request.temperature",
        ),
        (
            "/profiles/chat/request/json_schema",
            json!({"type":"invalid"}),
            "deployment.profiles.chat.request.json_schema",
        ),
        (
            "/providers/local/credential_env",
            json!("PATH"),
            "deployment.providers.local.credential_env",
        ),
        (
            "/providers/local/credential_env",
            json!("ALIA_MODEL_BAD=VAR"),
            "deployment.providers.local.credential_env",
        ),
        (
            "/providers/local/base_url",
            json!("https://test.invalid/v1"),
            "deployment.providers.local.credential_env",
        ),
        (
            "/providers/local/base_url",
            json!("http://test.invalid/v1"),
            "deployment.providers.local.base_url",
        ),
        (
            "/providers/local/base_url",
            json!("https://user:secret@test.invalid"),
            "deployment.providers.local.base_url",
        ),
        (
            "/providers/local/base_url",
            json!("https://test.invalid/?api_key=secret"),
            "deployment.providers.local.base_url",
        ),
    ] {
        let mut value = valid.clone();
        *value.pointer_mut(pointer).unwrap() = bad;
        let candidate: DeploymentConfig = serde_json::from_value(value).unwrap();
        let error = commit_deployment(&base.0, 1, &candidate).unwrap_err();
        assert!(error.to_string().contains(field), "{pointer}: {error}");
        assert_eq!(std::fs::read_to_string(&base.0).unwrap(), original);
        let mut file: toml::Value = toml::from_str(&original).unwrap();
        file["deployment"] = toml::Value::try_from(candidate).unwrap();
        std::fs::write(&base.0, toml::to_string(&file).unwrap()).unwrap();
        let error = ServerConfig::load(&base.0).unwrap_err();
        assert!(error.to_string().contains(field), "{pointer}: {error}");
        std::fs::write(&base.0, &original).unwrap();
    }
}

#[test]
fn rejects_duplicate_ids_unknown_fields_and_any_deployment_fragment() {
    let base = Base::new();
    let original = std::fs::read_to_string(&base.0).unwrap();
    for section in [
        "[providers.unregistered]",
        "[llm.roles]",
        "[profiles.llm.alt]",
        "[policies.routing]",
        "[policies.tools]\nllm_candidate_filter_enabled = true",
        "[policies.expression.sentence_llm]",
        "[profiles.voice.demo.provider_specific]\ngpt_weights_path = 'change'",
        "[deployment.profiles.chat.provider_specific]\nmessages = []",
    ] {
        std::fs::write(&base.0, format!("{original}\n{section}")).unwrap();
        assert!(ServerConfig::load(&base.0).is_err(), "{section}");
    }
    for (existing, extra) in [
        ("[modules]", "stt = 'whisper_cpp'"),
        ("[deployment]", "experimental = false"),
        ("[deployment.providers.local]", "api_key = 'plaintext'"),
        ("[deployment.profiles.chat]", "supports_tool_calling = true"),
        ("[deployment.profiles.chat.request]", "messages = []"),
        ("[deployment.easy_turn]", "no_such_field = 0"),
    ] {
        std::fs::write(
            &base.0,
            original.replace(existing, &format!("{existing}\n{extra}")),
        )
        .unwrap();
        let error = ServerConfig::load(&base.0).unwrap_err();
        assert!(!format!("{error:#}").contains("plaintext"), "{existing}");
        if existing == "[deployment.providers.local]" {
            assert!(error.to_string().contains("api_key"));
        }
    }
    std::fs::write(&base.0, original).unwrap();
    let d = base.deployment();
    let original = serde_json::to_string(&d).unwrap();
    for (id, duplicate) in [
        (
            "local",
            serde_json::to_string(&d.providers["local"]).unwrap(),
        ),
        ("chat", serde_json::to_string(&d.profiles["chat"]).unwrap()),
    ] {
        let field = format!("\"{id}\":");
        let bad = original.replacen(&field, &format!("{field}{duplicate},{field}"), 1);
        assert!(
            serde_json::from_str::<DeploymentConfig>(&bad)
                .unwrap_err()
                .to_string()
                .contains("duplicate deployment ID")
        );
    }
    let dir = base.0.with_extension("d").join("nested");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("shadow.toml"),
        "[deployment]\nconversation = 'chat'",
    )
    .unwrap();
    assert!(
        ServerConfig::load(&base.0)
            .unwrap_err()
            .to_string()
            .contains("shadow.toml")
    );
}

#[test]
fn tasks_reuse_only_explicit_profiles_and_credentials_stay_references() {
    let base = Base::new();
    let mut d = base.deployment();
    d.version += 1;
    d.memory_capture = Some("chat".into());
    d.maintenance = Some("chat".into());
    d.insights = Some("chat".into());
    d.cache_review = Some("chat".into());
    d.stt = Some("whisper_cpp".into());
    d.tts = Some("gpt_sovits".into());
    let error = commit_deployment(&base.0, 1, &d).unwrap_err();
    assert!(error.to_string().contains("profiles.default_voice"));
    let fragments = base.0.with_extension("d");
    std::fs::create_dir(&fragments).unwrap();
    std::fs::write(fragments.join("voice.toml"), "[profiles.voice.default]").unwrap();
    d.easy_turn.enabled = true;
    d.embedding = Some("vectors".into());
    d.profiles.insert(
        "vectors".into(),
        toml::from_str(
            "provider='local'\nmodel='fake-embed'\nkind='embedding'\ndimensions=4\ncombinations=[]",
        )
        .unwrap(),
    );
    d.providers.insert("native".into(),toml::from_str("type='gemini'\nbase_url='https://endpoint.invalid/v1beta'\ncredential_env='ALIA_MODEL_SYNTHETIC'").unwrap());
    let chat = d.profiles.get_mut("chat").unwrap();
    chat.provider = "native".into();
    chat.combinations
        .extend(["multimodal", "multimodal_tools", "multimodal_stream"].map(str::to_owned));
    commit_deployment(&base.0, 1, &d).unwrap();
    assert_eq!(d, base.deployment());
    let saved = std::fs::read_to_string(&base.0).unwrap();
    assert!(saved.contains("ALIA_MODEL_SYNTHETIC"));
    assert!(!saved.contains("api_key"));
    assert!(saved.contains("# Channel adapters"));
}
