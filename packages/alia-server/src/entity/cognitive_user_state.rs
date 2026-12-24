use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "cognitive_user_state")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub user_id: Uuid,
    pub version: i64,
    pub last_processed_event_seq: i64,
    #[sea_orm(column_type = "JsonBinary")]
    pub runtime_snapshot: Json,
    #[sea_orm(column_type = "JsonBinary")]
    pub affect_state: Json,
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub latest_user_affect_estimate: Option<Json>,
    pub relationship_trust: f32,
    pub config_version: String,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
