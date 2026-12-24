//! Execution-only media. No web, preview or attachment API resolves these IDs.
use super::*;
use crate::modules::execution::{
    ToolPermit,
    receipt::{Image, MAX_IMAGES, MAX_PARTS, StoredPart},
};
use crate::providers::adapter::{ToolContentPart, ToolContext, ToolPresentation, ToolResult};
use base64::{Engine, engine::general_purpose::STANDARD};

const OWNER_BYTES: i64 = 16 * 1024 * 1024;

fn denied() -> ExecutionError {
    ExecutionError::Unauthorized("tool receipt unavailable or unrelated to this invocation".into())
}

pub(super) async fn insert(
    tx: &DatabaseTransaction,
    record: &EffectRecord,
    images: &[Image],
) -> ExecutionResult<()> {
    // Bound storage across simultaneous effects for the same principal.
    tx.execute(stmt(
        "SELECT pg_advisory_xact_lock(hashtextextended($1, 814775))",
        vec![record.key.user_id.to_string().into()],
    ))
    .await?;
    let used: i64 = tx
        .query_one(stmt(
            "SELECT COALESCE(sum(octet_length(m.bytes)),0)::bigint AS n
         FROM execution_media m JOIN execution_effects e USING(effect_id) WHERE e.user_id=$1",
            vec![record.key.user_id.into()],
        ))
        .await?
        .ok_or_else(denied)?
        .try_get("", "n")?;
    if used + images.iter().map(|m| m.bytes.len() as i64).sum::<i64>() > OWNER_BYTES {
        return Err(ExecutionError::CapacityExceeded);
    }
    for image in images {
        tx.execute(stmt(
            "INSERT INTO execution_media(media_id, effect_id, claim_id, ordinal, mime_type, bytes)
             VALUES($1,$2,$3,$4,$5,$6)",
            vec![
                image.id.into(),
                record.effect_id.into(),
                record.claim_id.into(),
                image.ordinal.into(),
                image.mime.as_str().into(),
                image.bytes.clone().into(),
            ],
        ))
        .await?;
    }
    Ok(())
}

impl ExecutionRepository {
    /// Look up content only after the current active account, context, catalog,
    /// original claim, model label, intent and completion have all been matched.
    pub(in crate::modules::execution) async fn presentation(
        &self,
        ctx: &ToolContext,
        permit: &ToolPermit,
        result: &ToolResult,
        images_allowed: bool,
    ) -> ExecutionResult<ToolPresentation> {
        let mut evidence = result.output.clone();
        let effect_id: Uuid = serde_json::from_value(evidence["effect_id"].clone())?;
        let tx = self.db.begin().await?;
        let record = load(
            &tx,
            "WHERE e.effect_id=$1 AND e.user_id=$2 AND e.request_id=$3 AND e.invocation_key=$4
             AND e.model_call_id=$5 AND e.status='succeeded' AND e.context_id=$6 FOR SHARE OF e",
            vec![
                effect_id.into(),
                ctx.user_id.into(),
                ctx.request_id.into(),
                ctx.invocation_key.clone().into(),
                result.call_id.clone().into(),
                ctx.context_id.into(),
            ],
        )
        .await?
        .ok_or_else(denied)?;
        let claim_id = record.claim_id.ok_or_else(denied)?;
        let Some(Completion::Succeeded { receipt }) = record.completion.as_ref() else {
            return Err(denied());
        };
        if !result.success
            || ctx.source != "ai"
            || record.source != ctx.source
            || record.source_event_id != ctx.source_event_id
            || record.source_privacy_epoch != ctx.source_privacy_epoch
            || record.conversation_id != ctx.conversation_id
            || record.channel_id != ctx.channel_id
            || record.source_received_at.timestamp_micros()
                != ctx.source_received_at.timestamp_micros()
            || record.approved_by != Some(ctx.user_id)
            || (record.requires_confirmation
                && record.approval_kind != Some(ApprovalKind::Explicit))
            || !permit.matches(&record)
            || receipt["success"] != true
            || receipt["call_id"] != record.model_call_id
            || evidence["context_id"] != json!(record.context_id)
            || evidence["status"] != "succeeded"
            || evidence["model_call_id"] != record.model_call_id
            || evidence["tool_name"] != record.tool_name
            || evidence["intent_digest"] != record.intent_digest
            || evidence["completion"] != json!(record.completion)
            || ctx
                .cancel
                .as_ref()
                .is_some_and(|token| token.is_cancelled())
        {
            return Err(denied());
        }
        validate_effect_context(&tx, &record).await?;
        validate_catalog(&tx, &record).await?;
        let stored = evidence["completion"]["receipt"]
            .as_object_mut()
            .and_then(|r| r.remove("presentation"))
            .ok_or_else(denied)?;
        let parts: Vec<StoredPart> = serde_json::from_value(stored)?;
        let image_count = parts
            .iter()
            .filter(|p| matches!(p, StoredPart::Image { .. }))
            .count();
        if !(1..=MAX_PARTS).contains(&parts.len())
            || image_count > MAX_IMAGES
            || (image_count != 0 && !images_allowed)
        {
            return Err(denied());
        }
        if image_count > 0 {
            // Gemini transports images separately in functionResponse.parts.
            // Keep each image's place among the original text and JSON blocks.
            let order = parts
                .iter()
                .map(|p| match p {
                    StoredPart::Text { .. } => "text",
                    StoredPart::Json { .. } => "json",
                    StoredPart::Image { .. } => "image",
                })
                .collect::<Vec<_>>();
            evidence["completion"]["receipt"]["part_order"] = json!(order);
        }
        let mut output = vec![ToolContentPart::json(evidence)];
        for (ordinal, part) in parts.into_iter().enumerate() {
            output.push(match part {
                StoredPart::Text { text } => ToolContentPart::text(text),
                StoredPart::Json { value } => ToolContentPart::json(value),
                StoredPart::Image {
                    media_id,
                    mime_type,
                    digest,
                } => {
                    let bytes: Vec<u8> = tx
                        .query_one(stmt(
                            "SELECT bytes FROM execution_media
                         WHERE media_id=$1 AND effect_id=$2 AND claim_id=$3 AND ordinal=$4
                         AND mime_type=$5 AND expires_at>clock_timestamp() FOR SHARE",
                            vec![
                                media_id.into(),
                                effect_id.into(),
                                claim_id.into(),
                                (ordinal as i32).into(),
                                mime_type.as_str().into(),
                            ],
                        ))
                        .await?
                        .ok_or_else(denied)?
                        .try_get("", "bytes")?;
                    if format!("{:x}", Sha256::digest(&bytes)) != digest {
                        return Err(denied());
                    }
                    ToolContentPart::image_base64(STANDARD.encode(bytes), mime_type)
                }
            });
        }
        tx.commit().await?;
        ToolPresentation::parts(output).map_err(|_| denied())
    }
}
