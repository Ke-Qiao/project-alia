use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "cognitive_events")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub user_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub event_seq: i64,
    pub event_id: String,
    pub idempotency_key: String,
    pub request_fingerprint: String,
    pub session_id: Option<Uuid>,
    pub turn_id: Option<Uuid>,
    pub channel_id: Option<String>,
    pub kind: String,
    pub actor: String,
    pub origin: String,
    pub source_id: Option<String>,
    pub occurred_at: DateTimeWithTimeZone,
    pub received_at: DateTimeWithTimeZone,
    pub confidence: f32,
    #[sea_orm(column_type = "JsonBinary")]
    pub payload: Json,
    #[sea_orm(column_type = "JsonBinary")]
    pub evidence_refs: Json,
    #[sea_orm(column_type = "JsonBinary")]
    pub initiative_context: Json,
    pub config_version: String,
    pub rule_visible: bool,
    pub status: String,
    pub rejection_reason: Option<String>,
    pub created_at: DateTimeWithTimeZone,
    pub processed_at: Option<DateTimeWithTimeZone>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
