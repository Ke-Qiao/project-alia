//! Select canonical history for the current turn.
use super::{materialize::materialized_payload, repository::*, *};
use crate::providers::adapter::ChatMessage;
use chrono::{DateTime, Utc};
use sea_orm::{
    ConnectionTrait, DatabaseTransaction, IsolationLevel, QueryResult, TransactionTrait,
};
use serde_json::{Value, json};
use uuid::Uuid;

impl ContextService {
    pub async fn rebind_fresh_focus(
        &self,
        original: &GenerationContext,
    ) -> ContextResult<GenerationContext> {
        let fresh = self.rebind_history(original, false).await?;
        let source = fresh.source();
        // Serialize with epoch changes even when the privacy trigger had no anchor to delete.
        let advance = async {
            let tx = self
                .db
                .begin_with_config(Some(IsolationLevel::ReadCommitted), None)
                .await?;
            tx.execute(stmt("SET LOCAL statement_timeout='2s'", vec![]))
                .await?;
            tx.execute(stmt(
                "INSERT INTO conversation_focus_states(session_id,user_id,anchor_message_id,anchor_created_at,privacy_epoch)
                 SELECT m.session_id,p.user_id,m.id,m.created_at,p.privacy_epoch
                 FROM memory_privacy_state p JOIN chat_messages m ON m.user_id=p.user_id::text
                 WHERE p.user_id=$2 AND p.privacy_epoch=$4 AND m.session_id=$1 AND m.id=$3
                   AND m.role='user' AND m.source_privacy_epoch=p.privacy_epoch FOR SHARE OF p,m
                 ON CONFLICT (session_id) DO UPDATE SET anchor_message_id=EXCLUDED.anchor_message_id,
                   anchor_created_at=EXCLUDED.anchor_created_at, privacy_epoch=EXCLUDED.privacy_epoch, updated_at=clock_timestamp()
                 WHERE conversation_focus_states.user_id=EXCLUDED.user_id AND
                   (EXCLUDED.privacy_epoch,EXCLUDED.anchor_created_at,EXCLUDED.anchor_message_id) >
                   (conversation_focus_states.privacy_epoch,conversation_focus_states.anchor_created_at,
                    COALESCE(conversation_focus_states.anchor_message_id,'00000000-0000-0000-0000-000000000000'::uuid))",
                vec![source.conversation_id.into(), source.owner_id.into(), source.source_event_id.into(), source.source_privacy_epoch.into()]
            )).await?;
            tx.commit().await
        };
        if let Err(error) = advance.await {
            tracing::warn!(%error, "could not advance the conversation focus anchor");
        }
        Ok(fresh)
    }

    pub async fn expand_session_history(
        &self,
        original: &GenerationContext,
    ) -> ContextResult<GenerationContext> {
        self.rebind_history(original, true).await
    }

    async fn rebind_history(
        &self,
        original: &GenerationContext,
        recall: bool,
    ) -> ContextResult<GenerationContext> {
        anyhow::ensure!(
            original.affect.is_none(),
            "focus must be bound before affect observation"
        );
        let tx = self
            .db
            .begin_with_config(Some(IsolationLevel::RepeatableRead), None)
            .await?;
        tx.execute(stmt("SET LOCAL statement_timeout='2s'", vec![]))
            .await?;
        validate_binding(&tx, &original.lease.binding(), ContextUse::OutputAdmission).await?;
        let mut next = original.clone();
        next.lease.id = Uuid::new_v4();
        next.lease
            .dependencies
            .clone_from(&original.base_dependencies);
        next.lease.valid_until = original.base_valid_until;
        next.history.clear();
        let purpose = if recall {
            let time = tx
                .query_one(stmt(
                    "SELECT created_at FROM chat_messages WHERE id=$1",
                    vec![next.source().source_event_id.into()],
                ))
                .await?
                .ok_or_else(|| ContextError::Revoked("source message missing".into()))?
                .try_get("", "created_at")?;
            read_history(&tx, &mut next, time, FocusMaterializeOpts::default()).await?;
            "recall"
        } else {
            validate_evidence(&tx, &next.lease).await?;
            "focus"
        };
        let payload = materialized_payload(&next);
        if serde_json::to_vec(&payload)?.len() > MAX_CONTEXT_BYTES {
            return Err(ContextError::BoundsExceeded.into());
        }
        let id = next.lease.id;
        persist(
            &tx,
            &mut next.lease,
            &format!("{purpose}:{id}"),
            "generation",
            &payload,
        )
        .await?;
        tx.commit()
            .await
            .map_err(|_| ContextError::CommitUnknown { context_id: id })?;
        Ok(next)
    }
}

/// Preflight uses the same local window as materialization. No message body,
/// vector request or new source is needed to choose a destination.
impl ContextService {
    pub(crate) async fn history_requirements(
        &self,
        source: &ContextSource,
        focus: Option<FocusMaterializeOpts>,
    ) -> ContextResult<(String, Vec<(Uuid, bool, usize)>)> {
        let limit = self
            .policy_store()
            .current()
            .await?
            .policy
            .max_history_messages;
        let tx = self
            .db
            .begin_with_config(Some(IsolationLevel::RepeatableRead), None)
            .await?;
        let row = tx
            .query_one(stmt(
                "SELECT conversation_persona_scope($1) AS persona,clock_timestamp() AS now
             FROM users u JOIN memory_privacy_state p ON p.user_id=u.id
             WHERE u.id=$1 AND u.status='active' AND p.privacy_epoch=$2",
                vec![source.owner_id.into(), source.source_privacy_epoch.into()],
            ))
            .await?
            .ok_or_else(|| ContextError::Revoked("input owner unavailable".into()))?;
        let persona = row.try_get("", "persona")?;
        let mut history = Vec::new();
        if let Some(focus) = focus {
            let (anchor, rows, cap) =
                history_window(&tx, source, row.try_get("", "now")?, focus, limit).await?;
            let mut newer = source.source_received_at;
            for row in rows {
                let id = row.try_get::<Uuid>("", "id")?;
                let effective = row.try_get::<DateTime<Utc>>("", "effective_ts")?;
                let created = row.try_get::<DateTime<Utc>>("", "created_at")?;
                if !in_focus(
                    focus,
                    newer,
                    effective,
                    anchor,
                    (created, id),
                    history.len(),
                    cap,
                ) {
                    break;
                }
                history.push((
                    id,
                    row.try_get::<String>("", "role")? == "user"
                        && row.try_get::<bool>("", "has_media")?,
                    row.try_get::<i32>("", "chars")? as usize,
                ));
                newer = effective;
            }
            history.reverse();
        }
        tx.commit().await?;
        Ok((persona, history))
    }
}

fn in_focus(
    focus: FocusMaterializeOpts,
    newer: DateTime<Utc>,
    effective: DateTime<Utc>,
    anchor: Option<(DateTime<Utc>, Uuid)>,
    row: (DateTime<Utc>, Uuid),
    count: usize,
    cap: usize,
) -> bool {
    let gap = newer.signed_duration_since(effective).num_seconds();
    !focus.enabled
        || (count < cap
            && anchor.is_none_or(|start| row >= start)
            && (focus.skip_idle_reset || gap < 0 || (gap as u64) < focus.idle_reset_seconds))
}

async fn history_window(
    tx: &DatabaseTransaction,
    source: &ContextSource,
    source_time: DateTime<Utc>,
    focus: FocusMaterializeOpts,
    limit: usize,
) -> ContextResult<(Option<(DateTime<Utc>, Uuid)>, Vec<QueryResult>, usize)> {
    let anchor = if focus.enabled {
        tx.query_one(stmt("SELECT anchor_created_at, anchor_message_id FROM conversation_focus_states WHERE session_id=$1 AND user_id=$2 AND privacy_epoch=$3",
            vec![source.conversation_id.into(),source.owner_id.into(),source.source_privacy_epoch.into()])).await?
            .map(|row| -> Result<_,sea_orm::DbErr> { Ok((row.try_get::<DateTime<Utc>>("", "anchor_created_at")?, row.try_get::<Option<Uuid>>("", "anchor_message_id")?.unwrap_or_default())) }).transpose()?
    } else {
        None
    };
    let rows = tx.query_all(stmt(
        "SELECT m.id,m.role,CASE WHEN $8 THEN m.content END AS content,char_length(m.content) AS chars,m.created_at,COALESCE(m.source_received_at,m.created_at) AS effective_ts,
                r.response_id,r.context_id,CASE WHEN $8 THEN r.final_content END AS final_content,
                m.has_media OR COALESCE(origin.has_media,false) AS has_media
         FROM chat_messages m LEFT JOIN delivery_responses r ON r.assistant_message_id=m.id AND r.user_id=$2
             AND r.conversation_id=m.session_id AND r.status='committed' AND r.source_privacy_epoch=$6
         LEFT JOIN chat_messages origin ON origin.id=r.source_event_id AND origin.session_id=m.session_id
         WHERE m.session_id=$1 AND m.persona_scope=conversation_persona_scope($2) AND (m.created_at,m.id)<($3,$4)
             AND ((m.role='user' AND m.user_id=$5 AND m.source_privacy_epoch=$6 AND m.source_received_at IS NOT NULL)
                 OR (m.role='assistant' AND r.context_id IS NOT NULL))
         ORDER BY m.created_at DESC,m.id DESC LIMIT $7",
        vec![source.conversation_id.into(),source.owner_id.into(),source_time.into(),source.source_event_id.into(),
             source.owner_id.to_string().into(),source.source_privacy_epoch.into(),(limit as i64).into(),source.source_event_id.is_some().into()])).await?;
    let cap = focus.max_messages.clamp(1, limit);
    Ok((anchor, rows, cap))
}

pub(super) async fn read_history(
    tx: &DatabaseTransaction,
    material: &mut GenerationContext,
    source_time: DateTime<Utc>,
    focus: FocusMaterializeOpts,
) -> ContextResult<()> {
    let source = material.source();
    let limit = material.policy.max_history_messages;
    let (anchor, rows, cap) = history_window(tx, source, source_time, focus, limit).await?;
    let initial_bytes = serde_json::to_vec(&materialized_payload(material))?.len();

    // On a revoked combined read set, replay the same window and budget, admitting rows individually.
    for individual in [false, true] {
        let mut lease = material.lease.clone();
        let mut history = Vec::new();
        let mut newer = source.source_received_at;
        let mut bytes = initial_bytes;
        if individual {
            validate_evidence(tx, &lease).await?;
        }
        for row in &rows {
            let id = row.try_get::<Uuid>("", "id")?;
            let effective = row.try_get::<DateTime<Utc>>("", "effective_ts")?;
            let created = row.try_get::<DateTime<Utc>>("", "created_at")?;
            let role = row.try_get::<String>("", "role")?;
            let content = row.try_get::<String>("", "content")?;
            if !in_focus(
                focus,
                newer,
                effective,
                anchor,
                (created, id),
                history.len(),
                cap,
            ) {
                break;
            }
            let size = serde_json::to_vec(&json!({"id":id,"role":role,"content":content}))?.len()
                + usize::from(!history.is_empty());
            if bytes.saturating_add(size) > MAX_CONTEXT_BYTES {
                continue;
            }
            let mut candidate = lease.clone();
            let admitted: ContextResult<()> = async {
                add_history_roots(tx, &mut candidate, row, id, &role, &content).await?;
                if individual {
                    validate_evidence(tx, &candidate).await?;
                }
                Ok(())
            }
            .await;
            match admitted {
                Ok(()) => {
                    lease = candidate;
                    bytes += size;
                    newer = effective;
                    history.push(ContextHistoryMessage {
                        id,
                        has_media: row.try_get("", "has_media")?,
                        message: ChatMessage::new(role, content),
                    });
                }
                Err(error) if error.downcast_ref::<sea_orm::DbErr>().is_some() => {
                    return Err(error);
                }
                Err(_) => continue,
            }
        }
        if !individual && let Err(error) = validate_evidence(tx, &lease).await {
            if error.downcast_ref::<sea_orm::DbErr>().is_some() {
                return Err(error);
            }
            continue;
        }
        history.reverse();
        material.lease = lease;
        material.history = history;
        return Ok(());
    }
    unreachable!("individual history validation either succeeds or returns a database error")
}

async fn add_history_roots(
    tx: &DatabaseTransaction,
    lease: &mut ContextLease,
    row: &QueryResult,
    id: Uuid,
    role: &str,
    content: &str,
) -> ContextResult<()> {
    let content_digest = digest(&json!(content))?;
    let source = &lease.source;
    let reference = if role == "user" {
        ContextEvidence::UserMessage {
            id,
            session_id: source.conversation_id.unwrap(),
            source_privacy_epoch: source.source_privacy_epoch,
            content_digest,
        }
    } else {
        let context_id = row.try_get("", "context_id")?;
        let response_id = row.try_get("", "response_id")?;
        anyhow::ensure!(
            row.try_get::<Value>("", "final_content")?["text"].as_str() == Some(content),
            "assistant history differs from committed text"
        );
        let parent = load(tx, source.owner_id, context_id).await?;
        anyhow::ensure!(
            parent.policy_version == lease.policy_version
                && parent.source.source_privacy_epoch == source.source_privacy_epoch,
            "historical context no longer current"
        );
        match parent.purpose {
            ContextPurpose::Generation => {
                merge(&mut lease.dependencies, &parent.dependencies)?;
                lease.valid_until = earliest(lease.valid_until, parent.valid_until);
                ContextEvidence::DerivedMessage {
                    id,
                    response_id,
                    context_id,
                    content_digest,
                }
            }
            ContextPurpose::CompanionInvitation
                if parent.source.conversation_id == source.conversation_id
                    && parent.source.channel_id == source.channel_id =>
            {
                let (roots, until) = super::invitation::history_roots(tx, &parent).await?;
                merge(&mut lease.dependencies, &roots)?;
                lease.valid_until = earliest(lease.valid_until, until);
                ContextEvidence::CompanionHistory {
                    id,
                    response_id,
                    context_id,
                    content_digest,
                }
            }
            _ => anyhow::bail!("context does not authorize assistant history"),
        }
    };
    merge(&mut lease.dependencies, &[reference])
}
