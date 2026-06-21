use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::error::{AppError, Result};
use crate::proactive::{ProactiveCheckRequest, ProactiveFeedbackRequest};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/proactive/status", get(get_status))
        .route("/proactive/check", post(check_now))
        .route("/proactive/attempts/{id}/feedback", post(submit_feedback))
}

async fn get_status(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<crate::proactive::ProactiveStatusResponse>> {
    Ok(Json(
        state
            .proactive
            .status(auth.id)
            .await
            .map_err(AppError::Internal)?,
    ))
}

async fn check_now(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<ProactiveCheckRequest>,
) -> Result<Json<crate::proactive::ProactiveCheckResponse>> {
    Ok(Json(
        state
            .proactive
            .check(auth.id, body, "manual")
            .await
            .map_err(AppError::Internal)?,
    ))
}

async fn submit_feedback(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Json(body): Json<ProactiveFeedbackRequest>,
) -> Result<Json<crate::proactive::ProactiveFeedbackResponse>> {
    Ok(Json(
        state
            .proactive
            .feedback(auth.id, id, body)
            .await
            .map_err(AppError::Internal)?,
    ))
}
