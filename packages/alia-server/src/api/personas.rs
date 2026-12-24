pub mod versions;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::entity::{persona, user_active_persona, user_persona_override};
use crate::error::{AppError, Result};
use crate::modules::interaction::persona::versions::{
    PublishedVersion, active_version, append_version, sql, visible_versions,
};
use crate::state::AppState;
use sea_orm::FromQueryResult;

// ========== Response types ==========

#[derive(Serialize, ToSchema)]
pub struct PersonaInfo {
    pub latest_version: i32,
    pub id: Uuid,
    pub name: String,
    pub display_name: String,
    pub description: Option<String>,
    pub is_system: bool,
    pub greeting: Option<String>,
    pub personality_traits: serde_json::Value,
    pub voice_config: serde_json::Value,
    pub behavior_guidelines: Option<String>,
    pub sort_order: i32,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

impl PersonaInfo {
    fn from_snapshot(m: persona::Model, latest_version: i32) -> Self {
        Self {
            latest_version,
            id: m.id,
            name: m.name,
            display_name: m.display_name,
            description: m.description,
            is_system: m.is_system,
            greeting: m.greeting,
            personality_traits: m.personality_traits,
            voice_config: m.voice_config,
            behavior_guidelines: m.behavior_guidelines,
            sort_order: m.sort_order,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct EffectivePersona {
    pub version_id: Uuid,
    pub version: i32,
    pub follows_latest: bool,
    pub fallback: bool,
    pub persona_id: Uuid,
    pub name: String,
    pub display_name: String,
    pub greeting: Option<String>,
    pub personality_traits: serde_json::Value,
    pub voice_config: serde_json::Value,
    pub behavior_guidelines: Option<String>,
    pub has_overrides: bool,
}

// ========== Request types ==========

#[derive(Deserialize)]
pub struct CreatePersonaRequest {
    pub name: String,
    pub display_name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub system_prompt_template: String,
    #[serde(default = "default_traits")]
    pub personality_traits: serde_json::Value,
    #[serde(default = "default_voice")]
    pub voice_config: serde_json::Value,
    #[serde(default)]
    pub greeting: Option<String>,
    #[serde(default)]
    pub behavior_guidelines: Option<String>,
    #[serde(default)]
    pub sort_order: i32,
}

fn default_traits() -> serde_json::Value {
    serde_json::json!({})
}

fn default_voice() -> serde_json::Value {
    serde_json::json!({})
}

#[derive(Deserialize)]
pub struct UpdatePersonaRequest {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub system_prompt_template: Option<String>,
    #[serde(default)]
    pub personality_traits: Option<serde_json::Value>,
    #[serde(default)]
    pub voice_config: Option<serde_json::Value>,
    #[serde(default)]
    pub greeting: Option<String>,
    #[serde(default)]
    pub behavior_guidelines: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub sort_order: Option<i32>,
}

#[derive(Deserialize, ToSchema)]
pub struct UserOverrideRequest {
    pub version_id: Option<Uuid>,
    pub version: Option<i32>,
    #[serde(default)]
    pub persona_id: Option<Uuid>,
    #[serde(default)]
    pub greeting: Option<String>,
    #[serde(default)]
    pub behavior_guidelines: Option<String>,
    #[serde(default)]
    pub personality_traits: Option<serde_json::Value>,
    #[serde(default)]
    pub voice_config: Option<serde_json::Value>,
}

// ========== Handlers ==========

/// GET /personas — list all enabled personas
#[utoipa::path(get, path = "/api/v1/personas", tag = "personas", security(("bearer" = [])),
    responses((status = 200, body = Vec<PersonaInfo>), (status = 401, description = "Authentication required")))]
async fn list_personas(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<PersonaInfo>>> {
    let mut rows = visible_versions(&state.db, auth.id, None).await?;
    rows.dedup_by_key(|v| v.persona_id);
    let results = rows
        .into_iter()
        .map(|v| Ok(PersonaInfo::from_snapshot(v.persona()?, v.version)))
        .collect::<Result<_>>()?;
    Ok(Json(results))
}

#[utoipa::path(get,path="/api/v1/personas/{id}",tag="personas",security(("bearer"=[])),params(("id"=Uuid,Path)),
    responses((status=200,body=PersonaInfo),(status=404,description="Unavailable persona")))]
async fn get_persona(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<PersonaInfo>> {
    let row = visible_versions(&state.db, auth.id, Some(id))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| AppError::NotFound("Persona not found".into()))?;
    Ok(Json(PersonaInfo::from_snapshot(
        row.persona()?,
        row.version,
    )))
}

/// POST /personas — create persona (admin only)
async fn create_persona(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<CreatePersonaRequest>,
) -> Result<Json<PersonaInfo>> {
    if !auth.is_admin() {
        return Err(AppError::Forbidden);
    }

    if body.name.is_empty() || body.display_name.is_empty() {
        return Err(AppError::Validation(
            "name and display_name are required".into(),
        ));
    }

    let now = chrono::Utc::now();
    let model = persona::ActiveModel {
        id: Set(Uuid::new_v4()),
        name: Set(body.name),
        display_name: Set(body.display_name),
        description: Set(body.description),
        system_prompt_template: Set(body.system_prompt_template),
        personality_traits: Set(body.personality_traits),
        voice_config: Set(body.voice_config),
        greeting: Set(body.greeting),
        behavior_guidelines: Set(body.behavior_guidelines),
        is_system: Set(false),
        enabled: Set(true),
        sort_order: Set(body.sort_order),
        created_at: Set(now),
        updated_at: Set(now),
    };

    let tx = state.db.begin().await?;
    let result = model.insert(&tx).await?;
    let version = append_version(&tx, result.id, auth.id, None, None, None).await?;
    tx.commit().await?;
    Ok(Json(PersonaInfo::from_snapshot(result, version.version)))
}

/// PUT /personas/:id — update persona (admin only)
async fn update_persona(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdatePersonaRequest>,
) -> Result<Json<PersonaInfo>> {
    if !auth.is_admin() {
        return Err(AppError::Forbidden);
    }

    let existing = persona::Entity::find_by_id(id)
        .one(&state.db)
        .await
        .map_err(AppError::Database)?
        .ok_or_else(|| AppError::NotFound("Persona not found".into()))?;

    let mut active: persona::ActiveModel = existing.into();
    if let Some(v) = body.display_name {
        active.display_name = Set(v);
    }
    if let Some(v) = body.description {
        active.description = Set(Some(v));
    }
    if let Some(v) = body.system_prompt_template {
        active.system_prompt_template = Set(v);
    }
    if let Some(v) = body.personality_traits {
        active.personality_traits = Set(v);
    }
    if let Some(v) = body.voice_config {
        active.voice_config = Set(v);
    }
    if let Some(v) = body.greeting {
        active.greeting = Set(Some(v));
    }
    if let Some(v) = body.behavior_guidelines {
        active.behavior_guidelines = Set(Some(v));
    }
    if let Some(v) = body.enabled {
        active.enabled = Set(v);
    }
    if let Some(v) = body.sort_order {
        active.sort_order = Set(v);
    }
    active.updated_at = Set(chrono::Utc::now());

    let tx = state.db.begin().await?;
    let result = active.update(&tx).await?;
    let version = append_version(&tx, result.id, auth.id, None, None, None).await?;
    tx.commit().await?;
    Ok(Json(PersonaInfo::from_snapshot(result, version.version)))
}

/// DELETE /personas/:id — delete persona (admin only, cannot delete system personas)
async fn delete_persona(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>> {
    if !auth.is_admin() {
        return Err(AppError::Forbidden);
    }

    let existing = persona::Entity::find_by_id(id)
        .one(&state.db)
        .await
        .map_err(AppError::Database)?
        .ok_or_else(|| AppError::NotFound("Persona not found".into()))?;

    if existing.is_system {
        return Err(AppError::Validation("Cannot delete system personas".into()));
    }

    persona::Entity::delete_by_id(id)
        .exec(&state.db)
        .await
        .map_err(AppError::Database)?;

    Ok(Json(serde_json::json!({"success": true})))
}

/// GET /personas/me — get the user's effective persona (base + overrides merged)
#[utoipa::path(get, path = "/api/v1/personas/me", tag = "personas", security(("bearer" = [])),
    responses((status = 200, body = EffectivePersona), (status = 401, description = "Authentication required"), (status = 404, description = "No enabled persona available")))]
async fn get_my_persona(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<EffectivePersona>> {
    // Find active persona
    let snapshot = active_version(&state.db, auth.id)
        .await?
        .ok_or_else(|| AppError::NotFound("No persona available".into()))?;
    let base = snapshot.persona()?;
    let selected = user_active_persona::Entity::find_by_id(auth.id)
        .one(&state.db)
        .await?;

    // Find user override
    let user_override = user_persona_override::Entity::find()
        .filter(user_persona_override::Column::UserId.eq(auth.id))
        .filter(user_persona_override::Column::PersonaId.eq(base.id))
        .one(&state.db)
        .await
        .map_err(AppError::Database)?;

    let has_overrides = user_override.is_some();

    let effective = EffectivePersona {
        version_id: snapshot.id,
        version: snapshot.version,
        follows_latest: selected
            .as_ref()
            .is_some_and(|s| s.persona_id == base.id && s.version_id.is_none()),
        fallback: selected.as_ref().is_some_and(|s| {
            s.persona_id != base.id || s.version_id.is_some_and(|id| id != snapshot.id)
        }),
        persona_id: base.id,
        name: base.name,
        display_name: base.display_name.clone(),
        greeting: user_override
            .as_ref()
            .and_then(|o| o.greeting.clone())
            .or(base.greeting),
        personality_traits: user_override
            .as_ref()
            .and_then(|o| o.personality_traits.clone())
            .unwrap_or(base.personality_traits),
        voice_config: user_override
            .as_ref()
            .and_then(|o| o.voice_config.clone())
            .unwrap_or(base.voice_config),
        behavior_guidelines: user_override
            .as_ref()
            .and_then(|o| o.behavior_guidelines.clone())
            .or(base.behavior_guidelines),
        has_overrides,
    };

    Ok(Json(effective))
}

/// PATCH /personas/me — set active persona and/or apply user overrides
#[utoipa::path(patch, path = "/api/v1/personas/me", tag = "personas", security(("bearer" = [])),
    request_body = UserOverrideRequest, responses((status = 200, body = EffectivePersona),
    (status = 401, description = "Authentication required"), (status = 404, description = "No enabled persona available")))]
async fn update_my_persona(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<UserOverrideRequest>,
) -> Result<Json<EffectivePersona>> {
    if body.persona_id.is_none() && (body.version_id.is_some() || body.version.is_some()) {
        return Err(AppError::Validation(
            "Specify the persona for the requested version".into(),
        ));
    }
    let tx = state.db.begin().await?;
    if let Some(id) = body.persona_id {
        let found = PublishedVersion::find_by_statement(sql(
            "SELECT * FROM visible_persona_versions($1) WHERE persona_id=$2 AND ($3::uuid IS NULL OR id=$3)
             AND ($4::int IS NULL OR version=$4) ORDER BY version DESC LIMIT 1",
            [auth.id.into(), id.into(), body.version_id.into(), body.version.into()]
        ))
        .one(&tx)
        .await?.ok_or_else(|| AppError::NotFound("Requested persona version unavailable".into()))?;
        let pin = (body.version_id.is_some() || body.version.is_some()).then_some(found.id);
        tx.execute(sql("INSERT INTO user_active_persona (user_id,persona_id,version_id) VALUES ($1,$2,$3)
            ON CONFLICT (user_id) DO UPDATE SET persona_id=EXCLUDED.persona_id,version_id=EXCLUDED.version_id,updated_at=now()",
            [auth.id.into(), id.into(), pin.into()])).await?;
    }
    if body.greeting.is_some()
        || body.behavior_guidelines.is_some()
        || body.personality_traits.is_some()
        || body.voice_config.is_some()
    {
        let active = active_version(&tx, auth.id)
            .await?
            .ok_or_else(|| AppError::NotFound("No persona available".into()))?;
        tx.execute(sql(
            "INSERT INTO user_persona_overrides (user_id,persona_id,greeting,behavior_guidelines,personality_traits,voice_config)
             VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (user_id,persona_id) DO UPDATE SET
             greeting=coalesce(EXCLUDED.greeting,user_persona_overrides.greeting),
             behavior_guidelines=coalesce(EXCLUDED.behavior_guidelines,user_persona_overrides.behavior_guidelines),
             personality_traits=coalesce(EXCLUDED.personality_traits,user_persona_overrides.personality_traits),
             voice_config=coalesce(EXCLUDED.voice_config,user_persona_overrides.voice_config),updated_at=now()",
            [auth.id.into(), active.persona_id.into(), body.greeting.into(), body.behavior_guidelines.into(),
             body.personality_traits.into(), body.voice_config.into()]
        )).await?;
    }
    tx.commit().await?;
    // Re-fetch effective persona
    get_my_persona(State(state), auth).await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(versions::routes())
        .route("/personas", get(list_personas).post(create_persona))
        .route("/personas/me", get(get_my_persona).patch(update_my_persona))
        .route(
            "/personas/{id}",
            get(get_persona).put(update_persona).delete(delete_persona),
        )
}
