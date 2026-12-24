//! Transactional effect facts and their dispatch intent. No external executor
//! runs inside these transactions, and dispatched work is never re-enqueued.
use chrono::{DateTime, Utc};
use sea_orm::sqlx::postgres::{PgListener, PgPoolOptions};
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, QueryResult,
    Statement, TransactionTrait, Value as SqlValue,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

mod media;
use super::types::*;
use crate::modules::memory::context::{ContextBinding, ContextError, ContextService, ContextUse};

const SELECT_EFFECT: &str = "SELECT to_jsonb(e) || jsonb_build_object('key', jsonb_build_object('user_id', e.user_id, 'request_id', e.request_id, 'invocation_key', e.invocation_key)) AS record FROM execution_effects e ";
const QUEUE_LOCK: i64 = 0x414c_4941_4558_4543;
pub const RECOVERY_GRACE_SECONDS: i64 = 10;

#[derive(Clone)]
pub struct ExecutionRepository {
    db: DatabaseConnection,
}

impl ExecutionRepository {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// LISTEN must precede the first reconciliation read. A held listener
    /// must not reserve a connection needed to approve, claim or commit.
    pub(super) async fn listen(&self, id: Uuid) -> Result<PgListener, sea_orm::sqlx::Error> {
        let options = self.db.get_postgres_connection_pool().connect_options();
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with((*options).clone());
        let mut listener = PgListener::connect_with(&pool).await?;
        listener.listen(&format!("alia_effect_{id}")).await?;
        Ok(listener)
    }

    /// Read the same policy fields used by proposal and claim. A definition with
    /// no current executable row never reaches an AI prompt or a routing index.
    pub(super) async fn visible_catalog(
        &self,
        owner: Uuid,
        tools: &[crate::providers::adapter::ToolDefinition],
    ) -> ExecutionResult<std::collections::HashMap<String, (String, bool)>> {
        let mut visible = std::collections::HashMap::new();
        if tools.is_empty() {
            return Ok(visible);
        }
        let tx = self.db.begin().await?;
        let role = active_user(&tx, owner).await?;
        let definitions: std::collections::HashMap<_, _> = tools
            .iter()
            .map(|tool| (tool.name.as_str(), tool))
            .collect();
        let names: Vec<_> = tools.iter().map(|tool| tool.name.clone()).collect();
        let rows = tx
            .query_all(stmt(
                &format!("{CATALOG_POLICY} WHERE enabled AND name = ANY($1) FOR SHARE"),
                vec![names.into()],
            ))
            .await?;
        for row in rows {
            let catalog: Value = row.try_get("", "policy")?;
            let Some(definition) = catalog["name"]
                .as_str()
                .and_then(|name| definitions.get(name))
            else {
                continue;
            };
            if catalog["source"] == definition.source
                && catalog["parameters"] == definition.parameters
                && permits_role(&role, definition.required_role.as_deref(), &catalog)
            {
                visible.insert(
                    definition.name.clone(),
                    (digest(&catalog)?, catalog["require_confirmation"] == true),
                );
            }
        }
        tx.commit().await?;
        Ok(visible)
    }

    pub async fn propose(&self, input: NewEffect) -> ExecutionResult<EffectRecord> {
        self.propose_tracked(input, None, &mut None).await
    }

    pub(super) async fn propose_tracked(
        &self,
        input: NewEffect,
        expected_catalog: Option<&str>,
        submitted: &mut Option<SubmissionIdentity>,
    ) -> ExecutionResult<EffectRecord> {
        validate_input(&input)?;
        let tx = self.db.begin().await?;
        validate_context(
            &tx,
            input.key.user_id,
            input.key.request_id,
            input.context_id,
            &input.source,
            input.conversation_id,
            input.channel_id.as_deref(),
            input.source_event_id,
            input.source_received_at,
            input.source_privacy_epoch,
        )
        .await?;
        // Serializes this owner's proposal admission; it does not lock another
        // owner's operations while checking the per-owner quota.
        tx.execute(stmt(
            "SELECT pg_advisory_xact_lock(hashtextextended($1, 814774))",
            vec![input.key.user_id.to_string().into()],
        ))
        .await?;
        let catalog = authorize(
            &tx,
            input.key.user_id,
            &input.tool_name,
            input.required_role.as_deref(),
        )
        .await?;
        let catalog_digest = digest(&catalog)?;
        if expected_catalog.is_some_and(|expected| expected != catalog_digest) {
            return Err(ExecutionError::VersionChanged);
        }
        // Retransmission can observe the same invocation later or carry a new
        // model label. Neither changes intent, nor replaces its first source time.
        let mut intent = serde_json::to_value(&input)?;
        if let Value::Object(fields) = &mut intent {
            fields.remove("model_call_id");
            fields.remove("source_received_at");
        }
        let intent_digest = digest(&json!({"request": intent, "catalog_digest": catalog_digest}))?;
        if let Some(existing) = load(
            &tx,
            "WHERE e.user_id=$1 AND e.request_id=$2 AND e.invocation_key=$3 FOR UPDATE OF e",
            vec![
                input.key.user_id.into(),
                input.key.request_id.into(),
                input.key.invocation_key.clone().into(),
            ],
        )
        .await?
        {
            if existing.intent_digest != intent_digest {
                return Err(ExecutionError::IdempotencyConflict);
            }
            *submitted = Some(SubmissionIdentity {
                intent_digest,
                effect_id: existing.effect_id,
            });
            tx.commit().await?;
            return Ok(existing);
        }
        if count(&tx, "SELECT COUNT(*)::bigint AS count FROM execution_effects WHERE user_id=$1 AND status='proposed'", vec![input.key.user_id.into()]).await? >= MAX_PROPOSED_PER_USER {
            return Err(ExecutionError::CapacityExceeded);
        }
        let effect_id = Uuid::new_v4();
        tx.execute(stmt("INSERT INTO execution_effects(effect_id,user_id,request_id,invocation_key,model_call_id,source,conversation_id,channel_id,tool_name,arguments,tool_digest,policy_digest,catalog_digest,intent_digest,requires_confirmation,required_role,source_received_at,source_event_id,source_privacy_epoch,context_id,status) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,'proposed')", vec![
            effect_id.into(), input.key.user_id.into(), input.key.request_id.into(), input.key.invocation_key.into(), input.model_call_id.into(), input.source.into(), input.conversation_id.into(), input.channel_id.into(), input.tool_name.into(), input.arguments.into(), input.tool_digest.into(), input.policy_digest.into(), catalog_digest.into(), intent_digest.into(), (input.requires_confirmation || catalog["require_confirmation"] == true).into(), input.required_role.into(), input.source_received_at.into(), input.source_event_id.into(), input.source_privacy_epoch.into(), input.context_id.into(),
        ])).await?;
        audit(
            &tx,
            effect_id,
            "proposed",
            Some(input.key.user_id),
            json!({}),
        )
        .await?;
        let record = required(&tx, effect_id).await?;
        *submitted = Some(SubmissionIdentity {
            intent_digest: record.intent_digest.clone(),
            effect_id: record.effect_id,
        });
        tx.commit().await?;
        Ok(record)
    }

    pub async fn approve(
        &self,
        owner: Uuid,
        id: Uuid,
        approval: Approval,
    ) -> ExecutionResult<EffectRecord> {
        if owner != approval.actor_id {
            return Err(ExecutionError::Unauthorized(
                "approval actor must own the effect".into(),
            ));
        }
        let tx = self.db.begin().await?;
        let observed = load(
            &tx,
            "WHERE e.effect_id=$1 AND e.user_id=$2",
            vec![id.into(), owner.into()],
        )
        .await?
        .ok_or(ExecutionError::NotFound)?;
        validate_effect_context(&tx, &observed).await?;
        authorize(
            &tx,
            owner,
            &observed.tool_name,
            observed.required_role.as_deref(),
        )
        .await?;
        let record = owned_locked(&tx, owner, id).await?;
        if record.intent_digest != observed.intent_digest
            || record.context_id != observed.context_id
        {
            return Err(ExecutionError::IdempotencyConflict);
        }
        if record.intent_digest != approval.expected_intent_digest {
            return Err(ExecutionError::IdempotencyConflict);
        }
        if record.status != EffectStatus::Proposed {
            if record.approved_by == Some(owner) && record.status != EffectStatus::Cancelled {
                tx.commit().await?;
                return Ok(record);
            }
            return Err(ExecutionError::InvalidTransition(
                "only proposed effects can be approved".into(),
            ));
        }
        validate_catalog(&tx, &record).await?;
        if approval.kind == ApprovalKind::Automatic && record.requires_confirmation {
            return Err(ExecutionError::Unauthorized(
                "explicit confirmation required".into(),
            ));
        }
        tx.execute(stmt(
            "SELECT pg_advisory_xact_lock($1)",
            vec![QUEUE_LOCK.into()],
        ))
        .await?;
        if count(
            &tx,
            "SELECT COUNT(*)::bigint AS count FROM execution_outbox",
            vec![],
        )
        .await?
            >= MAX_PENDING
        {
            return Err(ExecutionError::CapacityExceeded);
        }
        let kind = match approval.kind {
            ApprovalKind::Automatic => "automatic",
            ApprovalKind::Explicit => "explicit",
        };
        tx.execute(stmt("UPDATE execution_effects SET status='approved',approved_by=$2,approval_kind=$3,approved_at=clock_timestamp(),approval_expires_at=clock_timestamp()+($4::bigint*interval '1 second'),updated_at=clock_timestamp() WHERE effect_id=$1", vec![id.into(), owner.into(), kind.into(), (APPROVAL_VALIDITY.as_secs() as i64).into()])).await?;
        tx.execute(stmt(
            "INSERT INTO execution_outbox(effect_id) VALUES($1)",
            vec![id.into()],
        ))
        .await?;
        audit(
            &tx,
            id,
            "approved",
            Some(owner),
            json!({"kind":approval.kind,"intent_digest":record.intent_digest}),
        )
        .await?;
        let result = required(&tx, id).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn pending(&self, limit: u32) -> ExecutionResult<Vec<EffectRecord>> {
        load_many(&self.db, "JOIN execution_outbox o ON o.effect_id=e.effect_id WHERE e.status='approved' ORDER BY o.created_at,e.effect_id LIMIT $1", vec![(limit.clamp(1, MAX_PENDING as u32) as i64).into()]).await
    }

    pub async fn claim(&self, request: ClaimRequest) -> ExecutionResult<Option<ExecutionClaim>> {
        if request.worker_id.is_nil()
            || request.execution_timeout.is_zero()
            || request.execution_timeout > MAX_EXECUTION_TIMEOUT
        {
            return Err(ExecutionError::InvalidInput(
                "invalid worker identity or execution deadline".into(),
            ));
        }
        let tx = self.db.begin().await?;
        let Some(record) =
            load(&tx, "WHERE e.effect_id=$1", vec![request.effect_id.into()]).await?
        else {
            return Ok(None);
        };
        if record.status != EffectStatus::Approved {
            return Ok(None);
        }
        // Validate roots before the effect row lock, matching context reads.
        // The immutable intent is compared again after acquiring that lock.
        let source_valid: ExecutionResult<()> = async {
            validate_effect_context(&tx, &record).await?;
            active_user(&tx, record.key.user_id).await?;
            Ok(())
        }
        .await;
        let locked = owned_locked(&tx, record.key.user_id, record.effect_id).await?;
        if locked.status != EffectStatus::Approved {
            return Ok(None);
        }
        if locked.intent_digest != record.intent_digest || locked.context_id != record.context_id {
            return Err(ExecutionError::IdempotencyConflict);
        }
        let record = locked;
        let has_intent = tx
            .query_one(stmt(
                "SELECT effect_id FROM execution_outbox WHERE effect_id=$1",
                vec![record.effect_id.into()],
            ))
            .await?
            .is_some();
        if !has_intent {
            return Err(ExecutionError::InvalidTransition(
                "approved effect has no outbox intent".into(),
            ));
        }
        let preflight = async {
            source_valid?;
            validate_catalog(&tx, &record).await?;
            if record.tool_digest != request.expected_tool_digest
                || record.policy_digest != request.expected_policy_digest
            {
                return Err(ExecutionError::VersionChanged);
            }
            Ok(())
        }
        .await;
        if let Err(error) = preflight {
            match error {
                ExecutionError::IdentityUnlinked
                | ExecutionError::Unauthorized(_)
                | ExecutionError::VersionChanged => {
                    reject_in_transaction(&tx, &record, &error.to_string()).await?;
                    tx.commit().await?;
                    return Ok(None);
                }
                other => return Err(other),
            }
        }
        let claim_id = Uuid::new_v4();
        let millis = i64::try_from(request.execution_timeout.as_millis())
            .map_err(|_| ExecutionError::InvalidInput("execution duration overflow".into()))?
            .max(1);
        // Lock waits during authorization may have consumed the remaining
        // approval lifetime. Check the database clock in the dispatch write.
        let claimed = tx
            .execute(stmt(
                "UPDATE execution_effects SET status='dispatched',claim_id=$2,worker_id=$3,
                    deadline_at=clock_timestamp()+($4::bigint*interval '1 millisecond'),
                    updated_at=clock_timestamp()
                 WHERE effect_id=$1 AND status='approved' AND approval_expires_at>clock_timestamp()",
                vec![record.effect_id.into(), claim_id.into(), request.worker_id.into(), millis.into()],
            ))
            .await?;
        if claimed.rows_affected() != 1 {
            let error = ExecutionError::Unauthorized("approval expired".into());
            reject_in_transaction(&tx, &record, &error.to_string()).await?;
            tx.commit().await?;
            return Ok(None);
        }
        tx.execute(stmt(
            "DELETE FROM execution_outbox WHERE effect_id=$1",
            vec![record.effect_id.into()],
        ))
        .await?;
        audit(
            &tx,
            record.effect_id,
            "dispatched",
            None,
            json!({"claim_id":claim_id,"worker_id":request.worker_id}),
        )
        .await?;
        let effect = required(&tx, record.effect_id).await?;
        let deadline_at = effect
            .deadline_at
            .ok_or_else(|| ExecutionError::InvalidTransition("dispatch has no deadline".into()))?;
        tx.commit().await?;
        Ok(Some(ExecutionClaim {
            effect,
            claim_id,
            deadline_at,
        }))
    }

    pub async fn complete(
        &self,
        claim_id: Uuid,
        outcome: Completion,
    ) -> ExecutionResult<EffectRecord> {
        // A generic completion cannot mint a host-native presentation.
        if matches!(&outcome, Completion::Succeeded { receipt } if receipt.get("presentation").is_some())
        {
            return Err(ExecutionError::InvalidInput(
                "native receipt requires worker validation".into(),
            ));
        }
        self.complete_with_media(claim_id, outcome, &[]).await
    }

    pub(super) async fn complete_with_media(
        &self,
        claim_id: Uuid,
        mut outcome: Completion,
        images: &[super::receipt::Image],
    ) -> ExecutionResult<EffectRecord> {
        if serde_json::to_vec(&outcome)?.len() > MAX_RECEIPT_BYTES {
            return Err(ExecutionError::InvalidInput(
                "execution receipt exceeds 64 KiB".into(),
            ));
        }
        let tx = self.db.begin().await?;
        let record = load(
            &tx,
            "WHERE e.claim_id=$1 FOR UPDATE OF e",
            vec![claim_id.into()],
        )
        .await?
        .ok_or(ExecutionError::NotFound)?;
        if record.status != EffectStatus::Dispatched {
            if record.completion.as_ref() == Some(&outcome)
                || (!images.is_empty()
                    && record.completion
                        == Some(super::receipt::unavailable(
                            &record.model_call_id,
                            "media_storage_unavailable",
                        )))
            {
                tx.commit().await?;
                return Ok(record);
            }
            return Err(ExecutionError::CompletionConflict);
        }
        if !images.is_empty() {
            // Savepoint keeps a failed media insert from changing a known
            // execution fact or leaving partial objects behind.
            let media_tx = tx.begin().await?;
            if media::insert(&media_tx, &record, images).await.is_ok() {
                media_tx.commit().await?;
            } else {
                media_tx.rollback().await?;
                outcome =
                    super::receipt::unavailable(&record.model_call_id, "media_storage_unavailable");
            }
        }
        let encoded = serde_json::to_value(&outcome)?;
        let status = match outcome {
            Completion::Succeeded { .. } => "succeeded",
            Completion::Failed { .. } => "failed",
            Completion::Unknown { .. } => "unknown",
        };
        tx.execute(stmt("UPDATE execution_effects SET status=$2,completion=$3,updated_at=clock_timestamp() WHERE effect_id=$1", vec![record.effect_id.into(), status.into(), encoded.clone().into()])).await?;
        audit(
            &tx,
            record.effect_id,
            status,
            None,
            json!({"claim_id":claim_id,"completion":encoded}),
        )
        .await?;
        let result = required(&tx, record.effect_id).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn cancel(&self, owner: Uuid, id: Uuid) -> ExecutionResult<EffectRecord> {
        let tx = self.db.begin().await?;
        active_user(&tx, owner).await?;
        let record = owned_locked(&tx, owner, id).await?;
        if record.status == EffectStatus::Cancelled {
            tx.commit().await?;
            return Ok(record);
        }
        if !matches!(
            record.status,
            EffectStatus::Proposed | EffectStatus::Approved
        ) {
            return Err(ExecutionError::InvalidTransition(
                "a dispatched effect cannot be cancelled by withdrawing its response".into(),
            ));
        }
        tx.execute(stmt(
            "DELETE FROM execution_outbox WHERE effect_id=$1",
            vec![id.into()],
        ))
        .await?;
        tx.execute(stmt("UPDATE execution_effects SET status='cancelled',updated_at=clock_timestamp() WHERE effect_id=$1", vec![id.into()])).await?;
        audit(&tx, id, "cancelled", Some(owner), json!({})).await?;
        let result = required(&tx, id).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn reject_undispatched(
        &self,
        id: Uuid,
        expected_intent_digest: &str,
        reason: &str,
    ) -> ExecutionResult<EffectRecord> {
        let tx = self.db.begin().await?;
        let record = load(&tx, "WHERE e.effect_id=$1 FOR UPDATE OF e", vec![id.into()])
            .await?
            .ok_or(ExecutionError::NotFound)?;
        if record.intent_digest != expected_intent_digest {
            return Err(ExecutionError::IdempotencyConflict);
        }
        if !matches!(
            record.status,
            EffectStatus::Proposed | EffectStatus::Approved
        ) {
            return Err(ExecutionError::InvalidTransition(
                "effect already dispatched or terminal".into(),
            ));
        }
        reject_in_transaction(&tx, &record, reason).await?;
        let result = required(&tx, id).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn recover_expired(&self, limit: u32) -> ExecutionResult<u64> {
        let tx = self.db.begin().await?;
        tx.execute(stmt(
            "DELETE FROM execution_media WHERE media_id IN (
                SELECT media_id FROM execution_media WHERE expires_at <= clock_timestamp()
                ORDER BY expires_at LIMIT 256 FOR UPDATE SKIP LOCKED)",
            vec![],
        ))
        .await?;
        let expired = load_many(&tx, "WHERE e.status='dispatched' AND e.deadline_at < clock_timestamp()-($1::bigint*interval '1 second') ORDER BY e.deadline_at LIMIT $2 FOR UPDATE OF e SKIP LOCKED", vec![RECOVERY_GRACE_SECONDS.into(), (limit.clamp(1, MAX_PENDING as u32) as i64).into()]).await?;
        for effect in &expired {
            let completion = serde_json::to_value(Completion::Unknown {
                reason:
                    "dispatch deadline expired without a durable receipt; do not retry execution"
                        .into(),
            })?;
            tx.execute(stmt("UPDATE execution_effects SET status='unknown',completion=$2,updated_at=clock_timestamp() WHERE effect_id=$1", vec![effect.effect_id.into(), completion.clone().into()])).await?;
            audit(
                &tx,
                effect.effect_id,
                "recovered_unknown",
                None,
                json!({"claim_id":effect.claim_id,"completion":completion}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(expired.len() as u64)
    }

    pub async fn get(&self, owner: Uuid, id: Uuid) -> ExecutionResult<Option<EffectRecord>> {
        load(
            &self.db,
            "WHERE e.user_id=$1 AND e.effect_id=$2",
            vec![owner.into(), id.into()],
        )
        .await
    }

    pub(super) async fn get_by_key(
        &self,
        key: &EffectKey,
    ) -> ExecutionResult<Option<EffectRecord>> {
        load(
            &self.db,
            "WHERE e.user_id=$1 AND e.request_id=$2 AND e.invocation_key=$3",
            vec![
                key.user_id.into(),
                key.request_id.into(),
                key.invocation_key.clone().into(),
            ],
        )
        .await
    }

    pub async fn list(
        &self,
        owner: Uuid,
        before: Option<Uuid>,
        limit: u32,
        request: Option<Uuid>,
    ) -> ExecutionResult<Vec<EffectRecord>> {
        load_many(
            &self.db,
            "WHERE e.user_id=$1 AND ($2::uuid IS NULL OR e.request_id=$2) \
             AND ($3::uuid IS NULL OR (e.created_at,e.effect_id)<(SELECT p.created_at,p.effect_id \
             FROM execution_effects p WHERE p.effect_id=$3 AND p.user_id=$1 \
             AND ($2::uuid IS NULL OR p.request_id=$2))) \
             ORDER BY e.created_at DESC,e.effect_id DESC LIMIT $4",
            vec![
                owner.into(),
                request.into(),
                before.into(),
                i64::from(limit.clamp(1, 100)).into(),
            ],
        )
        .await
    }
}

fn stmt(sql: impl Into<String>, values: Vec<SqlValue>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}
fn parse(row: QueryResult) -> ExecutionResult<EffectRecord> {
    Ok(serde_json::from_value(row.try_get("", "record")?)?)
}
async fn load<C: ConnectionTrait>(
    db: &C,
    predicate: &str,
    values: Vec<SqlValue>,
) -> ExecutionResult<Option<EffectRecord>> {
    db.query_one(stmt(format!("{SELECT_EFFECT}{predicate}"), values))
        .await?
        .map(parse)
        .transpose()
}
async fn load_many<C: ConnectionTrait>(
    db: &C,
    predicate: &str,
    values: Vec<SqlValue>,
) -> ExecutionResult<Vec<EffectRecord>> {
    db.query_all(stmt(format!("{SELECT_EFFECT}{predicate}"), values))
        .await?
        .into_iter()
        .map(parse)
        .collect()
}
async fn required(tx: &DatabaseTransaction, id: Uuid) -> ExecutionResult<EffectRecord> {
    load(tx, "WHERE e.effect_id=$1", vec![id.into()])
        .await?
        .ok_or(ExecutionError::NotFound)
}
async fn owned_locked(
    tx: &DatabaseTransaction,
    owner: Uuid,
    id: Uuid,
) -> ExecutionResult<EffectRecord> {
    load(
        tx,
        "WHERE e.effect_id=$1 AND e.user_id=$2 FOR UPDATE OF e",
        vec![id.into(), owner.into()],
    )
    .await?
    .ok_or(ExecutionError::NotFound)
}
async fn count(tx: &DatabaseTransaction, sql: &str, values: Vec<SqlValue>) -> ExecutionResult<u64> {
    let value: i64 = tx
        .query_one(stmt(sql, values))
        .await?
        .ok_or_else(|| ExecutionError::InvalidTransition("count returned no row".into()))?
        .try_get("", "count")?;
    Ok(value as u64)
}
pub fn digest(value: &impl Serialize) -> ExecutionResult<String> {
    let mut value = serde_json::to_value(value)?;
    value.sort_all_objects();
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&value)?)))
}

async fn active_user(tx: &DatabaseTransaction, id: Uuid) -> ExecutionResult<String> {
    let row = tx
        .query_one(stmt(
            "SELECT role,status FROM users WHERE id=$1 FOR SHARE",
            vec![id.into()],
        ))
        .await?
        .ok_or(ExecutionError::IdentityUnlinked)?;
    let status: String = row.try_get("", "status")?;
    if status != "active" {
        return Err(ExecutionError::Unauthorized("account is not active".into()));
    }
    Ok(row.try_get("", "role")?)
}

async fn validate_effect_context(
    tx: &DatabaseTransaction,
    effect: &EffectRecord,
) -> ExecutionResult<()> {
    validate_context(
        tx,
        effect.key.user_id,
        effect.key.request_id,
        effect.context_id,
        &effect.source,
        effect.conversation_id,
        effect.channel_id.as_deref(),
        effect.source_event_id,
        effect.source_received_at,
        effect.source_privacy_epoch,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn validate_context(
    tx: &DatabaseTransaction,
    owner: Uuid,
    request: Uuid,
    context_id: Option<Uuid>,
    source_kind: &str,
    conversation_id: Option<Uuid>,
    channel_id: Option<&str>,
    source_event_id: Option<Uuid>,
    received_at: DateTime<Utc>,
    epoch: Option<i64>,
) -> ExecutionResult<()> {
    let Some(context_id) = context_id else {
        if source_kind == "ai" {
            return Err(ExecutionError::Unauthorized(
                "AI effect has no original context lease".into(),
            ));
        }
        return Ok(());
    };
    let epoch = epoch
        .ok_or_else(|| ExecutionError::Unauthorized("context source epoch is absent".into()))?;
    let checked = ContextService::validate_in_transaction(
        tx,
        &ContextBinding {
            context_id,
            owner_id: owner,
            request_id: request,
            source_event_id,
            source_privacy_epoch: epoch,
        },
        ContextUse::Execution,
    )
    .await
    .map_err(|error| match error.downcast_ref::<ContextError>() {
        Some(ContextError::Revoked(_) | ContextError::PolicyChanged) => {
            ExecutionError::Unauthorized(error.to_string())
        }
        _ => ExecutionError::Database(sea_orm::DbErr::Custom(format!(
            "context validation failed: {error:#}"
        ))),
    })?;
    let original = checked.lease.source();
    if original.conversation_id != conversation_id
        || Some(original.channel_id.as_str()) != channel_id
        || original.source_received_at.timestamp_micros() != received_at.timestamp_micros()
    {
        return Err(ExecutionError::Unauthorized(
            "effect differs from its original context source".into(),
        ));
    }
    Ok(())
}

const CATALOG_POLICY: &str = "SELECT jsonb_build_object('name',name,'source',source,'parameters',parameters,'enabled',enabled,'require_confirmation',require_confirmation,'required_role',required_role) AS policy FROM tools";

fn permits_role(role: &str, required_role: Option<&str>, catalog: &Value) -> bool {
    [required_role, catalog["required_role"].as_str()]
        .into_iter()
        .flatten()
        .all(|required| required == "user" || (required == "admin" && role == "admin"))
}

async fn authorize(
    tx: &DatabaseTransaction,
    owner: Uuid,
    tool: &str,
    required_role: Option<&str>,
) -> ExecutionResult<Value> {
    let role = active_user(tx, owner).await?;
    let row = tx
        .query_one(stmt(
            &format!("{CATALOG_POLICY} WHERE name=$1 FOR SHARE"),
            vec![tool.into()],
        ))
        .await?
        .ok_or_else(|| ExecutionError::Unauthorized("tool is not registered".into()))?;
    let catalog: Value = row.try_get("", "policy")?;
    if catalog["enabled"] != true {
        return Err(ExecutionError::Unauthorized("tool is disabled".into()));
    }
    if !permits_role(&role, required_role, &catalog) {
        return Err(ExecutionError::Unauthorized(
            "current role cannot execute this tool".into(),
        ));
    }
    Ok(catalog)
}

async fn validate_catalog(tx: &DatabaseTransaction, record: &EffectRecord) -> ExecutionResult<()> {
    let catalog = authorize(
        tx,
        record.key.user_id,
        &record.tool_name,
        record.required_role.as_deref(),
    )
    .await?;
    if digest(&catalog)? != record.catalog_digest {
        return Err(ExecutionError::VersionChanged);
    }
    Ok(())
}

async fn audit(
    tx: &DatabaseTransaction,
    id: Uuid,
    event: &str,
    actor: Option<Uuid>,
    evidence: Value,
) -> ExecutionResult<()> {
    // PostgreSQL publishes only on COMMIT. The notification carries no
    // outcome or authority. Every observer reads the original owned row.
    tx.execute(stmt(
        "INSERT INTO execution_events(event_id,effect_id,event_type,actor_id,evidence)
         VALUES($1,$2,$3,$4,$5) RETURNING pg_notify('alia_effect_' || effect_id::text, '')",
        vec![
            Uuid::new_v4().into(),
            id.into(),
            event.into(),
            actor.into(),
            evidence.into(),
        ],
    ))
    .await?;
    Ok(())
}

async fn reject_in_transaction(
    tx: &DatabaseTransaction,
    record: &EffectRecord,
    reason: &str,
) -> ExecutionResult<()> {
    let reason: String = reason.chars().take(2048).collect();
    let completion = serde_json::to_value(Completion::Failed {
        evidence: json!({"execution_started":false,"reason":reason}),
    })?;
    tx.execute(stmt(
        "DELETE FROM execution_outbox WHERE effect_id=$1",
        vec![record.effect_id.into()],
    ))
    .await?;
    tx.execute(stmt("UPDATE execution_effects SET status='failed',completion=$2,updated_at=clock_timestamp() WHERE effect_id=$1", vec![record.effect_id.into(), completion.clone().into()])).await?;
    audit(
        tx,
        record.effect_id,
        "rejected_before_dispatch",
        None,
        completion,
    )
    .await
}

fn validate_input(input: &NewEffect) -> ExecutionResult<()> {
    if input.source_privacy_epoch.is_some_and(|epoch| epoch < 0) {
        return Err(ExecutionError::InvalidInput(
            "source privacy epoch must be non-negative".into(),
        ));
    }
    let valid_digest =
        |value: &str| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit());
    if input.key.user_id.is_nil() {
        return Err(ExecutionError::IdentityUnlinked);
    }
    if input.key.request_id.is_nil()
        || input.key.invocation_key.is_empty()
        || input.key.invocation_key.len() > 128
        || input.model_call_id.len() > 256
        || input.source.is_empty()
        || input.source.len() > 64
        || input.tool_name.is_empty()
        || input.tool_name.len() > 128
        || input.channel_id.as_ref().is_some_and(|id| id.len() > 256)
        || !valid_digest(&input.tool_digest)
        || !valid_digest(&input.policy_digest)
        || input
            .required_role
            .as_ref()
            .is_some_and(|role| role != "user" && role != "admin")
    {
        return Err(ExecutionError::InvalidInput(
            "invalid effect identity or policy metadata".into(),
        ));
    }
    if !input.arguments.is_object()
        || serde_json::to_vec(&input.arguments)?.len() > MAX_ARGUMENT_BYTES
    {
        return Err(ExecutionError::InvalidInput(
            "tool arguments must be an object of at most 16 KiB".into(),
        ));
    }
    Ok(())
}
