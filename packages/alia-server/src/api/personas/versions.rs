//! Private drafts and immutable published persona versions.
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post, put},
};
use chrono::{DateTime, Utc};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, EntityTrait, FromQueryResult, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::modules::interaction::persona::{
    DEFAULT_SYSTEM_PROMPT,
    versions::{PublishedVersion, active_version, append_version, sql, visible_versions},
};
use crate::{
    auth::AuthUser,
    entity::persona,
    error::{AppError, Result},
    state::AppState,
};

const EXAMPLE_QUESTION: &str = "今天要改报告，也要整理项目，我该先做什么？";

#[derive(Clone, Deserialize, Serialize, ToSchema)]
pub struct PersonaDraftFields {
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub guidance: String,
    #[serde(default)]
    pub example: String,
    #[serde(default)]
    pub greeting: String,
    #[serde(default)]
    pub voice: String,
}

#[derive(Deserialize, ToSchema)]
pub struct SavePersonaDraft {
    pub base_version_id: Option<Uuid>,
    pub fields: PersonaDraftFields,
}

#[derive(Serialize, ToSchema)]
pub struct PersonaDraftInfo {
    pub id: Uuid,
    pub base_version_id: Option<Uuid>,
    pub fields: PersonaDraftFields,
}

#[derive(FromQueryResult)]
struct DraftRow {
    id: Uuid,
    base_version_id: Option<Uuid>,
    fields: serde_json::Value,
    published_version_id: Option<Uuid>,
}

impl DraftRow {
    fn info(self) -> Result<PersonaDraftInfo> {
        Ok(PersonaDraftInfo {
            id: self.id,
            base_version_id: self.base_version_id,
            fields: serde_json::from_value(self.fields).map_err(anyhow::Error::from)?,
        })
    }
}

#[derive(Serialize, ToSchema)]
pub struct PersonaVersionInfo {
    pub id: Uuid,
    pub persona_id: Uuid,
    pub version: i32,
    pub fields: PersonaDraftFields,
    pub example: Option<String>,
    pub visibility: String,
    pub published_at: DateTime<Utc>,
    pub published_by: Option<Uuid>,
    pub change_note: Option<String>,
}

impl PersonaVersionInfo {
    fn from_version(row: PublishedVersion) -> Result<Self> {
        let base = row.persona()?;
        Ok(Self {
            id: row.id,
            persona_id: row.persona_id,
            version: row.version,
            visibility: row.visibility,
            published_at: row.published_at,
            published_by: row.published_by,
            change_note: row.change_note,
            fields: PersonaDraftFields {
                name: base.display_name,
                summary: base.description.unwrap_or_default(),
                guidance: base.behavior_guidelines.unwrap_or_default(),
                example: row.example.clone().unwrap_or_default(),
                greeting: base.greeting.unwrap_or_default(),
                voice: base
                    .voice_config
                    .get("voice")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .into(),
            },
            example: row.example,
        })
    }
}

#[derive(Serialize, ToSchema)]
pub struct PersonaCatalog {
    pub example_question: String,
    pub versions: Vec<PersonaVersionInfo>,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PersonaVisibility {
    All,
    Staff,
}

impl PersonaVisibility {
    fn as_str(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Staff => "staff",
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct PublishPersonaDraft {
    pub visibility: PersonaVisibility,
    pub change_note: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct PersonaPublication {
    pub published: PersonaVersionInfo,
    pub current: Option<PersonaVersionInfo>,
}

fn staff(auth: &AuthUser) -> Result<()> {
    if matches!(auth.role.as_str(), "admin" | "maintainer") {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

fn missing() -> AppError {
    AppError::NotFound("Persona version or private draft unavailable".into())
}

fn validate_fields(fields: &PersonaDraftFields) -> Result<()> {
    if fields.name.trim().is_empty() || fields.name.trim().chars().count() > 100 {
        return Err(AppError::Validation(
            "人格名称须为 1 到 100 个字符。".into(),
        ));
    }
    Ok(())
}

#[utoipa::path(get,path="/api/v1/personas/versions",tag="personas",security(("bearer"=[])),
    responses((status=200,body=PersonaCatalog)))]
async fn get_persona_catalog(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<PersonaCatalog>> {
    let versions = visible_versions(&state.db, auth.id, None)
        .await?
        .into_iter()
        .map(PersonaVersionInfo::from_version)
        .collect::<Result<Vec<_>>>()?;
    Ok(Json(PersonaCatalog {
        versions,
        example_question: EXAMPLE_QUESTION.into(),
    }))
}

#[utoipa::path(get,path="/api/v1/personas/{id}/versions",tag="personas",security(("bearer"=[])),params(("id"=Uuid,Path)),
    responses((status=200,body=Vec<PersonaVersionInfo>),(status=404,description="No visible published versions")))]
async fn list_persona_versions(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<PersonaVersionInfo>>> {
    let versions = visible_versions(&state.db, auth.id, Some(id)).await?;
    if versions.is_empty() {
        return Err(missing());
    }
    Ok(Json(
        versions
            .into_iter()
            .map(PersonaVersionInfo::from_version)
            .collect::<Result<_>>()?,
    ))
}

#[utoipa::path(get,path="/api/v1/personas/drafts",tag="personas",security(("bearer"=[])),
    responses((status=200,body=Vec<PersonaDraftInfo>)))]
async fn list_persona_drafts(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<Vec<PersonaDraftInfo>>> {
    if staff(&auth).is_err() {
        return Ok(Json(Vec::new()));
    }
    let rows = DraftRow::find_by_statement(sql(
        "SELECT * FROM persona_drafts WHERE owner_id=$1 AND published_version_id IS NULL ORDER BY id",
        [auth.id.into()],
    ))
    .all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(DraftRow::info)
            .collect::<Result<_>>()?,
    ))
}

#[utoipa::path(put,path="/api/v1/personas/drafts/{id}",tag="personas",security(("bearer"=[])),params(("id"=Uuid,Path)),
    request_body=SavePersonaDraft, responses((status=200,body=PersonaDraftInfo),(status=403,description="Staff required"),(status=404,description="Unavailable draft or base version")))]
async fn save_persona_draft(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Json(input): Json<SavePersonaDraft>,
) -> Result<Json<PersonaDraftInfo>> {
    staff(&auth)?;
    validate_fields(&input.fields)?;
    if let Some(base) = input.base_version_id {
        if PublishedVersion::find_by_statement(sql(
            "SELECT * FROM visible_persona_versions($1) WHERE id=$2",
            [auth.id.into(), base.into()],
        ))
        .one(&state.db)
        .await?
        .is_none()
        {
            return Err(missing());
        }
    }
    let fields = serde_json::to_value(input.fields).map_err(anyhow::Error::from)?;
    let draft = DraftRow::find_by_statement(sql(
        "INSERT INTO persona_drafts (id,owner_id,base_version_id,fields) VALUES($1,$2,$3,$4)
         ON CONFLICT (id) DO UPDATE SET fields=EXCLUDED.fields
         WHERE persona_drafts.owner_id=EXCLUDED.owner_id AND persona_drafts.published_version_id IS NULL
         AND persona_drafts.base_version_id IS NOT DISTINCT FROM EXCLUDED.base_version_id RETURNING *",
        [id.into(), auth.id.into(), input.base_version_id.into(), fields.into()]
    ))
    .one(&state.db)
    .await?.ok_or_else(missing)?;
    Ok(Json(draft.info()?))
}

fn optional(value: &str) -> Option<String> {
    if value.trim().is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

#[utoipa::path(post,path="/api/v1/personas/drafts/{id}/publish",tag="personas",security(("bearer"=[])),params(("id"=Uuid,Path)),
    request_body=PublishPersonaDraft,responses((status=200,body=PersonaPublication),(status=403,description="Staff required"),
    (status=404,description="Unavailable draft"),(status=409,description="A newer version was already published")))]
async fn publish_persona_draft(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<Uuid>,
    Json(input): Json<PublishPersonaDraft>,
) -> Result<Json<PersonaPublication>> {
    staff(&auth)?;
    let tx = state.db.begin().await?;
    let draft = DraftRow::find_by_statement(sql(
        "SELECT * FROM persona_drafts WHERE id=$1 AND owner_id=$2 FOR UPDATE",
        [id.into(), auth.id.into()],
    ))
    .one(&tx)
    .await?
    .ok_or_else(missing)?;
    let published = if let Some(previous) = draft.published_version_id {
        let result = PublishedVersion::find_by_statement(sql(
            "SELECT * FROM visible_persona_versions($1) WHERE id=$2",
            [auth.id.into(), previous.into()],
        ))
        .one(&tx)
        .await?
        .ok_or_else(missing)?;
        if result.visibility != input.visibility.as_str() {
            return Err(AppError::Conflict("草稿已按其他范围发布。".into()));
        }
        result
    } else {
        let draft = draft.info()?;
        validate_fields(&draft.fields)?;
        let fields = draft.fields;
        if fields.guidance.trim().is_empty() {
            return Err(AppError::Validation("发布前请填写行为指引。".into()));
        }
        let mut base = if let Some(base_version) = draft.base_version_id {
            // Serialize different authors targeting one persona. The second read sees the
            // latest committed snapshot after the lock is acquired.
            let locked = tx.query_one(sql(
                "SELECT p.id FROM personas p JOIN visible_persona_versions($1) v ON v.persona_id=p.id
                 WHERE v.id=$2 FOR UPDATE OF p",
                [auth.id.into(), base_version.into()],
            )).await?.ok_or_else(missing)?;
            let persona_id: Uuid = locked.try_get("", "id")?;
            let latest = PublishedVersion::find_by_statement(sql(
                "SELECT * FROM persona_versions WHERE persona_id=$1 ORDER BY version DESC LIMIT 1",
                [persona_id.into()],
            ))
            .one(&tx)
            .await?
            .ok_or_else(missing)?;
            if latest.id != base_version {
                return Err(AppError::Conflict(
                    "已有更新版本。请从最新版建立新草稿。".into(),
                ));
            }
            let model = persona::Entity::find_by_id(persona_id)
                .one(&tx)
                .await?
                .ok_or_else(missing)?;
            persona::ActiveModel::from(model)
        } else {
            let now = Utc::now();
            persona::ActiveModel {
                id: Set(id),
                name: Set(format!("persona-{id}")),
                is_system: Set(false),
                enabled: Set(true),
                sort_order: Set(0),
                system_prompt_template: Set(DEFAULT_SYSTEM_PROMPT.into()),
                personality_traits: Set(serde_json::json!({})),
                voice_config: Set(serde_json::json!({})),
                created_at: Set(now),
                ..Default::default()
            }
        };
        let persona_id = *base.id.as_ref();
        let mut voice = base.voice_config.as_ref().clone();
        // Keep legacy voice profiles intact when this editor did not change the voice field.
        let previous_voice = voice
            .get("voice")
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        if previous_voice != fields.voice.trim() {
            if !voice.is_object() {
                voice = serde_json::json!({});
            }
            if let Some(object) = voice.as_object_mut() {
                if fields.voice.trim().is_empty() {
                    object.remove("voice");
                } else {
                    object.insert("voice".into(), fields.voice.trim().into());
                }
            }
            base.voice_config = Set(voice);
        }
        base.display_name = Set(fields.name.trim().into());
        base.description = Set(optional(&fields.summary));
        base.greeting = Set(optional(&fields.greeting));
        base.behavior_guidelines = Set(Some(fields.guidance));
        base.updated_at = Set(Utc::now());
        if draft.base_version_id.is_some() {
            base.update(&tx).await?;
        } else {
            base.insert(&tx).await?;
        }
        let version = append_version(
            &tx,
            persona_id,
            auth.id,
            Some(input.visibility.as_str()),
            optional(&fields.example).as_deref(),
            input.change_note.as_deref(),
        )
        .await?;
        tx.execute(sql(
            "UPDATE persona_drafts SET published_version_id=$2 WHERE id=$1",
            [id.into(), version.id.into()],
        ))
        .await?;
        version
    };
    let current = active_version(&tx, auth.id)
        .await?
        .map(PersonaVersionInfo::from_version)
        .transpose()?;
    tx.commit().await?;
    Ok(Json(PersonaPublication {
        published: PersonaVersionInfo::from_version(published)?,
        current,
    }))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/personas/versions", get(get_persona_catalog))
        .route("/personas/{id}/versions", get(list_persona_versions))
        .route("/personas/drafts", get(list_persona_drafts))
        .route("/personas/drafts/{id}", put(save_persona_draft))
        .route("/personas/drafts/{id}/publish", post(publish_persona_draft))
}
