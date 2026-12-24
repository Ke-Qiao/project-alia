use std::collections::BTreeMap;
use std::path::Path;

use alia_server::config::{
    LlmProfileKind, LlmProfileSection, LlmProviderProfileRef, LlmProviderProfileSection,
    LlmRequestOptionsSection, OpenAiApiFamily, OpenAiProviderSection, OpenAiReasoningModeApi,
    ReasoningMode, ServerConfig,
};
use alia_server::module::factory::{create_embedding, create_llm};

#[test]
fn creates_provider_neutral_llm_adapters() {
    let mut config = test_config();
    insert_llm_profile(&mut config, "openai_test", "openai", LlmProfileKind::Chat);
    insert_llm_profile(
        &mut config,
        "anthropic_test",
        "anthropic",
        LlmProfileKind::Chat,
    );
    insert_llm_profile(&mut config, "gemini_test", "gemini", LlmProfileKind::Chat);

    assert_eq!(create_llm(&config, "openai_test").unwrap().name(), "openai");
    assert_eq!(
        create_llm(&config, "anthropic_test").unwrap().name(),
        "anthropic"
    );
    assert_eq!(create_llm(&config, "gemini_test").unwrap().name(), "gemini");
}

#[test]
fn unknown_llm_provider_falls_back_to_noop() {
    let mut config = test_config();
    insert_llm_profile(&mut config, "unknown_test", "unknown", LlmProfileKind::Chat);

    assert_eq!(
        create_llm(&config, "unknown_test").unwrap().name(),
        "noop_llm"
    );
}

#[test]
fn unknown_embedding_provider_falls_back_to_noop() {
    let mut config = test_config();
    insert_llm_profile(
        &mut config,
        "unknown_embedding_test",
        "unknown",
        LlmProfileKind::Embedding,
    );

    assert_eq!(
        create_embedding(&config, "unknown_embedding_test")
            .unwrap()
            .name(),
        "noop_embedding"
    );
}

#[test]
fn missing_llm_profile_returns_error() {
    let config = test_config();

    assert!(create_llm(&config, "missing_profile").is_err());
}

#[test]
fn llm_profiles_can_reference_named_provider_profiles() {
    let mut config = test_config();
    config.providers.llm.insert(
        "openrouter".to_string(),
        LlmProviderProfileSection::OpenAi(OpenAiProviderSection {
            api_key: "test-openrouter-key".to_string(),
            api_key_from_env: false,
            base_url: "https://openrouter.ai/api/v1".to_string(),
            api_family: OpenAiApiFamily::ChatCompletions,
            reasoning_mode_api: OpenAiReasoningModeApi::None,
            health_probe_enabled: false,
        }),
    );
    insert_llm_profile(
        &mut config,
        "openrouter_major",
        "openrouter",
        LlmProfileKind::Chat,
    );

    assert_eq!(
        create_llm(&config, "openrouter_major").unwrap().name(),
        "openai"
    );
    let LlmProviderProfileRef::OpenAi(provider) =
        config.llm_provider_profile("openrouter").unwrap()
    else {
        panic!("openrouter should resolve to an OpenAI-compatible provider profile");
    };
    assert_eq!(provider.base_url, "https://openrouter.ai/api/v1");
}

#[test]
fn initiative_opening_example_opts_into_safe_reasoning_control() {
    let config = test_config();
    let opening = config.profiles.llm.get("initiative_opening").unwrap();
    assert_eq!(opening.request.max_output_tokens, 1024);
    assert_eq!(
        opening.request.reasoning_mode,
        Some(ReasoningMode::Disabled)
    );

    let LlmProviderProfileRef::OpenAi(deepseek) = config.llm_provider_profile("deepseek").unwrap()
    else {
        panic!("deepseek should use the OpenAI-compatible provider");
    };
    assert_eq!(
        deepseek.reasoning_mode_api,
        OpenAiReasoningModeApi::DeepseekThinking
    );
}

fn test_config() -> ServerConfig {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    ServerConfig::load(&workspace.join("config/server.example.toml")).unwrap()
}

fn insert_llm_profile(
    config: &mut ServerConfig,
    profile_id: &str,
    provider: &str,
    kind: LlmProfileKind,
) {
    config.profiles.llm.insert(
        profile_id.to_string(),
        LlmProfileSection {
            provider: provider.to_string(),
            model: "test-model".to_string(),
            kind,
            dimensions: (kind == LlmProfileKind::Embedding).then_some(1536),
            request: LlmRequestOptionsSection::default(),
            provider_specific: BTreeMap::new(),
        },
    );
}
