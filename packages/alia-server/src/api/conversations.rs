use async_trait::async_trait;
use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::channels::adapter::{ChannelAdapter, ChannelCapabilities, ChannelTarget};
use crate::entity::{chat_message, chat_session, conversation_event};
use crate::error::{AppError, Result};
use crate::expression::{ExpressionTrace, ExpressionTraceEvent, expression_traces_from_events};
use crate::module::lifecycle::{ModuleHealth, ModuleLifecycle};
use crate::state::AppState;

const DEFAULT_WEB_CHANNEL_ID: &str = "web";
const MAX_TITLE_CHARS: usize = 120;
const MAX_MESSAGE_CHARS: usize = 24_000;

#[derive(Serialize)]
pub struct Conversation {
    pub id: Uuid,
    pub channel_id: String,
    pub creator_id: Option<String>,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Serialize)]
pub struct Message {
    pub id: Uuid,
    pub role: String,
    pub content: String,
    pub user_id: Option<String>,
    pub created_at: String,
}

#[derive(Serialize)]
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

#[derive(Deserialize)]
struct CreateConversationRequest {
    channel_id: Option<String>,
    title: Option<String>,
}

#[derive(Deserialize)]
struct UpdateConversationRequest {
    title: Option<String>,
}

#[derive(Deserialize)]
struct SendMessageRequest {
    content: String,
    stream: Option<bool>,
    turn_id: Option<Uuid>,
}

#[derive(Serialize)]
pub struct SendMessageResponse {
    pub conversation: Conversation,
    pub turn_id: Uuid,
    pub assistant: AssistantMessage,
    pub interrupted: bool,
    pub streamed: bool,
    pub audio_streamed: bool,
}

#[derive(Serialize)]
pub struct AssistantMessage {
    pub role: String,
    pub content: String,
}

#[derive(Deserialize)]
struct ListQuery {
    limit: Option<u64>,
}

#[derive(Deserialize)]
struct TraceQuery {
    limit: Option<u64>,
    turn_id: Option<Uuid>,
}

async fn list_conversations(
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

async fn create_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<CreateConversationRequest>,
) -> Result<Json<Conversation>> {
    let channel_id = normalize_channel_id(body.channel_id)?;
    let user_id = auth.id.to_string();
    let title = normalize_optional_title(body.title)?;
    let session_id = state
        .modules
        .conversation
        .create_session(&channel_id, &user_id)
        .await
        .map_err(AppError::Internal)?;
    state
        .modules
        .conversation
        .set_active_session(&channel_id, &user_id, session_id)
        .await
        .map_err(AppError::Internal)?;

    if let Some(title) = title {
        set_session_title(&state, session_id, title).await?;
    }

    let session = load_authorized_session(&state, &auth, session_id).await?;
    Ok(Json(conversation_response(session)))
}

async fn get_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<Conversation>> {
    let session = load_authorized_session(&state, &auth, id).await?;
    Ok(Json(conversation_response(session)))
}

async fn update_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateConversationRequest>,
) -> Result<Json<Conversation>> {
    let _ = load_authorized_session(&state, &auth, id).await?;
    if let Some(title) = normalize_optional_title(body.title)? {
        set_session_title(&state, id, title).await?;
    }
    let session = load_authorized_session(&state, &auth, id).await?;
    Ok(Json(conversation_response(session)))
}

async fn delete_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>> {
    let _ = load_authorized_session(&state, &auth, id).await?;
    chat_session::Entity::delete_by_id(id)
        .exec(&state.db)
        .await
        .map_err(AppError::Database)?;
    Ok(Json(serde_json::json!({"success": true})))
}

async fn get_messages(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Vec<Message>>> {
    let _ = load_authorized_session(&state, &auth, id).await?;
    let messages = chat_message::Entity::find()
        .filter(chat_message::Column::SessionId.eq(id))
        .order_by_asc(chat_message::Column::CreatedAt)
        .limit(query.limit.unwrap_or(1000).min(5000))
        .all(&state.db)
        .await
        .map_err(AppError::Database)?;

    Ok(Json(messages.into_iter().map(message_response).collect()))
}

async fn send_message(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Json(body): Json<SendMessageRequest>,
) -> Result<Json<SendMessageResponse>> {
    let session = load_authorized_session(&state, &auth, id).await?;
    let content = normalize_message_content(body.content)?;
    let user_id = session
        .creator_id
        .clone()
        .unwrap_or_else(|| auth.id.to_string());
    state
        .modules
        .conversation
        .set_active_session(&session.channel_id, &user_id, id)
        .await
        .map_err(AppError::Internal)?;

    let channel = ApiChatChannel::new(session.channel_id.clone(), body.stream.unwrap_or(false));
    let target = ChannelTarget {
        user_id: user_id.clone(),
    };
    let policies = state.pipeline_policies.read().await.clone();
    let turn = crate::channels::pipeline::run_text_chat_turn(
        &content,
        &user_id,
        state.modules.as_ref(),
        &channel,
        &target,
        &session.channel_id,
        &state.event_bus,
        state.config.server.debug_output,
        &policies,
        body.turn_id,
    )
    .await
    .map_err(AppError::Internal)?;

    debug_assert_eq!(turn.session_id, id);

    let session = load_authorized_session(&state, &auth, id).await?;
    Ok(Json(SendMessageResponse {
        conversation: conversation_response(session),
        turn_id: turn.turn_id,
        assistant: AssistantMessage {
            role: "assistant".to_string(),
            content: turn.text,
        },
        interrupted: turn.interrupted,
        streamed: turn.streamed,
        audio_streamed: turn.audio_streamed,
    }))
}

async fn get_events(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Vec<AgentEvent>>> {
    let _ = load_authorized_session(&state, &auth, id).await?;
    let events = conversation_event::Entity::find()
        .filter(conversation_event::Column::SessionId.eq(id))
        .order_by_asc(conversation_event::Column::CreatedAt)
        .order_by_asc(conversation_event::Column::Sequence)
        .limit(query.limit.unwrap_or(1000).min(5000))
        .all(&state.db)
        .await
        .map_err(AppError::Database)?;

    Ok(Json(events.into_iter().map(agent_event_response).collect()))
}

async fn get_expression_traces(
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

async fn set_session_title(state: &AppState, id: Uuid, title: String) -> Result<()> {
    let Some(session) = chat_session::Entity::find_by_id(id)
        .one(&state.db)
        .await
        .map_err(AppError::Database)?
    else {
        return Err(AppError::NotFound("Conversation not found".into()));
    };
    let mut active: chat_session::ActiveModel = session.into();
    active.name = Set(Some(title));
    active.updated_at = Set(chrono::Utc::now().into());
    active.update(&state.db).await.map_err(AppError::Database)?;
    Ok(())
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

fn message_response(message: chat_message::Model) -> Message {
    Message {
        id: message.id,
        role: message.role,
        content: message.content,
        user_id: message.user_id,
        created_at: message.created_at.to_rfc3339(),
    }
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

fn normalize_channel_id(channel_id: Option<String>) -> Result<String> {
    let value = channel_id.unwrap_or_else(|| DEFAULT_WEB_CHANNEL_ID.to_string());
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::Validation("channel_id cannot be empty".into()));
    }
    if value.chars().count() > 120 {
        return Err(AppError::Validation("channel_id is too long".into()));
    }
    Ok(value.to_string())
}

fn normalize_optional_title(title: Option<String>) -> Result<Option<String>> {
    let Some(title) = title else {
        return Ok(None);
    };
    let title = title.trim();
    if title.is_empty() {
        return Err(AppError::Validation("title cannot be empty".into()));
    }
    if title.chars().count() > MAX_TITLE_CHARS {
        return Err(AppError::Validation(format!(
            "title must be at most {MAX_TITLE_CHARS} characters"
        )));
    }
    Ok(Some(title.to_string()))
}

fn normalize_message_content(content: String) -> Result<String> {
    if content.trim().is_empty() {
        return Err(AppError::Validation(
            "message content cannot be empty".into(),
        ));
    }
    if content.chars().count() > MAX_MESSAGE_CHARS {
        return Err(AppError::Validation(format!(
            "message content must be at most {MAX_MESSAGE_CHARS} characters"
        )));
    }
    Ok(content.to_string())
}

struct ApiChatChannel {
    id: String,
    streaming: bool,
}

impl ApiChatChannel {
    fn new(id: String, streaming: bool) -> Self {
        Self { id, streaming }
    }
}

#[async_trait]
impl ModuleLifecycle for ApiChatChannel {
    fn name(&self) -> &'static str {
        "api-chat-channel"
    }

    async fn health_check(&self) -> ModuleHealth {
        ModuleHealth::Healthy
    }
}

#[async_trait]
impl ChannelAdapter for ApiChatChannel {
    fn channel_type(&self) -> &'static str {
        "web"
    }

    fn channel_id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities {
            text: true,
            streaming: self.streaming,
            ..Default::default()
        }
    }

    async fn send_message(&self, _target: &ChannelTarget, _msg: &str) -> anyhow::Result<()> {
        Ok(())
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

fn expression_trace_event_types() -> [&'static str; 6] {
    [
        "stt_correction",
        "affect_user_input",
        "affect_state",
        "expression_plan",
        "tts_provider_adjustments",
        "sentence_expression_llm",
    ]
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/conversations",
            get(list_conversations).post(create_conversation),
        )
        .route(
            "/conversations/{id}",
            get(get_conversation)
                .patch(update_conversation)
                .delete(delete_conversation),
        )
        .route(
            "/conversations/{id}/messages",
            get(get_messages).post(send_message),
        )
        .route("/conversations/{id}/events", get(get_events))
        .route(
            "/conversations/{id}/expression-traces",
            get(get_expression_traces),
        )
}
