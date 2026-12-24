use super::{Status, Uuid, VoiceTask};
use crate::modules::interaction::plan::TURN_DEADLINE;
use chrono::{DateTime, Utc};
use sea_orm::sqlx::postgres::{PgListener, PgPoolOptions};
use tokio::time::Instant;

use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, Statement, TransactionTrait, Value,
};
use std::collections::{HashSet, VecDeque};

pub(super) const RESTORE_PROMPT: &str = "连接已更换，之前的语音已释放。请重新说一遍完整要求。";

fn sql(query: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, query, values)
}
fn fault(err: DbErr) -> Status {
    tracing::error!(%err,"voice journal unavailable");
    Status::unavailable("voice task journal unavailable")
}

pub(super) async fn save<'a>(
    db: &DatabaseConnection,
    owner: Uuid,
    channel: &str,
    privacy: i64,
    relationship: i64,
    awaiting_continue: bool,
    tasks: impl Iterator<Item = &'a VoiceTask>,
) -> Result<(), Status> {
    let tx = db.begin().await.map_err(fault)?;
    let current=tx.query_one(sql("SELECT 1 FROM memory_privacy_state p JOIN relationship_authority r ON r.owner_id=p.user_id WHERE p.user_id=$1 AND p.privacy_epoch=$2 AND r.relationship_epoch=$3 FOR SHARE OF p,r",vec![owner.into(),privacy.into(),relationship.into()])).await.map_err(fault)?;
    if current.is_none() {
        return Err(Status::permission_denied(
            "task source authorization changed",
        ));
    }
    for (ordinal, task) in tasks.enumerate() {
        let result = tx.execute(sql(
            "INSERT INTO voice_todos(id,owner_id,channel,privacy,relationship,received,revision,notice,ordinal,awaiting_continue,deadline_at,model_generation)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
             ON CONFLICT(id) DO UPDATE SET revision=EXCLUDED.revision,notice=EXCLUDED.notice,
             ordinal=EXCLUDED.ordinal,awaiting_continue=EXCLUDED.awaiting_continue,
             attempt=CASE WHEN voice_todos.revision<EXCLUDED.revision THEN NULL ELSE voice_todos.attempt END
             WHERE NOT voice_todos.external_started AND voice_todos.terminal IS NULL
               AND voice_todos.owner_id=EXCLUDED.owner_id AND voice_todos.channel=EXCLUDED.channel
               AND voice_todos.privacy=EXCLUDED.privacy AND voice_todos.relationship=EXCLUDED.relationship
               AND voice_todos.persona_scope=EXCLUDED.persona_scope
               AND voice_todos.revision<=EXCLUDED.revision",
            vec![task.id.into(),owner.into(),channel.into(),privacy.into(),relationship.into(),task.received.into(),(task.revision as i32).into(),task.notice.clone().into(),(ordinal as i32).into(),awaiting_continue.into(),
                (task.received + TURN_DEADLINE).into(),task.deployment.as_ref().map(|d|d.conversation.generation).into()],
        )).await.map_err(fault)?;
        if result.rows_affected() != 1 {
            return Err(Status::aborted(
                "voice task has already entered tool admission",
            ));
        }
    }
    tx.commit().await.map_err(fault)
}

/// Scope the user's pause to already-admitted work, including an expected
/// receipt. Never manufacture a resumable task or extend a native hold.
pub(super) async fn set_waiting(
    db: &DatabaseConnection,
    owner: Uuid,
    channel: &str,
    privacy: i64,
    relationship: i64,
    waiting: bool,
) -> Result<(), Status> {
    db.execute(sql(
        "UPDATE voice_todos SET awaiting_continue=$5
         WHERE NOT live AND owner_id=$1 AND channel=$2 AND privacy=$3 AND relationship=$4 AND terminal IS NULL AND awaiting_continue<>$5
           AND persona_scope=conversation_persona_scope(owner_id)",
        vec![owner.into(), channel.into(), privacy.into(), relationship.into(), waiting.into()],
    )).await.map_err(fault)?;
    Ok(())
}

/// Each attempt is charged before enqueue. A correction can only advance
/// the revision, never extend the deadline or erase a previous attempt.
pub(super) async fn begin(
    db: &DatabaseConnection,
    task: &VoiceTask,
    producer: &mut crate::modules::delivery::OutputProducer,
) -> Result<(), Status> {
    begin_bound(
        db,
        task,
        producer,
        task.deployment.as_ref().map(|d| d.conversation.generation),
    )
    .await
}

async fn begin_bound(
    db: &DatabaseConnection,
    task: &VoiceTask,
    producer: &mut crate::modules::delivery::OutputProducer,
    generation: Option<Uuid>,
) -> Result<(), Status> {
    let row = db.query_one(sql(
        "UPDATE voice_todos t SET attempt=$2,ordinal=-1,attempt_count=attempt_count+1,
           attempt_usage=jsonb_set(attempt_usage,ARRAY[$2::uuid::text], '{}'::jsonb)
         WHERE id=$1 AND owner_id=$3 AND revision=$4 AND attempt IS NULL AND terminal IS NULL
           AND NOT external_started AND NOT awaiting_continue AND attempt_count<16
           AND deadline_at>clock_timestamp() AND notice IS NOT DISTINCT FROM $5
           AND t.persona_scope=conversation_persona_scope(t.owner_id)
           AND (notice IS NOT NULL OR model_generation IS NOT DISTINCT FROM $6)
           AND lookup_attempt IS NOT DISTINCT FROM $7
           AND (lookup_attempt IS NULL OR (notice IS NOT NULL AND receipt_claimed<>$8))
           AND EXISTS (SELECT 1 FROM memory_privacy_state p JOIN relationship_authority r ON r.owner_id=p.user_id
              WHERE p.user_id=t.owner_id AND p.privacy_epoch=t.privacy AND r.relationship_epoch=t.relationship)
         RETURNING attempt_count,attempt_usage",
        vec![task.id.into(), producer.request_id().into(), producer.owner().into(), (task.revision as i32).into(),
            task.notice.clone().into(), generation.into(),
            task.lookup_attempt.into(), task.awaiting_receipt.into()],
    )).await.map_err(fault)?.ok_or_else(|| Status::aborted("voice task attempt no longer admitted"))?;
    producer.dialogue_attempt = row.try_get::<i32>("", "attempt_count").map_err(fault)? as usize;
    producer.dialogue_lookup = task.lookup_attempt;
    let usage: serde_json::Value = row.try_get("", "attempt_usage").map_err(fault)?;
    for step in usage
        .as_object()
        .into_iter()
        .flat_map(|v| v.values())
        .filter_map(|item| item["steps"].as_array())
        .flatten()
    {
        producer.prior_steps += 1;
        producer.prior_tool_calls = producer
            .prior_tool_calls
            .saturating_add(step["proposed_tools"].as_u64().unwrap_or_default() as usize);
        producer.prior_bytes = producer.prior_bytes.saturating_add(
            step["request_bytes"]
                .as_u64()
                .ok_or_else(|| Status::internal("invalid request byte charge"))?
                as usize,
        );
        producer.prior_cost_usd += step["cost_usd"].as_f64().unwrap_or_default();
    }
    Ok(())
}

pub(super) async fn cancel(db: &DatabaseConnection, ids: Vec<Uuid>) -> Result<(), Status> {
    if ids.is_empty() {
        return Ok(());
    }
    // A cancelled intent has no right to present a later receipt. Keep the
    // original attempt and execution rows available for reconciliation.
    db.execute(sql(
        "UPDATE voice_todos SET terminal='cancelled' WHERE id=ANY($1) AND terminal IS NULL",
        vec![ids.into()],
    ))
    .await
    .map_err(fault)?;
    Ok(())
}

const CONFIRMED: &str = "status IN ('succeeded','failed','cancelled')";

// A completed earlier call cannot settle a later submission whose row is
// still invisible. A definitive rejection needs no corresponding effect row.
const SETTLED: &str = "COALESCE(bool_and(status IN ('succeeded','failed','cancelled')), true)
    AND (t.admission_rejections ? t.admission_key OR
        count(e.effect_id) FILTER (WHERE t.admission_key IS NULL OR e.invocation_key=t.admission_key)>0)";

fn rejection_codes(
    row: &sea_orm::QueryResult,
) -> Result<std::collections::BTreeMap<String, String>, Status> {
    let value: serde_json::Value = row.try_get("", "admission_rejections").map_err(fault)?;
    serde_json::from_value(value)
        .map_err(|_| Status::internal("invalid voice tool admission record"))
}

fn rejection_notice(code: &str) -> &'static str {
    match code {
        "unauthorized" | "identity_unlinked" => "工具请求被拒绝，当前账号没有执行权限",
        "invalid_input" => "工具请求被拒绝，参数不符合要求",
        "idempotency_conflict" => "工具请求被拒绝，同一操作编号已用于另一项请求",
        "capacity_exceeded" => "工具请求被拒绝，等待处理的操作已满",
        "version_changed" => "工具请求被拒绝，工具或执行规则已变更",
        _ => "工具请求未获受理",
    }
}

pub(super) async fn release_output(
    db: &DatabaseConnection,
    task: &VoiceTask,
    watching: &mut HashSet<Uuid>,
) -> Result<(), Status> {
    let tx = db.begin().await.map_err(fault)?;
    let retired = if task.awaiting_receipt {
        false
    } else {
        tx.execute(sql(&format!(
            "DELETE FROM voice_todos t WHERE t.id=$1 AND t.attempt IS NOT DISTINCT FROM $2
             AND t.terminal IS NULL AND (NOT t.external_started OR
               (SELECT {SETTLED} FROM execution_effects e WHERE e.user_id=t.owner_id AND e.request_id=t.attempt))"
        ), vec![task.id.into(), task.attempt.into()])).await.map_err(fault)?.rows_affected()==1
    };
    let listen = !retired && tx.execute(sql(
        "UPDATE voice_todos SET lookup_attempt=COALESCE(lookup_attempt,attempt),attempt=NULL,external_started=FALSE
         WHERE id=$1 AND attempt IS NOT DISTINCT FROM $2 AND terminal IS NULL
           AND (external_started OR lookup_attempt IS NOT NULL)",
        vec![task.id.into(), task.attempt.into()],
    )).await.map_err(fault)?.rows_affected()==1;
    tx.commit().await.map_err(fault)?;
    if listen {
        watching.insert(task.id);
    }
    Ok(())
}

/// A DB notification only indicates that a dependency may have changed.
/// Subscribe before checking the ledger, including on reconnect. No query or
/// timer is scheduled while there is no dependency. Keep a separate connection
/// so a parked conversation cannot occupy an application pool slot.
#[derive(Default)]
pub(super) struct ReceiptWait {
    listener: Option<PgListener>,
    ids: HashSet<Uuid>,
    check_once: bool,
    pub deadline: Option<(DateTime<Utc>, Instant)>,
}

impl ReceiptWait {
    pub async fn arm(
        &mut self,
        db: &DatabaseConnection,
        watching: &HashSet<Uuid>,
    ) -> Result<(), Status> {
        if self.ids == *watching {
            return Ok(());
        }
        if watching.is_empty() {
            *self = Self::default();
            return Ok(());
        }
        let options = db.get_postgres_connection_pool().connect_options();
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with((*options).clone());
        let connect = async {
            let mut listener = PgListener::connect_with(&pool).await?;
            let channels = watching
                .iter()
                .map(|id| format!("alia_voice_{id}"))
                .collect::<Vec<_>>();
            listener
                .listen_all(channels.iter().map(String::as_str))
                .await?;
            Ok::<_, sea_orm::sqlx::Error>(listener)
        };
        self.listener = Some(
            tokio::time::timeout(std::time::Duration::from_secs(2), connect)
                .await
                .map_err(|_| Status::deadline_exceeded("voice receipt subscription timed out"))?
                .map_err(|_| Status::unavailable("voice receipt subscription failed"))?,
        );
        self.ids.clone_from(watching);
        self.check_once = true;
        self.deadline = None;
        Ok(())
    }

    pub async fn wait(&mut self) -> Result<DateTime<Utc>, Status> {
        if std::mem::take(&mut self.check_once) {
            return Ok(Utc::now());
        }
        let listener = self
            .listener
            .as_mut()
            .ok_or_else(|| Status::internal("voice receipt listener unavailable"))?;
        let expire = async {
            let Some((until, deadline)) = self.deadline else {
                return std::future::pending().await;
            };
            tokio::time::sleep_until(deadline).await;
            until.max(Utc::now())
        };
        tokio::select! {
            // try_recv also returns after reconnect so missed notifications
            // cannot strand a committed execution result.
            event = listener.try_recv() => {
                event.map_err(|_| Status::unavailable("voice receipt subscription lost"))?;
                Ok(Utc::now())
            }
            now = expire => Ok(now),
        }
    }
}

pub(super) async fn queue_final_receipts(
    db: &DatabaseConnection,
    watching: &mut HashSet<Uuid>,
    pending: &mut VecDeque<VoiceTask>,
    now: DateTime<Utc>,
) -> Result<Option<(DateTime<Utc>, Instant)>, Status> {
    let tx = db.begin().await.map_err(fault)?;
    let ids = watching.iter().copied().collect::<Vec<_>>();
    let waiting = tx.query_all(sql(
        "SELECT t.id,t.deadline_at,t.attempt_count FROM voice_todos t
         JOIN memory_privacy_state p ON p.user_id=t.owner_id AND p.privacy_epoch=t.privacy
         JOIN relationship_authority r ON r.owner_id=t.owner_id AND r.relationship_epoch=t.relationship
         WHERE t.id=ANY($1) AND t.lookup_attempt IS NOT NULL AND t.attempt IS NULL
           AND t.terminal IS NULL AND NOT t.awaiting_continue AND NOT t.receipt_claimed
           AND t.persona_scope=conversation_persona_scope(t.owner_id)
         ORDER BY t.id FOR UPDATE OF t FOR SHARE OF p,r",
        vec![ids.into()],
    )).await.map_err(fault)?;
    let mut armed = std::collections::HashMap::new();
    for row in waiting {
        let id: Uuid = row.try_get("", "id").map_err(fault)?;
        let until: DateTime<Utc> = row.try_get("", "deadline_at").map_err(fault)?;
        let exhausted = row.try_get::<i32>("", "attempt_count").map_err(fault)? >= 16;
        if until <= now || exhausted {
            let terminal = if exhausted {
                "attempt_limit"
            } else {
                "expired"
            };
            tx.execute(sql(
                "UPDATE voice_todos SET terminal=$2 WHERE id=$1",
                vec![id.into(), terminal.into()],
            ))
            .await
            .map_err(fault)?;
        } else {
            armed.insert(id, until);
        }
    }
    let mut ready = VecDeque::new();
    let rows = tx.query_all(sql(&format!("SELECT t.id,t.received,t.revision,t.admission_rejections,t.lookup_attempt,
        string_agg(e.tool_name || '：' || CASE e.status WHEN 'succeeded' THEN '成功' WHEN 'failed' THEN '失败' ELSE '已取消' END, '；' ORDER BY e.effect_id) AS details,
        CASE WHEN bool_and(e.status='succeeded') THEN '成功' WHEN bool_and(e.status='failed') THEN '失败' WHEN bool_and(e.status='cancelled') THEN '已取消' END AS outcome
        FROM voice_todos t LEFT JOIN execution_effects e ON e.user_id=t.owner_id AND e.request_id=t.lookup_attempt
        WHERE t.id=ANY($1) GROUP BY t.id HAVING {SETTLED} ORDER BY t.received,t.id"),
        vec![armed.keys().copied().collect::<Vec<_>>().into()])).await.map_err(fault)?;
    for row in rows {
        let id: Uuid = row.try_get("", "id").map_err(fault)?;
        let recorded = row
            .try_get::<Option<String>>("", "outcome")
            .map_err(fault)?
            .or(row
                .try_get::<Option<String>>("", "details")
                .map_err(fault)?);
        let rejected = rejection_codes(&row)?;
        let outcome = recorded
            .as_deref()
            .into_iter()
            .chain(rejected.values().map(|code| rejection_notice(code)))
            .collect::<Vec<_>>()
            .join("；");
        let notice = format!("之前操作的结果是：{outcome}。");
        let claimed = tx.execute(sql(
            "UPDATE voice_todos SET receipt_claimed=TRUE,notice=$2
             WHERE id=$1 AND NOT receipt_claimed AND terminal IS NULL AND deadline_at>clock_timestamp()",
            vec![id.into(), notice.clone().into()]
        )).await.map_err(fault)?;
        if claimed.rows_affected() != 1 {
            continue;
        }
        ready.push_back(VoiceTask {
            id,
            audio: None,
            binding: Default::default(),
            deployment: None,
            attempt: None,
            notice: Some(notice),
            lookup_attempt: row.try_get("", "lookup_attempt").map_err(fault)?,
            text: String::new(),
            revision: row.try_get::<i32>("", "revision").map_err(fault)? as usize,
            received: row.try_get("", "received").map_err(fault)?,
            awaiting_receipt: false,
        });
        armed.remove(&id);
    }
    tx.commit().await.map_err(fault)?;
    watching.retain(|id| armed.contains_key(id));
    pending.append(&mut ready);
    Ok(armed.into_values().min().map(|until| {
        let delay = (until - now)
            .to_std()
            .expect("only future deadlines remain");
        (until, Instant::now() + delay)
    }))
}

#[derive(Default)]
pub(super) struct Recovered {
    pub pending: VecDeque<VoiceTask>,
    pub wait_for_continue: bool,
    pub watching: HashSet<Uuid>,
}

pub(super) async fn recover(
    db: &DatabaseConnection,
    owner: Uuid,
    channel: &str,
    privacy: i64,
    relationship: i64,
    deployment: Option<std::sync::Arc<crate::deployment::DeploymentSnapshot>>,
) -> Result<Recovered, Status> {
    let tx = db.begin().await.map_err(fault)?;
    let rows=tx.query_all(sql(
        "SELECT t.*, t.deadline_at<=clock_timestamp() AS expired FROM voice_todos t
         JOIN memory_privacy_state p ON p.user_id=t.owner_id AND p.privacy_epoch=t.privacy
         JOIN relationship_authority r ON r.owner_id=t.owner_id AND r.relationship_epoch=t.relationship
         WHERE NOT t.live AND t.owner_id=$1 AND t.channel=$2 AND t.privacy=$3 AND t.relationship=$4 AND t.terminal IS NULL
           AND t.persona_scope=conversation_persona_scope(t.owner_id)
         ORDER BY t.ordinal,t.received,t.id FOR UPDATE OF t FOR SHARE OF p,r",
        vec![owner.into(),channel.into(),privacy.into(),relationship.into()])).await.map_err(fault)?;
    let mut recovered = Recovered::default();
    for row in rows {
        let id: Uuid = row.try_get("", "id").map_err(fault)?;
        let mut notice: Option<String> = row.try_get("", "notice").map_err(fault)?;
        let external: bool = row.try_get("", "external_started").map_err(fault)?;
        let lookup: Option<Uuid> = if external {
            row.try_get("", "attempt").map_err(fault)?
        } else {
            row.try_get("", "lookup_attempt").map_err(fault)?
        };
        // Detector text and PCM never survive the connection. A pending
        // utterance can produce only a fixed request for fresh speech.
        // A tool result can still be reconciled without a model request.
        let current = deployment.as_ref().map(|d| d.conversation.generation);
        let lost = lookup.is_none()
            && notice.is_none()
            && (row
                .try_get::<Option<Uuid>>("", "attempt")
                .map_err(fault)?
                .is_some()
                || row
                    .try_get::<Option<Uuid>>("", "model_generation")
                    .map_err(fault)?
                    != current);
        let terminal = if row.try_get::<bool>("", "expired").map_err(fault)? {
            Some("expired")
        } else if row.try_get::<i32>("", "attempt_count").map_err(fault)? >= 16 {
            Some("attempt_limit")
        } else if lost {
            Some("native_state_lost")
        } else {
            None
        };
        if let Some(reason) = terminal {
            tx.execute(sql(
                "UPDATE voice_todos SET terminal=$2 WHERE id=$1",
                vec![id.into(), reason.into()],
            ))
            .await
            .map_err(fault)?;
            continue;
        }
        recovered.wait_for_continue |= row
            .try_get::<bool>("", "awaiting_continue")
            .map_err(fault)?;
        // A normally parked dependency has already released its producer.
        // Re-arm LISTEN and check the ledger once, even if a receipt arrived
        // during downtime. Do not spend another attempt on an idle reconnect.
        // Interrupted submissions and undelivered notices still need recovery.
        if !external && lookup.is_some() && notice.is_none() {
            recovered.watching.insert(id);
            continue;
        }
        if lookup.is_none() && notice.is_none() {
            notice = Some(RESTORE_PROMPT.to_owned());
        }
        let mut awaiting_receipt = false;
        if let Some(attempt) = lookup {
            let results=tx.query_all(sql(&format!("SELECT tool_name,status,requires_confirmation,invocation_key,{CONFIRMED} AS confirmed FROM execution_effects WHERE user_id=$1 AND request_id=$2 ORDER BY effect_id"),vec![owner.into(),attempt.into()])).await.map_err(fault)?;
            let key: Option<String> = row.try_get("", "admission_key").map_err(fault)?;
            let rejections = rejection_codes(&row)?;
            let mut last_resolved = key.as_ref().is_some_and(|key| rejections.contains_key(key));
            let mut states = Vec::new();
            for receipt in results {
                let invocation: String = receipt.try_get("", "invocation_key").map_err(fault)?;
                last_resolved |= key.as_ref().is_none_or(|key| key == &invocation);
                awaiting_receipt |= !receipt.try_get::<bool>("", "confirmed").map_err(fault)?;
                let status = receipt.try_get::<String>("", "status").map_err(fault)?;
                let label = match status.as_str() {
                    "succeeded" => "成功",
                    "failed" => "失败",
                    "cancelled" => "已取消",
                    "dispatched" => "已发出，等待结果",
                    "approved" => "已批准，等待执行",
                    "proposed"
                        if receipt
                            .try_get::<bool>("", "requires_confirmation")
                            .map_err(fault)? =>
                    {
                        "等待用户批准"
                    }
                    "proposed" => "已记录，等待受理确认",
                    _ => "结果尚未确认",
                };
                states.push(format!(
                    "{}：{label}",
                    receipt.try_get::<String>("", "tool_name").map_err(fault)?
                ));
            }
            states.extend(
                rejections
                    .values()
                    .map(|code| rejection_notice(code).to_owned()),
            );
            if !last_resolved {
                awaiting_receipt = true;
                states.push("最近一次工具提交尚待确认".to_owned());
            }
            notice = Some(format!("已查询原操作，没有重新执行。{}", states.join("；")));
        }
        tx.execute(sql(
            "UPDATE voice_todos SET attempt=NULL,external_started=FALSE,notice=$2,lookup_attempt=$3,receipt_claimed=$4 WHERE id=$1",
            vec![id.into(), notice.clone().into(),lookup.into(),(lookup.is_some() && !awaiting_receipt).into()],
        ))
        .await
        .map_err(fault)?;
        recovered.pending.push_back(VoiceTask {
            id,
            audio: None,
            binding: Default::default(),
            revision: row.try_get::<i32>("", "revision").map_err(fault)? as usize,
            text: String::new(),
            received: row.try_get("", "received").map_err(fault)?,
            notice,
            lookup_attempt: lookup,
            deployment: deployment.clone(),
            attempt: None,
            awaiting_receipt,
        });
    }
    tx.commit().await.map_err(fault)?;
    Ok(recovered)
}

/// The device token can remain valid while the owner changes persona.
/// Recheck the originating attempt before each socket write and final delivery.
pub(super) async fn verify_live(
    db: &DatabaseConnection,
    task: Uuid,
    attempt: Uuid,
    owner: Uuid,
) -> anyhow::Result<()> {
    let current = db.query_one(sql(
        "SELECT 1 FROM voice_todos t WHERE t.live AND t.id=$1 AND t.attempt=$2 AND t.owner_id=$3
           AND t.terminal IS NULL AND NOT t.awaiting_continue AND t.deadline_at>clock_timestamp()
           AND t.persona_scope=conversation_persona_scope(t.owner_id)",
        vec![task.into(),attempt.into(),owner.into()],
    )).await?;
    anyhow::ensure!(current.is_some(), "Live attempt scope changed");
    Ok(())
}

/// A manual activity is durably reserved before any upstream media or tool.
/// Revisions inherit the same deadline and prior step/effect accounting.
pub(super) async fn begin_live(
    db: &DatabaseConnection,
    task: &VoiceTask,
    producer: &mut crate::modules::delivery::OutputProducer,
    privacy: i64,
    relationship: i64,
    generation: Uuid,
) -> Result<(), Status> {
    // Cancellation wakes both the driver and Host. The latter must finish
    // charging the retired request before another attempt can spend its budget.
    if task.revision > 1 {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let row = db
                    .query_one(sql(
                        "SELECT attempt_usage->attempt::text ? 'steps' AS charged FROM voice_todos
                     WHERE id=$1 AND owner_id=$2 AND live AND revision=$3 AND terminal IS NULL
                       AND NOT external_started AND attempt IS NOT NULL",
                        vec![
                            task.id.into(),
                            producer.owner().into(),
                            ((task.revision - 1) as i32).into(),
                        ],
                    ))
                    .await
                    .map_err(fault)?
                    .ok_or_else(|| Status::aborted("Live revision retired"))?;
                if row.try_get::<bool>("", "charged").map_err(fault)? {
                    return Ok::<_, Status>(());
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .map_err(|_| Status::deadline_exceeded("Live revision budget unresolved"))??;
    }
    let changed = db.execute(sql(
        "INSERT INTO voice_todos(id,owner_id,channel,privacy,relationship,received,revision,ordinal,deadline_at,model_generation,live)
         VALUES($1,$2,$3,$4,$5,$6,$7,-1,$8,$9,TRUE)
         ON CONFLICT(id) DO UPDATE SET revision=EXCLUDED.revision,attempt=NULL
         WHERE voice_todos.live AND NOT voice_todos.external_started AND voice_todos.terminal IS NULL
           AND voice_todos.owner_id=EXCLUDED.owner_id AND voice_todos.channel=EXCLUDED.channel
           AND voice_todos.privacy=EXCLUDED.privacy AND voice_todos.relationship=EXCLUDED.relationship
           AND voice_todos.persona_scope=EXCLUDED.persona_scope AND voice_todos.model_generation=EXCLUDED.model_generation
           AND voice_todos.revision+1=EXCLUDED.revision AND voice_todos.deadline_at>clock_timestamp()
           AND voice_todos.attempt_usage->voice_todos.attempt::text ? 'steps'",
         vec![task.id.into(),producer.owner().into(),producer.channel().channel_id().into(),privacy.into(),
            relationship.into(),task.received.into(),(task.revision as i32).into(),(task.received+TURN_DEADLINE).into(),generation.into()]
    )).await.map_err(fault)?;
    if changed.rows_affected() != 1 {
        return Err(Status::aborted(
            "Live correction lacks a settled budget or effect",
        ));
    }
    begin_bound(db, task, producer, Some(generation)).await
}

/// No resume token is negotiated. Reopening a device can inspect old effects
/// by original admission key only. A missing receipt remains unknown.
pub(super) async fn reconcile_live(
    db: &DatabaseConnection,
    owner: Uuid,
    channel: &str,
) -> Result<(), Status> {
    let txn = db.begin().await.map_err(fault)?;
    let rows = txn
        .query_all(sql(
            &format!(
                "SELECT t.id, t.external_started, COALESCE((SELECT {SETTLED} FROM execution_effects e
           WHERE e.user_id=t.owner_id AND e.request_id=t.attempt), FALSE) AS settled
         FROM voice_todos t WHERE t.live AND t.owner_id=$1 AND t.channel=$2
           AND (t.terminal IS NULL OR (t.external_started AND t.terminal='native_state_lost'))
         FOR UPDATE OF t"
            ),
            vec![owner.into(), channel.into()],
        ))
        .await
        .map_err(fault)?;
    let mut unknown = 0usize;
    for row in &rows {
        let id: Uuid = row.try_get("", "id").map_err(fault)?;
        let settled: bool = row.try_get("", "settled").map_err(fault)?;
        let external: bool = row.try_get("", "external_started").map_err(fault)?;
        unknown += usize::from(external && !settled);
        txn.execute(sql("UPDATE voice_todos SET terminal='native_state_lost',external_started=external_started AND NOT $2 WHERE id=$1",
            vec![id.into(),settled.into()])).await.map_err(fault)?;
    }
    txn.commit().await.map_err(fault)?;
    tracing::debug!(
        checked = rows.len(),
        unknown,
        replayed = 0,
        "Live reconnect reconciled"
    );
    Ok(())
}
