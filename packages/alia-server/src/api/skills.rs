use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, Set,
    TransactionTrait,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::entity::{skill, skill_preferred_tool, tool};
use crate::error::{AppError, Result};
use crate::providers::SkillProvider;
use crate::providers::skills::markdown::normalize_intent_patterns_json;
use crate::registry::{ArtifactRef, ArtifactRegistry};
use crate::state::AppState;

// ========== Response types ==========

#[derive(Serialize, ToSchema)]
pub struct SkillResponse {
    pub id: Uuid,
    pub name: String,
    pub display_name: String,
    pub description: Option<String>,
    pub category: String,
    pub intent_patterns: serde_json::Value,
    /// Tool names preferred during this skill's execution.
    pub preferred_tools: Vec<String>,
    pub prompt_template: Option<String>,
    pub cacheable: bool,
    pub enabled: bool,
    pub priority: i32,
    /// Source: 'builtin', 'file', 'api', or plugin name
    pub source: String,
    pub created_at: String,
    pub updated_at: String,
}

async fn skill_response(db: &impl ConnectionTrait, m: skill::Model) -> Result<SkillResponse> {
    let preferred_tools = preferred_tool_names_for_skill(db, m.id).await?;
    Ok(SkillResponse {
        id: m.id,
        name: m.name,
        display_name: m.display_name,
        description: m.description,
        category: m.category,
        intent_patterns: m.intent_patterns,
        preferred_tools,
        prompt_template: m.prompt_template,
        cacheable: m.cacheable,
        enabled: m.enabled,
        priority: m.priority,
        source: m.source,
        created_at: m.created_at.to_rfc3339(),
        updated_at: m.updated_at.to_rfc3339(),
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CatalogStatus {
    Active,
    Pending,
}

#[derive(Serialize, ToSchema)]
pub struct SkillMutationResponse {
    pub persisted: bool,
    pub catalog_status: CatalogStatus,
    pub skill: SkillResponse,
}

#[derive(Serialize, ToSchema)]
pub struct DeleteSkillResponse {
    pub persisted: bool,
    pub catalog_status: CatalogStatus,
    pub success: bool,
}

#[derive(Serialize, ToSchema)]
pub struct MatchSkillResponse {
    pub matched: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
}

// ========== Request types ==========

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateSkillRequest {
    pub name: String,
    pub display_name: String,
    pub description: Option<String>,
    pub category: String,
    pub intent_patterns: serde_json::Value,
    /// Tool names to prefer during this skill's execution.
    #[serde(default)]
    pub preferred_tools: Vec<String>,
    pub prompt_template: Option<String>,
    #[serde(default)]
    pub cacheable: bool,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub priority: i32,
}

fn default_enabled() -> bool {
    true
}

async fn preferred_tool_names_for_skill(
    db: &impl ConnectionTrait,
    skill_id: Uuid,
) -> Result<Vec<String>> {
    let bindings = skill_preferred_tool::Entity::find()
        .filter(skill_preferred_tool::Column::SkillId.eq(skill_id))
        .all(db)
        .await
        .map_err(crate::error::AppError::Database)?;
    let mut names = Vec::with_capacity(bindings.len());

    for binding in bindings {
        if let Some(row) = tool::Entity::find_by_id(binding.tool_id)
            .one(db)
            .await
            .map_err(crate::error::AppError::Database)?
            && row.enabled
        {
            names.push(row.name);
        }
    }

    Ok(names)
}

async fn replace_skill_preferred_tools(
    artifacts: &ArtifactRegistry,
    db: &impl ConnectionTrait,
    skill_id: Uuid,
    skill_name: &str,
    preferred_tool_names: &[String],
) -> Result<()> {
    skill_preferred_tool::Entity::delete_many()
        .filter(skill_preferred_tool::Column::SkillId.eq(skill_id))
        .exec(db)
        .await
        .map_err(crate::error::AppError::Database)?;

    let now = Utc::now();
    let mut seen = HashSet::new();
    let mut dependencies = Vec::new();
    for name in preferred_tool_names {
        if !seen.insert(name.as_str()) {
            continue;
        }
        let tool = tool::Entity::find()
            .filter(tool::Column::Name.eq(name))
            .one(db)
            .await
            .map_err(crate::error::AppError::Database)?
            .ok_or_else(|| {
                crate::error::AppError::Validation(format!(
                    "unknown tool referenced by skill: {name}"
                ))
            })?;
        artifacts
            .upsert_artifact_in(db, &ArtifactRef::tool(tool.name.clone()), &tool.source)
            .await
            .map_err(crate::error::AppError::Internal)?;
        dependencies.push(ArtifactRef::tool(tool.name.clone()));

        skill_preferred_tool::ActiveModel {
            skill_id: Set(skill_id),
            tool_id: Set(tool.id),
            created_at: Set(now),
        }
        .insert(db)
        .await
        .map_err(crate::error::AppError::Database)?;
    }

    artifacts
        .replace_dependencies_in(
            db,
            &ArtifactRef::skill(skill_name.to_string()),
            &dependencies,
        )
        .await
        .map_err(crate::error::AppError::Internal)?;

    Ok(())
}

const CATALOG_RELOAD_WAIT_TIMEOUT: Duration = Duration::from_secs(5);

async fn reload_active_skills(
    skills: Arc<dyn SkillProvider>,
    operation: &'static str,
    skill_name: String,
) -> (StatusCode, CatalogStatus) {
    reload_active_skills_with_timeout(skills, operation, skill_name, CATALOG_RELOAD_WAIT_TIMEOUT)
        .await
}

async fn reload_active_skills_with_timeout(
    skills: Arc<dyn SkillProvider>,
    operation: &'static str,
    skill_name: String,
    wait_timeout: Duration,
) -> (StatusCode, CatalogStatus) {
    let task_skill_name = skill_name.clone();
    let reload_task = tokio::spawn(async move {
        match skills.reload().await {
            Ok(()) => (StatusCode::OK, CatalogStatus::Active),
            Err(error) => {
                tracing::error!(
                    operation,
                    skill = %task_skill_name,
                    error = ?error,
                    "skill mutation persisted but active catalog reload is pending"
                );
                (StatusCode::ACCEPTED, CatalogStatus::Pending)
            }
        }
    });

    match tokio::time::timeout(wait_timeout, reload_task).await {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(_join_error)) => {
            tracing::error!(
                operation,
                skill = %skill_name,
                "skill catalog reload task failed; mutation remains persisted"
            );
            (StatusCode::ACCEPTED, CatalogStatus::Pending)
        }
        Err(_elapsed) => {
            tracing::warn!(
                operation,
                skill = %skill_name,
                wait_timeout_ms = wait_timeout.as_millis() as u64,
                "skill catalog reload continues in background; mutation remains persisted"
            );
            (StatusCode::ACCEPTED, CatalogStatus::Pending)
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateSkillRequest {
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    pub intent_patterns: Option<serde_json::Value>,
    pub preferred_tools: Option<Vec<String>>,
    pub prompt_template: Option<Option<String>>,
    pub cacheable: Option<bool>,
    pub enabled: Option<bool>,
    pub priority: Option<i32>,
}

#[derive(Deserialize, ToSchema)]
pub struct MatchRequest {
    pub intent: String,
}

// ========== Handlers ==========

#[utoipa::path(
    get,
    path = "/api/v1/skills",
    tag = "skills",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "List all skills", body = Vec<SkillResponse>)
    )
)]
async fn list_skills(
    State(state): State<AppState>,
    _auth: AuthUser,
) -> Result<Json<Vec<SkillResponse>>> {
    let skills = skill::Entity::find()
        .order_by_desc(skill::Column::Priority)
        .all(&state.db)
        .await
        .map_err(crate::error::AppError::Database)?;

    let mut response = Vec::with_capacity(skills.len());
    for skill in skills {
        response.push(skill_response(&state.db, skill).await?);
    }

    Ok(Json(response))
}

#[utoipa::path(
    get,
    path = "/api/v1/skills/{name}",
    tag = "skills",
    security(("bearer" = [])),
    params(("name" = String, Path, description = "Skill name")),
    responses(
        (status = 200, description = "Skill details", body = SkillResponse),
        (status = 404, description = "Skill not found")
    )
)]
async fn get_skill(
    State(state): State<AppState>,
    _auth: AuthUser,
    Path(name): Path<String>,
) -> Result<Json<SkillResponse>> {
    let s = skill::Entity::find()
        .filter(skill::Column::Name.eq(&name))
        .one(&state.db)
        .await
        .map_err(crate::error::AppError::Database)?
        .ok_or_else(|| crate::error::AppError::NotFound(format!("Skill '{}' not found", name)))?;

    Ok(Json(skill_response(&state.db, s).await?))
}

#[utoipa::path(
    post,
    path = "/api/v1/skills",
    tag = "skills",
    security(("bearer" = [])),
    request_body = CreateSkillRequest,
    responses(
        (status = 200, description = "Skill persisted and active catalog reloaded", body = SkillMutationResponse),
        (status = 202, description = "Skill persisted; active catalog reload is pending", body = SkillMutationResponse),
        (status = 400, description = "Invalid skill definition"),
        (status = 403, description = "Administrator role required")
    )
)]
async fn create_skill(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<CreateSkillRequest>,
) -> Result<(StatusCode, Json<SkillMutationResponse>)> {
    if !auth.is_admin() {
        return Err(AppError::Forbidden);
    }

    let (status, response) = create_skill_with_provider(
        &state.db,
        state.artifacts.as_ref(),
        state.modules.skills.clone(),
        body,
    )
    .await?;
    Ok((status, Json(response)))
}

pub(crate) async fn create_skill_with_provider(
    db: &sea_orm::DatabaseConnection,
    artifacts: &ArtifactRegistry,
    skills: Arc<dyn SkillProvider>,
    body: CreateSkillRequest,
) -> Result<(StatusCode, SkillMutationResponse)> {
    let intent_patterns = normalize_intent_patterns_json(&body.intent_patterns)
        .map_err(|error| crate::error::AppError::Validation(error.to_string()))?;
    let intent_patterns = serde_json::Value::Array(
        intent_patterns
            .into_iter()
            .map(serde_json::Value::String)
            .collect(),
    );

    let now = Utc::now();
    let skill_id = Uuid::new_v4();
    let skill_name = body.name;
    let tx = db.begin().await.map_err(crate::error::AppError::Database)?;
    let model = skill::ActiveModel {
        id: Set(skill_id),
        name: Set(skill_name.clone()),
        display_name: Set(body.display_name),
        description: Set(body.description),
        category: Set(body.category),
        intent_patterns: Set(intent_patterns),
        source: Set("api".to_string()),
        prompt_template: Set(body.prompt_template),
        cacheable: Set(body.cacheable),
        enabled: Set(body.enabled),
        priority: Set(body.priority),
        created_at: Set(now),
        updated_at: Set(now),
    };

    let result = model
        .insert(&tx)
        .await
        .map_err(crate::error::AppError::Database)?;
    artifacts
        .upsert_artifact_in(&tx, &ArtifactRef::skill(skill_name.clone()), "api")
        .await
        .map_err(crate::error::AppError::Internal)?;
    replace_skill_preferred_tools(artifacts, &tx, skill_id, &skill_name, &body.preferred_tools)
        .await?;
    let skill = skill_response(&tx, result).await?;
    tx.commit()
        .await
        .map_err(crate::error::AppError::Database)?;

    let (status, catalog_status) = reload_active_skills(skills, "create", skill_name).await;

    Ok((
        status,
        SkillMutationResponse {
            persisted: true,
            catalog_status,
            skill,
        },
    ))
}

#[utoipa::path(
    put,
    path = "/api/v1/skills/{name}",
    tag = "skills",
    security(("bearer" = [])),
    params(("name" = String, Path, description = "Skill name")),
    request_body = UpdateSkillRequest,
    responses(
        (status = 200, description = "Skill persisted and active catalog reloaded", body = SkillMutationResponse),
        (status = 202, description = "Skill persisted; active catalog reload is pending", body = SkillMutationResponse),
        (status = 400, description = "Invalid skill definition"),
        (status = 403, description = "Administrator role required"),
        (status = 404, description = "Skill not found")
    )
)]
async fn update_skill(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(name): Path<String>,
    Json(body): Json<UpdateSkillRequest>,
) -> Result<(StatusCode, Json<SkillMutationResponse>)> {
    if !auth.is_admin() {
        return Err(AppError::Forbidden);
    }

    let (status, response) = update_skill_with_provider(
        &state.db,
        state.artifacts.as_ref(),
        state.modules.skills.clone(),
        &name,
        body,
    )
    .await?;
    Ok((status, Json(response)))
}

pub(crate) async fn update_skill_with_provider(
    db: &sea_orm::DatabaseConnection,
    artifacts: &ArtifactRegistry,
    skills: Arc<dyn SkillProvider>,
    name: &str,
    body: UpdateSkillRequest,
) -> Result<(StatusCode, SkillMutationResponse)> {
    let existing = skill::Entity::find()
        .filter(skill::Column::Name.eq(name))
        .one(db)
        .await
        .map_err(crate::error::AppError::Database)?
        .ok_or_else(|| crate::error::AppError::NotFound(format!("Skill '{}' not found", name)))?;

    let skill_id = existing.id;
    let mut active: skill::ActiveModel = existing.into();
    let preferred_tools_update = body.preferred_tools;
    let intent_patterns_update = body
        .intent_patterns
        .as_ref()
        .map(normalize_intent_patterns_json)
        .transpose()
        .map_err(|error| crate::error::AppError::Validation(error.to_string()))?
        .map(|patterns| {
            serde_json::Value::Array(
                patterns
                    .into_iter()
                    .map(serde_json::Value::String)
                    .collect(),
            )
        });

    if let Some(display_name) = body.display_name {
        active.display_name = Set(display_name);
    }
    if let Some(description) = body.description {
        active.description = Set(Some(description));
    }
    if let Some(category) = body.category {
        active.category = Set(category);
    }
    if let Some(intent_patterns) = intent_patterns_update {
        active.intent_patterns = Set(intent_patterns);
    }
    if let Some(prompt_template) = body.prompt_template {
        active.prompt_template = Set(prompt_template);
    }
    if let Some(cacheable) = body.cacheable {
        active.cacheable = Set(cacheable);
    }
    if let Some(enabled) = body.enabled {
        active.enabled = Set(enabled);
    }
    if let Some(priority) = body.priority {
        active.priority = Set(priority);
    }

    active.updated_at = Set(Utc::now());

    let tx = db.begin().await.map_err(crate::error::AppError::Database)?;
    let result = active
        .update(&tx)
        .await
        .map_err(crate::error::AppError::Database)?;
    artifacts
        .upsert_artifact_in(&tx, &ArtifactRef::skill(name.to_string()), &result.source)
        .await
        .map_err(crate::error::AppError::Internal)?;
    if let Some(preferred_tools) = preferred_tools_update {
        replace_skill_preferred_tools(artifacts, &tx, skill_id, name, &preferred_tools).await?;
    }
    let skill = skill_response(&tx, result).await?;
    tx.commit()
        .await
        .map_err(crate::error::AppError::Database)?;

    let (status, catalog_status) = reload_active_skills(skills, "update", name.to_string()).await;

    Ok((
        status,
        SkillMutationResponse {
            persisted: true,
            catalog_status,
            skill,
        },
    ))
}

#[utoipa::path(
    delete,
    path = "/api/v1/skills/{name}",
    tag = "skills",
    security(("bearer" = [])),
    params(("name" = String, Path, description = "Skill name")),
    responses(
        (status = 200, description = "Skill deleted and active catalog reloaded", body = DeleteSkillResponse),
        (status = 202, description = "Skill deleted; active catalog reload is pending", body = DeleteSkillResponse),
        (status = 403, description = "Administrator role required"),
        (status = 404, description = "Skill not found")
    )
)]
async fn delete_skill(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(name): Path<String>,
) -> Result<(StatusCode, Json<DeleteSkillResponse>)> {
    if !auth.is_admin() {
        return Err(AppError::Forbidden);
    }

    let (status, response) = delete_skill_with_provider(
        &state.db,
        state.artifacts.as_ref(),
        state.modules.skills.clone(),
        &name,
    )
    .await?;

    Ok((status, Json(response)))
}

pub(crate) async fn delete_skill_with_provider(
    db: &sea_orm::DatabaseConnection,
    artifacts: &ArtifactRegistry,
    skills: Arc<dyn SkillProvider>,
    name: &str,
) -> Result<(StatusCode, DeleteSkillResponse)> {
    let tx = db.begin().await.map_err(crate::error::AppError::Database)?;
    let artifact = ArtifactRef::skill(name.to_string());
    artifacts
        .ensure_no_external_dependents_in(&tx, std::slice::from_ref(&artifact))
        .await
        .map_err(crate::error::AppError::Internal)?;
    let result = skill::Entity::delete_many()
        .filter(skill::Column::Name.eq(name))
        .exec(&tx)
        .await
        .map_err(crate::error::AppError::Database)?;

    if result.rows_affected == 0 {
        return Err(crate::error::AppError::NotFound(format!(
            "Skill '{}' not found",
            name
        )));
    }
    artifacts
        .delete_artifact_in(&tx, &artifact)
        .await
        .map_err(crate::error::AppError::Internal)?;
    tx.commit()
        .await
        .map_err(crate::error::AppError::Database)?;

    let (status, catalog_status) = reload_active_skills(skills, "delete", name.to_string()).await;

    Ok((
        status,
        DeleteSkillResponse {
            persisted: true,
            catalog_status,
            success: true,
        },
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/skills/match",
    tag = "skills",
    security(("bearer" = [])),
    request_body = MatchRequest,
    responses((status = 200, description = "Best matching skill, if any", body = MatchSkillResponse))
)]
async fn match_skill(
    State(state): State<AppState>,
    _auth: AuthUser,
    Json(body): Json<MatchRequest>,
) -> Result<Json<MatchSkillResponse>> {
    let result = state
        .modules
        .skills
        .match_skill(&body.intent)
        .await
        .map_err(crate::error::AppError::Internal)?;

    match result {
        Some(m) => Ok(Json(MatchSkillResponse {
            matched: true,
            skill: Some(m.name),
            confidence: Some(m.confidence),
        })),
        None => Ok(Json(MatchSkillResponse {
            matched: false,
            skill: None,
            confidence: None,
        })),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        // Fixed-path routes must come before parameterized routes
        .route("/skills/match", post(match_skill))
        .route("/skills", get(list_skills).post(create_skill))
        .route(
            "/skills/{name}",
            get(get_skill).put(update_skill).delete(delete_skill),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use tokio::sync::Notify;

    use crate::module::lifecycle::{ModuleHealth, ModuleLifecycle};
    use crate::providers::adapter::{
        PluginSkillDefinition, SkillInfo, SkillMatch, SkillProvider, SkillResolution,
    };

    #[derive(Default)]
    struct RecordingSkillProvider {
        reloads: AtomicUsize,
        fail_reload: bool,
        reload_started: Option<Arc<Notify>>,
        reload_release: Option<Arc<Notify>>,
        reload_completed: Option<Arc<Notify>>,
    }

    impl RecordingSkillProvider {
        fn reload_count(&self) -> usize {
            self.reloads.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl ModuleLifecycle for RecordingSkillProvider {
        fn name(&self) -> &'static str {
            "recording_skills"
        }

        async fn health_check(&self) -> ModuleHealth {
            ModuleHealth::Healthy
        }
    }

    #[async_trait]
    impl SkillProvider for RecordingSkillProvider {
        async fn match_skill(&self, _intent: &str) -> anyhow::Result<Option<SkillMatch>> {
            Ok(None)
        }

        async fn resolve(&self, skill: &SkillMatch) -> anyhow::Result<SkillResolution> {
            Ok(SkillResolution {
                skill_name: skill.name.clone(),
                system_prompt: None,
                preferred_tools: Vec::new(),
                cacheable: false,
            })
        }

        async fn list_skills(&self) -> anyhow::Result<Vec<SkillInfo>> {
            Ok(Vec::new())
        }

        async fn reload(&self) -> anyhow::Result<()> {
            self.reloads.fetch_add(1, Ordering::SeqCst);
            if let Some(started) = &self.reload_started {
                started.notify_one();
            }
            if let Some(release) = &self.reload_release {
                release.notified().await;
            }
            if self.fail_reload {
                anyhow::bail!("reload failed");
            }
            if let Some(completed) = &self.reload_completed {
                completed.notify_one();
            }
            Ok(())
        }

        async fn register_plugin_skill(
            &self,
            _plugin_name: &str,
            _skill: PluginSkillDefinition,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        async fn unregister_plugin_skills(&self, _plugin_name: &str) -> anyhow::Result<u64> {
            Ok(0)
        }
    }

    #[test]
    fn create_skill_request_accepts_preferred_tools() {
        let request: CreateSkillRequest = serde_json::from_value(serde_json::json!({
            "name": "weather",
            "display_name": "Weather",
            "description": null,
            "category": "information",
            "intent_patterns": ["weather"],
            "preferred_tools": ["sensor_read"],
            "prompt_template": null
        }))
        .expect("preferred_tools request should parse");

        assert_eq!(request.preferred_tools, vec!["sensor_read"]);
    }

    #[test]
    fn create_skill_request_rejects_legacy_tools_field() {
        let result: std::result::Result<CreateSkillRequest, _> =
            serde_json::from_value(serde_json::json!({
                "name": "weather",
                "display_name": "Weather",
                "description": null,
                "category": "information",
                "intent_patterns": ["weather"],
                "tools": ["sensor_read"],
                "prompt_template": null
            }));

        let err = result.err().expect("legacy tools field should be rejected");
        assert!(err.to_string().contains("unknown field `tools`"));
    }

    #[test]
    fn update_skill_request_rejects_legacy_tools_field() {
        let result: std::result::Result<UpdateSkillRequest, _> =
            serde_json::from_value(serde_json::json!({
                "tools": ["sensor_read"]
            }));

        let err = result.err().expect("legacy tools field should be rejected");
        assert!(err.to_string().contains("unknown field `tools`"));
    }

    #[tokio::test]
    async fn skill_mutation_reload_helper_reloads_active_skill_catalog() {
        let skills = Arc::new(RecordingSkillProvider::default());

        let (status, catalog_status) =
            reload_active_skills(skills.clone(), "test", "weather".to_string()).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(catalog_status, CatalogStatus::Active);
        assert_eq!(skills.reload_count(), 1);
    }

    #[tokio::test]
    async fn skill_mutation_reload_helper_reports_persisted_pending_on_reload_failure() {
        let skills = Arc::new(RecordingSkillProvider {
            reloads: AtomicUsize::new(0),
            fail_reload: true,
            reload_started: None,
            reload_release: None,
            reload_completed: None,
        });

        let (status, catalog_status) =
            reload_active_skills(skills.clone(), "test", "weather".to_string()).await;

        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(catalog_status, CatalogStatus::Pending);
        assert_eq!(skills.reload_count(), 1);
    }

    #[tokio::test]
    async fn skill_catalog_reload_continues_after_waiting_caller_is_aborted() {
        let reload_started = Arc::new(Notify::new());
        let reload_release = Arc::new(Notify::new());
        let reload_completed = Arc::new(Notify::new());
        let skills = Arc::new(RecordingSkillProvider {
            reloads: AtomicUsize::new(0),
            fail_reload: false,
            reload_started: Some(reload_started.clone()),
            reload_release: Some(reload_release.clone()),
            reload_completed: Some(reload_completed.clone()),
        });

        let waiting_caller = tokio::spawn(reload_active_skills(
            skills.clone(),
            "test",
            "weather".to_string(),
        ));
        tokio::time::timeout(Duration::from_secs(1), reload_started.notified())
            .await
            .expect("reload task should start");

        waiting_caller.abort();
        assert!(
            waiting_caller
                .await
                .expect_err("waiting caller should be aborted")
                .is_cancelled()
        );

        reload_release.notify_one();
        tokio::time::timeout(Duration::from_secs(1), reload_completed.notified())
            .await
            .expect("owned reload task should complete after caller cancellation");
        assert_eq!(skills.reload_count(), 1);
    }

    #[tokio::test]
    async fn skill_catalog_reload_timeout_returns_pending_without_aborting_task() {
        let reload_release = Arc::new(Notify::new());
        let reload_completed = Arc::new(Notify::new());
        let skills = Arc::new(RecordingSkillProvider {
            reloads: AtomicUsize::new(0),
            fail_reload: false,
            reload_started: None,
            reload_release: Some(reload_release.clone()),
            reload_completed: Some(reload_completed.clone()),
        });

        let (status, catalog_status) = reload_active_skills_with_timeout(
            skills.clone(),
            "test",
            "weather".to_string(),
            Duration::from_millis(10),
        )
        .await;

        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(catalog_status, CatalogStatus::Pending);
        reload_release.notify_one();
        tokio::time::timeout(Duration::from_secs(1), reload_completed.notified())
            .await
            .expect("timed-out reload task should continue in the background");
        assert_eq!(skills.reload_count(), 1);
    }
}
