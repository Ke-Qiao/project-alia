use crate::{
    auth::AuthUser,
    config::DeploymentConfig,
    deployment::{
        AutoFlowChange, AutoFlowPreview, DeploymentManager, DeploymentStatus, PublishError,
        VerifyAutoFlow,
    },
    error::{AppError, ErrorResponse, Result},
    state::AppState,
};
use axum::{
    Json, Router,
    extract::State,
    http::HeaderMap,
    routing::{get, post},
};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement, TransactionTrait};
use serde::Deserialize;

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishDeployment {
    pub expected_version: u64,
    /// The complete deployment object from the base configuration, with version incremented by one.
    pub deployment: DeploymentConfig,
}

pub(super) fn report(err: PublishError) -> AppError {
    match err {
        PublishError::Conflict => AppError::Conflict(err.to_string()),
        PublishError::Invalid(message) => AppError::Validation(message),
        PublishError::Commit | PublishError::Unavailable => {
            AppError::Unavailable("deployment requires recovery or retry")
        }
    }
}

/// Recheck both the session and the current role after queueing, then retain the
/// shared row locks and the sole writer permit through the actual file operation.
/// A disconnected HTTP request cannot end the lock while a rename is in progress.
pub(super) async fn operate<T: Send + 'static>(
    state: AppState,
    auth: AuthUser,
    headers: HeaderMap,
    action: impl FnOnce(&DeploymentManager) -> Result<T> + Send + 'static,
) -> Result<Json<T>> {
    if !auth.is_admin() {
        return Err(AppError::Forbidden);
    }
    let manager = state.modules.deployment.clone();
    let permit = manager.publisher.clone().lock_owned().await;
    let token = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .ok_or(AppError::Forbidden)?;
    let claims = state
        .jwt_keys
        .decode(token)
        .map_err(|_| AppError::Forbidden)?;
    let tx = state.db.begin().await?;
    let actor = tokio::time::timeout(std::time::Duration::from_secs(2),
        tx.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            "SELECT u.id FROM users u JOIN account_sessions s ON s.user_id = u.id \
             WHERE u.id=$1 AND s.id=$2 AND NOT s.revoked AND u.role='admin' AND u.status='active' FOR SHARE",
            [auth.id.into(),claims.sid.into()])))
        .await.map_err(|_| AppError::Unavailable("deployment authorization timed out"))??;
    if actor.is_none() {
        return Err(AppError::Forbidden);
    }
    let (output, tx) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        (action(&manager), tx)
    })
    .await
    .map_err(|_| AppError::Unavailable("deployment owner unavailable"))?;
    tx.commit().await?;
    output.map(Json)
}

#[utoipa::path(get, path="/api/v1/deployment", tag="settings", security(("bearer"=[])),
    responses((status=200, body=DeploymentStatus), (status=403,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn get_deployment(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<DeploymentStatus>> {
    if !auth.is_admin() {
        return Err(AppError::Forbidden);
    }
    let manager = state.modules.deployment.clone();
    let status = tokio::task::spawn_blocking(move || manager.status())
        .await
        .map_err(|_| AppError::Unavailable("deployment status unavailable"))?
        .map_err(report)?;
    super::settings::require_current_admin(&state, &auth).await?;
    Ok(Json(status))
}

#[utoipa::path(put, path="/api/v1/deployment", tag="settings", security(("bearer"=[])), request_body=PublishDeployment,
    responses((status=200, body=DeploymentStatus), (status=400,body=ErrorResponse), (status=403,body=ErrorResponse),
        (status=409,body=ErrorResponse), (status=422,body=String), (status=503,body=ErrorResponse)))]
pub async fn publish_deployment(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Json(body): Json<PublishDeployment>,
) -> Result<Json<DeploymentStatus>> {
    operate(state, auth, headers, move |manager| {
        manager
            .publish(body.expected_version, body.deployment)
            .map_err(report)
    })
    .await
}

#[utoipa::path(post, path="/api/v1/deployment/preview", tag="settings",security(("bearer"=[])),request_body=AutoFlowChange,
    responses((status=200,body=AutoFlowPreview),(status=400,body=ErrorResponse),(status=403,body=ErrorResponse),(status=409,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn preview_autoflow(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Json(change): Json<AutoFlowChange>,
) -> Result<Json<AutoFlowPreview>> {
    let actor = auth.id;
    operate(state, auth, headers, move |manager| {
        manager.preview_autoflow(actor, &change).map_err(report)
    })
    .await
}

#[utoipa::path(post, path="/api/v1/deployment/apply", tag="settings",security(("bearer"=[])),request_body=AutoFlowChange,
    responses((status=200,body=DeploymentStatus),(status=400,body=ErrorResponse),(status=403,body=ErrorResponse),(status=409,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn apply_autoflow(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Json(change): Json<AutoFlowChange>,
) -> Result<Json<DeploymentStatus>> {
    let actor = auth.id;
    operate(state, auth, headers, move |manager| {
        manager.apply_autoflow(actor, &change).map_err(report)
    })
    .await
}

#[utoipa::path(post, path="/api/v1/deployment/verify", tag="settings",security(("bearer"=[])),request_body=VerifyAutoFlow,
    responses((status=200,body=AutoFlowPreview),(status=400,body=ErrorResponse),(status=403,body=ErrorResponse),(status=409,body=ErrorResponse),(status=503,body=ErrorResponse)))]
pub async fn verify_autoflow(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Json(body): Json<VerifyAutoFlow>,
) -> Result<Json<AutoFlowPreview>> {
    let actor = auth.id;
    // Never retain the publication permit or SQL locks while waiting for a peer.
    let (config, body) = operate(
        state.clone(),
        auth.clone(),
        headers.clone(),
        move |manager| {
            let cfg = manager.verification(actor, &body).map_err(report)?;
            Ok((cfg, body))
        },
    )
    .await?
    .0;
    state
        .modules
        .deployment
        .verify_autoflow(&config, &body)
        .await
        .map_err(report)?;
    preview_autoflow(State(state), auth, headers, Json(body.change)).await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/deployment", get(get_deployment).put(publish_deployment))
        .route("/deployment/preview", post(preview_autoflow))
        .route("/deployment/apply", post(apply_autoflow))
        .route("/deployment/verify", post(verify_autoflow))
}
