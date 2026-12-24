use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde::Serialize;

use crate::auth::AuthUser;
use crate::channels::adapter::{ChannelAction, ChannelAdapter};
use crate::error::AppError;
use crate::error::Result;
use crate::state::AppState;

#[derive(Serialize, utoipa::ToSchema)]
pub struct DeviceInfo {
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub status: String,
    pub endpoint: Option<String>,
    pub provisioning_mode: Option<bool>,
    pub bind_required: Option<bool>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct DeviceStatus {
    pub device_id: String,
    pub online: bool,
    pub cpu_percent: Option<f32>,
    pub memory_percent: Option<f32>,
    pub temperature_c: Option<f32>,
}

use crate::channels::posture::{self, DevicePosture, read_posture};

#[derive(Deserialize, Default)]
struct DeviceQuery {
    #[serde(default)]
    channel_id: Option<String>,
}

#[derive(Deserialize, Default)]
struct BindDeviceRequest {
    #[serde(default)]
    channel_id: Option<String>,
    #[serde(default)]
    server_id: Option<String>,
    #[serde(default)]
    server_name: Option<String>,
    #[serde(default)]
    server_endpoint: Option<String>,
    #[serde(default = "default_true")]
    require_confirmation: bool,
}

#[derive(Deserialize, Default, utoipa::ToSchema)]
struct UnbindDeviceRequest {
    #[serde(default)]
    channel_id: Option<String>,
    #[serde(default)]
    server_id: Option<String>,
}

fn default_true() -> bool {
    true
}

#[utoipa::path(
    get, path = "/api/v1/device", tag = "device", operation_id = "get_bound_device",
    security(("bearer" = [])),
    params(("channel_id" = Option<String>, Query, description = "Select an accessible embedded channel")),
    responses((status = 200, description = "Successful response", body = Option<DeviceInfo>))
)]
async fn get_device(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<DeviceQuery>,
) -> Result<Json<Option<DeviceInfo>>> {
    let channel = resolve_embedded_channel(&state, &auth, query.channel_id.as_deref()).await?;
    let response = channel
        .execute_action(ChannelAction {
            name: "discovery_status".to_string(),
            params: serde_json::json!({}),
        })
        .await?;

    let candidate = response
        .get("candidate")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    if candidate.is_null() {
        return Ok(Json(None));
    }

    Ok(Json(Some(DeviceInfo {
        device_id: candidate
            .get("device_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        device_name: candidate
            .get("device_name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        status: candidate
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
        endpoint: candidate
            .get("endpoint")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        provisioning_mode: candidate
            .get("provisioning_mode")
            .and_then(serde_json::Value::as_bool),
        bind_required: candidate
            .get("bind_required")
            .and_then(serde_json::Value::as_bool),
    })))
}

#[utoipa::path(
    get, path = "/api/v1/device/status", tag = "device", operation_id = "get_bound_device_status",
    security(("bearer" = [])),
    params(("channel_id" = Option<String>, Query, description = "Select an accessible embedded channel")),
    responses((status = 200, description = "Successful response", body = DeviceStatus))
)]
async fn get_device_status(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<DeviceQuery>,
) -> Result<Json<DeviceStatus>> {
    let channel = resolve_embedded_channel(&state, &auth, query.channel_id.as_deref()).await?;
    // A discovery candidate or cached Connected flag is not an online probe.
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        channel.execute_action(ChannelAction {
            name: "binding_status".into(),
            params: serde_json::json!({}),
        }),
    )
    .await
    .map_err(|_| AppError::Unavailable("device status query timed out"))?
    .map_err(|_| AppError::Unavailable("device status unavailable"))?;
    let device_id = response
        .get("device_id")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .ok_or(AppError::Unavailable(
            "device status has no device identity",
        ))?;
    Ok(Json(DeviceStatus {
        device_id: device_id.to_string(),
        online: true,
        // These metrics have no device telemetry source in this contract.
        cpu_percent: None,
        memory_percent: None,
        temperature_c: None,
    }))
}

#[utoipa::path(
    get, path = "/api/v1/device/posture", tag = "device", operation_id = "get_bound_device_posture",
    security(("bearer" = [])),
    params(("channel_id" = Option<String>, Query, description = "Select an accessible embedded channel")),
    responses(
        (status = 200, description = "Measured head pitch, yaw and roll in degrees with device sample time. Stale samples are labeled.", body = DevicePosture),
        (status = 400, description = "Channel selection is ambiguous or invalid"),
        (status = 401, description = "Login required"),
        (status = 403, description = "Channel is owned by another account"),
        (status = 404, description = "No accessible embedded channel"),
        (status = 503, description = "Device posture cannot be read")
    )
)]
async fn get_device_posture(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<DeviceQuery>,
) -> Result<Json<DevicePosture>> {
    let channel = resolve_embedded_channel(&state, &auth, query.channel_id.as_deref()).await?;
    read_posture(channel.as_ref()).await.map(Json)
}

async fn bind_device(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<BindDeviceRequest>,
) -> Result<Json<DeviceInfo>> {
    let channel = resolve_embedded_channel(&state, &auth, body.channel_id.as_deref()).await?;
    let response = channel
        .execute_action(ChannelAction {
            name: "bind_device".to_string(),
            params: serde_json::json!({
                "server_id": body.server_id,
                "server_name": body.server_name,
                "server_endpoint": body.server_endpoint,
                "require_confirmation": body.require_confirmation,
            }),
        })
        .await?;

    Ok(Json(DeviceInfo {
        device_id: response
            .get("device_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        device_name: response
            .get("device_name")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        status: if response
            .get("success")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            "bound".to_string()
        } else {
            "bind_failed".to_string()
        },
        endpoint: None,
        provisioning_mode: None,
        bind_required: Some(false),
    }))
}

#[utoipa::path(
    post, path = "/api/v1/device/unbind", tag = "device", operation_id = "unbind_device",
    security(("bearer" = [])),
    request_body = UnbindDeviceRequest,
    responses((status = 200, description = "Successful response", body = serde_json::Value))
)]
async fn unbind_device(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<UnbindDeviceRequest>,
) -> Result<Json<serde_json::Value>> {
    let channel = resolve_embedded_channel(&state, &auth, body.channel_id.as_deref()).await?;
    let response = channel
        .execute_action(ChannelAction {
            name: "unbind_device".to_string(),
            params: serde_json::json!({
                "server_id": body.server_id.unwrap_or_else(|| state.config.server.id.clone()),
            }),
        })
        .await?;
    Ok(Json(response))
}

async fn get_device_settings(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<DeviceQuery>,
) -> Result<Json<serde_json::Value>> {
    let channel = resolve_embedded_channel(&state, &auth, query.channel_id.as_deref()).await?;
    let response = channel
        .execute_action(ChannelAction {
            name: "get_settings".to_string(),
            params: serde_json::json!({}),
        })
        .await?;
    Ok(Json(response))
}

async fn update_device_settings(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<DeviceQuery>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>> {
    let channel = resolve_embedded_channel(&state, &auth, query.channel_id.as_deref()).await?;
    let response = channel
        .execute_action(ChannelAction {
            name: "update_settings".to_string(),
            params: body,
        })
        .await?;
    Ok(Json(response))
}

async fn list_direct_responses(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<DeviceQuery>,
) -> Result<Json<serde_json::Value>> {
    let channel = resolve_embedded_channel(&state, &auth, query.channel_id.as_deref()).await?;
    let response = channel
        .execute_action(ChannelAction {
            name: "list_direct_responses".to_string(),
            params: serde_json::json!({}),
        })
        .await?;
    Ok(Json(response))
}

async fn upsert_direct_response(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<DeviceQuery>,
    Json(body): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>> {
    let channel = resolve_embedded_channel(&state, &auth, query.channel_id.as_deref()).await?;
    let response = channel
        .execute_action(ChannelAction {
            name: "upsert_direct_response".to_string(),
            params: body,
        })
        .await?;
    Ok(Json(response))
}

async fn delete_direct_response(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<DeviceQuery>,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>> {
    let channel = resolve_embedded_channel(&state, &auth, query.channel_id.as_deref()).await?;
    let response = channel
        .execute_action(ChannelAction {
            name: "delete_direct_response".to_string(),
            params: serde_json::json!({ "id": id }),
        })
        .await?;
    Ok(Json(response))
}

async fn resolve_embedded_channel(
    state: &AppState,
    auth: &AuthUser,
    channel_id: Option<&str>,
) -> Result<Arc<dyn ChannelAdapter>> {
    posture::resolve_embedded_channel(&state.channels, auth.id, auth.is_admin(), channel_id).await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/device", get(get_device))
        .route("/device/status", get(get_device_status))
        .route("/device/posture", get(get_device_posture))
        .route("/device/bind", post(bind_device))
        .route("/device/unbind", post(unbind_device))
        .route(
            "/device/settings",
            get(get_device_settings).patch(update_device_settings),
        )
        .route(
            "/device/settings/direct-responses",
            get(list_direct_responses).post(upsert_direct_response),
        )
        .route(
            "/device/settings/direct-responses/{id}",
            delete(delete_direct_response),
        )
}
