//! Synchronous HTTP output uses the persisted assistant message. Generation still
//! runs in the bounded interaction supervisor, including after a browser disconnect.
use super::{
    InteractionPolicies, InteractionServices, generation::process_text,
    persistence::persist_text_interaction, turn::VoiceTurn,
};
use crate::channels::adapter::{ChannelAdapter, ChannelCapabilities};
use crate::event::EventBus;
use crate::modules::{
    delivery::transport::{DeliveryTarget, DeliveryTransport},
    memory::source::SourceEpochs,
    platform::lifecycle::ModuleLifecycle,
};
use anyhow::Context;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const WEB_CHANNEL: &str = "web";

pub struct WebInput {
    pub(crate) db: sea_orm::DatabaseConnection,
    pub(crate) owner: Uuid,
    pub(crate) session: Uuid,
    pub(crate) request_id: Uuid,
    pub(crate) digest: String,
    pub(crate) text: String,
    pub(crate) deployment: std::sync::Arc<crate::deployment::DeploymentSnapshot>,
    pub(crate) access: crate::media::Access,
    pub(crate) history: Vec<crate::media::HistoryPart>,
    pub(crate) parts: std::sync::Arc<[crate::media::NativePart]>,
    pub(crate) received_at: chrono::DateTime<chrono::Utc>,
    pub(crate) expires: tokio::time::Instant,
    pub(crate) epochs: SourceEpochs,
    pub(crate) reply: oneshot::Sender<anyhow::Result<()>>,
}

struct WebChannel;
impl ModuleLifecycle for WebChannel {
    fn name(&self) -> &'static str {
        WEB_CHANNEL
    }
}
impl DeliveryTransport for WebChannel {
    fn channel_id(&self) -> &str {
        WEB_CHANNEL
    }
}
impl ChannelAdapter for WebChannel {
    fn channel_type(&self) -> &'static str {
        WEB_CHANNEL
    }
    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities {
            text: true,
            ..Default::default()
        }
    }
}

pub(super) async fn process(
    input: WebInput,
    modules: &InteractionServices,
    bus: &EventBus,
    cancel: CancellationToken,
    debug: bool,
    policy: &InteractionPolicies,
) {
    let mut turn = VoiceTurn::request(cancel);
    turn.received_at = input.received_at;
    turn.selected_session = Some(input.session);
    turn.source_event_id.set(turn.id).expect("new web turn");
    turn.source_privacy_epoch = Some(input.epochs.privacy_epoch);
    turn.source_relationship_epoch = Some(input.epochs.relationship_epoch);
    let owner = input.owner.to_string();
    let result = async {
        input.deployment.check_authority()?;
        for converter in input.access.converters.values() {
            converter.check_authority()?;
        }
        let fresh = super::conversation::ConversationService::try_insert_source(
            &input.db,
            input.owner,
            input.session,
            turn.id,
            &input.text,
            input.received_at,
            input.epochs,
            Some((input.request_id, &input.digest, &input.history,&input.access)),
        )
        .await?;
        if !fresh {
            return Ok(());
        }
        turn.converters = input.access.converters.clone();
        turn.deployment = Some(input.deployment);
        // Only this conversation may consume the authorized native parts.
        // Memory capture below has a separate binding and receives no media.
        let target = DeliveryTarget { user_id: owner.clone(), voice: None };
        let work = process_text(
            &input.text, &owner, modules, &WebChannel,
            &target,
            WEB_CHANNEL, bus, debug, false, false, &policy.conversation, &policy.tools,
            &policy.cache, &policy.cache_policy, &policy.memory, Some(&turn), true,
        );
        let generated = crate::media::with_access(input.access, async {
            let generated = crate::media::with_parts(input.parts, work).await?;
            crate::media::recheck().await?;
            Ok::<_, anyhow::Error>(generated)
        }).await?;
        if generated.silent {
            use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
            anyhow::ensure!(!turn.token.is_cancelled(), "silent turn cancelled");
            let changed = input.db.execute(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "UPDATE chat_messages SET silent=TRUE
                 WHERE id=$1 AND session_id=$2 AND user_id=$3 AND client_request_id=$4 AND role='user'",
                [turn.id.into(), input.session.into(), owner.into(), input.request_id.into()],
            )).await?;
            anyhow::ensure!(changed.rows_affected() == 1, "silent turn no longer visible");
            return Ok(());
        }
        let pending = generated
            .pending_persistence
            .context("web response was interrupted or has no history commit")?;
        persist_text_interaction(modules, &turn, pending, &policy.memory, bus, None)
            .await
            .context("web response history commit failed")
            .map(|_| ())
    }
    .await;
    if result.is_err() {
        tracing::warn!(thread=%input.session, request=%input.request_id, "web conversation turn failed");
    }
    let _ = input.reply.send(result);
}
