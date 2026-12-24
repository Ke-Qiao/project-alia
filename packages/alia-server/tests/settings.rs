use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use alia_server::config::ServerConfig;
use alia_server::settings::registry::{REDACTED_SECRET_VALUE, SettingSchema, SettingsRegistry};
use serde_json::json;

#[tokio::test]
async fn memory_policy_settings_are_registered_without_backend_slot() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config = ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap();
    let settings = SettingsRegistry::new();
    settings.seed_from_config(&config).await;

    assert!(settings.get_entry("core.modules.memory").await.is_none());
    assert!(
        settings
            .get_entry("core.policies.memory.capture_mode")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.memory.capture_timeout_sec")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.memory.capture_min_confidence")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.memory.sensitive_filter_enabled")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.memory.retrieval_layers")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.memory.max_injected_memory_chars")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.llm.roles.memory_capture")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.llm.roles.sentence_expression")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.llm.roles.initiative_opening")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.insights.memory_consolidation_prompt")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.insights.memory_extraction_prompt")
            .await
            .is_some()
    );
}

#[tokio::test]
async fn llm_role_and_provider_settings_expose_bounded_choices() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config = ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap();
    let settings = SettingsRegistry::new();
    settings.seed_from_config(&config).await;

    let major = settings
        .get_entry("core.llm.roles.major")
        .await
        .and_then(|entry| entry.schema)
        .expect("major role should have a schema");
    assert_eq!(major.value_type, "select");
    assert!(!major.requires_restart);
    let major_options = major.options.expect("major role should list profiles");
    assert!(major_options.contains(&"major".to_string()));
    assert!(major_options.contains(&"initiative_opening".to_string()));
    assert!(!major_options.contains(&"embedding".to_string()));

    let affect = settings
        .get_entry("core.llm.roles.affect_inference")
        .await
        .and_then(|entry| entry.schema)
        .expect("optional affect role should have a schema");
    assert!(
        affect
            .options
            .expect("optional role should list profiles")
            .contains(&String::new()),
        "optional roles must allow clearing the dedicated profile"
    );

    let embedding = settings
        .get_entry("core.llm.roles.embedding")
        .await
        .and_then(|entry| entry.schema)
        .expect("embedding role should have a schema");
    let embedding_options = embedding
        .options
        .expect("embedding role should list embedding profiles");
    assert!(embedding_options.contains(&"embedding".to_string()));
    assert!(embedding_options.contains(&"local_embedding".to_string()));
    assert!(!embedding_options.contains(&"major".to_string()));

    let profile_provider = settings
        .get_entry("core.profiles.llm.major.provider")
        .await
        .and_then(|entry| entry.schema)
        .expect("profile provider should have a schema");
    assert_eq!(profile_provider.value_type, "select");
    assert!(!profile_provider.requires_restart);
    assert!(
        profile_provider
            .options
            .expect("profile provider should list configured providers")
            .contains(&"deepseek".to_string())
    );

    let embedding_provider = settings
        .get_entry("core.profiles.llm.embedding.provider")
        .await
        .and_then(|entry| entry.schema)
        .expect("embedding provider should have a schema");
    assert!(
        embedding_provider.requires_restart,
        "embedding provider switches must preserve the vector compatibility boundary"
    );
}

#[tokio::test]
async fn expression_policy_settings_are_registered() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config = ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap();
    let settings = SettingsRegistry::new();
    settings.seed_from_config(&config).await;

    assert!(
        settings
            .get_entry("core.policies.expression.enabled")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.expression.default_style")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.expression.sentence_llm.enabled")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.expression.sentence_llm.timeout_ms")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.expression.sentence_llm.min_confidence")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.expression.sentence_llm.cache_enabled")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.providers.gpt_sovits.max_speed_factor")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.providers.gpt_sovits.max_pitch_shift_semitones")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.affect.enabled")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.affect.baseline_valence")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.affect.baseline_trust")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.affect.session_appraisal_ttl_sec")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.affect.relationship_appraisal_ttl_sec")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.affect.min_appraisal_confidence")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.affect.relationship_persistence_enabled")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.affect.persist_relationship_evidence")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.regulation.enabled")
            .await
            .is_some()
    );
    assert!(
        settings
            .get_entry("core.policies.regulation.max_negative_expression")
            .await
            .is_some()
    );
}

#[tokio::test]
async fn proactive_policy_settings_are_registered() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config = ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap();
    let settings = SettingsRegistry::new();
    settings.seed_from_config(&config).await;

    for key in [
        "core.policies.proactive.enabled",
        "core.policies.proactive.quiet_hours",
        "core.policies.proactive.daily_budget",
        "core.policies.proactive.min_gap_minutes",
        "core.policies.proactive.cooldown_after_reject_minutes",
        "core.policies.proactive.allowed_trigger_types",
        "core.policies.proactive.sensitive_topics",
    ] {
        assert!(
            settings.get_entry(key).await.is_some(),
            "{key} should be exposed as a runtime proactive policy setting"
        );
    }
}

#[tokio::test]
async fn settings_save_skips_null_values_that_toml_cannot_represent() {
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "alia-settings-save-{pid}-{suffix}.toml",
        pid = std::process::id()
    ));

    let settings = SettingsRegistry::new();
    settings.set_persist_path(path.clone()).await;
    settings
        .set("core.example.optional_provider", serde_json::Value::Null)
        .await;
    settings
        .set("core.profiles.llm.major.model", json!("deepseek-v4-flash"))
        .await;

    settings.save().await.unwrap();

    let loaded = SettingsRegistry::new();
    loaded.load_persisted(&path).await.unwrap();

    assert_eq!(
        loaded.get("core.profiles.llm.major.model").await,
        Some(json!("deepseek-v4-flash"))
    );
    assert_eq!(loaded.get("core.example.optional_provider").await, None);

    let _ = std::fs::remove_file(path);
}

#[cfg(unix)]
#[tokio::test]
async fn settings_save_restricts_existing_file_to_owner_only() {
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "alia-settings-permissions-{pid}-{suffix}.toml",
        pid = std::process::id()
    ));
    std::fs::write(&path, "existing = true\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    let settings = SettingsRegistry::new();
    settings.set_persist_path(path.clone()).await;
    settings
        .set(
            "core.providers.llm.example.api_key",
            json!("private-test-key"),
        )
        .await;
    settings.save().await.unwrap();

    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn environment_injected_provider_key_is_not_seeded_or_persisted() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut config = ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap();
    let alia_server::config::LlmProviderProfileSection::OpenAi(provider) =
        config.providers.llm.get_mut("deepseek").unwrap()
    else {
        panic!("deepseek should use the OpenAI-compatible provider");
    };
    provider.api_key = "dummy-environment-key".to_string();
    provider.api_key_from_env = true;

    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "alia-settings-env-secret-{pid}-{suffix}.toml",
        pid = std::process::id()
    ));
    let settings = SettingsRegistry::new();
    settings.seed_from_config(&config).await;
    settings.set_persist_path(path.clone()).await;

    assert_eq!(
        settings.get("core.providers.llm.deepseek.api_key").await,
        Some(json!(""))
    );

    settings.save().await.unwrap();
    let persisted = std::fs::read_to_string(&path).unwrap();
    assert!(!persisted.contains("dummy-environment-key"));

    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn core_services_are_not_exposed_as_replaceable_module_slots() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let config = ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap();
    let settings = SettingsRegistry::new();
    settings.seed_from_config(&config).await;

    for key in [
        "core.modules.cache",
        "core.modules.router",
        "core.modules.rule_engine",
        "core.modules.scheduler",
        "core.modules.tools",
        "core.modules.skills",
        "core.modules.persona",
        "core.modules.insights",
        "core.modules.memory",
    ] {
        assert!(
            settings.get_entry(key).await.is_none(),
            "{key} should be a fixed core service, not a configurable slot"
        );
    }
}

#[tokio::test]
async fn settings_api_views_redact_secrets_and_placeholder_updates_preserve_them() {
    let settings = SettingsRegistry::new();
    let secret_key = "core.providers.llm.example.api_key";
    settings
        .register(
            secret_key,
            json!("private-provider-key"),
            SettingSchema {
                label: "Provider key".to_string(),
                description: None,
                value_type: "secret".to_string(),
                default: Some(json!("private-default-key")),
                options: None,
                requires_restart: false,
                secret: true,
            },
        )
        .await;

    let response = settings.list_redacted("core.providers").await;
    assert_eq!(
        response.get(secret_key).map(|entry| &entry.value),
        Some(&json!(REDACTED_SECRET_VALUE))
    );
    assert_eq!(
        response
            .get(secret_key)
            .and_then(|entry| entry.schema.as_ref())
            .and_then(|schema| schema.default.as_ref()),
        None
    );
    assert!(
        ["private-provider-key", "private-default-key"]
            .into_iter()
            .all(|secret| !serde_json::to_string(&response).unwrap().contains(secret))
    );

    for placeholder in [
        json!(REDACTED_SECRET_VALUE),
        json!(""),
        serde_json::Value::Null,
    ] {
        let updates = BTreeMap::from([(secret_key.to_string(), placeholder)]);
        let (filtered, ignored) = settings.filter_secret_placeholders(&updates).await;
        assert!(filtered.is_empty());
        assert_eq!(ignored, vec![secret_key.to_string()]);
        settings.batch_update(&filtered).await;
        assert_eq!(
            settings.get(secret_key).await,
            Some(json!("private-provider-key"))
        );
    }

    let replacement = BTreeMap::from([(secret_key.to_string(), json!("replacement-key"))]);
    let (filtered, ignored) = settings.filter_secret_placeholders(&replacement).await;
    assert!(ignored.is_empty());
    assert_eq!(settings.batch_update(&filtered).await, vec![secret_key]);
    assert_eq!(
        settings.get(secret_key).await,
        Some(json!("replacement-key"))
    );
}
