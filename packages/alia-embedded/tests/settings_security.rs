use std::sync::Arc;

use alia_embedded::binding::BindingManager;
use alia_embedded::config::EmbeddedConfig;
use alia_embedded::grpc::{EmbeddedSettingsService, SensorService};
use alia_embedded::module::motion::MotionRuntime;
use alia_embedded::module::noop::NoopDiscovery;
use alia_embedded::module::sensor::SensorRegistry;
use alia_embedded::module::volume::{AudioVolumeConfig, AudioVolumeState};
use alia_embedded::plugin::PluginRegistry;
use alia_embedded::settings::EmbeddedSettingsManager;
use alia_embedded::storage::EmbeddedStore;
use alia_proto::sensor::embedded_sensor_server::EmbeddedSensor;
use alia_proto::settings::UpdateSettingsRequest;
use alia_proto::settings::embedded_settings_server::EmbeddedSettings;
use tonic::{Code, Request};

#[tokio::test]
async fn remote_settings_patch_rejects_protected_fields_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EmbeddedConfig::default();
    config.config_path = dir.path().join("embedded.toml");
    let manager = EmbeddedSettingsManager::new(&config);

    let error = manager
        .update_from_value(serde_json::json!({
            "audio": { "capture_volume": 0.2 },
            "identity": {
                "device_id": "attacker",
                "keypair_path": "attacker.key"
            },
            "discovery": { "require_physical_confirm": false },
            "dev": { "skip_binding": true }
        }))
        .await
        .unwrap_err();

    assert!(error.to_string().contains("dev"));
    assert!(error.to_string().contains("identity.device_id"));
    assert!(error.to_string().contains("identity.keypair_path"));
    assert!(
        error
            .to_string()
            .contains("discovery.require_physical_confirm")
    );
    assert_eq!(
        manager.snapshot(false).await.settings.audio.capture_volume,
        config.audio.capture_volume
    );
    assert!(!config.config_path.exists());
}

#[tokio::test]
async fn remote_settings_patch_keeps_ordinary_fields_compatible() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EmbeddedConfig::default();
    config.config_path = dir.path().join("embedded.toml");
    let manager = EmbeddedSettingsManager::new(&config);

    let snapshot = manager
        .update_from_value(serde_json::json!({
            "audio": { "capture_volume": 0.2 },
            "identity": { "device_name": "Living Room Alia" }
        }))
        .await
        .unwrap();

    assert_eq!(snapshot.settings.audio.capture_volume, 0.2);
    assert_eq!(snapshot.settings.identity.device_name, "Living Room Alia");
    assert!(snapshot.requires_restart);
    assert!(config.config_path.is_file());
}

#[tokio::test]
async fn invalid_grpc_port_patch_preserves_saved_settings_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EmbeddedConfig::default();
    config.config_path = dir.path().join("embedded.toml");
    let manager = EmbeddedSettingsManager::new(&config);
    let saved = manager
        .update_from_value(serde_json::json!({ "discovery": { "grpc_port": 50052 } }))
        .await
        .unwrap();
    assert!(saved.requires_restart);
    let before = std::fs::read(&config.config_path).unwrap();

    for port in [
        serde_json::json!(0),
        serde_json::json!(-1),
        serde_json::json!(65536),
        serde_json::json!(50052.5),
        serde_json::json!("50052"),
        serde_json::Value::Null,
    ] {
        assert!(
            manager
                .update_from_value(serde_json::json!({
                    "discovery": { "grpc_port": port },
                    "audio": { "capture_volume": 0.2 }
                }))
                .await
                .is_err()
        );
        let current = manager.snapshot(false).await;
        assert_eq!(current.settings.discovery.grpc_port, 50052);
        assert_eq!(
            current.settings.audio.capture_volume,
            config.audio.capture_volume
        );
        assert_eq!(std::fs::read(&config.config_path).unwrap(), before);
    }
}

#[tokio::test]
async fn unbound_sensor_service_still_requires_authentication() {
    let dir = tempfile::tempdir().unwrap();
    let store = EmbeddedStore::open(dir.path().join("embedded-state.sqlite3"))
        .await
        .unwrap();
    let binding = Arc::new(BindingManager::new(store, 3, 60));
    let service = SensorService::new(Arc::new(SensorRegistry::new()), binding);

    let error = service.list_sensors(Request::new(())).await.unwrap_err();

    assert_eq!(error.code(), Code::Unauthenticated);
}

#[tokio::test]
async fn unbound_settings_update_rejects_before_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = EmbeddedConfig::default();
    config.config_path = dir.path().join("embedded.toml");
    let state_store = EmbeddedStore::open(dir.path().join("embedded-state.sqlite3"))
        .await
        .unwrap();
    let binding = Arc::new(BindingManager::new(state_store.clone(), 3, 60));
    let settings = Arc::new(EmbeddedSettingsManager::new(&config));
    let service = EmbeddedSettingsService::new(
        binding,
        settings.clone(),
        state_store,
        AudioVolumeState::new(AudioVolumeConfig::default()),
        Arc::new(NoopDiscovery),
        Arc::new(PluginRegistry::new(dir.path().join("plugins"))),
        Arc::new(MotionRuntime::disabled(config.motion.clone())),
    );

    let error = service
        .update_settings(Request::new(UpdateSettingsRequest {
            settings_json: serde_json::json!({
                "audio": { "capture_volume": 0.2 }
            })
            .to_string(),
        }))
        .await
        .unwrap_err();

    assert_eq!(error.code(), Code::Unauthenticated);
    assert_eq!(
        settings.snapshot(false).await.settings.audio.capture_volume,
        config.audio.capture_volume
    );
    assert!(!config.config_path.exists());
}
