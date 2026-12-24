//! OOBE HTTP routes — unauthenticated setup API.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::bootstrap::{SetupResult, default_config_target};
use super::storage::ConfigDestination;

// ── State for the OOBE server ──────────────────────────────────────────

#[derive(Clone)]
pub struct OobeState {
    /// Channel to signal setup completion
    pub done_tx: Arc<watch::Sender<Option<SetupResult>>>,
}

// ── Routes ─────────────────────────────────────────────────────────────

pub fn routes() -> Router<OobeState> {
    routes_with_config_target(default_config_target())
}

/// The caller is the server bootstrap, never an HTTP request.
pub fn routes_with_config_target(target: PathBuf) -> Router<OobeState> {
    let destination = ConfigDestination::freeze(&target).map_err(|error| error.to_string());
    Router::new()
        .route("/api/v1/setup/status", get(get_status))
        .route("/api/v1/setup/generate-config", post(generate_config))
        .route("/api/v1/setup/save-config", post(save_config))
        .route("/health", get(health))
        .layer(Extension(Arc::new(destination)))
}

// ── Handlers ───────────────────────────────────────────────────────────

#[derive(Serialize)]
struct StatusResponse {
    mode: &'static str,
    needs_setup: bool,
    config_locations: Vec<String>,
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "setup",
        "mode": "oobe",
    }))
}

async fn get_status(
    Extension(destination): Extension<Arc<Result<ConfigDestination, String>>>,
) -> Json<StatusResponse> {
    let config_locations = destination
        .as_ref()
        .as_ref()
        .map(|destination| vec![destination.path.to_string_lossy().into_owned()])
        .unwrap_or_default();

    Json(StatusResponse {
        mode: "oobe",
        needs_setup: true,
        config_locations,
    })
}

#[derive(Serialize)]
struct GenerateConfigResponse {
    template: String,
}

/// Return the example config template for the frontend to display/edit.
async fn generate_config() -> Json<GenerateConfigResponse> {
    Json(GenerateConfigResponse {
        template: include_str!("../../../../config/server.example.toml").to_string(),
    })
}

#[derive(Deserialize)]
struct SaveConfigRequest {
    /// TOML content to write
    config: String,
    /// Legacy confirmation of the server-selected location, not a write target.
    #[serde(default)]
    path: Option<String>,
}

#[derive(Serialize)]
struct SaveConfigResponse {
    success: bool,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Validate and save config from the frontend wizard.
async fn save_config(
    State(state): State<OobeState>,
    Extension(destination): Extension<Arc<Result<ConfigDestination, String>>>,
    Json(body): Json<SaveConfigRequest>,
) -> Json<SaveConfigResponse> {
    let destination = match destination.as_ref() {
        Ok(destination) if destination.accepts_requested_path(body.path.as_deref()) => destination,
        Ok(_) => {
            return Json(SaveConfigResponse {
                success: false,
                path: String::new(),
                error: Some(
                    "Configuration can only be saved to the server-selected setup location"
                        .to_string(),
                ),
            });
        }
        Err(error) => {
            return Json(SaveConfigResponse {
                success: false,
                path: String::new(),
                error: Some(format!("Setup destination is unavailable: {error}")),
            });
        }
    };
    // Validate TOML syntax
    if let Err(e) = toml::from_str::<toml::Value>(&body.config) {
        return Json(SaveConfigResponse {
            success: false,
            path: String::new(),
            error: Some(format!("Invalid TOML: {e}")),
        });
    }

    // Validate it can parse as ServerConfig
    if let Err(e) = toml::from_str::<crate::config::ServerConfig>(&body.config) {
        return Json(SaveConfigResponse {
            success: false,
            path: String::new(),
            error: Some(format!("Config validation failed: {e}")),
        });
    }

    match destination.save(&body.config) {
        Ok(target) => {
            let path_str = target.to_string_lossy().into_owned();
            // Signal setup complete
            let _ = state.done_tx.send(Some(SetupResult::ConfigReady(target)));
            Json(SaveConfigResponse {
                success: true,
                path: path_str,
                error: None,
            })
        }
        Err(e) => Json(SaveConfigResponse {
            success: false,
            path: destination.path.to_string_lossy().into_owned(),
            error: Some(format!("Failed to write file: {e}")),
        }),
    }
}
