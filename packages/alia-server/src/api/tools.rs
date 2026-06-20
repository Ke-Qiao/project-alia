use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use sea_orm::EntityTrait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::entity::chat_session;
use crate::error::{AppError, Result};
use crate::providers::adapter::{ToolCall, ToolContext, ToolDefinition, ToolResult};
use crate::state::AppState;
use crate::tools::builtin::to_openai_functions;
use crate::tools::confirmation::{
    NewToolConfirmation, SOURCE_MANUAL, confirmation_tool_result, create_tool_confirmation,
};

// ========== Request/Response Types ==========

#[derive(Serialize, Deserialize)]
pub struct ExecuteToolRequest {
    pub tool_name: String,
    pub arguments: serde_json::Value,
    #[serde(default)]
    pub call_id: Option<String>,
    #[serde(default)]
    pub conversation_id: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
pub struct OpenAIFunctionsResponse {
    pub tools: Vec<serde_json::Value>,
}

// ========== Handlers ==========

/// List all available tools
async fn list_tools(
    State(state): State<AppState>,
    _auth: AuthUser,
) -> Result<Json<Vec<ToolDefinition>>> {
    let tools = state.modules.tools.list_tools().await?;
    Ok(Json(tools))
}

/// Get tools in OpenAI function calling format
async fn list_tools_openai_format(
    State(state): State<AppState>,
    _auth: AuthUser,
) -> Result<Json<OpenAIFunctionsResponse>> {
    let tools = state.modules.tools.list_tools().await?;
    let openai_tools = to_openai_functions(&tools);
    Ok(Json(OpenAIFunctionsResponse {
        tools: openai_tools,
    }))
}

/// Execute a tool call
async fn execute_tool(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<ExecuteToolRequest>,
) -> Result<Json<ToolResult>> {
    let tool_name = body.tool_name;
    let arguments = body.arguments;
    let call_id = body.call_id.unwrap_or_else(|| Uuid::new_v4().to_string());
    let conversation_id = body.conversation_id;
    if let Some(conversation_id) = conversation_id {
        ensure_conversation_access(&state, &auth, conversation_id).await?;
    }
    if let Some(definition) = state.modules.tools.get_tool(&tool_name).await?
        && definition.require_confirmation
    {
        let confirmation = create_tool_confirmation(
            &state.db,
            NewToolConfirmation {
                user_id: auth.id,
                session_id: conversation_id,
                turn_id: None,
                call_id,
                source: SOURCE_MANUAL.to_string(),
                tool_name,
                arguments,
                message: format!(
                    "Tool '{}' requires your approval before execution.",
                    definition.name
                ),
                continuation: None,
            },
        )
        .await?;
        return Ok(Json(confirmation_tool_result(&confirmation)));
    }

    let call = ToolCall {
        tool_name,
        arguments,
        call_id,
    };

    let ctx = ToolContext {
        user_id: auth.id,
        conversation_id,
        source: "manual".to_string(),
        channel_id: None,
    };

    let result = state.modules.tools.execute(call, &ctx).await?;
    Ok(Json(result))
}

async fn ensure_conversation_access(state: &AppState, auth: &AuthUser, id: Uuid) -> Result<()> {
    let session = chat_session::Entity::find_by_id(id)
        .one(&state.db)
        .await
        .map_err(AppError::Database)?
        .ok_or_else(|| AppError::NotFound("conversation not found".into()))?;
    let user_id = auth.id.to_string();
    if auth.is_admin() || session.creator_id.as_deref() == Some(user_id.as_str()) {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

/// Get a specific tool definition
async fn get_tool(
    State(state): State<AppState>,
    _auth: AuthUser,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Result<Json<ToolDefinition>> {
    state
        .modules
        .tools
        .get_tool(&name)
        .await?
        .map(Json)
        .ok_or_else(|| crate::error::AppError::NotFound(format!("Tool '{}' not found", name)))
}

// ========== Routes ==========

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/tools", get(list_tools))
        .route("/tools/openai", get(list_tools_openai_format))
        .route("/tools/{name}", get(get_tool))
        .route("/tools/execute", post(execute_tool))
}
