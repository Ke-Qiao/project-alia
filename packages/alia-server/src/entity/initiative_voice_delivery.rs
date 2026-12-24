use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "initiative_voice_deliveries")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub voice_delivery_id: Uuid,
    pub delivery_id: Uuid,
    pub user_id: Uuid,
    pub source_event_seq: i64,
    pub generation_id: Uuid,
    pub decision_id: String,
    pub episode_id: String,
    pub action: String,
    pub delivery_kind: String,
    pub observation_provenance: String,
    pub channel: String,
    pub target_channel_id: Option<String>,
    pub status: String,
    pub reason_code: Option<String>,
    pub content_fingerprint: String,
    pub accepted_at: DateTimeWithTimeZone,
    pub attempted_at: Option<DateTimeWithTimeZone>,
    pub completed_at: Option<DateTimeWithTimeZone>,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
