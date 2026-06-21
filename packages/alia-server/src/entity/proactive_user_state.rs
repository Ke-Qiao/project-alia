use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Eq, Serialize, Deserialize)]
#[sea_orm(table_name = "proactive_user_state")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub user_id: Uuid,
    pub conversation_id: Option<Uuid>,
    pub daily_budget_date: Option<Date>,
    pub attempts_today: i32,
    pub unread_count: i32,
    pub cooldown_until: Option<DateTimeWithTimeZone>,
    pub last_attempt_id: Option<Uuid>,
    pub last_attempt_at: Option<DateTimeWithTimeZone>,
    pub last_spoken_at: Option<DateTimeWithTimeZone>,
    pub less_often_level: i32,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::chat_session::Entity",
        from = "Column::ConversationId",
        to = "super::chat_session::Column::Id",
        on_update = "NoAction",
        on_delete = "SetNull"
    )]
    ChatSession,
}

impl Related<super::chat_session::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::ChatSession.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
