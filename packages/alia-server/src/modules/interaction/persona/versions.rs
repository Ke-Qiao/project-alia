//! Published persona snapshots shared by HTTP selection and the conversation runtime.
use chrono::{DateTime, Utc};
use sea_orm::{ConnectionTrait, DbBackend, DbErr, FromQueryResult, Statement, Value};
use uuid::Uuid;

use crate::entity::persona;

#[derive(FromQueryResult)]
pub(crate) struct PublishedVersion {
    pub id: Uuid,
    pub persona_id: Uuid,
    pub version: i32,
    pub visibility: String,
    pub published_at: DateTime<Utc>,
    pub published_by: Option<Uuid>,
    pub change_note: Option<String>,
    pub example: Option<String>,
    snapshot: serde_json::Value,
}

impl PublishedVersion {
    pub fn persona(&self) -> Result<persona::Model, DbErr> {
        serde_json::from_value(self.snapshot.clone()).map_err(|e| DbErr::Json(e.to_string()))
    }
}

pub(crate) fn sql(query: &str, values: impl IntoIterator<Item = Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, query, values)
}

pub(crate) async fn active_version(
    db: &impl ConnectionTrait,
    account: Uuid,
) -> Result<Option<PublishedVersion>, DbErr> {
    PublishedVersion::find_by_statement(sql(
        "SELECT * FROM active_persona_version($1)",
        [account.into()],
    ))
    .one(db)
    .await
}

pub(crate) async fn visible_versions(
    db: &impl ConnectionTrait,
    account: Uuid,
    persona_id: Option<Uuid>,
) -> Result<Vec<PublishedVersion>, DbErr> {
    PublishedVersion::find_by_statement(sql(
        "SELECT v.* FROM visible_persona_versions($1) v JOIN personas p ON p.id=v.persona_id
         WHERE ($2::uuid IS NULL OR p.id=$2) ORDER BY p.sort_order,p.created_at,p.id,v.version DESC",
        [account.into(), persona_id.into()],
    ))
    .all(db)
    .await
}

/// Call inside the same transaction that inserts or locks and updates the parent persona.
pub(crate) async fn append_version(
    db: &impl ConnectionTrait,
    persona_id: Uuid,
    author: Uuid,
    visibility: Option<&str>,
    example: Option<&str>,
    note: Option<&str>,
) -> Result<PublishedVersion, DbErr> {
    PublishedVersion::find_by_statement(sql(
        "INSERT INTO persona_versions (persona_id,version,visibility,snapshot,example,change_note,published_by)
         SELECT p.id, coalesce(last.version,0)+1, coalesce($3,last.visibility,'all'), to_jsonb(p),
             CASE WHEN $3::text IS NULL THEN last.example ELSE $4 END,$5,$2
         FROM personas p LEFT JOIN LATERAL
             (SELECT * FROM persona_versions WHERE persona_id=p.id ORDER BY version DESC LIMIT 1) last ON TRUE
         WHERE p.id=$1 RETURNING *",
        [persona_id.into(), author.into(), visibility.into(), example.into(), note.into()],
    ))
    .one(db)
    .await?.ok_or_else(|| DbErr::RecordNotFound("persona".into()))
}
