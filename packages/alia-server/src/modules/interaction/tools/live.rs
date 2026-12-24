//! The Live endpoint only accepts declarations during setup. Bind that
//! setup to this host, and send only the most recent verified receipt batch.
use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, ensure};
use serde_json::json;

use super::super::{
    plan::{Step, StepUsage},
    speech,
    turn::VoiceTurn,
};
use crate::{
    agent_runner::{ModelTurnResponse, RunnerMessage, TurnModel},
    modules::{
        execution::ToolPermit,
        memory::context::{ContextEvidence, evidence_digest},
    },
    providers::{ChatMessage, ToolContentPart, ToolDefinition},
};

pub(super) struct Setup {
    system: String,
    scope: String,
    tools: Vec<ToolDefinition>,
}

impl Setup {
    pub(super) async fn admit(
        turn: &VoiceTurn,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        permits: &HashMap<String, ToolPermit>,
    ) -> Result<Option<Self>> {
        let Some(binding) = turn.live_binding()? else {
            return Ok(None);
        };
        let voice = turn
            .voice_scope
            .context("Live turn lacks its device scope")?;
        let state = turn.context.lock().await;
        ensure!(
            !state.frozen && !turn.token.is_cancelled(),
            "Live turn closed"
        );
        let context = state.generation.as_ref().context("Live context missing")?;
        let source = context.source();
        let system = messages
            .iter()
            .filter(|m| m.role == "system")
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let grants = permits
            .iter()
            .map(|(name, permit)| (name, permit.intent_key(&serde_json::Value::Null)))
            .collect::<BTreeMap<_, _>>();
        // The oldest admitted source remains fixed as history grows. A
        // sliding window, a focus reset or revoked memory changes the grant.
        // Per-attempt request IDs, execution receipts and clock are excluded.
        let first = context
            .history()
            .first()
            .map(|m| m.id())
            .or(source.source_event_id);
        // Identical rendered text can still come from a replacement memory
        // or a different grant. Bind the underlying admitted revisions too.
        let memory = context
            .lease()
            .dependencies()
            .iter()
            .filter(|evidence| {
                matches!(
                    evidence,
                    ContextEvidence::Memory { .. }
                        | ContextEvidence::MemorySourceMessage { .. }
                        | ContextEvidence::Graph { .. }
                )
            })
            .collect::<Vec<_>>();
        let scope = evidence_digest(&json!({
            "owner":source.owner_id,"channel":source.channel_id,"thread":source.conversation_id,
            "device_session":voice.session_id,"boot":voice.device_boot_id,
            "privacy":source.source_privacy_epoch,"relationship":turn.source_relationship_epoch,
            "persona":context.persona_scope,"policy":context.lease().policy_version(),
            "first_visible":first,"memory":memory,"skills":state.skill_catalog.as_ref().map(|s|&s.fingerprint),
            "generation":binding.generation,"grants":grants,"tools":tools,"system":system,
        }))?;
        Ok(Some(Self {
            system,
            scope,
            tools: tools.to_vec(),
        }))
    }

    pub(super) async fn send(
        &self,
        turn: &VoiceTurn,
        model: TurnModel<'_>,
        tools: &[ToolDefinition],
        round: usize,
    ) -> Result<ModelTurnResponse> {
        let TurnModel::Native(mut history) = model else {
            anyhow::bail!("Live needs a native model step")
        };
        let live = turn.live.as_ref().context("missing Live input")?;
        ensure!(tools == self.tools, "Live declarations changed after setup");
        let (results, bytes) = if round == 1 {
            let bytes = self.system.len() + serde_json::to_vec(&self.tools)?.len();
            (Vec::new(), bytes)
        } else {
            let Some(RunnerMessage::ToolResults(batch)) = history.pop() else {
                anyhow::bail!("missing Live tool results")
            };
            let mut bytes = 0;
            let mut results = Vec::with_capacity(batch.len());
            for entry in batch {
                bytes += entry.tool_name.len() + entry.result.call_id.len();
                for part in entry.result.model_presentation().as_parts() {
                    bytes += match part {
                        ToolContentPart::Json { value } => serde_json::to_vec(value)?.len(),
                        ToolContentPart::Text { text } => text.len(),
                        ToolContentPart::ImageBase64 { .. } => {
                            anyhow::bail!("Live tool images unsupported")
                        }
                    };
                }
                results.push((entry.tool_name, entry.result));
            }
            (results, bytes)
        };
        let mut step = Step::begin_live(turn, bytes, tools.len())?;
        let reply = live.step(&self.system, tools, results, &self.scope).await?;
        step.first_event();
        let response = speech::live_response(reply).await?;
        let count = response.tool_calls.len();
        step.finish(
            if count == 0 {
                "completed"
            } else {
                "tool_proposal"
            },
            count,
            StepUsage::default(),
        );
        Ok(response)
    }
}
