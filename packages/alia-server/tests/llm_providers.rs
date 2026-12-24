use alia_server::bootstrap::factory::{create_embedding, create_llm};
use alia_server::config::{
    AnthropicProviderSection, DeploymentConfig, GeminiProviderSection, LlmProfileKind,
    LlmProviderProfileSection, OpenAiApiFamily, OpenAiProviderSection, ServerConfig,
};

fn deployment() -> DeploymentConfig {
    let config: ServerConfig =
        toml::from_str(include_str!("../../../config/server.example.toml")).unwrap();
    config.deployment
}

#[test]
fn named_endpoints_require_the_selected_protocol_and_compiled_transport() {
    let mut config = deployment();
    let base = "http://127.0.0.1:9";
    let id = config.conversation.clone();
    for (name, enabled, provider) in [
        (
            "openai",
            cfg!(feature = "llm-openai"),
            LlmProviderProfileSection::OpenAi(OpenAiProviderSection {
                api_family: OpenAiApiFamily::ChatCompletions,
                base_url: format!("{base}/v1"),
                ..Default::default()
            }),
        ),
        (
            "openai",
            cfg!(feature = "llm-openai"),
            LlmProviderProfileSection::OpenAi(OpenAiProviderSection {
                api_family: OpenAiApiFamily::Responses,
                base_url: format!("{base}/v1"),
                ..Default::default()
            }),
        ),
        (
            "anthropic",
            cfg!(feature = "llm-anthropic"),
            LlmProviderProfileSection::Anthropic(AnthropicProviderSection {
                base_url: format!("{base}/v1"),
                ..Default::default()
            }),
        ),
        (
            "gemini",
            cfg!(feature = "llm-gemini"),
            LlmProviderProfileSection::Gemini(GeminiProviderSection {
                base_url: format!("{base}/v1beta"),
                ..Default::default()
            }),
        ),
    ] {
        config.providers.insert("fixture".into(), provider);
        config.profiles.get_mut(&id).unwrap().provider = "fixture".into();
        let result = create_llm(&config, &id);
        if enabled {
            let client = result.unwrap();
            assert_eq!(client.name(), name);
            assert_eq!(client.combinations(), config.profiles[&id].combinations);
        } else {
            assert!(result.is_err());
        }
    }
}

#[test]
fn missing_references_and_wrong_profile_kinds_fail_closed() {
    let mut config = deployment();
    let id = config.conversation.clone();
    for missing in ["missing", "noop"] {
        assert!(create_llm(&config, missing).is_err());
        config.embedding = Some(missing.into());
        assert!(create_embedding(&config).is_err());
    }
    config.embedding = Some(id.clone());
    assert!(create_embedding(&config).is_err());
    let profile = config.profiles.get_mut(&id).unwrap();
    profile.kind = LlmProfileKind::Embedding;
    profile.request = Default::default();
    profile.dimensions = Some(3);
    profile.combinations.clear();
    assert!(create_llm(&config, &id).is_err());
    assert_eq!(
        create_embedding(&config).is_ok(),
        cfg!(feature = "embed-openai")
    );
    config.profiles.get_mut(&id).unwrap().provider = "unconfigured".into();
    assert!(create_embedding(&config).is_err());
    config.profiles.get_mut(&id).unwrap().kind = LlmProfileKind::Chat;
    assert!(create_llm(&config, &id).is_err());
}

#[test]
fn missing_credentials_and_unproved_combinations_are_rejected_during_construction() {
    let mut config = deployment();
    let id = config.conversation.clone();
    config
        .profiles
        .get_mut(&id)
        .unwrap()
        .combinations
        .push("multimodal_tools".into());
    assert!(create_llm(&config, &id).is_err());
    config.profiles.get_mut(&id).unwrap().combinations.pop();
    config
        .profiles
        .get_mut(&id)
        .unwrap()
        .provider_specific
        .insert("model".into(), serde_json::json!("other"));
    assert!(create_llm(&config, &id).is_err());
    config
        .profiles
        .get_mut(&id)
        .unwrap()
        .provider_specific
        .clear();
    let provider = config.profiles[&id].provider.clone();
    let LlmProviderProfileSection::OpenAi(local) = config.providers.get_mut(&provider).unwrap()
    else {
        panic!()
    };
    local.credential_env = format!(
        "ALIA_MODEL_TEST_{}",
        uuid::Uuid::new_v4().simple().to_string().to_uppercase()
    );
    assert!(create_llm(&config, &id).is_err());
}
