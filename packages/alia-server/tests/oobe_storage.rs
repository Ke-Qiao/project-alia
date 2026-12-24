use std::path::{Path, PathBuf};
use std::sync::Arc;

use alia_server::oobe::bootstrap::{SetupResult, release_example_config};
use alia_server::oobe::routes::{OobeState, routes_with_config_target};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use serde_json::{Value, json};
use tokio::sync::watch;
use tower::ServiceExt;

const CONFIG: &str = include_str!("../../../config/server.example.toml");

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("alia-oobe-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn target(&self) -> PathBuf {
        self.0.join("config/server.toml")
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn app(target: &Path) -> (Router, watch::Receiver<Option<SetupResult>>) {
    let (done_tx, done_rx) = watch::channel(None);
    (
        routes_with_config_target(target.to_path_buf()).with_state(OobeState {
            done_tx: Arc::new(done_tx),
        }),
        done_rx,
    )
}

async fn save(app: &Router, body: Value) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/setup/save-config")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn setup_rejects_request_chosen_paths_and_traversal_without_writing() {
    let directory = TestDirectory::new();
    let target = directory.target();
    let outside = directory.0.join("outside.toml");
    std::fs::write(&outside, "operator data").unwrap();
    let (app, done) = app(&target);
    for requested in [
        outside.clone(),
        directory.0.join("config/../outside.toml"),
        PathBuf::from("../../outside.toml"),
    ] {
        let response = save(&app, json!({ "config": CONFIG, "path": requested })).await;
        assert_eq!(response["success"], false, "{response}");
        assert!(!target.exists());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "operator data");
        assert!(done.borrow().is_none());
    }
}

#[tokio::test]
async fn setup_publishes_only_the_frozen_target_and_preserves_existing_fragments() {
    let directory = TestDirectory::new();
    let target = directory.target();
    let fragment = target.with_extension("d").join("providers/openai.toml");
    std::fs::create_dir_all(fragment.parent().unwrap()).unwrap();
    std::fs::write(&fragment, "# operator settings").unwrap();
    let (app, done) = app(&target);
    let status = app
        .clone()
        .oneshot(
            Request::get("/api/v1/setup/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status: Value =
        serde_json::from_slice(&to_bytes(status.into_body(), 10_000).await.unwrap()).unwrap();
    assert_eq!(status["config_locations"], json!([target]));
    let response = save(&app, json!({ "config": CONFIG })).await;
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["path"], json!(target));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), CONFIG);
    assert_eq!(
        std::fs::read_to_string(fragment).unwrap(),
        "# operator settings"
    );
    assert!(
        target
            .with_extension("d")
            .join("policies/routing.toml")
            .is_file()
    );
    assert!(
        matches!(done.borrow().as_ref(), Some(SetupResult::ConfigReady(path)) if path == &target)
    );
    let repeated = save(&app, json!({ "config": format!("{CONFIG}\n# overwrite") })).await;
    assert_eq!(repeated["success"], false);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), CONFIG);
}

#[tokio::test]
async fn setup_accepts_legacy_confirmation_of_the_fixed_path() {
    let directory = TestDirectory::new();
    let target = directory.target();
    let (app, _) = app(&target);
    let response = save(&app, json!({ "config": CONFIG, "path": target })).await;
    assert_eq!(response["success"], true, "{response}");
}

#[tokio::test]
async fn setup_invalid_config_does_not_create_files_or_complete_setup() {
    let directory = TestDirectory::new();
    let target = directory.target();
    let (app, done) = app(&target);
    for config in ["[invalid", "[server]\nport = 'wrong type'"] {
        assert_eq!(
            save(&app, json!({ "config": config })).await["success"],
            false
        );
    }
    assert!(!target.exists());
    assert!(done.borrow().is_none());
}

#[tokio::test]
async fn concurrent_setup_requests_cannot_overwrite_the_winner() {
    let directory = TestDirectory::new();
    let target = directory.target();
    let (app, _) = app(&target);
    let first = format!("{CONFIG}\n# first");
    let second = format!("{CONFIG}\n# second");
    let (left, right) = tokio::join!(
        save(&app, json!({ "config": first })),
        save(&app, json!({ "config": second }))
    );
    assert_ne!(left["success"], right["success"]);
    let expected = if left["success"] == true {
        first
    } else {
        second
    };
    assert_eq!(std::fs::read_to_string(&target).unwrap(), expected);
}

#[cfg(unix)]
#[tokio::test]
async fn setup_rejects_symlink_file_directory_and_fragment_destinations() {
    use std::os::unix::fs::symlink;
    for location in [
        "config_directory",
        "config_file",
        "fragment_directory",
        "fragment_file",
    ] {
        let directory = TestDirectory::new();
        let target = directory.target();
        let outside = directory.0.join("outside");
        std::fs::create_dir(&outside).unwrap();
        let sentinel = outside.join("sentinel.toml");
        std::fs::write(&sentinel, "operator data").unwrap();
        std::fs::create_dir(target.parent().unwrap()).unwrap();
        let (app, done) = app(&target); // Freeze before introducing the link.
        match location {
            "config_directory" => {
                std::fs::remove_dir(target.parent().unwrap()).unwrap();
                symlink(&outside, target.parent().unwrap()).unwrap();
            }
            "config_file" => symlink(&sentinel, &target).unwrap(),
            "fragment_directory" => symlink(&outside, target.with_extension("d")).unwrap(),
            "fragment_file" => {
                let fragment = target.with_extension("d").join("providers/openai.toml");
                std::fs::create_dir_all(fragment.parent().unwrap()).unwrap();
                symlink(&sentinel, fragment).unwrap();
            }
            _ => unreachable!(),
        }
        let response = save(&app, json!({ "config": CONFIG })).await;
        assert_eq!(response["success"], false, "{location}: {response}");
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "operator data");
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
        assert!(done.borrow().is_none());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn setup_rejects_preexisting_and_dangling_symlink_targets() {
    use std::os::unix::fs::symlink;
    let directory = TestDirectory::new();
    let target = directory.target();
    let outside = directory.0.join("outside");
    std::fs::create_dir(&outside).unwrap();
    symlink(&outside, target.parent().unwrap()).unwrap();
    let (linked_app, _) = app(&target);
    assert_eq!(
        save(&linked_app, json!({ "config": CONFIG })).await["success"],
        false
    );
    std::fs::remove_file(target.parent().unwrap()).unwrap();
    std::fs::create_dir(target.parent().unwrap()).unwrap();
    let missing = outside.join("missing.toml");
    symlink(&missing, &target).unwrap();
    let (app, _) = app(&target);
    assert_eq!(
        save(&app, json!({ "config": CONFIG })).await["success"],
        false
    );
    assert!(!missing.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn setup_accepts_a_server_selected_ancestor_alias_but_not_a_request_alias() {
    use std::os::unix::fs::symlink;
    let directory = TestDirectory::new();
    let alias = directory.0.join("os-style-alias");
    let actual = directory.0.join("actual");
    std::fs::create_dir_all(actual.join("config")).unwrap();
    symlink(&actual, &alias).unwrap();
    let target = alias.join("config/server.toml");
    let canonical_target = actual.join("config/server.toml");
    let (app, _) = app(&target);
    let untrusted_alias = directory.0.join("request-alias");
    symlink(&actual, &untrusted_alias).unwrap();
    assert_eq!(
        save(
            &app,
            json!({ "config": CONFIG, "path": untrusted_alias.join("config/server.toml") })
        )
        .await["success"],
        false
    );
    let response = save(&app, json!({ "config": CONFIG, "path": target })).await;
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["path"], json!(canonical_target));
}

#[test]
fn cli_setup_uses_the_same_non_overwriting_storage_contract() {
    let directory = TestDirectory::new();
    let target = directory.target();
    assert_eq!(release_example_config(&target).unwrap(), target);
    assert!(release_example_config(&target).is_err());
    assert_eq!(std::fs::read_to_string(target).unwrap(), CONFIG);
}
