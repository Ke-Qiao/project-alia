use super::load_authorized_session;
use crate::{
    auth::AuthUser,
    error::{AppError, ErrorResponse, Result},
    media::{self, MAX_RAW_BYTES, store::Reservation},
    modules::{interaction::web::WEB_CHANNEL, memory::source::capture_source_epochs},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, Query, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use futures::StreamExt;
use sea_orm::{ConnectionTrait, DatabaseBackend::Postgres, Statement};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

#[derive(Serialize, ToSchema)]
pub struct UploadedMedia {
    pub media_id: Uuid,
    pub mime_type: String,
    pub size: usize,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct UploadPermissions {
    /// Allow owner preview only. Forbids sending this object to any model.
    #[param(required = false)]
    #[serde(default)]
    preview_only: bool,
    /// Explicitly allow reuse in later model context in this thread.
    #[param(required = false)]
    #[serde(default)]
    history: bool,
}

fn invalid() -> AppError {
    AppError::Validation("invalid or unsupported media".into())
}

async fn owner(state: &AppState, auth: &AuthUser, id: Uuid) -> Result<()> {
    let session = load_authorized_session(state, auth, id).await?;
    if session.channel_id != WEB_CHANNEL
        || session.creator_id.as_deref() != Some(&auth.id.to_string())
    {
        return Err(AppError::Forbidden);
    }
    Ok(())
}

#[utoipa::path(
    post, path = "/api/v1/conversations/{id}/media", operation_id = "upload_media", tag="conversations",
    security(("bearer"=[])),params(("id"=Uuid,Path), UploadPermissions),
    request_body(content=String, content_type="application/octet-stream"),
    responses(
        (status=201,description="Verified immutable file, valid for 15 minutes",body=UploadedMedia),
        (status=400,description="Invalid file, permissions or framing",body=ErrorResponse),
        (status=403,description="Upload not permitted",body=ErrorResponse),
        (status=404,description="Conversation unavailable",body=ErrorResponse),
        (status=413,description="File exceeds 2,359,296 bytes"),
        (status=429,description="Storage or concurrent upload limit",body=ErrorResponse),
        (status=503,description="Model binding unavailable",body=ErrorResponse)
    )
)]
pub async fn upload_media(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Query(permissions): Query<UploadPermissions>,
    request: Request,
) -> Result<Response> {
    owner(&state, &auth, id).await?;
    let headers = request.headers();
    if headers.contains_key(header::CONTENT_RANGE)
        || headers.contains_key(header::CONTENT_ENCODING)
        || permissions.history && permissions.preview_only
    {
        return Err(invalid());
    }
    let mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .ok_or_else(invalid)?
        .to_owned();
    let size = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|h| h.to_str().ok()?.parse::<usize>().ok())
        .ok_or_else(invalid)?;
    if size == 0 {
        return Err(invalid());
    }
    if size > MAX_RAW_BYTES {
        return Ok(StatusCode::PAYLOAD_TOO_LARGE.into_response());
    }
    let target =
        || super::media_target(&state).ok_or(AppError::Unavailable("model deployment unavailable"));
    let grants = target()?;
    let epochs = capture_source_epochs(&state.db, auth.id).await?;
    let mut reservation = Reservation::reserve(
        &state.db,
        state.runtime_tasks.clone(),
        auth.id,
        id,
        epochs,
        size,
    )
    .await?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        let mut body = request.into_body().into_data_stream();
        let mut bytes = Vec::with_capacity(size);
        let mut next_check = 0;
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|_| invalid())?;
            if chunk.len() > size - bytes.len() {
                return Err(invalid());
            }
            if bytes.len() >= next_check {
                reservation.check().await?;
                next_check = bytes.len() + 64 * 1024;
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() != size {
            return Err(invalid());
        }
        reservation.check().await?;
        let mut metadata = media::inspect::inspect(&mime, &bytes)
            .await
            .map_err(|_| invalid())?;
        let snapshot = state
            .modules
            .deployment
            .snapshot()
            .map_err(|_| AppError::Unavailable("model deployment unavailable"))?;
        if grants != media::media_grants(&snapshot) {
            return Err(AppError::Forbidden);
        }
        metadata["destinations"] = serde_json::json!(media::recipients(&snapshot));
        metadata["summarizers"] = serde_json::json!(media::summarizers(&snapshot));
        let binding = media::target(&snapshot.conversation);
        let media_id = reservation
            .publish(
                &mime,
                bytes,
                metadata,
                &binding,
                permissions.preview_only,
                permissions.history,
            )
            .await?;
        Ok((
            StatusCode::CREATED,
            Json(UploadedMedia {
                media_id,
                mime_type: mime,
                size,
            }),
        )
            .into_response())
    })
    .await
    .unwrap_or_else(|_| Err(invalid()));
    reservation.cancel().await;
    result
}

#[utoipa::path(
    get, path="/api/v1/conversations/{id}/media/{media_id}", operation_id="preview_media",tag="conversations",
    security(("bearer"=[])),params(("id"=Uuid,Path),("media_id"=Uuid,Path)),
    responses((status=200,description="Original file for the owner",body=Vec<u8>,content_type="application/octet-stream"),
        (status=403,description="Preview not permitted",body=ErrorResponse),
        (status=404,description="Conversation unavailable",body=ErrorResponse))
)]
pub async fn preview_media(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((id, media_id)): Path<(Uuid, Uuid)>,
) -> Result<Response> {
    owner(&state, &auth, id).await?;
    let row=state.db.query_one(Statement::from_sql_and_values(Postgres,
        "SELECT mime_type,bytes FROM active_web_media WHERE media_id=$1 AND owner_id=$2 AND session_id=$3 AND (deployment=ANY($4::text[]) OR metadata->'destinations' ?| $4::text[])",
        [media_id.into(),auth.id.into(),id.into(),super::media_target(&state).into()])).await.map_err(AppError::Database)?.ok_or(AppError::Forbidden)?;
    let mime: String = row.try_get("", "mime_type").map_err(AppError::Database)?;
    let bytes: Vec<u8> = row.try_get("", "bytes").map_err(AppError::Database)?;
    Ok((
        [
            (header::CONTENT_TYPE, mime.as_str()),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'",
            ),
        ],
        bytes,
    )
        .into_response())
}

#[utoipa::path(
    delete,path="/api/v1/conversations/{id}/media/{media_id}",operation_id="revoke_media",tag="conversations",
    security(("bearer"=[])),params(("id"=Uuid,Path),("media_id"=Uuid,Path)),
    responses((status=204,description="Reference unavailable"),
        (status=403,description="Not owner",body=ErrorResponse),
        (status=404,description="Conversation unavailable",body=ErrorResponse))
)]
pub async fn revoke_media(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((id, media_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode> {
    owner(&state, &auth, id).await?;
    state
        .db
        .execute(Statement::from_sql_and_values(
            Postgres,
            "DELETE FROM web_media WHERE media_id=$1 AND owner_id=$2 AND session_id=$3",
            [media_id.into(), auth.id.into(), id.into()],
        ))
        .await
        .map_err(AppError::Database)?;
    Ok(StatusCode::NO_CONTENT)
}
