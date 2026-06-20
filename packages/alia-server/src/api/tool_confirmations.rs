use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::entity::{chat_session, tool_confirmation};
use crate::error::{AppError, Result};
use crate::providers::adapter::{ToolCall, ToolContext, ToolResult};
use crate::state::AppState;
use crate::tools::confirmation::{
    SOURCE_CHAT, SOURCE_MANUAL, STATUS_EXECUTED, STATUS_FAILED, STATUS_PENDING, STATUS_REJECTED,
    expire_if_needed, get_confirmation, update_confirmation_status, with_confirmed_argument,
};

#[derive(Debug, Deserialize)]
struct ListConfirmationsQuery {
    conversation_id: Option<Uuid>,
    turn_id: Option<Uuid>,
    status: Option<String>,
    limit: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct ToolConfirmationResponse {
    pub id: Uuid,
    pub user_id: Uuid,
    pub conversation_id: Option<Uuid>,
    pub turn_id: Option<Uuid>,
    pub call_id: String,
    pub source: String,
    pub tool_name: String,
    pub arguments: serde_json::Value,
    pub message: String,
    pub status: String,
    pub result: Option<serde_json::Value>,
    pub error: Option<String>,
    pub created_at: String,
    pub expires_at: String,
    pub resolved_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ApproveConfirmationResponse {
    pub confirmation: ToolConfirmationResponse,
    pub result: Option<ToolResult>,
    pub assistant: Option<AssistantResumeMessage>,
    pub turn_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct RejectConfirmationResponse {
    pub confirmation: ToolConfirmationResponse,
}

#[derive(Debug, Serialize)]
pub struct AssistantResumeMessage {
    pub role: String,
    pub content: String,
}

async fn list_confirmations(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<ListConfirmationsQuery>,
) -> Result<Json<Vec<ToolConfirmationResponse>>> {
    if let Some(conversation_id) = query.conversation_id {
        ensure_conversation_access(&state, &auth, conversation_id).await?;
    }

    let desired_status = query.status.unwrap_or_else(|| STATUS_PENDING.to_string());
    let include_all_statuses = desired_status == "all";
    let mut select = tool_confirmation::Entity::find()
        .order_by_desc(tool_confirmation::Column::CreatedAt)
        .limit(query.limit.unwrap_or(100).min(500));
    if !auth.is_admin() {
        select = select.filter(tool_confirmation::Column::UserId.eq(auth.id));
    }
    if let Some(conversation_id) = query.conversation_id {
        select = select.filter(tool_confirmation::Column::SessionId.eq(conversation_id));
    }
    if let Some(turn_id) = query.turn_id {
        select = select.filter(tool_confirmation::Column::TurnId.eq(turn_id));
    }
    if !include_all_statuses && !desired_status.trim().is_empty() {
        select = select.filter(tool_confirmation::Column::Status.eq(desired_status.clone()));
    }

    let rows = select.all(&state.db).await.map_err(AppError::Database)?;
    let mut responses = Vec::new();
    for row in rows {
        let row = expire_if_needed(&state.db, row)
            .await
            .map_err(AppError::Internal)?;
        if include_all_statuses || row.status == desired_status {
            responses.push(tool_confirmation_response(row));
        }
    }
    Ok(Json(responses))
}

async fn approve_confirmation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<ApproveConfirmationResponse>> {
    let confirmation = load_authorized_confirmation(&state, &auth, id).await?;
    let confirmation = expire_if_needed(&state.db, confirmation)
        .await
        .map_err(AppError::Internal)?;
    if confirmation.status != STATUS_PENDING {
        return Err(AppError::Validation(format!(
            "confirmation is not pending: {}",
            confirmation.status
        )));
    }

    match confirmation.source.as_str() {
        SOURCE_MANUAL => approve_manual_confirmation(state, confirmation)
            .await
            .map(Json),
        SOURCE_CHAT => approve_chat_confirmation(state, confirmation)
            .await
            .map(Json),
        other => Err(AppError::Validation(format!(
            "unknown confirmation source: {other}"
        ))),
    }
}

async fn reject_confirmation(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<RejectConfirmationResponse>> {
    let confirmation = load_authorized_confirmation(&state, &auth, id).await?;
    let confirmation = expire_if_needed(&state.db, confirmation)
        .await
        .map_err(AppError::Internal)?;
    if confirmation.status != STATUS_PENDING {
        return Err(AppError::Validation(format!(
            "confirmation is not pending: {}",
            confirmation.status
        )));
    }
    let updated = update_confirmation_status(
        &state.db,
        confirmation,
        STATUS_REJECTED,
        None,
        Some("rejected by user".to_string()),
    )
    .await
    .map_err(AppError::Internal)?;
    Ok(Json(RejectConfirmationResponse {
        confirmation: tool_confirmation_response(updated),
    }))
}

async fn approve_manual_confirmation(
    state: AppState,
    confirmation: tool_confirmation::Model,
) -> Result<ApproveConfirmationResponse> {
    let result = execute_confirmed_tool(&state, &confirmation).await;
    let (status, result_json, error) = match &result {
        Ok(result) if result.success => (
            STATUS_EXECUTED,
            Some(serde_json::to_value(result).map_err(|error| AppError::Internal(error.into()))?),
            None,
        ),
        Ok(result) => (
            STATUS_FAILED,
            Some(serde_json::to_value(result).map_err(|error| AppError::Internal(error.into()))?),
            result.display.clone(),
        ),
        Err(error) => (STATUS_FAILED, None, Some(error.to_string())),
    };
    let updated = update_confirmation_status(&state.db, confirmation, status, result_json, error)
        .await
        .map_err(AppError::Internal)?;
    let result = result.map_err(AppError::Internal)?;
    Ok(ApproveConfirmationResponse {
        confirmation: tool_confirmation_response(updated),
        result: Some(result),
        assistant: None,
        turn_id: None,
    })
}

async fn approve_chat_confirmation(
    state: AppState,
    confirmation: tool_confirmation::Model,
) -> Result<ApproveConfirmationResponse> {
    let policies = state.pipeline_policies.read().await.clone();
    let resumed = crate::channels::pipeline::resume_confirmed_tool_confirmation(
        &confirmation,
        state.modules.as_ref(),
        &state.event_bus,
        &policies,
        state.config.server.debug_output,
    )
    .await;

    match resumed {
        Ok(resumed) => {
            let status = if resumed.tool_result.success {
                STATUS_EXECUTED
            } else {
                STATUS_FAILED
            };
            let result_json = Some(
                serde_json::to_value(&resumed.tool_result)
                    .map_err(|error| AppError::Internal(error.into()))?,
            );
            let updated = update_confirmation_status(
                &state.db,
                confirmation,
                status,
                result_json,
                (!resumed.tool_result.success).then(|| {
                    resumed
                        .tool_result
                        .display
                        .clone()
                        .unwrap_or_else(|| "tool execution failed".to_string())
                }),
            )
            .await
            .map_err(AppError::Internal)?;
            Ok(ApproveConfirmationResponse {
                confirmation: tool_confirmation_response(updated),
                result: Some(resumed.tool_result),
                assistant: Some(AssistantResumeMessage {
                    role: "assistant".to_string(),
                    content: resumed.assistant_text,
                }),
                turn_id: Some(resumed.turn_id),
            })
        }
        Err(error) => {
            let updated = update_confirmation_status(
                &state.db,
                confirmation,
                STATUS_FAILED,
                None,
                Some(error.to_string()),
            )
            .await
            .map_err(AppError::Internal)?;
            let turn_id = updated.turn_id;
            Ok(ApproveConfirmationResponse {
                confirmation: tool_confirmation_response(updated),
                result: None,
                assistant: None,
                turn_id,
            })
        }
    }
}

async fn execute_confirmed_tool(
    state: &AppState,
    confirmation: &tool_confirmation::Model,
) -> anyhow::Result<ToolResult> {
    let call = ToolCall {
        tool_name: confirmation.tool_name.clone(),
        arguments: with_confirmed_argument(confirmation.arguments.clone()),
        call_id: confirmation.call_id.clone(),
    };
    let ctx = ToolContext {
        user_id: confirmation.user_id,
        conversation_id: confirmation.session_id,
        source: "manual".to_string(),
        channel_id: None,
    };
    state.modules.tools.execute(call, &ctx).await
}

async fn load_authorized_confirmation(
    state: &AppState,
    auth: &AuthUser,
    id: Uuid,
) -> Result<tool_confirmation::Model> {
    let confirmation = get_confirmation(&state.db, id)
        .await
        .map_err(AppError::Internal)?
        .ok_or_else(|| AppError::NotFound("tool confirmation not found".into()))?;
    if auth.is_admin() || confirmation.user_id == auth.id {
        Ok(confirmation)
    } else {
        Err(AppError::Forbidden)
    }
}

async fn ensure_conversation_access(state: &AppState, auth: &AuthUser, id: Uuid) -> Result<()> {
    let session = chat_session::Entity::find_by_id(id)
        .one(&state.db)
        .await
        .map_err(AppError::Database)?
        .ok_or_else(|| AppError::NotFound("conversation not found".into()))?;
    if auth.is_admin() || session.creator_id.as_deref() == Some(auth.id.to_string().as_str()) {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

fn tool_confirmation_response(model: tool_confirmation::Model) -> ToolConfirmationResponse {
    ToolConfirmationResponse {
        id: model.id,
        user_id: model.user_id,
        conversation_id: model.session_id,
        turn_id: model.turn_id,
        call_id: model.call_id,
        source: model.source,
        tool_name: model.tool_name,
        arguments: model.arguments,
        message: model.message,
        status: model.status,
        result: model.result,
        error: model.error,
        created_at: model.created_at.to_rfc3339(),
        expires_at: model.expires_at.to_rfc3339(),
        resolved_at: model.resolved_at.map(|value| value.to_rfc3339()),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/tool-confirmations", get(list_confirmations))
        .route(
            "/tool-confirmations/{id}/approve",
            post(approve_confirmation),
        )
        .route("/tool-confirmations/{id}/reject", post(reject_confirmation))
}
