use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "initiative_opening_generations")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub generation_id: Uuid,
    pub user_id: Uuid,
    pub source_event_seq: i64,
    pub decision_id: String,
    pub status: String,
    pub failure_code: Option<String>,
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub normalized_generation: Option<Json>,
    pub schema_version: String,
    pub prompt_version: String,
    pub profile_id: String,
    pub provider_id: Option<String>,
    pub model_version: Option<String>,
    pub generator_version: String,
    pub latency_ms: Option<i64>,
    #[sea_orm(column_type = "JsonBinary")]
    pub request_snapshot: Json,
    pub request_fingerprint: String,
    #[sea_orm(column_type = "JsonBinary")]
    pub allowed_grounding_refs: Json,
    pub started_at: DateTimeWithTimeZone,
    pub completed_at: Option<DateTimeWithTimeZone>,
    pub created_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
