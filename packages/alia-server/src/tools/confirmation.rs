use chrono::Utc;
use sea_orm::{ActiveModelTrait, DatabaseConnection, EntityTrait, Set};
use uuid::Uuid;

use crate::entity::tool_confirmation;
use crate::providers::adapter::ToolResult;

pub const STATUS_PENDING: &str = "pending";
pub const STATUS_REJECTED: &str = "rejected";
pub const STATUS_EXECUTED: &str = "executed";
pub const STATUS_FAILED: &str = "failed";
pub const STATUS_EXPIRED: &str = "expired";

pub const SOURCE_CHAT: &str = "chat";
pub const SOURCE_MANUAL: &str = "manual";

const DEFAULT_CONFIRMATION_TTL_MINUTES: i64 = 15;

pub struct NewToolConfirmation {
    pub user_id: Uuid,
    pub session_id: Option<Uuid>,
    pub turn_id: Option<Uuid>,
    pub call_id: String,
    pub source: String,
    pub tool_name: String,
    pub arguments: serde_json::Value,
    pub message: String,
    pub continuation: Option<serde_json::Value>,
}

pub async fn create_tool_confirmation(
    db: &DatabaseConnection,
    input: NewToolConfirmation,
) -> anyhow::Result<tool_confirmation::Model> {
    let now = Utc::now();
    let expires_at = now + chrono::Duration::minutes(DEFAULT_CONFIRMATION_TTL_MINUTES);
    let model = tool_confirmation::ActiveModel {
        id: Set(Uuid::new_v4()),
        user_id: Set(input.user_id),
        session_id: Set(input.session_id),
        turn_id: Set(input.turn_id),
        call_id: Set(input.call_id),
        source: Set(input.source),
        tool_name: Set(input.tool_name),
        arguments: Set(input.arguments),
        message: Set(input.message),
        status: Set(STATUS_PENDING.to_string()),
        continuation: Set(input.continuation),
        result: Set(None),
        error: Set(None),
        created_at: Set(now.into()),
        expires_at: Set(expires_at.into()),
        resolved_at: Set(None),
    }
    .insert(db)
    .await?;
    Ok(model)
}

pub async fn expire_if_needed(
    db: &DatabaseConnection,
    model: tool_confirmation::Model,
) -> anyhow::Result<tool_confirmation::Model> {
    let now = chrono::DateTime::<chrono::FixedOffset>::from(Utc::now());
    if model.status != STATUS_PENDING || model.expires_at > now {
        return Ok(model);
    }
    update_confirmation_status(db, model, STATUS_EXPIRED, None, None).await
}

pub async fn update_confirmation_status(
    db: &DatabaseConnection,
    model: tool_confirmation::Model,
    status: &str,
    result: Option<serde_json::Value>,
    error: Option<String>,
) -> anyhow::Result<tool_confirmation::Model> {
    let mut active: tool_confirmation::ActiveModel = model.into();
    active.status = Set(status.to_string());
    active.result = Set(result);
    active.error = Set(error);
    active.resolved_at = Set(Some(Utc::now().into()));
    Ok(active.update(db).await?)
}

pub fn confirmation_tool_result(model: &tool_confirmation::Model) -> ToolResult {
    ToolResult {
        call_id: model.call_id.clone(),
        success: false,
        output: serde_json::json!({
            "requires_confirmation": true,
            "confirmation_id": model.id,
            "tool": model.tool_name,
            "arguments": model.arguments,
            "message": model.message,
            "expires_at": model.expires_at.to_rfc3339(),
        }),
        display: Some(model.message.clone()),
    }
}

pub fn with_confirmed_argument(mut arguments: serde_json::Value) -> serde_json::Value {
    if let Some(object) = arguments.as_object_mut() {
        object.insert("confirmed".to_string(), serde_json::Value::Bool(true));
        return arguments;
    }
    serde_json::json!({ "confirmed": true })
}

pub async fn get_confirmation(
    db: &DatabaseConnection,
    id: Uuid,
) -> anyhow::Result<Option<tool_confirmation::Model>> {
    Ok(tool_confirmation::Entity::find_by_id(id).one(db).await?)
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use serde_json::json;

    use super::*;

    #[test]
    fn confirmed_argument_sets_flag_on_object_arguments() {
        let arguments = json!({
            "path": "notes/today.md",
            "confirmed": false
        });

        let updated = with_confirmed_argument(arguments);

        assert_eq!(updated["path"], "notes/today.md");
        assert_eq!(updated["confirmed"], true);
    }

    #[test]
    fn confirmed_argument_wraps_non_object_arguments() {
        let updated = with_confirmed_argument(json!(["not", "an", "object"]));

        assert_eq!(updated, json!({ "confirmed": true }));
    }

    #[test]
    fn confirmation_tool_result_exposes_confirmation_id() {
        let id = Uuid::new_v4();
        let model = tool_confirmation::Model {
            id,
            user_id: Uuid::new_v4(),
            session_id: None,
            turn_id: None,
            call_id: "call-1".to_string(),
            source: SOURCE_MANUAL.to_string(),
            tool_name: "sandbox_write_file".to_string(),
            arguments: json!({ "path": "notes/today.md" }),
            message: "approval required".to_string(),
            status: STATUS_PENDING.to_string(),
            continuation: None,
            result: None,
            error: None,
            created_at: Utc::now().into(),
            expires_at: Utc::now().into(),
            resolved_at: None,
        };

        let result = confirmation_tool_result(&model);

        assert!(!result.success);
        assert_eq!(result.call_id, "call-1");
        assert_eq!(result.output["requires_confirmation"], true);
        assert_eq!(result.output["confirmation_id"], id.to_string());
    }
}
