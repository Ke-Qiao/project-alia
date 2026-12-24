use sea_orm::DatabaseConnection;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use crate::channels::adapter::ChannelAdapter;
use crate::channels::cli::CliChannel;
#[cfg(feature = "channel-embedded")]
use crate::channels::embedded::{
    EmbeddedChannel, EmbeddedChannelConfig, EmbeddedRuntimeDependencies,
};
use crate::config::{
    ChannelConfig, DeploymentConfig, LlmProfileKind, LlmProviderProfileRef, ServerConfig,
};
use crate::event::EventBus;
use crate::modules::embodiment::sensors::SensorRegistry;
use crate::modules::interaction::conversation::ConversationStore;
use crate::providers::adapter::{EmbeddingAdapter, SttAdapter, TtsAdapter};
use crate::providers::llm::LlmService;
use crate::providers::{embedding::DisabledEmbedding, stt::DisabledStt, tts::DisabledTts};

pub fn create_turn_detector(
    config: &crate::config::EasyTurnSection,
) -> anyhow::Result<Option<Arc<dyn crate::modules::interaction::turn_detector::TurnDetector>>> {
    if !config.enabled {
        return Ok(None);
    }
    #[cfg(feature = "turn-easy")]
    {
        Ok(Some(Arc::new(
            crate::adapters::easy_turn::EasyTurnDetector::new(config)?,
        )))
    }
    #[cfg(not(feature = "turn-easy"))]
    anyhow::bail!("Easy-Turn is configured but this binary was built without the turn-easy feature")
}

#[cfg(feature = "embed-openai")]
use crate::providers::embedding::OpenAiEmbedding;
#[cfg(feature = "stt-whisper")]
use crate::providers::stt::WhisperCppStt;
#[cfg(feature = "tts-sovits")]
use crate::providers::tts::GptSovitsTts;

pub fn create_llm(config: &DeploymentConfig, profile_id: &str) -> anyhow::Result<Box<LlmService>> {
    let profile = config.llm_profile(profile_id)?;
    let provider = config.llm_provider_profile(&profile.provider)?;
    Ok(Box::new(LlmService::from_profile(
        profile_id, profile, provider,
    )?))
}

pub(crate) fn create_runner(
    backend: crate::config::BuiltinRunner,
) -> Box<dyn crate::agent_runner::AgentRunner> {
    match backend {
        #[cfg(feature = "harness-rig")]
        crate::config::BuiltinRunner::Rig => Box::new(crate::agent_runner::RigAgentRunner::new()),
        crate::config::BuiltinRunner::Noop => Box::new(crate::agent_runner::NoopAgentRunner),
    }
}

pub fn create_stt(config: &DeploymentConfig) -> anyhow::Result<Box<dyn SttAdapter>> {
    match config.stt.as_deref() {
        None => Ok(Box::new(DisabledStt)),
        #[cfg(feature = "stt-whisper")]
        Some("whisper_cpp") => Ok(Box::new(WhisperCppStt::new(&config.whisper_cpp)?)),
        Some(name) => anyhow::bail!("deployment.stt: unavailable adapter '{name}'"),
    }
}

pub fn create_tts(config: &ServerConfig) -> anyhow::Result<Box<dyn TtsAdapter>> {
    match config.deployment.tts.as_deref() {
        None => Ok(Box::new(DisabledTts)),
        #[cfg(feature = "tts-sovits")]
        Some("gpt_sovits") => Ok(Box::new(GptSovitsTts::new(
            &config.deployment.gpt_sovits,
            &config.profiles.default_voice,
            &config.profiles.voice,
            &config.profiles.expression_styles,
        )?)),
        Some(name) => anyhow::bail!("deployment.tts: unavailable adapter '{name}'"),
    }
}

pub fn create_embedding(config: &DeploymentConfig) -> anyhow::Result<Box<dyn EmbeddingAdapter>> {
    let Some(id) = config.embedding.as_deref() else {
        return Ok(Box::new(DisabledEmbedding));
    };
    let profile = config.llm_profile(id)?;
    anyhow::ensure!(
        profile.kind == LlmProfileKind::Embedding,
        "deployment.embedding: '{id}' is not an embedding profile"
    );
    let LlmProviderProfileRef::OpenAi(_provider) =
        config.llm_provider_profile(&profile.provider)?
    else {
        anyhow::bail!("deployment.embedding: '{id}' selects an unsupported protocol");
    };
    #[cfg(feature = "embed-openai")]
    return Ok(Box::new(OpenAiEmbedding::new(id, profile, _provider)?));
    #[cfg(not(feature = "embed-openai"))]
    anyhow::bail!("deployment.embedding: '{id}' requires feature 'embed-openai'")
}

pub fn create_channel(
    config: &ChannelConfig,
    event_bus: EventBus,
    db: DatabaseConnection,
    cancel: CancellationToken,
    conversation: Arc<dyn ConversationStore>,
    _sensors: Arc<SensorRegistry>,
    _server_config: &ServerConfig,
) -> anyhow::Result<Box<dyn ChannelAdapter>> {
    match config {
        #[cfg(feature = "channel-embedded")]
        ChannelConfig::Embedded {
            id,
            owner_user_id,
            expected_device_id,
            expected_device_public_key,
            approved_animations,
            endpoint,
            discovery_service_name,
            discovery_timeout_sec,
            reconnect_interval_sec,
            reconnect_max_backoff_sec,
            grpc_timeout_sec,
            ..
        } => {
            tracing::info!(channel_id = %id, "creating EmbeddedChannel");
            Ok(Box::new(
                EmbeddedChannel::new(
                    EmbeddedChannelConfig {
                        id: id.clone(),
                        owner_user_id: *owner_user_id,
                        expected_device_id: expected_device_id.clone(),
                        expected_device_public_key: expected_device_public_key.clone(),
                        approved_animations: approved_animations.clone(),
                        endpoint: endpoint.clone(),
                        discovery_service_name: discovery_service_name.clone(),
                        discovery_timeout_sec: *discovery_timeout_sec,
                        reconnect_interval_sec: *reconnect_interval_sec,
                        reconnect_max_backoff_sec: *reconnect_max_backoff_sec,
                        grpc_timeout_sec: *grpc_timeout_sec,
                    },
                    event_bus,
                )
                .with_runtime(EmbeddedRuntimeDependencies {
                    db,
                    sensors: _sensors,
                    server: _server_config.server.clone(),
                    server_keypair_path: _server_config.auth.server_keypair_path.clone(),
                }),
            ))
        }
        #[cfg(not(feature = "channel-embedded"))]
        ChannelConfig::Embedded { id, .. } => {
            anyhow::bail!(
                "embedded channel '{}' requires the 'channel-embedded' feature",
                id
            )
        }
        ChannelConfig::Cli {
            id, owner_user_id, ..
        } => {
            tracing::info!(channel_id = %id, "creating CliChannel");
            Ok(Box::new(
                CliChannel::new(id.clone(), event_bus)
                    .with_owner_user_id(*owner_user_id)
                    .with_runtime(db, cancel, conversation),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn disabled_ports_return_explicit_errors_and_emit_no_artifacts() {
        use crate::modules::delivery::audio::ResponseAudioBudget;
        use crate::providers::adapter::{AudioEncoding, TtsRequest};
        let mut config: ServerConfig =
            toml::from_str(include_str!("../../../../config/server.example.toml")).unwrap();
        config.deployment.stt = None;
        config.deployment.tts = None;
        config.deployment.embedding = None;
        let stt = create_stt(&config.deployment).unwrap();
        let tts = create_tts(&config).unwrap();
        let embedding = create_embedding(&config.deployment).unwrap();
        assert!(!stt.enabled() && !tts.enabled() && !embedding.enabled());
        assert!(
            stt.transcribe_result(&[0, 1], AudioEncoding::Pcm16kMono)
                .await
                .is_err()
        );
        assert!(
            stt.transcribe_stream(Box::pin(futures::stream::empty()), AudioEncoding::Wav)
                .await
                .is_err()
        );
        let budget = || ResponseAudioBudget::for_standalone_request(uuid::Uuid::new_v4()).unwrap();
        let request = TtsRequest::plain("test");
        assert!(tts.synthesize_request(&request, budget()).await.is_err());
        assert!(
            tts.synthesize_stream_request(&request, budget())
                .await
                .is_err()
        );
        assert!(embedding.embed(&["example".into()]).await.is_err());
        assert!(
            embedding
                .embed_profiled(&["example".into()])
                .await
                .unwrap()
                .is_none()
        );
        assert!(embedding.embedding_profile().await.unwrap().is_none());
        for name in ["noop", "whisper", "sovits", "unknown"] {
            config.deployment.stt = Some(name.into());
            config.deployment.tts = Some(name.into());
            config.deployment.embedding = Some(name.into());
            assert!(create_stt(&config.deployment).is_err());
            assert!(create_tts(&config).is_err());
            assert!(create_embedding(&config.deployment).is_err());
        }
        assert!(crate::modules::platform::insights::InsightService::new(false).is_ok());
        #[cfg(not(feature = "insights"))]
        assert!(crate::modules::platform::insights::InsightService::new(true).is_err());
    }

    #[cfg(not(feature = "channel-embedded"))]
    #[test]
    fn embedded_channel_without_feature_returns_error() {
        let config = ChannelConfig::Embedded {
            id: "pi-living-room".to_string(),
            owner_user_id: None,
            expected_device_id: None,
            expected_device_public_key: None,
            approved_animations: vec![],
            enabled: true,
            endpoint: String::new(),
            discovery_service_name: "_alia-embedded._tcp".to_string(),
            discovery_timeout_sec: 3,
            reconnect_interval_sec: 5,
            reconnect_max_backoff_sec: 60,
            grpc_timeout_sec: 10,
        };

        let server_config: ServerConfig =
            toml::from_str(include_str!("../../../../config/server.example.toml")).unwrap();
        match create_channel(
            &config,
            EventBus::new(1),
            DatabaseConnection::Disconnected,
            CancellationToken::new(),
            Arc::new(crate::modules::interaction::conversation::ConversationService::new()),
            Arc::new(SensorRegistry::new(Default::default())),
            &server_config,
        ) {
            Ok(_) => panic!("embedded channel creation should fail without channel-embedded"),
            Err(error) => assert!(error.to_string().contains("channel-embedded")),
        }
    }

    #[cfg(all(
        feature = "stt-whisper",
        feature = "tts-sovits",
        feature = "embed-openai",
        feature = "turn-easy"
    ))]
    #[tokio::test]
    async fn p0_01_explicit_optional_ports_use_the_declared_endpoints_and_disable_without_traffic()
    {
        use crate::modules::delivery::audio::ResponseAudioBudget;
        use crate::providers::adapter::AudioEncoding;
        use alia_core::voice::{DetectionId, PcmWindow};
        use axum::{Json, Router, body::Bytes, http::Uri, response::IntoResponse};
        use serde_json::{Value, json};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let paths = observed.clone();
        let router = Router::new().fallback(move |uri: Uri, bytes: Bytes| {
        let paths = paths.clone();
        async move {
            paths.lock().unwrap().push(uri.path().to_owned());
            match uri.path() {
                "/listen/inference" => {
                    assert!(bytes.windows(4).any(|w| w == b"RIFF"));
                    Json(json!({"text":"ok"})).into_response()
                }
                "/speaker/tts" => {
                    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["media_type"], "wav");
                    vec![1u8;4].into_response()
                }
                "/vectors/embeddings" => {
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(body["model"], "v-fixture");
                    assert_eq!(body["dimensions"], 2);
                    Json(json!({"model":"v-fixture", "data":[{"index":0,"embedding":[1.0,0.5]}]})).into_response()
                }
                "/turn/v1/detect" => {
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    Json(json!({"request_id":body["request_id"],"generation_epoch":body["generation_epoch"],
                        "state":"wait","transcript":"ok","model":{"source":"fixture","revision":"v1","device":"test"},"inference_ms":0.0})).into_response()
                }
                _ => axum::http::StatusCode::NOT_FOUND.into_response(),
            }
        }
    });
        let stop = CancellationToken::new();
        let child = stop.clone();
        let _guard = stop.clone().drop_guard();
        let server = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(child.cancelled_owned())
                .await
                .unwrap()
        });
        let mut config: ServerConfig =
            toml::from_str(include_str!("../../../../config/server.example.toml")).unwrap();
        config
            .profiles
            .voice
            .insert(config.profiles.default_voice.clone(), Default::default());
        let d = &mut config.deployment;
        d.whisper_cpp.endpoint = format!("{base}/listen");
        d.gpt_sovits.endpoint = format!("{base}/speaker/tts");
        d.easy_turn.endpoint = format!("{base}/turn");
        d.providers.insert(
            "vectors".into(),
            serde_json::from_value(
                json!({"type":"openai", "credential_env":"","base_url":format!("{base}/vectors")}),
            )
            .unwrap(),
        );
        d.profiles.insert("vector".into(), serde_json::from_value(json!({"provider":"vectors","model":"v-fixture","kind":"embedding","dimensions":2,"combinations":[]})).unwrap());
        let audio = PcmWindow::new(vec![0; 640], 16_000, 1).unwrap();
        let endpoints = [
            "/turn/v1/detect",
            "/listen/inference",
            "/speaker/tts",
            "/vectors/embeddings",
        ];
        let mut expected = Vec::new();
        for active in [
            endpoints.as_slice(),
            &endpoints[..1],
            &endpoints[1..2],
            &endpoints[2..3],
            &endpoints[3..],
            &[],
        ] {
            let d = &mut config.deployment;
            d.easy_turn.enabled = active.contains(&endpoints[0]);
            d.stt = active.contains(&endpoints[1]).then(|| "whisper_cpp".into());
            d.tts = active.contains(&endpoints[2]).then(|| "gpt_sovits".into());
            d.embedding = active.contains(&endpoints[3]).then(|| "vector".into());
            config.validate_deployment().unwrap();
            let stt = create_stt(&config.deployment).unwrap();
            let mut tts = create_tts(&config).unwrap();
            let vector = create_embedding(&config.deployment).unwrap();
            let detector = create_turn_detector(&config.deployment.easy_turn).unwrap();
            tts.init().await.unwrap();
            assert_eq!(detector.is_some(), active.contains(&endpoints[0]));
            if let Some(detector) = detector {
                let id = DetectionId::new(7);
                let result = detector
                    .detect(id, &audio, &CancellationToken::new())
                    .await
                    .unwrap();
                assert_eq!(result.id, id);
                assert_eq!(result.model.revision, "v1");
            }
            let transcript = stt
                .transcribe_result(audio.as_bytes(), AudioEncoding::Pcm16kMono)
                .await;
            let budget = ResponseAudioBudget::for_standalone_request(uuid::Uuid::new_v4()).unwrap();
            let speech = tts.synthesize("input", budget).await;
            let batch = vector.embed_profiled(&["sample".into()]).await.unwrap();
            if active.contains(&endpoints[1]) {
                assert_eq!(transcript.unwrap().text, "ok");
            } else {
                assert!(transcript.is_err());
            }
            if active.contains(&endpoints[2]) {
                assert_eq!(speech.unwrap().len(), 4);
            } else {
                assert!(speech.is_err());
            }
            if active.contains(&endpoints[3]) {
                assert_eq!(batch.unwrap().vectors[0].values, vec![1.0, 0.5]);
            } else {
                assert!(batch.is_none());
            }
            expected.extend_from_slice(active);
            assert_eq!(*observed.lock().unwrap(), expected);
        }
        stop.cancel();
        server.await.unwrap();
    }
}
