use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "initiative_decisions")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub user_id: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub source_event_seq: i64,
    pub decision_id: String,
    pub generation_id: Option<Uuid>,
    pub candidate_set_id: String,
    pub estimate_id: Option<String>,
    pub estimate_fingerprint: Option<String>,
    pub episode_id: Option<String>,
    pub thought_id: Option<String>,
    pub chosen_action: String,
    pub outcome: String,
    pub reason: String,
    pub reason_code: String,
    pub confidence: f32,
    pub utility: f32,
    pub low_intensity: bool,
    #[sea_orm(column_type = "JsonBinary")]
    pub score_snapshot: Json,
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub estimate_snapshot: Option<Json>,
    #[sea_orm(column_type = "JsonBinary")]
    pub affect_snapshot: Json,
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub thought_snapshot: Option<Json>,
    #[sea_orm(column_type = "JsonBinary")]
    pub context_snapshot: Json,
    #[sea_orm(column_type = "JsonBinary")]
    pub candidates_snapshot: Json,
    #[sea_orm(column_type = "JsonBinary")]
    pub decision_snapshot: Json,
    pub delivery_attempted: bool,
    pub delivery_status: String,
    pub state_version: i64,
    pub config_version: String,
    pub evaluator_version: String,
    pub model_version: Option<String>,
    pub prompt_version: Option<String>,
    pub evaluated_at: DateTimeWithTimeZone,
    pub created_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
