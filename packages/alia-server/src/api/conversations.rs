mod upload;
pub use upload::*;
mod write;
pub use write::*;

use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseBackend, EntityTrait, FromQueryResult, QueryFilter,
    QueryOrder, QuerySelect, Statement,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::entity::{chat_message, chat_session, conversation_event};
use crate::error::{AppError, ErrorResponse, Result};
use crate::expression::{ExpressionTrace, ExpressionTraceEvent, expression_traces_from_events};
use crate::media::HistoryPart;
use crate::state::AppState;

fn media_target(state: &AppState) -> Option<Vec<String>> {
    state
        .modules
        .deployment
        .snapshot()
        .ok()
        .map(|snapshot| crate::media::media_grants(&snapshot))
}

#[derive(Serialize, ToSchema)]
pub struct Conversation {
    pub id: Uuid,
    pub channel_id: String,
    pub creator_id: Option<String>,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Serialize, ToSchema)]
pub struct Message {
    pub id: Uuid,
    pub role: String,
    pub parts: Vec<HistoryPart>,
    pub user_id: Option<String>,
    /// The server turn used to correlate events and effects.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<Uuid>,
    /// The Web client intent, scoped to owner and conversation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<Uuid>,
    /// The persisted user message that caused the assistant reply.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_event_id: Option<Uuid>,
    pub created_at: String,
}

#[derive(Serialize, ToSchema)]
pub struct AgentEvent {
    pub id: Uuid,
    pub turn_id: Uuid,
    pub sequence: i32,
    pub event_type: String,
    pub actor: String,
    pub summary: Option<String>,
    pub payload: serde_json::Value,
    pub created_at: String,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    /// Maximum records to return; zero is accepted. The endpoint clamps larger values.
    limit: Option<u64>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HistoryQuery {
    /// Defaults to 1000 and clamps to 5000.
    limit: Option<u64>,
    /// Select the newest records, returned in chronological order.
    #[serde(default)]
    tail: bool,
    /// Fetch the preceding page, excluding this message or event UUID from the same thread.
    before: Option<Uuid>,
}
impl HistoryQuery {
    fn direction(&self) -> &'static str {
        if self.tail || self.before.is_some() {
            "DESC"
        } else {
            "ASC"
        }
    }
    fn limit(&self) -> i64 {
        self.limit.unwrap_or(1000).min(5000) as i64
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct TraceQuery {
    /// Maximum source events; defaults to 1000 and clamps to 5000. Zero is accepted.
    limit: Option<u64>,
    turn_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub struct DeleteConversationResult {
    pub success: bool,
}

#[utoipa::path(
    get,
    path = "/api/v1/conversations",
    operation_id = "list_conversations",
    tag = "conversations",
    security(("bearer" = [])),
    params(ListQuery),
    responses(
        (status = 200, description = "Conversations ordered by most recently updated; administrators see all, others only their own. limit defaults to 100 and clamps to 500.", body = [Conversation]),
        (status = 400, description = "Malformed UUID or query: Axum plain-text rejection", body = String, content_type = "text/plain"),
        (status = 500, description = "Account or conversation database query failed", body = ErrorResponse)
    )
)]
pub async fn list_conversations(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<ListQuery>,
) -> Result<Json<Vec<Conversation>>> {
    let mut select = chat_session::Entity::find().order_by_desc(chat_session::Column::UpdatedAt);
    if !auth.is_admin() {
        select = select.filter(chat_session::Column::CreatorId.eq(auth.id.to_string()));
    }

    let sessions = select
        .limit(query.limit.unwrap_or(100).min(500))
        .all(&state.db)
        .await
        .map_err(AppError::Database)?;

    Ok(Json(
        sessions.into_iter().map(conversation_response).collect(),
    ))
}

#[utoipa::path(
    get,
    path = "/api/v1/conversations/{id}",
    operation_id = "get_conversation",
    tag = "conversations",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Conversation identity")),
    responses(
        (status = 200, description = "Conversation owned by this user, or any conversation for an administrator.", body = Conversation),
        (status = 400, description = "Malformed UUID or query: Axum plain-text rejection", body = String, content_type = "text/plain"),
        (status = 403, description = "Conversation belongs to another user; administrators are allowed", body = ErrorResponse),
        (status = 404, description = "Conversation does not exist", body = ErrorResponse),
        (status = 500, description = "Account or conversation database query failed", body = ErrorResponse)
    )
)]
pub async fn get_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<Conversation>> {
    let session = load_authorized_session(&state, &auth, id).await?;
    Ok(Json(conversation_response(session)))
}

#[utoipa::path(
    delete,
    path = "/api/v1/conversations/{id}",
    operation_id = "delete_conversation",
    tag = "conversations",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Conversation identity")),
    responses(
        (status = 200, description = "Conversation deleted after owner or administrator authorization.", body = DeleteConversationResult),
        (status = 400, description = "Malformed UUID or query: Axum plain-text rejection", body = String, content_type = "text/plain"),
        (status = 403, description = "Conversation belongs to another user; administrators are allowed", body = ErrorResponse),
        (status = 404, description = "Conversation does not exist", body = ErrorResponse),
        (status = 500, description = "Account or conversation database query failed", body = ErrorResponse)
    )
)]
pub async fn delete_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<DeleteConversationResult>> {
    let _ = load_authorized_session(&state, &auth, id).await?;
    chat_session::Entity::delete_by_id(id)
        .exec(&state.db)
        .await
        .map_err(AppError::Database)?;
    Ok(Json(DeleteConversationResult { success: true }))
}

#[utoipa::path(
    get,
    path = "/api/v1/conversations/{id}/messages",
    operation_id = "list_conversation_messages",
    tag = "conversations",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Conversation identity"), HistoryQuery),
    responses(
        (status = 200, description = "Messages ordered by creation time ascending. limit defaults to 1000 and clamps to 5000.", body = [Message]),
        (status = 400, description = "Malformed UUID or query: Axum plain-text rejection", body = String, content_type = "text/plain"),
        (status = 403, description = "Conversation belongs to another user; administrators are allowed", body = ErrorResponse),
        (status = 404, description = "Conversation does not exist", body = ErrorResponse),
        (status = 500, description = "Account or conversation database query failed", body = ErrorResponse)
    )
)]
pub async fn get_messages(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Vec<Message>>> {
    let session = load_authorized_session(&state, &auth, id).await?;
    let direction = query.direction();
    // Visibility is part of the page query. Hidden rows never consume the limit.
    let sql = format!(
        "SELECT page.* FROM (
           SELECT m.*, COALESCE(m.client_request_id,src.client_request_id) AS request_id,
                  CASE WHEN m.client_request_id IS NOT NULL THEN m.id ELSE r.request_id END AS turn_id,
                  r.source_event_id
           FROM chat_messages m
           JOIN chat_sessions s ON s.id=m.session_id
           LEFT JOIN delivery_responses r ON r.assistant_message_id=m.id AND r.conversation_id=m.session_id
              AND r.status='committed' AND r.user_id::text=s.creator_id
              AND ((NOT m.has_media AND r.final_content->>'text'=m.content)
                   OR (m.has_media AND r.final_content->'parts'=m.parts AND m.audio_facts=r.final_content->'audio'
                       AND r.final_content->'audio'->>'source'='native'
                       AND COALESCE(r.final_content->>'text','')=m.content))
           LEFT JOIN chat_messages src ON src.id=r.source_event_id AND src.session_id=m.session_id
              AND src.user_id=s.creator_id AND src.role='user'
           WHERE m.session_id=$1 AND s.creator_id IS NOT DISTINCT FROM $4 AND s.channel_id=$5
             AND (s.channel_id <> 'web' OR
                 (m.role='user' AND m.user_id=s.creator_id) OR
                 (m.role='assistant' AND r.channel_id='web' AND src.id IS NOT NULL))
             AND ($2::uuid IS NULL OR (m.created_at,m.id) < (SELECT c.created_at,c.id FROM chat_messages c WHERE c.id=$2 AND c.session_id=$1))
           ORDER BY m.created_at {direction}, m.id {direction} LIMIT $3
         ) page ORDER BY page.created_at,page.id"
    );
    let rows = state
        .db
        .query_all(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            sql,
            [
                id.into(),
                query.before.into(),
                query.limit().into(),
                session.creator_id.into(),
                session.channel_id.into(),
            ],
        ))
        .await
        .map_err(AppError::Database)?;
    let mut messages: Vec<Message> = rows
        .iter()
        .map(message_response)
        .collect::<std::result::Result<_, sea_orm::DbErr>>()
        .map_err(AppError::Database)?;
    if messages
        .iter()
        .any(|m| m.parts.iter().any(|part| part.reference().is_some()))
    {
        let visible = state
            .db
            .query_all(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT media_id FROM active_web_media WHERE owner_id=$1 AND session_id=$2 AND (deployment=ANY($3::text[]) OR metadata->'destinations' ?| $3::text[])",
                [auth.id.into(), id.into(), media_target(&state).into()],
            ))
            .await
            .map_err(AppError::Database)?
            .iter()
            .map(|row| row.try_get("", "media_id"))
            .collect::<std::result::Result<_, _>>()
            .map_err(AppError::Database)?;
        for part in messages.iter_mut().flat_map(|m| &mut m.parts) {
            part.refresh(&visible);
        }
    }
    Ok(Json(messages))
}

#[utoipa::path(
    get,
    path = "/api/v1/conversations/{id}/events",
    operation_id = "list_conversation_events",
    tag = "conversations",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Conversation identity"), HistoryQuery),
    responses(
        (status = 200, description = "Events ordered by creation time and sequence ascending. limit defaults to 1000 and clamps to 5000.", body = [AgentEvent]),
        (status = 400, description = "Malformed UUID or query: Axum plain-text rejection", body = String, content_type = "text/plain"),
        (status = 403, description = "Conversation belongs to another user; administrators are allowed", body = ErrorResponse),
        (status = 404, description = "Conversation does not exist", body = ErrorResponse),
        (status = 500, description = "Account or conversation database query failed", body = ErrorResponse)
    )
)]
pub async fn get_events(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Vec<AgentEvent>>> {
    let _ = load_authorized_session(&state, &auth, id).await?;
    let direction = query.direction();
    let sql = format!(
        "SELECT page.* FROM (
             SELECT e.* FROM conversation_events e WHERE e.session_id=$1 AND
             ($2::uuid IS NULL OR (e.created_at,e.sequence,e.id) < (SELECT c.created_at,c.sequence,c.id FROM conversation_events c WHERE c.id=$2 AND c.session_id=$1))
             ORDER BY e.created_at {direction},e.sequence {direction},e.id {direction} LIMIT $3
         ) page ORDER BY page.created_at,page.sequence,page.id"
    );
    let events = conversation_event::Entity::find()
        .from_raw_sql(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            sql,
            [id.into(), query.before.into(), query.limit().into()],
        ))
        .all(&state.db)
        .await
        .map_err(AppError::Database)?;
    let mut events: Vec<_> = events.into_iter().map(agent_event_response).collect();
    if !auth.is_admin() {
        // Retain the actual execution and its reason. A thread owner cannot
        // enumerate other deployments from a rejection or historical choice.
        for event in &mut events {
            if let Some(selection) = event
                .payload
                .get_mut("selection")
                .and_then(|s| s.as_object_mut())
            {
                selection.remove("excluded");
            }
            if let Some(nodes) = event
                .payload
                .get_mut("conversion_selections")
                .and_then(|s| s.as_array_mut())
            {
                for node in nodes.iter_mut().filter_map(|n| n.as_object_mut()) {
                    node.remove("excluded");
                }
            }
        }
    }
    Ok(Json(events))
}

#[utoipa::path(
    get,
    path = "/api/v1/conversations/{id}/expression-traces",
    operation_id = "list_conversation_expression_traces",
    tag = "conversations",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Conversation identity"), TraceQuery),
    responses(
        (status = 200, description = "Expression traces grouped and ordered by turn UUID, with source events ordered by sequence. limit applies to source events, not traces.", body = [ExpressionTrace]),
        (status = 400, description = "Malformed UUID or query: Axum plain-text rejection", body = String, content_type = "text/plain"),
        (status = 403, description = "Conversation belongs to another user; administrators are allowed", body = ErrorResponse),
        (status = 404, description = "Conversation does not exist", body = ErrorResponse),
        (status = 500, description = "Account or conversation database query failed", body = ErrorResponse)
    )
)]
pub async fn get_expression_traces(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Query(query): Query<TraceQuery>,
) -> Result<Json<Vec<ExpressionTrace>>> {
    let _ = load_authorized_session(&state, &auth, id).await?;
    let mut select = conversation_event::Entity::find()
        .filter(conversation_event::Column::SessionId.eq(id))
        .filter(conversation_event::Column::EventType.is_in(expression_trace_event_types()));
    if let Some(turn_id) = query.turn_id {
        select = select.filter(conversation_event::Column::TurnId.eq(turn_id));
    }
    let events = select
        .order_by_asc(conversation_event::Column::CreatedAt)
        .order_by_asc(conversation_event::Column::Sequence)
        .limit(query.limit.unwrap_or(1000).min(5000))
        .all(&state.db)
        .await
        .map_err(AppError::Database)?
        .into_iter()
        .map(expression_trace_event)
        .collect();

    Ok(Json(expression_traces_from_events(events)))
}

async fn load_authorized_session(
    state: &AppState,
    auth: &AuthUser,
    id: Uuid,
) -> Result<chat_session::Model> {
    let session = chat_session::Entity::find_by_id(id)
        .one(&state.db)
        .await
        .map_err(AppError::Database)?
        .ok_or_else(|| AppError::NotFound("Conversation not found".into()))?;

    if auth.is_admin() || session.creator_id.as_deref() == Some(auth.id.to_string().as_str()) {
        Ok(session)
    } else {
        Err(AppError::Forbidden)
    }
}

fn conversation_response(session: chat_session::Model) -> Conversation {
    Conversation {
        id: session.id,
        channel_id: session.channel_id,
        creator_id: session.creator_id,
        title: session.name.unwrap_or_else(|| "New Chat".to_string()),
        created_at: session.created_at.to_rfc3339(),
        updated_at: session.updated_at.to_rfc3339(),
    }
}

fn message_response(row: &sea_orm::QueryResult) -> std::result::Result<Message, sea_orm::DbErr> {
    let message = chat_message::Model::from_query_result(row, "")?;
    let parts = match row.try_get::<Option<serde_json::Value>>("", "parts")? {
        Some(value) => serde_json::from_value(value)
            .map_err(|_| sea_orm::DbErr::Custom("invalid message part metadata".into()))?,
        None => vec![HistoryPart::Text {
            text: message.content,
        }],
    };
    Ok(Message {
        turn_id: row.try_get("", "turn_id")?,
        request_id: row.try_get("", "request_id")?,
        source_event_id: row.try_get("", "source_event_id")?,
        id: message.id,
        role: message.role,
        parts,
        user_id: message.user_id,
        created_at: message.created_at.to_rfc3339(),
    })
}

fn agent_event_response(event: conversation_event::Model) -> AgentEvent {
    AgentEvent {
        id: event.id,
        turn_id: event.turn_id,
        sequence: event.sequence,
        event_type: event.event_type,
        actor: event.actor,
        summary: event.summary,
        payload: event.payload,
        created_at: event.created_at.to_rfc3339(),
    }
}

fn expression_trace_event(event: conversation_event::Model) -> ExpressionTraceEvent {
    ExpressionTraceEvent {
        session_id: Some(event.session_id),
        turn_id: event.turn_id,
        sequence: event.sequence,
        event_type: event.event_type,
        actor: event.actor,
        summary: event.summary,
        payload: event.payload,
        created_at: Some(event.created_at.to_rfc3339()),
    }
}

fn expression_trace_event_types() -> [&'static str; 1] {
    ["tts_provider_adjustments"]
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/conversations",
            get(list_conversations).post(create_conversation),
        )
        .route(
            "/conversations/{id}",
            get(get_conversation).delete(delete_conversation),
        )
        .route(
            "/conversations/{id}/messages",
            get(get_messages)
                .post(send_conversation_message)
                .layer(axum::extract::DefaultBodyLimit::max(4 * 1024 * 1024)),
        )
        .route(
            "/conversations/{id}/media",
            axum::routing::post(upload_media),
        )
        .route(
            "/conversations/{id}/media/{media_id}",
            get(preview_media).delete(revoke_media),
        )
        .route("/conversations/{id}/events", get(get_events))
        .route(
            "/conversations/{id}/expression-traces",
            get(get_expression_traces),
        )
}
