use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use alia_embedded::binding::{BindingManager, BindingState};
use alia_embedded::storage::EmbeddedStore;
use alia_transport::{
    bind_payload, current_unix_timestamp, handoff_completion_payload, handoff_intent_payload,
    sign_payload,
};
use ed25519_dalek::SigningKey;
use serde_json::json;
use sha2::{Digest, Sha256};

const SERVER_A_ID: &str = "server-a";
const SERVER_A_NAME: &str = "Server A";
const SERVER_A_ENDPOINT: &str = "https://server-a.example:443";
const SERVER_B_ID: &str = "server-b";
const SERVER_B_NAME: &str = "Server B";
const SERVER_B_ENDPOINT: &str = "https://server-b.example:443";

async fn open_store(dir: &tempfile::TempDir) -> EmbeddedStore {
    EmbeddedStore::open(dir.path().join("embedded-state.sqlite3"))
        .await
        .unwrap()
}

fn manager(store: EmbeddedStore, confirmation_file: PathBuf) -> BindingManager {
    BindingManager::new(store, 20, 60)
        .with_confirmation_file(confirmation_file, Duration::from_secs(5 * 60))
}

async fn test_manager(dir: &tempfile::TempDir) -> BindingManager {
    manager(open_store(dir).await, confirmation_path(dir))
}

fn confirmation_path(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("bind-confirmation")
}

fn signing_key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn fingerprint(public_key: &[u8]) -> String {
    format!("{:x}", Sha256::digest(public_key))
}

fn write_confirmation(path: &Path, public_key: &[u8]) {
    std::fs::write(path, format!("{}\n", fingerprint(public_key))).unwrap();
    #[cfg(unix)]
    {
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o600);
        std::fs::set_permissions(path, permissions).unwrap();
    }
}

async fn bind_server(
    manager: &BindingManager,
    signing_key: &SigningKey,
    server_id: &str,
    server_name: &str,
    endpoint: &str,
) -> anyhow::Result<()> {
    let public_key = signing_key.verifying_key().to_bytes();
    let issued_at = current_unix_timestamp().unwrap();
    let signature = sign_payload(
        signing_key,
        &bind_payload(server_id, server_name, endpoint, &public_key, issued_at),
    );
    manager
        .bind(
            server_id,
            server_name,
            endpoint,
            &public_key,
            &signature,
            issued_at,
        )
        .await
}

async fn prepare_handoff(
    manager: &BindingManager,
    current_key: &SigningKey,
    new_key: &SigningKey,
) -> (Vec<u8>, u64) {
    let new_public_key = new_key.verifying_key().to_bytes();
    let issued_at = current_unix_timestamp().unwrap();
    let authorization = sign_payload(
        current_key,
        &handoff_intent_payload(
            SERVER_A_ID,
            SERVER_B_ID,
            SERVER_B_NAME,
            SERVER_B_ENDPOINT,
            &new_public_key,
            issued_at,
        ),
    );
    manager
        .prepare_handoff(
            SERVER_A_ID,
            SERVER_B_ID,
            SERVER_B_NAME,
            SERVER_B_ENDPOINT,
            &new_public_key,
            &authorization,
            issued_at,
        )
        .await
        .unwrap()
}

async fn complete_handoff(
    manager: &BindingManager,
    token: &[u8],
    new_key: &SigningKey,
) -> anyhow::Result<()> {
    let new_public_key = new_key.verifying_key().to_bytes();
    let issued_at = current_unix_timestamp().unwrap();
    let authorization = sign_payload(
        new_key,
        &handoff_completion_payload(
            token,
            SERVER_B_ID,
            SERVER_B_NAME,
            SERVER_B_ENDPOINT,
            &new_public_key,
            issued_at,
        ),
    );
    manager
        .complete_handoff(
            token,
            SERVER_B_ID,
            SERVER_B_NAME,
            SERVER_B_ENDPOINT,
            &new_public_key,
            &authorization,
            issued_at,
        )
        .await
}

#[tokio::test]
async fn persists_binding_state_to_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let manager = test_manager(&dir).await;

    manager
        .update_for_test(BindingState::Bound, Some("server-1".to_string()))
        .await;
    manager.persist().await.unwrap();

    let reloaded = test_manager(&dir).await;
    reloaded.load().await.unwrap();
    let status = reloaded.status().await;

    assert_eq!(status.state, BindingState::Bound);
    assert_eq!(status.server_id.as_deref(), Some("server-1"));
}

#[tokio::test]
async fn bind_requires_matching_confirmation_and_consumes_it_once() {
    let dir = tempfile::tempdir().unwrap();
    let confirmation = confirmation_path(&dir);
    let manager = test_manager(&dir).await;
    let server_a = signing_key(1);
    let server_b = signing_key(2);

    let error = bind_server(
        &manager,
        &server_a,
        SERVER_A_ID,
        SERVER_A_NAME,
        SERVER_A_ENDPOINT,
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("confirmation file"));

    write_confirmation(&confirmation, &server_b.verifying_key().to_bytes());
    let error = bind_server(
        &manager,
        &server_a,
        SERVER_A_ID,
        SERVER_A_NAME,
        SERVER_A_ENDPOINT,
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("does not match"));
    assert!(confirmation.exists());

    write_confirmation(&confirmation, &server_a.verifying_key().to_bytes());
    bind_server(
        &manager,
        &server_a,
        SERVER_A_ID,
        SERVER_A_NAME,
        SERVER_A_ENDPOINT,
    )
    .await
    .unwrap();
    assert!(!confirmation.exists());

    write_confirmation(&confirmation, &server_b.verifying_key().to_bytes());
    let error = bind_server(
        &manager,
        &server_b,
        SERVER_B_ID,
        SERVER_B_NAME,
        SERVER_B_ENDPOINT,
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("not unbound"));
    assert!(confirmation.exists());

    let server_a_public_key = server_a.verifying_key().to_bytes();
    let status = manager.status().await;
    assert_eq!(status.state, BindingState::Bound);
    assert_eq!(status.server_id.as_deref(), Some(SERVER_A_ID));
    assert_eq!(
        status.server_public_key.as_deref(),
        Some(server_a_public_key.as_slice())
    );
}

#[tokio::test]
async fn explicit_confirmation_opt_out_still_requires_a_valid_signature() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(&dir).await;
    let manager = BindingManager::new(store, 3, 60)
        .with_physical_confirmation_required(false)
        .with_confirmation_file(confirmation_path(&dir), Duration::from_secs(300));
    let server = signing_key(3);

    bind_server(
        &manager,
        &server,
        SERVER_A_ID,
        SERVER_A_NAME,
        SERVER_A_ENDPOINT,
    )
    .await
    .unwrap();
    assert_eq!(manager.status().await.state, BindingState::Bound);
}

#[cfg(unix)]
#[tokio::test]
async fn bind_rejects_symlink_and_writable_confirmation_files() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let confirmation = confirmation_path(&dir);
    let real_confirmation = dir.path().join("real-confirmation");
    let manager = test_manager(&dir).await;
    let server = signing_key(4);
    let public_key = server.verifying_key().to_bytes();

    write_confirmation(&real_confirmation, &public_key);
    symlink(&real_confirmation, &confirmation).unwrap();
    let error = bind_server(
        &manager,
        &server,
        SERVER_A_ID,
        SERVER_A_NAME,
        SERVER_A_ENDPOINT,
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("non-symlink"));

    std::fs::remove_file(&confirmation).unwrap();
    write_confirmation(&confirmation, &public_key);
    let mut permissions = std::fs::metadata(&confirmation).unwrap().permissions();
    permissions.set_mode(0o622);
    std::fs::set_permissions(&confirmation, permissions).unwrap();
    let error = bind_server(
        &manager,
        &server,
        SERVER_A_ID,
        SERVER_A_NAME,
        SERVER_A_ENDPOINT,
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("group- or world-writable"));
}

#[tokio::test]
async fn anonymous_bind_failures_do_not_block_a_confirmed_bind() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(&dir).await;
    let manager = BindingManager::new(store, 2, 60)
        .with_confirmation_file(confirmation_path(&dir), Duration::from_secs(300));
    let server = signing_key(5);
    let public_key = server.verifying_key().to_bytes();
    let issued_at = current_unix_timestamp().unwrap();

    for _ in 0..8 {
        let invalid_signature = manager
            .bind(
                SERVER_A_ID,
                SERVER_A_NAME,
                SERVER_A_ENDPOINT,
                &public_key,
                &[0; 64],
                issued_at,
            )
            .await;
        assert!(invalid_signature.is_err());
    }

    for _ in 0..4 {
        let missing_confirmation = bind_server(
            &manager,
            &server,
            SERVER_A_ID,
            SERVER_A_NAME,
            SERVER_A_ENDPOINT,
        )
        .await;
        assert!(missing_confirmation.is_err());
    }

    write_confirmation(&confirmation_path(&dir), &public_key);
    tokio::time::timeout(
        Duration::from_secs(1),
        bind_server(
            &manager,
            &server,
            SERVER_A_ID,
            SERVER_A_NAME,
            SERVER_A_ENDPOINT,
        ),
    )
    .await
    .expect("confirmed bind must not be delayed by anonymous failures")
    .unwrap();
    assert_eq!(manager.status().await.state, BindingState::Bound);
}

#[tokio::test]
async fn handoff_hash_and_pending_target_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let confirmation = confirmation_path(&dir);
    let store = open_store(&dir).await;
    let inspect_store = store.clone();
    let manager = manager(store, confirmation.clone());
    let server_a = signing_key(6);
    let server_b = signing_key(7);

    write_confirmation(&confirmation, &server_a.verifying_key().to_bytes());
    bind_server(
        &manager,
        &server_a,
        SERVER_A_ID,
        SERVER_A_NAME,
        SERVER_A_ENDPOINT,
    )
    .await
    .unwrap();
    let (token, _) = prepare_handoff(&manager, &server_a, &server_b).await;

    let persisted = inspect_store
        .load_json::<serde_json::Value>("binding_state")
        .await
        .unwrap()
        .unwrap();
    assert!(persisted.get("handoff_token").is_none());
    assert_eq!(
        persisted["handoff_token_hash"].as_array().unwrap().len(),
        32
    );
    assert_eq!(persisted["pending_server_id"], SERVER_B_ID);

    drop(manager);
    let reloaded = test_manager(&dir).await;
    reloaded.load().await.unwrap();
    let pending = reloaded.status().await;
    assert_eq!(pending.state, BindingState::HandoffPending);
    assert_eq!(pending.server_id.as_deref(), Some(SERVER_A_ID));
    assert_eq!(pending.pending_server_id.as_deref(), Some(SERVER_B_ID));

    complete_handoff(&reloaded, &[0; 32], &server_b)
        .await
        .unwrap_err();
    assert_eq!(reloaded.status().await.state, BindingState::HandoffPending);

    complete_handoff(&reloaded, &token, &server_b)
        .await
        .unwrap();
    let completed = reloaded.status().await;
    assert_eq!(completed.state, BindingState::Bound);
    assert_eq!(completed.server_id.as_deref(), Some(SERVER_B_ID));
    assert!(completed.handoff_token_hash.is_none());
    assert!(completed.pending_server_id.is_none());

    let restarted = test_manager(&dir).await;
    restarted.load().await.unwrap();
    assert_eq!(
        restarted.status().await.server_id.as_deref(),
        Some(SERVER_B_ID)
    );
}

#[tokio::test]
async fn load_rolls_incomplete_pending_state_back_to_original_server() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(&dir).await;
    let server_a = signing_key(8);
    store
        .save_json(
            "binding_state",
            &json!({
                "state": "handoff_pending",
                "server_id": SERVER_A_ID,
                "server_name": SERVER_A_NAME,
                "server_endpoint": SERVER_A_ENDPOINT,
                "server_public_key": server_a.verifying_key().to_bytes(),
                "bound_since": "2026-01-01T00:00:00Z"
            }),
        )
        .await
        .unwrap();

    let manager = manager(store.clone(), confirmation_path(&dir));
    manager.load().await.unwrap();
    let status = manager.status().await;
    assert_eq!(status.state, BindingState::Bound);
    assert_eq!(status.server_id.as_deref(), Some(SERVER_A_ID));

    let persisted = store
        .load_json::<serde_json::Value>("binding_state")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(persisted["state"], "bound");
    assert!(persisted["pending_server_id"].is_null());
}

#[tokio::test]
async fn status_lazily_rolls_expired_handoff_back_without_restart() {
    let dir = tempfile::tempdir().unwrap();
    let confirmation = confirmation_path(&dir);
    let manager = test_manager(&dir).await;
    let server_a = signing_key(9);
    let server_b = signing_key(10);

    write_confirmation(&confirmation, &server_a.verifying_key().to_bytes());
    bind_server(
        &manager,
        &server_a,
        SERVER_A_ID,
        SERVER_A_NAME,
        SERVER_A_ENDPOINT,
    )
    .await
    .unwrap();
    prepare_handoff(&manager, &server_a, &server_b).await;
    manager.expire_handoff_for_test().await.unwrap();

    let recovered = manager.status().await;
    assert_eq!(recovered.state, BindingState::Bound);
    assert_eq!(recovered.server_id.as_deref(), Some(SERVER_A_ID));
    assert!(recovered.handoff_token_hash.is_none());

    let restarted = test_manager(&dir).await;
    restarted.load().await.unwrap();
    assert_eq!(restarted.status().await.state, BindingState::Bound);
    assert_eq!(
        restarted.status().await.server_id.as_deref(),
        Some(SERVER_A_ID)
    );
}

#[tokio::test]
async fn dev_seed_is_loopback_only_ephemeral_and_cannot_overwrite_binding() {
    let dir = tempfile::tempdir().unwrap();
    let manager = test_manager(&dir).await;

    let error = manager
        .seed_dev_binding("dev", "Dev", "http://192.0.2.1:3000")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("loopback"));

    manager
        .seed_dev_binding("dev", "Dev", "http://127.0.0.1:3000")
        .await
        .unwrap();
    manager.persist().await.unwrap();
    let status = manager.status().await;
    assert_eq!(status.state, BindingState::Bound);
    assert!(status.dev_skip_auth);

    let restarted = test_manager(&dir).await;
    restarted.load().await.unwrap();
    assert_eq!(restarted.status().await.state, BindingState::Unbound);

    let server = signing_key(11);
    write_confirmation(&confirmation_path(&dir), &server.verifying_key().to_bytes());
    bind_server(
        &restarted,
        &server,
        SERVER_A_ID,
        SERVER_A_NAME,
        SERVER_A_ENDPOINT,
    )
    .await
    .unwrap();
    restarted
        .seed_dev_binding("dev", "Dev", "http://localhost:3000")
        .await
        .unwrap_err();
    assert_eq!(
        restarted.status().await.server_id.as_deref(),
        Some(SERVER_A_ID)
    );
}

#[tokio::test]
async fn legacy_dev_binding_recovery_is_explicit_and_never_resets_real_binding() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(&dir).await;
    store
        .save_json(
            "binding_state",
            &json!({
                "state": "bound",
                "server_id": "legacy-dev",
                "server_name": "Legacy Dev",
                "server_endpoint": "http://127.0.0.1:3000",
                "server_public_key": null,
                "bound_since": "2026-01-01T00:00:00Z"
            }),
        )
        .await
        .unwrap();
    let manager = manager(store, confirmation_path(&dir));
    manager.load().await.unwrap();
    assert!(manager.needs_legacy_recovery().await);
    assert!(manager.recover_legacy_dev_binding().await.unwrap());
    assert_eq!(manager.status().await.state, BindingState::Unbound);

    let server = signing_key(12);
    write_confirmation(&confirmation_path(&dir), &server.verifying_key().to_bytes());
    bind_server(
        &manager,
        &server,
        SERVER_A_ID,
        SERVER_A_NAME,
        SERVER_A_ENDPOINT,
    )
    .await
    .unwrap();
    assert!(!manager.needs_legacy_recovery().await);
    assert!(!manager.recover_legacy_dev_binding().await.unwrap());
    assert_eq!(
        manager.status().await.server_id.as_deref(),
        Some(SERVER_A_ID)
    );
}

#[tokio::test]
async fn legacy_recovery_keeps_non_loopback_binding_without_a_public_key_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(&dir).await;
    store
        .save_json(
            "binding_state",
            &json!({
                "state": "bound",
                "server_id": "incomplete-production-binding",
                "server_name": "Incomplete Production Binding",
                "server_endpoint": "https://server.example:443",
                "server_public_key": null,
                "bound_since": "2026-01-01T00:00:00Z"
            }),
        )
        .await
        .unwrap();
    let manager = manager(store, confirmation_path(&dir));
    manager.load().await.unwrap();

    assert!(!manager.needs_legacy_recovery().await);
    assert!(!manager.recover_legacy_dev_binding().await.unwrap());
    assert_eq!(manager.status().await.state, BindingState::Bound);
    assert_eq!(
        manager.status().await.server_id.as_deref(),
        Some("incomplete-production-binding")
    );
}
