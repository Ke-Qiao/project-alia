use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "initiative_candidates")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub user_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub source_event_seq: i64,
    pub candidate_set_id: String,
    pub dedupe_key: String,
    pub estimate_id: Option<String>,
    pub episode_id: Option<String>,
    pub thought_id: Option<String>,
    pub status: String,
    #[sea_orm(column_type = "JsonBinary")]
    pub candidates: Json,
    #[sea_orm(column_type = "JsonBinary")]
    pub context_snapshot: Json,
    pub lease_owner: String,
    pub lease_acquired_at: DateTimeWithTimeZone,
    pub lease_until: DateTimeWithTimeZone,
    pub expires_at: Option<DateTimeWithTimeZone>,
    pub config_version: String,
    pub created_at: DateTimeWithTimeZone,
    pub decided_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
