use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "cognitive_event_affect_inferences")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub user_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub event_seq: i64,
    pub status: String,
    #[sea_orm(column_type = "JsonBinary")]
    pub normalized_inference: Option<Json>,
    pub schema_version: String,
    pub prompt_version: String,
    pub profile_id: String,
    pub provider_id: Option<String>,
    pub model_version: Option<String>,
    pub evaluator_version: String,
    pub latency_ms: Option<i64>,
    #[sea_orm(column_type = "JsonBinary")]
    pub context_refs: Json,
    pub context_fingerprint: String,
    pub started_at: DateTimeWithTimeZone,
    pub completed_at: Option<DateTimeWithTimeZone>,
    pub created_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
