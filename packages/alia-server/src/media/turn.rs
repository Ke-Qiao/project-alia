use super::{HistoryPart, InputPart, MAX_RAW_BYTES, NativePart, fingerprint, ranges};
use crate::{
    deployment::{DeploymentSnapshot, PartKind, TurnDemand},
    error::{AppError, Result},
    modules::memory::context::GenerationContext,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use sea_orm::{
    ConnectionTrait, DatabaseBackend::Postgres, DatabaseConnection, DatabaseTransaction, Statement,
};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::{Arc, OnceLock},
};
use uuid::Uuid;

struct Object {
    mime: String,
    digest: String,
    metadata: serde_json::Value,
    size: usize,
}

pub(crate) struct Access {
    db: DatabaseConnection,
    owner: Uuid,
    session: Uuid,
    target: Vec<String>,
    original: String,
    supported: bool,
    office: bool,
    objects: HashMap<Uuid, Object>,
    bytes: usize,
    encoded_bytes: usize,
    history: OnceLock<History>,
    admitted_history: HashSet<Uuid>,
    /// Immutable destination identities, already intersected for every object.
    recipients: HashSet<String>,
    summarizers: HashSet<String>,
    pub(crate) converters: crate::modules::interaction::admission::Converters,
}

fn invalid() -> AppError {
    AppError::Validation("invalid or unsupported media selection".into())
}

fn intersect_destinations(
    granted: &mut HashSet<String>,
    destinations: Option<&serde_json::Value>,
    original: &str,
) {
    // A previously staged object without an explicit list was authorized for
    // the original binding only. Never widen that grant at a later admission.
    granted.retain(|target| match destinations {
        Some(list) => list
            .as_array()
            .is_some_and(|ids| ids.iter().any(|i| i == target.as_str())),
        None => target == original,
    });
}

fn part_kind(part: &HistoryPart) -> PartKind {
    match part {
        HistoryPart::Text { .. } => PartKind::Text,
        HistoryPart::Image { .. } => PartKind::Image,
        HistoryPart::Audio { .. } => PartKind::Audio,
        // The MP4 inspector requires exactly one validated, synchronized
        // audio track, and range extraction preserves it.
        HistoryPart::Video { .. } => PartKind::VideoAudio,
        HistoryPart::Document { mime_type, .. } if mime_type == "application/pdf" => PartKind::Pdf,
        HistoryPart::Document { .. } => PartKind::Office,
    }
}

impl Access {
    pub(crate) async fn authorize(
        db: &DatabaseConnection,
        owner: Uuid,
        session: Uuid,
        deployment: &DeploymentSnapshot,
        parts: &[InputPart],
    ) -> Result<(Self, String)> {
        let mut access = Self {
            db: db.clone(),
            owner,
            session,
            target: super::media_grants(deployment),
            original: super::destination(deployment, &deployment.conversation),
            admitted_history: HashSet::new(),
            recipients: super::recipients(deployment).into_iter().collect(),
            summarizers: super::summarizers(deployment).into_iter().collect(),
            converters: Default::default(),
            office: deployment
                .models
                .values()
                .any(|model| model.combinations.iter().any(|s| s == "office_documents")),
            supported: true,
            objects: HashMap::new(),
            bytes: 0,
            encoded_bytes: 0,
            history: OnceLock::new(),
        };
        let mut identities = Vec::new();
        for id in parts.iter().filter_map(InputPart::id) {
            if let std::collections::hash_map::Entry::Vacant(entry) = access.objects.entry(id) {
                let row=db.query_one(Statement::from_sql_and_values(Postgres,
                    "SELECT digest,mime_type,metadata,octet_length(bytes) AS size FROM active_web_media
                     WHERE media_id=$1 AND owner_id=$2 AND session_id=$3 AND (deployment=ANY($4::text[]) OR metadata->'destinations' ?| $4::text[]) AND NOT preview_only",
                    [id.into(),owner.into(),session.into(),access.target.clone().into()]))
                    .await.map_err(AppError::Database)?.ok_or(AppError::Forbidden)?;
                let object = Object {
                    mime: row.try_get("", "mime_type").map_err(AppError::Database)?,
                    digest: row.try_get("", "digest").map_err(AppError::Database)?,
                    metadata: row.try_get("", "metadata").map_err(AppError::Database)?,
                    size: row.try_get::<i32>("", "size").map_err(AppError::Database)? as usize,
                };
                intersect_destinations(
                    &mut access.recipients,
                    object.metadata.get("destinations"),
                    &access.original,
                );
                intersect_destinations(
                    &mut access.summarizers,
                    object.metadata.get("summarizers"),
                    &access.original,
                );
                entry.insert(object);
            }
            let object = &access.objects[&id];
            access.bytes += object.size;
            // Each inlineData value is padded independently, including duplicates.
            access.encoded_bytes += object.size.div_ceil(3) * 4;
            identities.push(fingerprint(&(
                &object.mime,
                &object.digest,
                &object.metadata,
            )));
        }
        // Bind the UUID, typed selectors, file identity and measured time bases.
        let digest = fingerprint(&(parts, identities));
        Ok((access, digest))
    }

    /// Metadata only. Current and historical parts are still ordered and
    /// repeated references count toward both byte limits on every occurrence.
    pub(crate) async fn requirements(
        &mut self,
        deployment: &DeploymentSnapshot,
        parts: &[HistoryPart],
        history: &[(Uuid, bool, usize)],
        demand: &mut TurnDemand,
    ) -> anyhow::Result<()> {
        demand.parts = parts.iter().map(part_kind).collect();
        demand.bytes = self.bytes;
        let mut encoded = self.encoded_bytes;
        for &(id, native, _) in history {
            if !native {
                demand.history.push(PartKind::Text);
                continue;
            }
            let rows = self.db.query_all(Statement::from_sql_and_values(Postgres,
                "SELECT l.media_id,l.ordinal,m.metadata,octet_length(m.bytes) AS size,
                    (SELECT jsonb_agg(CASE WHEN p->>'type'='text'
                        THEN jsonb_build_object('type','text','text','') ELSE p END ORDER BY ordinal)
                     FROM jsonb_array_elements(c.parts) WITH ORDINALITY AS entry(p,ordinal)) AS parts
                 FROM chat_messages c JOIN message_media l ON l.message_id=c.id AND l.allow_history
                 LEFT JOIN active_web_media m ON m.media_id=l.media_id AND m.owner_id=$2 AND m.session_id=$3
                  AND (m.deployment=ANY($4::text[]) OR m.metadata->'destinations' ?| $4::text[]) AND m.allow_history AND NOT m.preview_only
                 WHERE c.id=$1 AND c.user_id=$2::text AND c.session_id=$3 AND c.role='user' ORDER BY l.ordinal",
                 [id.into(),self.owner.into(),self.session.into(),self.target.clone().into()])).await?;
            let Some(row) = rows.first() else {
                demand.history.push(PartKind::Text);
                continue;
            };
            let original: Vec<HistoryPart> = serde_json::from_value(row.try_get("", "parts")?)?;
            let mut authorized = HashSet::new();
            for row in rows {
                let position = row.try_get::<i32>("", "ordinal")? as usize;
                let media_id = row.try_get::<Uuid>("", "media_id")?;
                anyhow::ensure!(
                    original
                        .get(position)
                        .and_then(HistoryPart::reference)
                        .is_some_and(|(id, _)| id == media_id),
                    "history changed"
                );
                let size = row
                    .try_get::<Option<i32>>("", "size")?
                    .ok_or_else(|| anyhow::anyhow!("historical media revoked"))?
                    as usize;
                demand.bytes += size;
                encoded += size.div_ceil(3) * 4;
                intersect_destinations(
                    &mut self.recipients,
                    row.try_get::<serde_json::Value>("", "metadata")?
                        .get("destinations"),
                    &self.original,
                );
                self.admitted_history.insert(media_id);
                authorized.insert(position);
            }
            demand.history.extend(
                original
                    .iter()
                    .enumerate()
                    .filter(|(i, p)| p.reference().is_none() || authorized.contains(i))
                    .map(|(_, p)| part_kind(p)),
            );
        }
        anyhow::ensure!(
            demand.bytes <= MAX_RAW_BYTES && encoded <= super::MAX_ENCODED_BYTES,
            "media exceeds turn budget"
        );
        if demand.bytes > 0 {
            demand.allowed = Some(
                deployment
                    .models
                    .iter()
                    .filter(|(_, m)| self.recipients.contains(&super::destination(deployment, m)))
                    .map(|(id, _)| id.clone())
                    .collect(),
            );
        }
        Ok(())
    }

    pub(crate) fn allowed_summaries(&self, deployment: &DeploymentSnapshot) -> Option<Vec<String>> {
        (self.bytes > 0
            && deployment
                .graph
                .as_ref()
                .is_some_and(|g| g.mode == "composite"))
        .then(|| {
            deployment
                .models
                .iter()
                .filter(|(_, m)| {
                    self.summarizers
                        .contains(&super::destination(deployment, m))
                })
                .map(|(id, _)| id.clone())
                .collect()
        })
    }

    pub(crate) fn bind(&mut self, deployment: &DeploymentSnapshot) -> anyhow::Result<()> {
        let binding = &deployment.conversation;
        let composite = deployment
            .graph
            .as_ref()
            .is_some_and(|g| g.mode == "composite");
        if self.bytes != 0 || !self.admitted_history.is_empty() {
            anyhow::ensure!(
                (if composite {
                    &self.summarizers
                } else {
                    &self.recipients
                })
                .contains(&super::destination(deployment, binding)),
                "media destination denied"
            );
            anyhow::ensure!(
                self.converters.values().all(|d| self
                    .recipients
                    .contains(&super::destination(d, &d.conversation))),
                "converter destination denied"
            );
        }
        self.supported = !composite
            && binding.protocol == "gemini/v1beta/generateContent"
            && binding.combinations.iter().any(|s| s == "multimodal");
        self.office = binding.combinations.iter().any(|s| s == "office_documents");
        Ok(())
    }

    pub(crate) fn target(&self) -> &[String] {
        &self.target
    }

    pub(crate) fn describe(&self, parts: Vec<InputPart>) -> Result<Vec<HistoryPart>> {
        if self.bytes > MAX_RAW_BYTES || self.encoded_bytes > super::MAX_ENCODED_BYTES {
            return Err(AppError::Validation("media exceeds turn budget".into()));
        }
        if self.bytes > 0 && !self.supported {
            return Err(AppError::Validation(
                "deployment does not accept native files".into(),
            ));
        }
        parts
            .into_iter()
            .map(|part| match part {
                InputPart::Text { text } => Ok(HistoryPart::Text { text }),
                InputPart::Media {
                    media_id,
                    start_ms,
                    end_ms,
                    start_page,
                    end_page,
                    audio_track,
                    sheet,
                } => {
                    let mime_type = self
                        .objects
                        .get(&media_id)
                        .ok_or(AppError::Forbidden)?
                        .mime
                        .clone();
                    let time = start_ms.is_some() || end_ms.is_some();
                    let pages = start_page.is_some() || end_page.is_some();
                    if sheet.is_some()
                        || end_ms.is_some_and(|end| end <= start_ms.unwrap_or(0))
                        || start_page == Some(0)
                        || end_page.is_some_and(|end| end < start_page.unwrap_or(1))
                    {
                        return Err(invalid());
                    }
                    let available = true;
                    match mime_type.as_str() {
                        "image/png" | "image/jpeg" | "image/webp"
                            if !time && !pages && audio_track.is_none() =>
                        {
                            Ok(HistoryPart::Image {
                                media_id,
                                mime_type,
                                available,
                                derived: false,
                            })
                        }
                        "video/mp4" if !pages && audio_track.unwrap_or(0) == 0 => {
                            Ok(HistoryPart::Video {
                                media_id,
                                mime_type,
                                available,
                                derived: time,
                                audio_track: 0,
                                start_ms,
                                end_ms,
                            })
                        }
                        "audio/wav" | "audio/mpeg" if !pages && audio_track.is_none() => {
                            Ok(HistoryPart::Audio {
                                media_id,
                                mime_type,
                                available,
                                derived: time,
                                start_ms,
                                end_ms,
                            })
                        }
                        mime if !time
                            && audio_track.is_none()
                            && (mime == "application/pdf"
                                || (self.office && !pages && super::office::supported(mime))) =>
                        {
                            Ok(HistoryPart::Document {
                                media_id,
                                mime_type,
                                available,
                                derived: pages,
                                start_page,
                                end_page,
                            })
                        }
                        _ => Err(invalid()),
                    }
                }
            })
            .collect()
    }

    pub(crate) async fn associate(
        &self,
        tx: &DatabaseTransaction,
        message: Uuid,
        parts: &[HistoryPart],
    ) -> anyhow::Result<()> {
        for (position, part) in parts.iter().enumerate() {
            if let Some((id, derived)) = part.reference() {
                let row=tx.execute(Statement::from_sql_and_values(Postgres,
                    "INSERT INTO message_media(message_id,ordinal,media_id,derived,allow_history)
                     SELECT $1,$2,m.media_id,$3,m.allow_history FROM active_web_media m
                     JOIN web_media file ON file.media_id=m.media_id
                     WHERE m.media_id=$4 AND m.owner_id=$5 AND m.session_id=$6 AND (m.deployment=ANY($7::text[]) OR m.metadata->'destinations' ?| $7::text[]) AND NOT m.preview_only
                     AND m.digest=$8 FOR SHARE OF file",
                    [message.into(),(position as i32).into(),derived.into(),id.into(),self.owner.into(),self.session.into(),
                    self.target.clone().into(),self.objects[&id].digest.as_str().into()])).await?;
                anyhow::ensure!(row.rows_affected() == 1, "media grant withdrawn");
            }
        }
        Ok(())
    }

    async fn read(&self, id: Uuid, history: bool) -> Result<Vec<u8>> {
        let row=self.db.query_one(Statement::from_sql_and_values(Postgres,
            "SELECT bytes,digest FROM active_web_media WHERE media_id=$1 AND owner_id=$2 AND session_id=$3
                AND (deployment=ANY($4::text[]) OR metadata->'destinations' ?| $4::text[]) AND NOT preview_only AND (NOT $5::boolean OR allow_history)",
            [id.into(),self.owner.into(),self.session.into(),self.target.clone().into(),history.into()])).await.map_err(AppError::Database)?.ok_or(AppError::Forbidden)?;
        let bytes: Vec<u8> = row.try_get("", "bytes").map_err(AppError::Database)?;
        let digest: String = row.try_get("", "digest").map_err(AppError::Database)?;
        use sha2::{Digest, Sha256};
        if format!("{:x}", Sha256::digest(&bytes)) != digest
            || (!history && self.objects[&id].digest != digest)
        {
            return Err(AppError::Forbidden);
        }
        Ok(bytes)
    }

    pub(crate) async fn resolve(
        &self,
        parts: &[HistoryPart],
        history: bool,
    ) -> Result<Arc<[NativePart]>> {
        let mut native = Vec::new();
        for part in parts {
            let Some((id, _)) = part.reference() else {
                if let HistoryPart::Text { text } = part {
                    native.push(NativePart::Text { text: text.clone() });
                }
                continue;
            };
            let data = STANDARD.encode(self.read(id, history).await?);
            native.push(match part {
                HistoryPart::Image { mime_type, .. } => NativePart::Image {
                    data,
                    mime_type: mime_type.clone(),
                },
                HistoryPart::Video {
                    start_ms, end_ms, ..
                } => NativePart::Video {
                    data,
                    start_ms: *start_ms,
                    end_ms: *end_ms,
                },
                HistoryPart::Audio {
                    mime_type,
                    start_ms,
                    end_ms,
                    ..
                } => NativePart::Audio {
                    data,
                    mime_type: mime_type.clone(),
                    start_ms: *start_ms,
                    end_ms: *end_ms,
                },
                HistoryPart::Document {
                    mime_type,
                    start_page,
                    end_page,
                    ..
                } if mime_type != "application/pdf" => {
                    if !self.office
                        || !super::office::supported(mime_type)
                        || start_page.is_some()
                        || end_page.is_some()
                    {
                        return Err(invalid());
                    }
                    NativePart::Office {
                        mime_type: mime_type.clone(),
                        data,
                    }
                }
                HistoryPart::Document {
                    start_page,
                    end_page,
                    ..
                } => NativePart::Document {
                    data,
                    start_page: *start_page,
                    end_page: *end_page,
                },
                HistoryPart::Text { .. } => unreachable!(),
            });
        }
        ranges::select_ranges(Arc::from(native))
            .await
            .map_err(|_| invalid())
    }

    async fn check(&self) -> anyhow::Result<()> {
        let history = self.history.get();
        for (ids, prior) in [
            (self.objects.keys().copied().collect::<Vec<_>>(), false),
            (
                history
                    .map_or(&self.admitted_history, |h| &h.refs)
                    .iter()
                    .copied()
                    .collect(),
                true,
            ),
        ] {
            if ids.is_empty() {
                continue;
            }
            let count = ids.len();
            let row=self.db.query_one(Statement::from_sql_and_values(Postgres,
                "SELECT count(*) AS n FROM active_web_media WHERE media_id=ANY($1::uuid[]) AND owner_id=$2
                 AND session_id=$3 AND (deployment=ANY($4::text[]) OR metadata->'destinations' ?| $4::text[]) AND NOT preview_only AND (NOT $5::boolean OR allow_history)",
                [ids.into(),self.owner.into(),self.session.into(),self.target.clone().into(),prior.into()])).await?;
            anyhow::ensure!(
                row.unwrap().try_get::<i64>("", "n")? as usize == count,
                "media grant no longer active"
            );
        }
        Ok(())
    }
}

struct History {
    // Indexed by reverse user position, never by text equality.
    users: Vec<Option<Arc<[NativePart]>>>,
    refs: HashSet<Uuid>,
}
tokio::task_local! {static ACCESS:Arc<Access>;}

pub(crate) async fn with_access<T>(access: Access, future: impl Future<Output = T>) -> T {
    ACCESS.scope(Arc::new(access), future).await
}

pub(crate) async fn recheck() -> anyhow::Result<()> {
    if let Ok(access) = ACCESS.try_with(Arc::clone) {
        access.check().await?;
    }
    Ok(())
}

pub(crate) fn prior_parts() -> Vec<Option<Arc<[NativePart]>>> {
    ACCESS
        .try_with(|a| a.history.get().map(|h| h.users.clone()))
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub(crate) fn prior_media() -> bool {
    ACCESS
        .try_with(|a| a.history.get().is_some_and(|h| !h.refs.is_empty()))
        .unwrap_or(false)
}

pub(crate) async fn bind_history(generation: &GenerationContext) -> anyhow::Result<()> {
    let Ok(access) = ACCESS.try_with(Arc::clone) else {
        return Ok(());
    };
    let mut history = History {
        users: Vec::new(),
        refs: HashSet::new(),
    };
    let mut size = access.bytes;
    let mut encoded = access.encoded_bytes;
    let mut pending = Vec::new();
    for item in generation
        .history()
        .iter()
        .rev()
        .filter(|m| m.message().role == "user")
    {
        let row=access.db.query_one(Statement::from_sql_and_values(Postgres,
            "SELECT parts FROM chat_messages WHERE id=$1 AND session_id=$2 AND user_id=$3 AND role='user'",
            [item.id().into(),access.session.into(),access.owner.to_string().into()])).await?
            .ok_or_else(||anyhow::anyhow!("history source unavailable"))?;
        let mut parts: Vec<HistoryPart> = row
            .try_get::<Option<serde_json::Value>>("", "parts")?
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        if item.has_media {
            let grants=access.db.query_all(Statement::from_sql_and_values(Postgres,
                "SELECT l.ordinal,l.media_id,l.allow_history,octet_length(m.bytes) AS size
                 FROM message_media l LEFT JOIN active_web_media m ON m.media_id=l.media_id AND m.owner_id=$2
                 AND m.session_id=$3 AND (m.deployment=ANY($4::text[]) OR m.metadata->'destinations' ?| $4::text[]) AND m.allow_history AND NOT m.preview_only
                 WHERE l.message_id=$1 ORDER BY l.ordinal",
                [item.id().into(),access.owner.into(),access.session.into(),access.target.clone().into()])).await?;
            anyhow::ensure!(
                grants.len() == parts.iter().filter(|p| p.reference().is_some()).count(),
                "inconsistent history"
            );
            let mut keep = HashSet::new();
            for row in grants {
                let ordinal = row.try_get::<i32>("", "ordinal")? as usize;
                let id = row.try_get::<Uuid>("", "media_id")?;
                anyhow::ensure!(
                    parts
                        .get(ordinal)
                        .and_then(HistoryPart::reference)
                        .map(|r| r.0)
                        == Some(id),
                    "history source changed"
                );
                if row.try_get::<bool>("", "allow_history")? {
                    let bytes = row
                        .try_get::<Option<i32>>("", "size")?
                        .ok_or_else(|| anyhow::anyhow!("historical media revoked"))?;
                    size += bytes as usize;
                    encoded += (bytes as usize).div_ceil(3) * 4;
                    anyhow::ensure!(
                        access.supported
                            && size <= MAX_RAW_BYTES
                            && encoded <= super::MAX_ENCODED_BYTES,
                        "historical media not admissible"
                    );
                    anyhow::ensure!(
                        access.admitted_history.contains(&id),
                        "historical media changed after admission"
                    );
                    keep.insert(id);
                    history.refs.insert(id);
                }
            }
            parts.retain(|part| part.reference().is_none_or(|(id, _)| keep.contains(&id)));
        }
        pending.push(parts);
    }
    let encoded_size = |parts: &[NativePart]| -> usize {
        parts
            .iter()
            .map(|part| match part {
                NativePart::Text { .. } => 0,
                NativePart::Image { data, .. }
                | NativePart::Video { data, .. }
                | NativePart::Audio { data, .. }
                | NativePart::Office { data, .. }
                | NativePart::Document { data, .. } => data.len(),
            })
            .sum()
    };
    let mut used = super::current_parts().as_deref().map_or(0, encoded_size);
    for parts in pending {
        let attach = parts.len() > 1 || parts.iter().any(|part| part.reference().is_some());
        history.users.push(if attach {
            let selected = access.resolve(&parts, true).await?;
            used += encoded_size(&selected);
            anyhow::ensure!(
                used <= super::MAX_ENCODED_BYTES,
                "historical media exceeds encoded budget"
            );
            Some(selected)
        } else {
            None
        });
    }
    if !history.refs.is_empty() {
        let source = generation.source();
        anyhow::ensure!(
            source.owner_id == access.owner && source.conversation_id == Some(access.session),
            "history scope mismatch"
        );
        let links=access.db.execute(Statement::from_sql_and_values(Postgres,
            "INSERT INTO turn_history_media(message_id,media_id)
             SELECT $1,m.media_id FROM active_web_media m JOIN web_media file ON file.media_id=m.media_id
             WHERE m.media_id=ANY($2::uuid[]) AND m.owner_id=$3 AND m.session_id=$4
             AND (m.deployment=ANY($5::text[]) OR m.metadata->'destinations' ?| $5::text[]) AND m.allow_history AND NOT m.preview_only FOR SHARE OF file",
            [source.source_event_id.into(),history.refs.iter().copied().collect::<Vec<_>>().into(),
             access.owner.into(),access.session.into(),access.target.clone().into()])).await?;
        anyhow::ensure!(
            links.rows_affected() == history.refs.len() as u64,
            "historical grant withdrawn"
        );
    }
    anyhow::ensure!(access.history.set(history).is_ok(), "history already bound");
    recheck().await
}
