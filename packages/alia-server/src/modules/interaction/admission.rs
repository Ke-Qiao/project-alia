//! Translate ingress grants into local, ordered model requirements. This is
//! the only point at which a request turn can exchange its original snapshot.
use super::{
    InteractionServices,
    conversation::{ConversationEventEntry, ConversationStore},
    generation::{Focus, explicit_focus},
    plan,
};
use crate::{
    config::ConversationSection,
    deployment::{DeploymentSnapshot, PartKind, SelectionError, TurnDemand},
    modules::memory::context::{ContextService, ContextSource, FocusMaterializeOpts},
};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, sync::Arc};
use tokio::time::Instant;
use uuid::Uuid;

pub(crate) type Converters = BTreeMap<&'static str, Arc<DeploymentSnapshot>>;

pub(crate) async fn requirements(
    context: &ContextService,
    source: &ContextSource,
    policy: &ConversationSection,
    text: &str,
    continuation: bool,
) -> Result<(TurnDemand, Vec<(Uuid, bool, usize)>)> {
    let focus = if policy.focus_enabled && !continuation {
        explicit_focus(text)
    } else {
        Focus::Continue
    };
    let scope = match focus {
        Focus::Reset => None,
        Focus::Recall => Some(FocusMaterializeOpts::default()),
        Focus::Continue => Some(FocusMaterializeOpts {
            enabled: policy.focus_enabled,
            max_messages: policy.focus_max_messages,
            idle_reset_seconds: policy.focus_idle_reset_seconds,
            skip_idle_reset: continuation,
        }),
    };
    let (persona, history) = context.history_requirements(source, scope).await?;
    let demand = TurnDemand {
        owner: source.owner_id.to_string(),
        persona,
        session: source
            .conversation_id
            .context("missing conversation")?
            .to_string(),
        text_chars: text
            .chars()
            .count()
            .saturating_add(history.iter().map(|x| x.2).sum::<usize>()),
        deadline: Some(plan::deadline(source.source_received_at)),
        ..Default::default()
    };
    Ok((demand, history))
}

/// This is before embeddings, converters, uploads, tool dispatch or delivery.
/// A stopped local adapter can be identified without attempting an exchange.
/// A credential failure or a later error cannot enter this branch.
fn preflight(
    mut selected: Arc<DeploymentSnapshot>,
    demand: &TurnDemand,
) -> Result<Arc<DeploymentSnapshot>> {
    selected.check_authority()?;
    if selected.conversation.stopped_locally() {
        selected = selected.select_again(demand, Instant::now())?;
        selected.check_authority()?;
    }
    selected.conversation.check_active()?;
    Ok(selected)
}

fn choose(
    snapshot: &Arc<DeploymentSnapshot>,
    demand: &TurnDemand,
    allowed_summaries: Option<Vec<String>>,
) -> Result<(Arc<DeploymentSnapshot>, Converters)> {
    let graph = snapshot
        .graph
        .as_ref()
        .context("missing published conversation plan")?;
    let composite = graph.mode == "composite";
    let mut converters = Converters::new();
    let mut calls = 1usize;
    if composite || graph.steps.contains_key("journal") {
        ensure!(
            !composite || demand.history.iter().all(|k| *k == PartKind::Text),
            "composite cannot consume raw media history"
        );
        for &kind in &demand.parts {
            let node = match kind {
                PartKind::Audio | PartKind::DeviceAudio => "transcribe",
                _ if !composite => continue,
                PartKind::Text => continue,
                PartKind::Image => "describe_image",
                PartKind::Video | PartKind::VideoAudio => "describe_video",
                _ => anyhow::bail!("document conversion is not authorized"),
            };
            calls += 1;
            ensure!(
                calls <= graph.budget as usize,
                "insufficient conversion budget"
            );
            ensure!(graph.steps.contains_key(node), "missing conversion node");
            if converters.contains_key(node) {
                continue;
            }
            let part = TurnDemand {
                parts: vec![kind],
                history: vec![],
                tools: false,
                tool_images: false,
                voice: None,
                ..demand.clone()
            };
            let selected = snapshot.select_node(node, &part, Instant::now())?;
            converters.insert(node, preflight(selected, &part)?);
        }
    }
    let mut main = demand.clone();
    if composite {
        // The summarizer consumes only derived text. An authorization to send
        // originals to a converter does not grant them to the summarizer.
        main.allowed = allowed_summaries;
        main.bytes = 0;
        if calls > 1 {
            main.text_chars = main.text_chars.saturating_add(256 * 1024);
        }
    }
    let selected = snapshot.select_turn(&main, Instant::now())?;
    Ok((preflight(selected, &main)?, converters))
}

pub(crate) async fn select(
    snapshot: &Arc<DeploymentSnapshot>,
    demand: &TurnDemand,
    allowed_summaries: Option<Vec<String>>,
    conversation: &dyn ConversationStore,
    source: &ContextSource,
) -> Result<(Arc<DeploymentSnapshot>, Converters)> {
    let result = choose(snapshot, demand, allowed_summaries);
    if let Err(error) = &result
        && let Some(session) = source.conversation_id
    {
        let _ = conversation.append_event(session, ConversationEventEntry {
            turn_id: source.request_id, sequence: 0, event_type: "selection_rejected".into(),
            actor: "pipeline".into(), summary: None,
            payload: serde_json::json!({
                "deployment_version":snapshot.version, "parts":demand.parts, "history":demand.history,
                "selection":error.downcast_ref::<SelectionError>(), "sent":false
            }),
        }).await;
    }
    result
}

pub(super) async fn channel(
    modules: &InteractionServices,
    snapshot: &Arc<DeploymentSnapshot>,
    mut source: ContextSource,
    policy: &ConversationSection,
    text: &str,
    audio: Option<usize>,
    voice: bool,
    continuation: bool,
) -> Result<(Arc<DeploymentSnapshot>, Converters, Option<Uuid>)> {
    if snapshot.graph.is_none() || snapshot.decision.is_some() {
        return Ok((snapshot.clone(), Default::default(), None));
    }
    let session = modules
        .conversation
        .get_or_create_active_session(&source.channel_id, &source.owner_id.to_string())
        .await?;
    source.conversation_id = Some(session);
    let (mut demand, history) =
        requirements(&modules.context, &source, policy, text, continuation).await?;
    // Device clips are ephemeral. Historical device messages carry only
    // their explicitly authorized text, never old PCM or detector text.
    demand.history = history
        .iter()
        .filter(|item| item.2 > 0)
        .map(|_| PartKind::Text)
        .collect();
    if let Some(bytes) = audio {
        ensure!(
            bytes <= crate::media::MAX_RAW_BYTES,
            "device audio exceeds turn budget"
        );
        demand.bytes = bytes;
        demand.parts.push(PartKind::DeviceAudio);
    } else {
        demand.parts.push(PartKind::Text);
    }
    if voice {
        demand.voice = snapshot.requested_voice().map(str::to_owned);
    }
    let (deployment, converters) = select(
        snapshot,
        &demand,
        None,
        modules.conversation.as_ref(),
        &source,
    )
    .await?;
    Ok((deployment, converters, Some(session)))
}

/// Shared by successive attempts of one device task. No PCM, text, credential
/// values or tool payloads are copied into the durable voice journal.
#[derive(Clone)]
pub(crate) struct VoiceAdmission {
    pub(crate) deployment: Arc<DeploymentSnapshot>,
    pub(super) converters: Converters,
    pub(super) session: Option<Uuid>,
}

impl std::fmt::Debug for VoiceAdmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceAdmission")
            .field("generation", &self.deployment.conversation.generation)
            .finish_non_exhaustive()
    }
}

pub(crate) type VoiceBinding = Arc<std::sync::OnceLock<VoiceAdmission>>;

impl VoiceAdmission {
    pub(super) async fn pin(
        &self,
        producer: &crate::modules::delivery::OutputProducer,
        original: Uuid,
    ) -> Result<()> {
        use sea_orm::{ConnectionTrait, DatabaseBackend::Postgres, Statement};
        let (Some(db), Some((task, revision))) = (&producer.dialogue_db, producer.dialogue_task)
        else {
            return Ok(());
        };
        if let Some(current) = producer.dialogue_binding.get() {
            ensure!(
                Arc::ptr_eq(&current.deployment, &self.deployment),
                "voice binding already fixed"
            );
            return Ok(());
        }
        let chosen = self.deployment.conversation.generation;
        let result = db.execute(Statement::from_sql_and_values(Postgres,
            "UPDATE voice_todos SET model_generation=$1
             WHERE id=$2 AND owner_id=$3 AND attempt=$4 AND revision=$5 AND model_generation=$6
               AND NOT live AND NOT external_started AND terminal IS NULL AND deadline_at>clock_timestamp()
               AND persona_scope=conversation_persona_scope(owner_id)",
            [chosen.into(),task.into(),producer.owner().into(),producer.request_id().into(),(revision as i32).into(),original.into()]
        )).await?;
        ensure!(
            result.rows_affected() == 1,
            "voice binding changed before dispatch"
        );
        ensure!(
            producer.dialogue_binding.set(self.clone()).is_ok(),
            "competing voice admission"
        );
        Ok(())
    }
}
