use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, Set,
};
use tokio::sync::RwLock;
use uuid::Uuid;

use super::{ConversationEventEntry, ConversationStore};
use crate::entity::{chat_message, chat_session, conversation_event};
use crate::modules::platform::lifecycle::{ModuleHealth, ModuleLifecycle};
use crate::providers::adapter::ChatMessage;

#[cfg(test)]
mod tests;

pub struct ConversationService {
    db: Option<DatabaseConnection>,
    // In-memory tracker for the active session ID per channel_id + user_id.
    active_sessions: Arc<RwLock<HashMap<String, Uuid>>>,
}

impl ConversationService {
    pub fn new() -> Self {
        Self {
            db: None,
            active_sessions: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn with_database(db: DatabaseConnection) -> Self {
        Self {
            db: Some(db),
            ..Self::new()
        }
    }

    fn db(&self) -> anyhow::Result<&DatabaseConnection> {
        self.db
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("ConversationService not initialized"))
    }

    /// Insert the user source and advance the thread together. A repeated request
    /// cannot append a second source, even when handled by a different server.
    pub(crate) async fn try_insert_source(
        db: &DatabaseConnection,
        owner: Uuid,
        session: Uuid,
        id: Uuid,
        content: &str,
        received_at: chrono::DateTime<chrono::Utc>,
        epochs: crate::modules::memory::source::SourceEpochs,
        web: Option<(
            Uuid,
            &str,
            &[crate::media::HistoryPart],
            &crate::media::Access,
        )>,
    ) -> anyhow::Result<bool> {
        use sea_orm::{ConnectionTrait, DatabaseBackend, Statement, TransactionTrait};
        anyhow::ensure!(
            epochs.privacy_epoch >= 0 && epochs.relationship_epoch >= 0,
            "invalid source epochs"
        );
        let parts = web
            .map(|(_, _, parts, _)| serde_json::to_value(parts))
            .transpose()?;
        let tx = db.begin().await?;
        let inserted = tx
            .execute(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "INSERT INTO chat_messages(id,session_id,user_id,role,content,created_at,
                source_received_at,source_privacy_epoch,source_relationship_epoch,
                client_request_id,parts_digest,parts,has_media)
             SELECT $1,$2,$3,'user',$4,clock_timestamp(),$5,$6,$7,$8,$9,$10,$11
             FROM chat_sessions WHERE id=$2 AND creator_id=$3
               AND ($8::uuid IS NULL OR channel_id='web')
             FOR NO KEY UPDATE
             ON CONFLICT (session_id,user_id,client_request_id) DO NOTHING",
                [
                    id.into(),
                    session.into(),
                    owner.to_string().into(),
                    content.into(),
                    received_at.into(),
                    epochs.privacy_epoch.into(),
                    epochs.relationship_epoch.into(),
                    web.map(|(id, _, _, _)| id).into(),
                    web.map(|(_, digest, _, _)| digest).into(),
                    parts.into(),
                    web.is_some_and(|(_, _, parts, _)| {
                        parts
                            .iter()
                            .any(|part| !matches!(part, crate::media::HistoryPart::Text { .. }))
                    })
                    .into(),
                ],
            ))
            .await?
            .rows_affected()
            == 1;
        if inserted {
            if let Some((_, _, parts, access)) = web {
                access.associate(&tx, id, parts).await?;
            }
            tx.execute(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "UPDATE chat_sessions SET updated_at=clock_timestamp() WHERE id=$1",
                [session.into()],
            ))
            .await?;
        }
        tx.commit().await?;
        Ok(inserted)
    }

    fn session_key(channel_id: &str, user_id: &str) -> String {
        format!("{channel_id}\u{1f}{user_id}")
    }
}

#[async_trait]
impl ModuleLifecycle for ConversationService {
    fn name(&self) -> &'static str {
        "database_conversation"
    }

    async fn init(&mut self) -> anyhow::Result<()> {
        self.db()?;
        tracing::info!("ConversationService initialized");
        Ok(())
    }

    async fn health_check(&self) -> ModuleHealth {
        if let Some(db) = &self.db {
            if db.ping().await.is_ok() {
                return ModuleHealth::Healthy;
            }
        }
        ModuleHealth::Unhealthy("database connection failed".into())
    }
}

#[async_trait]
impl ConversationStore for ConversationService {
    async fn get_or_create_active_session(
        &self,
        channel_id: &str,
        user_id: &str,
    ) -> anyhow::Result<Uuid> {
        let key = Self::session_key(channel_id, user_id);

        // 1. Check in-memory map
        {
            let map = self.active_sessions.read().await;
            if let Some(session_id) = map.get(&key) {
                return Ok(*session_id);
            }
        }

        let db = self.db()?;

        // 2. Check latest from database for this channel
        let latest = chat_session::Entity::find()
            .filter(chat_session::Column::ChannelId.eq(channel_id))
            .filter(chat_session::Column::CreatorId.eq(Some(user_id.to_string())))
            .order_by_desc(chat_session::Column::UpdatedAt)
            .one(db)
            .await?;

        if let Some(session) = latest {
            let mut map = self.active_sessions.write().await;
            map.insert(key, session.id);
            return Ok(session.id);
        }

        // 3. Create new if none exists
        let new_id = Uuid::new_v4();
        let session = chat_session::ActiveModel {
            id: Set(new_id),
            channel_id: Set(channel_id.to_string()),
            creator_id: Set(Some(user_id.to_string())),
            name: Set(Some("New Chat".to_string())),
            created_at: Set(chrono::Utc::now().into()),
            updated_at: Set(chrono::Utc::now().into()),
        };
        session.insert(db).await?;

        let mut map = self.active_sessions.write().await;
        map.insert(key, new_id);

        Ok(new_id)
    }

    async fn create_session(&self, channel_id: &str, user_id: &str) -> anyhow::Result<Uuid> {
        let db = self.db()?;
        let new_id = Uuid::new_v4();
        let session = chat_session::ActiveModel {
            id: Set(new_id),
            channel_id: Set(channel_id.to_string()),
            creator_id: Set(Some(user_id.to_string())),
            name: Set(Some("New Chat".to_string())),
            created_at: Set(chrono::Utc::now().into()),
            updated_at: Set(chrono::Utc::now().into()),
        };
        session.insert(db).await?;
        Ok(new_id)
    }

    async fn list_sessions(
        &self,
        channel_id: &str,
        user_id: &str,
    ) -> anyhow::Result<Vec<(Uuid, Option<String>, chrono::DateTime<chrono::Utc>)>> {
        let db = self.db()?;
        let sessions = chat_session::Entity::find()
            .filter(chat_session::Column::ChannelId.eq(channel_id))
            .filter(chat_session::Column::CreatorId.eq(Some(user_id.to_string())))
            .order_by_desc(chat_session::Column::UpdatedAt)
            .all(db)
            .await?;

        Ok(sessions
            .into_iter()
            .map(|s| (s.id, s.name, s.updated_at.into()))
            .collect())
    }

    async fn set_active_session(
        &self,
        channel_id: &str,
        user_id: &str,
        session_id: Uuid,
    ) -> anyhow::Result<()> {
        let db = self.db()?;
        // Validate session exists on the channel
        let exists = chat_session::Entity::find_by_id(session_id)
            .filter(chat_session::Column::ChannelId.eq(channel_id))
            .filter(chat_session::Column::CreatorId.eq(Some(user_id.to_string())))
            .one(db)
            .await?
            .is_some();

        if !exists {
            anyhow::bail!("Session {} not found on this channel", session_id);
        }

        let key = Self::session_key(channel_id, user_id);
        let mut map = self.active_sessions.write().await;
        map.insert(key, session_id);

        Ok(())
    }

    async fn get_history(&self, session_id: Uuid, limit: u64) -> anyhow::Result<Vec<ChatMessage>> {
        let db = self.db()?;
        let messages = chat_message::Entity::find()
            .filter(chat_message::Column::SessionId.eq(session_id))
            .order_by_asc(chat_message::Column::CreatedAt)
            .all(db)
            .await?;

        // Take last N
        let start = if messages.len() > limit as usize {
            messages.len() - limit as usize
        } else {
            0
        };

        Ok(messages[start..]
            .iter()
            .map(|m| ChatMessage {
                role: m.role.clone(),
                content: m.content.clone(),
                user_id: m.user_id.clone(),
                ..ChatMessage::default()
            })
            .collect())
    }

    async fn append_message(&self, session_id: Uuid, message: ChatMessage) -> anyhow::Result<()> {
        use sea_orm::TransactionTrait;
        let tx = self.db()?.begin().await?;

        // Insert message
        let msg = chat_message::ActiveModel {
            id: Set(Uuid::new_v4()),
            session_id: Set(session_id),
            user_id: Set(message.user_id),
            role: Set(message.role),
            content: Set(message.content),
            created_at: Set(chrono::Utc::now().into()),
        };
        msg.insert(&tx).await?;

        // We must load it first to update just updated_at safely, or we can use update_many
        chat_session::Entity::update_many()
            .col_expr(
                chat_session::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(sea_orm::Value::ChronoDateTimeUtc(Some(Box::new(
                    chrono::Utc::now(),
                )))),
            )
            .filter(chat_session::Column::Id.eq(session_id))
            .exec(&tx)
            .await?;

        tx.commit().await?;
        Ok(())
    }

    async fn append_sourced_message(
        &self,
        user_id: Uuid,
        session_id: Uuid,
        message: ChatMessage,
        received_at: chrono::DateTime<chrono::Utc>,
        source_privacy_epoch: i64,
        source_relationship_epoch: i64,
    ) -> anyhow::Result<Uuid> {
        anyhow::ensure!(
            message.role == "user",
            "only user input can be a memory source"
        );
        let id = Uuid::new_v4();
        let inserted = Self::try_insert_source(
            self.db()?,
            user_id,
            session_id,
            id,
            &message.content,
            received_at,
            crate::modules::memory::source::SourceEpochs {
                privacy_epoch: source_privacy_epoch,
                relationship_epoch: source_relationship_epoch,
            },
            None,
        )
        .await?;
        anyhow::ensure!(
            inserted,
            "conversation session is not owned by this account"
        );
        Ok(id)
    }

    async fn append_voice_source(&self, source: super::VoiceSource<'_>) -> anyhow::Result<Uuid> {
        use crate::media::HistoryPart;
        use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
        let mut parts = Vec::new();
        if source.facts.is_some() {
            parts.push(HistoryPart::Audio {
                media_id: source.request,
                mime_type: "audio/wav".into(),
                available: false,
                derived: false,
                start_ms: None,
                end_ms: None,
            });
        }
        if !source.text.is_empty() {
            parts.push(HistoryPart::Text {
                text: source.text.to_owned(),
            });
        }
        // Never insert device bytes into the Web media store. A duplicate
        // admission cannot turn the same capture into a second model action.
        let result = self.db()?.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            "WITH written AS (
                INSERT INTO chat_messages(id,session_id,user_id,role,content,source_received_at,
                    source_privacy_epoch,source_relationship_epoch,parts,has_media,audio_facts)
                SELECT $1,s.id,s.creator_id,'user',$4,$5,$6,$7,$8,$11,$9
                FROM chat_sessions s JOIN users u ON u.id=$3 AND u.status='active'
                JOIN memory_privacy_state p ON p.user_id=u.id AND p.privacy_epoch=$6
                JOIN relationship_authority r ON r.owner_id=u.id AND r.relationship_epoch=$7
                WHERE s.id=$2 AND s.creator_id=u.id::text AND s.channel_id=$10
                FOR SHARE OF p,r,u ON CONFLICT(id) DO NOTHING RETURNING session_id
            ) UPDATE chat_sessions SET updated_at=clock_timestamp() FROM written WHERE id=written.session_id",
            [source.request.into(),source.session.into(),source.owner.into(),source.text.into(),
             source.received.into(),source.privacy.into(),source.relationship.into(),serde_json::to_value(parts)?.into(),
             source.facts.cloned().into(),source.channel.into(),source.facts.is_some().into()]
        )).await?;
        anyhow::ensure!(
            result.rows_affected() == 1,
            "voice source unavailable or already admitted"
        );
        Ok(source.request)
    }

    async fn append_event(
        &self,
        session_id: Uuid,
        event: ConversationEventEntry,
    ) -> anyhow::Result<()> {
        let db = self.db()?;
        let event = conversation_event::ActiveModel {
            id: Set(Uuid::new_v4()),
            session_id: Set(session_id),
            turn_id: Set(event.turn_id),
            sequence: Set(event.sequence),
            event_type: Set(event.event_type),
            actor: Set(event.actor),
            summary: Set(event.summary),
            payload: Set(event.payload),
            created_at: Set(chrono::Utc::now().into()),
        };
        event.insert(db).await?;
        Ok(())
    }
}
