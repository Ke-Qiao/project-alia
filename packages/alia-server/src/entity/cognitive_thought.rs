use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "cognitive_thoughts")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub user_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub thought_id: String,
    pub episode_id: Option<String>,
    pub kind: String,
    pub fact_status: String,
    pub status: String,
    pub content: String,
    pub confidence: f32,
    pub expression_motivation: f32,
    pub novelty: f32,
    pub urgency: f32,
    pub source_event_seq: i64,
    pub state_version: i64,
    #[sea_orm(column_type = "JsonBinary")]
    pub snapshot: Json,
    pub created_at: DateTimeWithTimeZone,
    pub expires_at: DateTimeWithTimeZone,
    pub expressed_at: Option<DateTimeWithTimeZone>,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
