use super::{Status, Uuid, VoiceTask};
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, Statement, TransactionTrait, Value,
};
use std::collections::{HashSet, VecDeque};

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
        let result=tx.execute(sql("INSERT INTO voice_todos(id,owner_id,channel,privacy,relationship,received,revision,body,notice,ordinal) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT(id) DO UPDATE SET attempt=CASE WHEN voice_todos.revision=EXCLUDED.revision THEN voice_todos.attempt END,revision=EXCLUDED.revision,body=EXCLUDED.body,notice=EXCLUDED.notice,ordinal=EXCLUDED.ordinal WHERE NOT voice_todos.external_started",vec![task.id.into(),owner.into(),channel.into(),privacy.into(),relationship.into(),task.received.into(),(task.revision as i32).into(),task.text.clone().into(),task.notice.clone().into(),(ordinal as i32).into()])).await.map_err(fault)?;
        if result.rows_affected() != 1 {
            return Err(Status::aborted("voice task already dispatched"));
        }
    }
    tx.commit().await.map_err(fault)
}

pub(super) async fn begin(
    db: &DatabaseConnection,
    task: &VoiceTask,
    attempt: Uuid,
) -> Result<(), Status> {
    let changed = db
        .execute(sql(
            "UPDATE voice_todos SET attempt=$2,ordinal=-1 WHERE id=$1 AND NOT external_started",
            vec![task.id.into(), attempt.into()],
        ))
        .await
        .map_err(fault)?;
    if changed.rows_affected() != 1 {
        return Err(Status::aborted("voice task attempt no longer admitted"));
    }
    Ok(())
}

const CONFIRMED: &str = "status IN ('succeeded','failed','cancelled')";

pub(super) async fn release_output(
    db: &DatabaseConnection,
    task: &VoiceTask,
    watching: &mut HashSet<Uuid>,
) -> Result<(), Status> {
    if task.awaiting_receipt {
        watching.insert(task.id);
        return Ok(());
    }
    let removed = db.execute(sql(&format!("DELETE FROM voice_todos t WHERE t.id=$1 AND (NOT t.external_started OR (SELECT bool_and({CONFIRMED}) FROM execution_effects e WHERE e.user_id=t.owner_id AND e.request_id=t.attempt))"), vec![task.id.into()]))
        .await
        .map_err(fault)?;
    if removed.rows_affected() == 0 && db.execute(sql("UPDATE voice_todos SET lookup_attempt=attempt, attempt=NULL, external_started=FALSE WHERE id=$1 AND external_started", vec![task.id.into()])).await.map_err(fault)?.rows_affected() == 1 {
        watching.insert(task.id);
    }
    Ok(())
}

pub(super) async fn queue_final_receipts(
    db: &DatabaseConnection,
    watching: &mut HashSet<Uuid>,
    pending: &mut VecDeque<VoiceTask>,
) -> Result<(), Status> {
    let rows = db.query_all(sql(&format!("SELECT t.id,t.body,t.received,t.revision,
        string_agg(e.tool_name || '：' || CASE e.status WHEN 'succeeded' THEN '成功' WHEN 'failed' THEN '失败' ELSE '已取消' END, '；' ORDER BY e.effect_id) AS details,
        CASE WHEN bool_and(e.status='succeeded') THEN '成功' WHEN bool_and(e.status='failed') THEN '失败' WHEN bool_and(e.status='cancelled') THEN '已取消' END AS outcome
        FROM voice_todos t JOIN execution_effects e ON e.user_id=t.owner_id AND e.request_id=t.lookup_attempt
        WHERE t.id=ANY($1) GROUP BY t.id HAVING bool_and({CONFIRMED}) ORDER BY t.received,t.id"),
        vec![watching.iter().copied().collect::<Vec<_>>().into()])).await.map_err(fault)?;
    for row in rows {
        let id = row.try_get("", "id").map_err(fault)?;
        let text: String = row.try_get("", "body").map_err(fault)?;
        let outcome = row
            .try_get::<Option<String>>("", "outcome")
            .map_err(fault)?
            .unwrap_or(row.try_get("", "details").map_err(fault)?);
        pending.push_back(VoiceTask {
            id,
            notice: Some(format!("你之前说的“{text}”，结果是：{outcome}。")),
            text,
            revision: row.try_get::<i32>("", "revision").map_err(fault)? as usize,
            received: row.try_get("", "received").map_err(fault)?,
            awaiting_receipt: false,
        });
        watching.remove(&id);
    }
    Ok(())
}

pub(super) async fn recover(
    db: &DatabaseConnection,
    owner: Uuid,
    channel: &str,
    privacy: i64,
    relationship: i64,
) -> Result<VecDeque<VoiceTask>, Status> {
    let tx = db.begin().await.map_err(fault)?;
    let rows=tx.query_all(sql("SELECT * FROM voice_todos WHERE owner_id=$1 AND channel=$2 AND privacy=$3 AND relationship=$4 ORDER BY ordinal,received,id FOR UPDATE",vec![owner.into(),channel.into(),privacy.into(),relationship.into()])).await.map_err(fault)?;
    let mut pending = VecDeque::new();
    for row in rows {
        let id: Uuid = row.try_get("", "id").map_err(fault)?;
        let text: String = row.try_get("", "body").map_err(fault)?;
        let mut notice: Option<String> = row.try_get("", "notice").map_err(fault)?;
        let external: bool = row.try_get("", "external_started").map_err(fault)?;
        let lookup: Option<Uuid> = if external {
            row.try_get("", "attempt").map_err(fault)?
        } else {
            row.try_get("", "lookup_attempt").map_err(fault)?
        };
        let mut awaiting_receipt = false;
        if let Some(attempt) = lookup {
            let results=tx.query_all(sql(&format!("SELECT tool_name,status,{CONFIRMED} AS confirmed FROM execution_effects WHERE user_id=$1 AND request_id=$2 ORDER BY effect_id"),vec![owner.into(),attempt.into()])).await.map_err(fault)?;
            awaiting_receipt = results.is_empty();
            let mut states = Vec::new();
            for receipt in results {
                awaiting_receipt |= !receipt.try_get::<bool>("", "confirmed").map_err(fault)?;
                let status = receipt.try_get::<String>("", "status").map_err(fault)?;
                let label = match status.as_str() {
                    "succeeded" => "成功",
                    "failed" => "失败",
                    "cancelled" => "已取消",
                    "dispatched" => "已发出，等待结果",
                    "approved" => "已批准，等待执行",
                    "proposed" => "等待确认",
                    _ => "结果尚未确认",
                };
                states.push(format!(
                    "{}：{label}",
                    receipt.try_get::<String>("", "tool_name").map_err(fault)?
                ));
            }
            notice = Some(format!(
                "你之前说的“{text}”，已查询原操作，没有重新执行。{}",
                if states.is_empty() {
                    "暂时没有可确认的结果。".to_owned()
                } else {
                    states.join("；")
                }
            ));
        }
        tx.execute(sql(
            "UPDATE voice_todos SET attempt=NULL,external_started=FALSE,notice=$2,lookup_attempt=$3 WHERE id=$1",
            vec![id.into(), notice.clone().into(),lookup.into()],
        ))
        .await
        .map_err(fault)?;
        pending.push_back(VoiceTask {
            id,
            revision: row.try_get::<i32>("", "revision").map_err(fault)? as usize,
            text,
            received: row.try_get("", "received").map_err(fault)?,
            notice,
            awaiting_receipt,
        });
    }
    tx.commit().await.map_err(fault)?;
    Ok(pending)
}
