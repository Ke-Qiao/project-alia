use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "initiative_deliveries")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub delivery_id: Uuid,
    pub user_id: Uuid,
    pub source_event_seq: i64,
    pub decision_id: String,
    pub generation_id: Option<Uuid>,
    pub episode_id: String,
    pub action: String,
    pub delivery_kind: String,
    pub observation_provenance: String,
    pub channel: String,
    pub status: String,
    pub conversation_id: Uuid,
    pub message_id: Uuid,
    pub conversation_event_id: Uuid,
    pub turn_id: Uuid,
    pub content_fingerprint: String,
    pub accepted_at: DateTimeWithTimeZone,
    pub completed_at: DateTimeWithTimeZone,
    pub created_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
