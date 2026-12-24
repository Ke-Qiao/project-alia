use super::{
    Conversation, Message, conversation_response, load_authorized_session, message_response,
};
use crate::auth::AuthUser;
use crate::entity::chat_session;
use crate::error::{AppError, ErrorResponse, Result};
use crate::modules::interaction::plan::TURN_DEADLINE;
use crate::modules::interaction::web::{WEB_CHANNEL, WebInput};
use crate::modules::memory::source::capture_source_epochs;
use crate::state::AppState;
use axum::{
    Json,
    extract::{FromRequest, Path, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DatabaseBackend, Set, Statement, TransactionTrait,
};
use serde::Deserialize;
use tokio::{
    sync::{mpsc, oneshot},
    time::Instant,
};
use utoipa::ToSchema;
use uuid::Uuid;

#[cfg(test)]
mod tests;

#[derive(Deserialize, ToSchema)]
pub struct CreateConversationRequest {
    #[schema(max_length = 120)]
    pub title: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SendConversationMessageRequest {
    /// Reuse this UUID only when retrying the same intent in the same conversation.
    pub request_id: Uuid,
    /// Ordered, nonempty input. Attachments alone are valid. Text totals at most
    /// 16,000 characters, including newlines between parts.
    #[schema(min_items = 1, max_items = 16)]
    pub parts: Vec<crate::media::InputPart>,
}

fn validate_text(value: &str, max: usize) -> Result<&str> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max {
        return Err(AppError::Validation(format!(
            "text must contain 1 to {max} characters"
        )));
    }
    Ok(trimmed)
}

#[utoipa::path(
    post, path = "/api/v1/conversations", operation_id = "create_conversation", tag = "conversations",
    security(("bearer" = [])), request_body = CreateConversationRequest,
    responses(
        (status = 201, description = "Created a private web conversation for the authenticated user", body = Conversation),
        (status = 400, description = "Title is empty or too long", body = ErrorResponse),
        (status = 415, description = "Expected application/json", body = String, content_type = "text/plain"),
        (status = 422, description = "Invalid body fields", body = String, content_type = "text/plain"),
        (status = 500, description = "Conversation database failure", body = ErrorResponse)
    )
)]
pub async fn create_conversation(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<CreateConversationRequest>,
) -> Result<(StatusCode, Json<Conversation>)> {
    let title = body
        .title
        .as_deref()
        .map(|title| validate_text(title, 120))
        .transpose()?
        .unwrap_or("新对话");
    let now = chrono::Utc::now();
    let session = chat_session::ActiveModel {
        id: Set(Uuid::new_v4()),
        channel_id: Set(WEB_CHANNEL.into()),
        creator_id: Set(Some(auth.id.to_string())),
        name: Set(Some(title.into())),
        created_at: Set(now.into()),
        updated_at: Set(now.into()),
    }
    .insert(&state.db)
    .await
    .map_err(AppError::Database)?;
    Ok((StatusCode::CREATED, Json(conversation_response(session))))
}

#[utoipa::path(
    post, path = "/api/v1/conversations/{id}/messages", operation_id = "send_conversation_message", tag = "conversations",
    security(("bearer" = [])), params(("id" = Uuid, Path, description = "Owned web conversation")), request_body = SendConversationMessageRequest,
    responses(
        (status = 200, description = "The assistant reply is committed to this conversation. Repeating a completed request returns the same message.", body = Message),
        (status = 204, description = "Turn completed silently without an assistant message"),
        (status = 400, description = "Invalid parts, request ID or channel", body = ErrorResponse),
        (status = 413, description = "Request exceeds 4 MiB", body = String, content_type = "text/plain"),
        (status = 403, description = "Only the owner may send messages", body = ErrorResponse),
        (status = 404, description = "Conversation or previously committed message was removed", body = ErrorResponse),
        (status = 409, description = "Request ID already admitted without a committed reply or reused with different parts", body = ErrorResponse),
        (status = 415, description = "Expected application/json", body = String, content_type = "text/plain"),
        (status = 422, description = "Invalid body fields", body = String, content_type = "text/plain"),
        (status = 500, description = "Conversation database failure", body = ErrorResponse),
        (status = 503, description = "Interaction service busy, stopped, or could not commit a reply; refresh history before retrying", body = ErrorResponse)
    )
)]
pub async fn send_conversation_message(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Response> {
    web_turn(|expires| send_message(state, auth, id, request, expires)).await
}

// Start before any admission I/O. The supervisor uses the same instant even
// if the browser disconnects or the queue has no free worker until expiry.
async fn web_turn<F: Future<Output = Result<Response>>>(
    work: impl FnOnce(Instant) -> F,
) -> Result<Response> {
    let expires = Instant::now() + TURN_DEADLINE;
    tokio::select! {
        biased;
        _ = tokio::time::sleep_until(expires) => Err(AppError::Unavailable("web chat timed out")),
        result = work(expires) => result,
    }
}

async fn send_message(
    state: AppState,
    auth: AuthUser,
    id: Uuid,
    request: Request,
    expires: Instant,
) -> Result<Response> {
    let received_at = chrono::Utc::now();
    let session = load_authorized_session(&state, &auth, id).await?;
    if session.creator_id.as_deref() != Some(&auth.id.to_string()) {
        return Err(AppError::Forbidden);
    }
    if session.channel_id != WEB_CHANNEL {
        return Err(AppError::Validation(
            "Only Web conversations accept messages".into(),
        ));
    }

    // Reject out-of-scope senders before decoding the body or probing any request ID.
    let Json(body) = match Json::<SendConversationMessageRequest>::from_request(request, &state)
        .await
    {
        Ok(body) => body,
        Err(error) => return Ok((error.status(), "Invalid conversation message").into_response()),
    };
    let request_id = body.request_id;
    if request_id.is_nil() {
        return Err(AppError::Validation("request_id must be nonzero".into()));
    }
    let text = crate::media::validate_intent(&body.parts)
        .map_err(|error| AppError::Validation(error.to_string()))?;
    let deployment = state
        .modules
        .deployment
        .snapshot()
        .map_err(|_| AppError::Unavailable("model deployment unavailable"))?;
    let (mut access, digest) =
        crate::media::Access::authorize(&state.db, auth.id, id, &deployment, &body.parts).await?;
    // Pin only the deployment identity for this HTTP request. A retry enters
    // through authorize again with the deployment active at that admission.
    let target = access.target().to_owned();
    if let Some(response) =
        replay(&state.db, auth.id, id, request_id, &digest, &text, &target).await?
    {
        return Ok(response);
    }
    let history = access.describe(body.parts)?;
    let epochs = capture_source_epochs(&state.db, auth.id).await?;
    let source = crate::modules::memory::context::ContextSource {
        owner_id: auth.id,
        conversation_id: Some(id),
        request_id: Uuid::new_v4(),
        source_event_id: None,
        source_received_at: received_at,
        source_privacy_epoch: epochs.privacy_epoch,
        channel_id: WEB_CHANNEL.into(),
    };
    let policy = state.interaction_policies.read().await.conversation.clone();
    use crate::modules::interaction::admission;
    let (mut demand, prior) =
        admission::requirements(&state.modules.context, &source, &policy, &text, false)
            .await
            .map_err(|_| AppError::Unavailable("conversation context unavailable"))?;
    demand.deadline = Some(expires);
    if access
        .requirements(&deployment, &history, &prior, &mut demand)
        .await
        .is_err()
    {
        use crate::modules::interaction::conversation::{
            ConversationEventEntry, ConversationStore,
        };
        let _ = state.modules.conversation.append_event(id, ConversationEventEntry {
            turn_id:source.request_id,sequence:0,event_type:"selection_rejected".into(),actor:"pipeline".into(),summary:None,
            payload:serde_json::json!({"deployment_version":deployment.version,"reason":"historical_media","sent":false}),
        }).await;
        return Err(AppError::Unavailable(
            "historical media unavailable or no longer authorized",
        ));
    }
    let (deployment, converters) = admission::select(
        &deployment, &demand, access.allowed_summaries(&deployment),
        state.modules.conversation.as_ref(), &source,
    )
        .await.map_err(|_|AppError::Validation("No eligible model for this input. Enable a model authorized for the complete input and resubmit.".into()))?;
    access.converters = converters;
    access.bind(&deployment).map_err(|_| AppError::Forbidden)?;
    let parts = access.resolve(&history, false).await?;
    enqueue(&state.web_input, |reply| WebInput {
        db: state.db.clone(),
        history,
        access,
        parts,
        deployment,
        owner: auth.id,
        session: id,
        request_id,
        digest: digest.clone(),
        received_at,
        expires,
        epochs,
        text: text.clone(),
        reply,
    })
    .await?;
    replay(&state.db, auth.id, id, request_id, &digest, &text, &target)
        .await?
        .ok_or_else(|| AppError::NotFound("Conversation message no longer exists".into()))
}

async fn enqueue(
    queue: &mpsc::Sender<WebInput>,
    input: impl FnOnce(oneshot::Sender<anyhow::Result<()>>) -> WebInput,
) -> Result<()> {
    let (reply, receive) = oneshot::channel();
    queue
        .try_send(input(reply))
        .map_err(|_| AppError::Unavailable("web chat is busy or stopped"))?;
    receive
        .await
        .map_err(|_| AppError::Unavailable("web chat stopped"))?
        .map_err(|_| AppError::Unavailable("web chat could not complete this reply"))
}

/// The same read authorizes first delivery and retry. Neither a cached HTTP body
/// nor a worker's message UUID is proof of a currently visible committed result.
async fn replay(
    db: &sea_orm::DatabaseConnection,
    owner: Uuid,
    session: Uuid,
    request: Uuid,
    digest: &str,
    text: &str,
    target: &[String],
) -> Result<Option<Response>> {
    let conflict =
        || AppError::Conflict("request already admitted without a matching visible reply".into());
    let tx = db.begin().await.map_err(AppError::Database)?;
    let record = tx.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
        "SELECT a.*, m.client_request_id AS request_id, m.id AS turn_id, m.id AS source_event_id,
                m.silent, r.context_id, (m.parts_digest=$4 AND m.content=$5 AND
                  m.source_privacy_epoch=p.privacy_epoch AND m.source_relationship_epoch=rel.relationship_epoch
                  AND m.persona_scope=conversation_persona_scope($3)) AS matches
         FROM chat_messages m JOIN chat_sessions s ON s.id=m.session_id AND s.creator_id=m.user_id AND s.channel_id='web'
         JOIN users u ON u.id=$3 AND u.status='active'
         LEFT JOIN memory_privacy_state p ON p.user_id=u.id
         LEFT JOIN relationship_authority rel ON rel.owner_id=u.id
         LEFT JOIN delivery_responses r ON r.source_event_id=m.id AND r.conversation_id=m.session_id
           AND r.user_id=u.id AND r.request_id=m.id AND r.output_key='response' AND r.status='committed'
           AND r.channel_id=s.channel_id AND r.source_privacy_epoch=m.source_privacy_epoch
         LEFT JOIN chat_messages a ON a.id=r.assistant_message_id AND a.session_id=m.session_id
           AND a.role='assistant' AND a.content=r.final_content->>'text'
         WHERE m.session_id=$1 AND m.client_request_id=$2 AND m.user_id=u.id::text AND m.role='user'",
        [session.into(), request.into(), owner.into(), digest.into(), text.into()],
    )).await.map_err(AppError::Database)?;
    let Some(row) = record else {
        tx.commit().await.map_err(AppError::Database)?;
        return Ok(None);
    };
    if row
        .try_get::<Option<bool>>("", "matches")
        .map_err(AppError::Database)?
        != Some(true)
    {
        return Err(conflict());
    }
    let turn: Uuid = row.try_get("", "turn_id").map_err(AppError::Database)?;
    if row
        .try_get::<bool>("", "silent")
        .map_err(AppError::Database)?
    {
        lock_grants(&tx, turn, owner, session, target).await?;
        tx.commit().await.map_err(AppError::Database)?;
        return Ok(Some(StatusCode::NO_CONTENT.into_response()));
    }
    use crate::modules::memory::context::{ContextService, ContextUse};
    let context = row
        .try_get::<Option<Uuid>>("", "context_id")
        .map_err(AppError::Database)?
        .ok_or_else(conflict)?;
    let answer = row
        .try_get::<Option<Uuid>>("", "id")
        .map_err(AppError::Database)?
        .ok_or_else(conflict)?;
    let validated = ContextService::validate_lease_in_transaction(
        &tx,
        owner,
        context,
        ContextUse::OutputAdmission,
    )
    .await
    .map_err(|_| conflict())?;
    let source = validated.lease.source();
    if source.conversation_id != Some(session)
        || source.channel_id != WEB_CHANNEL
        || source.source_event_id != Some(source.request_id)
        || source.request_id
            != row
                .try_get::<Uuid>("", "turn_id")
                .map_err(AppError::Database)?
    {
        return Err(conflict());
    }
    // Lock and compare the exact canonical rows after lease validation so a deletion
    // or edit that won the race cannot disclose the stale answer.
    let message = message_response(&row).map_err(AppError::Database)?;
    if tx.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
        "SELECT 1 FROM chat_messages m JOIN delivery_responses r ON r.source_event_id=m.id
            JOIN chat_messages a ON a.id=r.assistant_message_id
         WHERE m.id=$1 AND m.parts_digest=$2 AND m.content=$3 AND m.client_request_id=$4
           AND m.persona_scope=conversation_persona_scope($8) AND r.context_id=$5 AND r.status='committed' AND a.id=$6 AND a.session_id=m.session_id
           AND a.role='assistant' AND a.content=$7 AND a.content=r.final_content->>'text'
         FOR SHARE OF m,r,a",
        [source.request_id.into(),digest.into(),text.into(),request.into(),context.into(),answer.into(),
         row.try_get::<String>("", "content").map_err(AppError::Database)?.into(), owner.into()])).await.map_err(AppError::Database)?.is_none() {
        return Err(conflict());
    }
    lock_grants(&tx, turn, owner, session, target).await?;
    tx.commit().await.map_err(AppError::Database)?;
    Ok(Some(Json(message).into_response()))
}

// Take the media locks last. Locking all underlying tables of the permission
// view before lease validation would cause concurrent readers to deadlock
// when both try to upgrade the shared privacy row.
async fn lock_grants(
    tx: &sea_orm::DatabaseTransaction,
    turn: Uuid,
    owner: Uuid,
    session: Uuid,
    target: &[String],
) -> Result<()> {
    let grants=tx.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
        "WITH required AS (
            SELECT media_id,false AS historical FROM message_media WHERE message_id=$1
            UNION ALL SELECT media_id,true FROM turn_history_media WHERE message_id=$1
         ), visible AS (
            SELECT m.media_id FROM required r JOIN web_media file ON file.media_id=r.media_id
            JOIN active_web_media m ON m.media_id=file.media_id
            WHERE m.owner_id=$2 AND m.session_id=$3 AND (m.deployment=ANY($4::text[]) OR m.metadata->'destinations' ?| $4::text[]) AND NOT m.preview_only AND (NOT r.historical OR m.allow_history)
            FOR SHARE OF file
         ) SELECT (SELECT count(*) FROM required)=(SELECT count(*) FROM visible) AS granted",
        [turn.into(),owner.into(),session.into(),target.to_vec().into()])).await.map_err(AppError::Database)?.ok_or(AppError::Forbidden)?;
    if !grants
        .try_get::<bool>("", "granted")
        .map_err(AppError::Database)?
    {
        return Err(AppError::Forbidden);
    }
    Ok(())
}
