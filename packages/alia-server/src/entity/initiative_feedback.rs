use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "initiative_feedback")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub user_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub feedback_id: String,
    pub idempotency_key: String,
    pub request_fingerprint: String,
    pub cognitive_event_seq: i64,
    pub kind: String,
    pub estimate_id: String,
    pub episode_id: String,
    pub estimate_fingerprint: String,
    pub decision_id: Option<String>,
    #[sea_orm(column_type = "JsonBinary")]
    pub affected_sources: Json,
    pub reliability_delta: f32,
    pub reliability_expires_at: DateTimeWithTimeZone,
    pub trust_delta: f32,
    #[sea_orm(column_type = "JsonBinary")]
    pub payload: Json,
    pub recorded_at: DateTimeWithTimeZone,
    pub created_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
