use alia_server::config::ServerConfig;
use serde_json::Value;
use std::path::Path;

pub fn config(directory: &Path, profiles: &Value) -> ServerConfig {
    let mut config: ServerConfig =
        toml::from_str(include_str!("../../../../config/server.example.toml")).unwrap();
    config.config_dir = directory.to_owned();
    config.auth.server_keypair_path = directory.join("server.key");
    config.database.url = std::env::var("ALIA_TEST_DATABASE_URL").unwrap();
    config.server.host = "127.0.0.1".into();
    config.server.port = 0;
    config.server.grpc_port = Some(0);
    config.server.discovery_enabled = false;
    config.channels.clear();
    config.modules.stt = "noop".into();
    config.modules.tts = "noop".into();
    config.llm.roles.embedding = "noop".into();
    config.llm.roles.default = "noop".into();
    config.llm.roles.memory_capture = None;
    config.llm.roles.sentence_expression = None;
    config.policies.memory.enabled = false;
    config.policies.cache.enabled = false;
    config.policies.insights.enabled = false;
    config.policies.tools.max_tools_per_turn = 0;
    config.policies.tools.allow_plugin_tools = false;
    config.plugins.home_assistant.enabled = false;
    config.policies.conversation.streaming_enabled = false;
    config.policies.duplex.conversational = true;
    config.providers.easy_turn.enabled = true;
    config.providers.easy_turn.timeout_ms = 8000;
    let fragment: toml::Value = toml::from_str(include_str!(
        "../../../../config/magpie-decisions.example.toml"
    ))
    .unwrap();
    let route = fragment["llm"]["roles"]["routing"].as_str().unwrap();
    config.llm.roles.routing = route.into();
    config.profiles.llm.insert(
        route.into(),
        fragment["profiles"]["llm"][route]
            .clone()
            .try_into()
            .unwrap(),
    );
    let mut gateway = fragment["providers"]["llm"]["magpie"].clone();
    gateway
        .as_table_mut()
        .unwrap()
        .insert("api_key".into(), "magpie-local".into());
    config
        .providers
        .llm
        .insert("magpie".into(), gateway.try_into().unwrap());
    for role in ["minor", "major"] {
        assert_eq!(profiles[role]["provider"], "magpie");
        assert_eq!(profiles[role]["model"], "deepseek/deepseek-flash");
        config.profiles.llm.insert(
            role.into(),
            serde_json::from_value(profiles[role].clone()).unwrap(),
        );
    }
    config.llm.roles.minor = "minor".into();
    config.llm.roles.major = "major".into();
    config
}
