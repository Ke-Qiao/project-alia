//! Owns the atomic canonical Response/history commit across domain participants.
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{speech::NativeReply, turn::VoiceTurn};
use crate::media::HistoryPart;
use crate::modules::memory::context::ContextBinding;
use crate::providers::adapter::ChatMessage;

pub(super) struct HistoryCommit {
    pub message_id: Uuid,
    pub inserted: bool,
}

/// Keep only the media fact in history. The per-turn WAV and its reservation
/// cannot escape through this representation or be replayed on a later turn.
fn response_content(text: &str, reply: Option<&NativeReply>) -> anyhow::Result<Value> {
    let Some(reply) = reply else {
        anyhow::ensure!(!text.trim().is_empty(), "empty assistant terminal");
        return Ok(json!({"text": text}));
    };
    let mut parts = vec![HistoryPart::Audio {
        media_id: reply.id,
        mime_type: "audio/wav".into(),
        available: false,
        derived: false,
        start_ms: None,
        end_ms: None,
    }];
    if !text.trim().is_empty() {
        parts.push(HistoryPart::Text { text: text.into() });
    }
    let mut content = json!({
        "parts": parts,
        "audio": {
            "source": "native", "media_id": reply.id, "format": "wav_pcm16le",
            "sample_rate_hz": 16_000, "channels": 1, "sample_frames": reply.frames,
        }
    });
    if !text.trim().is_empty() {
        content["text"] = text.into();
    }
    Ok(content)
}

fn check_commit_owner(turn: &VoiceTurn, response_id: Uuid) -> anyhow::Result<()> {
    turn.model()?;
    anyhow::ensure!(
        !turn.token.is_cancelled()
            && turn.response_id.get() == Some(&response_id)
            && turn.output.as_ref().is_none_or(|producer| {
                let output = producer.output();
                output.response_id() == Some(response_id)
                    && output.is_alive()
                    && !output.is_held()
                    && producer.request_id() == turn.id
                    && Some(producer.scope()) == turn.voice_scope
            }),
        "response lost its original output before history commit"
    );
    Ok(())
}

pub struct ResponseCommitter {
    db: DatabaseConnection,
}

impl ResponseCommitter {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// A retry returns the historical message identity without recreating erased history.
    /// Committing a response does not establish device presentation evidence.
    pub async fn commit_response(
        &self,
        user_id: Uuid,
        session_id: Uuid,
        response_id: Uuid,
        message: ChatMessage,
    ) -> anyhow::Result<Uuid> {
        Ok(self
            .commit(user_id, session_id, response_id, message, None)
            .await?
            .message_id)
    }

    pub(super) async fn commit(
        &self,
        user_id: Uuid,
        session_id: Uuid,
        response_id: Uuid,
        message: ChatMessage,
        admission: Option<(&ContextBinding, &VoiceTurn)>,
    ) -> anyhow::Result<HistoryCommit> {
        use sea_orm::{ConnectionTrait, DatabaseBackend, Statement, TransactionTrait};
        anyhow::ensure!(
            message.role == "assistant" && message.user_id.is_none(),
            "canonical response history must be an assistant message"
        );
        let reply = admission.and_then(|(_, turn)| turn.native_reply.get());
        let final_content = response_content(&message.content, reply)?;
        let parts = final_content.get("parts").cloned();
        let audio_facts = final_content.get("audio").cloned();
        let db = &self.db;
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let tx = db.begin().await?;
            if let Some((_, turn)) = admission {
                check_commit_owner(turn, response_id)?;
            }
            let proposed_message_id = Uuid::new_v4();
            let response = crate::modules::delivery::repository::DeliveryRepository::mark_generated_in_transaction(
                &tx,
                user_id,
                response_id,
                proposed_message_id,
                final_content,
            ).await?;
            anyhow::ensure!(response.conversation_id == Some(session_id), "response belongs to a different conversation");
            if let Some((binding, turn)) = admission {
                anyhow::ensure!(
                    turn.id == binding.request_id
                        && response.key.request_id == binding.request_id
                        && response.key.user_id == binding.owner_id
                        && response.context_id == Some(binding.context_id)
                        && response.source_event_id == binding.source_event_id
                        && response.source_privacy_epoch == Some(binding.source_privacy_epoch),
                    "response differs from original input or generation context"
                );
            }
            let id = response.assistant_message_id
                .ok_or_else(|| anyhow::anyhow!("committed response lacks its assistant message identity"))?;
            // A retry observes a historical commit. It must never recreate a
            // message that was erased after that commit, even in another process.
            if id != proposed_message_id {
                tx.commit().await?;
                return Ok(HistoryCommit { message_id: id, inserted: false });
            }
            if let Some((binding, turn)) = admission
                && let Some(live) = &turn.live
                && live.audio_frames() > 0
            {
                // Bind only the delivered turn's observed input fact. Never
                // retain PCM, images, an invented caption, or a replay grant.
                let mut facts = turn.speech.as_ref().and_then(|p| p.input_facts.clone())
                    .ok_or_else(|| anyhow::anyhow!("Live source facts missing"))?;
                facts["sample_frames"] = live.audio_frames().into();
                facts["sample_rate_hz"] = 16_000.into();
                facts["format"] = "pcm_s16le".into();
                facts["channels"] = 1.into();
                let audio = HistoryPart::Audio {
                    media_id: turn.id, mime_type: "audio/pcm;rate=16000".into(),
                    available: false, derived: false, start_ms: None, end_ms: None,
                };
                let updated = tx.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                    "UPDATE chat_messages SET parts=$4,has_media=true,audio_facts=$5
                     WHERE id=$1 AND session_id=$2 AND user_id=$3 AND role='user'
                       AND content='' AND parts='[]' AND NOT has_media AND audio_facts IS NULL
                       AND client_request_id IS NULL AND source_privacy_epoch=$6",
                    [binding.source_event_id.into(),session_id.into(),user_id.to_string().into(),
                        json!([audio]).into(),facts.into(),binding.source_privacy_epoch.into()]
                )).await?;
                anyhow::ensure!(updated.rows_affected()==1, "Live source identity changed");
            }
            tx.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                "INSERT INTO chat_messages(id,session_id,user_id,role,content,created_at,source_received_at,source_privacy_epoch,parts,has_media,audio_facts)
                 VALUES($1,$2,NULL,'assistant',$3,clock_timestamp(),$4,$5,$6,$7,$8) ON CONFLICT(id) DO NOTHING",
                [id.into(), session_id.into(), message.content.clone().into(), response.source_received_at.into(),
                    response.source_privacy_epoch.into(), parts.clone().into(), parts.is_some().into(), audio_facts.clone().into()],
            )).await?;
            let existing = tx.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                "SELECT session_id,user_id,role,content,source_privacy_epoch,parts,has_media,audio_facts FROM chat_messages WHERE id=$1", [id.into()],
            )).await?.ok_or_else(|| anyhow::anyhow!("response message was not persisted"))?;
            anyhow::ensure!(
                existing.try_get::<Uuid>("", "session_id")? == session_id
                    && existing.try_get::<Option<String>>("", "user_id")?.is_none()
                    && existing.try_get::<String>("", "role")? == "assistant"
                    && existing.try_get::<String>("", "content")? == message.content
                    && existing.try_get::<Option<Value>>("", "parts")? == parts
                    && existing.try_get::<Option<Value>>("", "audio_facts")? == audio_facts
                    && existing.try_get::<bool>("", "has_media")? == parts.is_some()
                    && existing.try_get::<Option<i64>>("", "source_privacy_epoch")? == response.source_privacy_epoch,
                "canonical response message conflicts with an existing record"
            );
            let updated = tx.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                "UPDATE chat_sessions SET updated_at=clock_timestamp() WHERE id=$1 AND creator_id=$2",
                [session_id.into(), user_id.to_string().into()],
            )).await?;
            anyhow::ensure!(updated.rows_affected() == 1, "response conversation owner changed");
            if let Some((_, turn)) = admission {
                check_commit_owner(turn, response_id)?;
            }
            tx.commit().await?;
            Ok(HistoryCommit { message_id: id, inserted: true })
        }).await.map_err(|_| anyhow::anyhow!("canonical response commit acknowledgement timed out; query the existing response before retrying"))?
    }
}
