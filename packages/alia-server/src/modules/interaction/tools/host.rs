use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use anyhow::ensure;
use uuid::Uuid;

use super::sources::{READ_SOURCE, Sources};
use super::{
    SEARCH_TOOLS, ToolSelection, TurnOutcome, discovery_definition, execute_turn_tool_call,
    inject_tool_prompt, rank_tool_candidates,
};
use crate::agent_runner::{
    ModelTurnRequest, ModelTurnResponse, RunnerInput, RunnerMessage, RunnerToolResult,
    StreamDelivery, ToolChoice, TurnModel,
};
use crate::config::ToolsSection;
use crate::deployment::ModelBinding;
use crate::modules::execution::{ToolPermit, types::MAX_ARGUMENT_BYTES};
use crate::modules::interaction::InteractionServices;
use crate::modules::interaction::context::validate_open_context;
use crate::modules::interaction::debug::{debug_component_tool_calls, debug_component_tool_result};
use crate::modules::interaction::trace::AgentTrace;
use crate::modules::interaction::turn::VoiceTurn;
use crate::providers::adapter::{ChatMessage, ToolCall, ToolContext, ToolDefinition, ToolResult};

/// A one-use reference to an unchanged call in the latest model response.
#[derive(Clone, Debug)]
pub struct CallRef {
    token: Uuid,
    call: Arc<ToolCall>,
}
impl CallRef {
    pub fn call(&self) -> &ToolCall {
        &self.call
    }
}

pub struct ModelRound<T> {
    pub response: T,
    pub calls: Vec<CallRef>,
    pub refusals: Vec<RunnerToolResult>,
}

struct Proposal {
    text: String,
    calls: Vec<ToolCall>,
}

/// The public runner port. Only Interaction can bind a host to a user and a turn.
pub struct InteractionTurnHost<'a> {
    modules: &'a InteractionServices,
    llm: &'a ModelBinding,
    live: Option<super::live::Setup>,
    permits: HashMap<String, ToolPermit>,
    sources: Sources,
    declared: Vec<ToolDefinition>,
    max_calls: usize,
    audio_streamed: bool,
    context: ToolContext,
    turn: &'a VoiceTurn,
    channel_id: &'a str,
    user_id: &'a str,
    debug: bool,
    trace: &'a mut AgentTrace,
    max_depth: usize,
    default_choice: Option<ToolChoice>,
    rounds: usize,
    run_id: Uuid,
    original_messages: Vec<ChatMessage>,
    proposals: Vec<Proposal>,
    terminal_text: Option<String>,
    replay_tools: Vec<ToolDefinition>,
    pending: VecDeque<(Uuid, u64)>,
}

pub(in crate::modules::interaction) async fn run_turn(
    modules: &InteractionServices,
    llm: &ModelBinding,
    messages: Vec<ChatMessage>,
    selection: ToolSelection,
    consume: Option<StreamDelivery<'_>>,
    config: &ToolsSection,
    debug: bool,
    trace: &mut AgentTrace,
    turn: &VoiceTurn,
) -> anyhow::Result<TurnOutcome> {
    let source = turn.context.lock().await.lease()?.source().clone();
    ensure!(
        source.request_id == turn.id && source.request_id == trace.turn_id,
        "runner is bound to a different user request"
    );
    let ToolSelection {
        selected_tools: tools,
        choice,
        permits,
        ..
    } = selection;
    ensure!(
        consume.is_none() || tools.is_empty(),
        "a tool-enabled draft cannot stream"
    );
    ensure!(
        tools.len() <= config.max_tools_per_turn,
        "too many tools selected"
    );
    let max_depth = config.max_tool_call_depth as usize;
    let native = turn
        .speech
        .as_ref()
        .is_some_and(|plan| plan.output.native());
    ensure!(
        !native || consume.is_none(),
        "native audio cannot enter a text stream"
    );
    let messages = if tools.is_empty() {
        messages
    } else {
        inject_tool_prompt(messages)
    };
    let owner = source.owner_id.to_string();
    let live = super::live::Setup::admit(turn, &messages, &tools, &permits).await?;
    let mut host = InteractionTurnHost {
        modules,
        llm,
        live,
        turn,
        trace,
        debug,
        max_depth,
        permits: if tools.is_empty() {
            HashMap::new()
        } else {
            permits
        },
        sources: Sources::default(),
        declared: tools.clone(),
        max_calls: config.max_tools_per_turn.saturating_sub(
            turn.output
                .as_ref()
                .map_or(0, |output| output.prior_tool_calls),
        ),
        audio_streamed: false,
        context: ToolContext {
            context_id: None,
            source_privacy_epoch: Some(source.source_privacy_epoch),
            user_id: source.owner_id,
            source_received_at: source.source_received_at,
            source_event_id: source.source_event_id,
            request_id: source.request_id,
            conversation_id: source.conversation_id,
            invocation_key: String::new(),
            source: "ai".into(),
            channel_id: Some(source.channel_id.clone()),
            cancel: Some(turn.token.clone()),
        },
        channel_id: &source.channel_id,
        user_id: &owner,
        default_choice: choice.clone(),
        rounds: 0,
        run_id: Uuid::new_v4(),
        original_messages: if tools.is_empty() {
            Vec::new()
        } else {
            messages.clone()
        },
        proposals: Vec::new(),
        terminal_text: None,
        replay_tools: Vec::new(),
        pending: VecDeque::new(),
    };
    let mut text = if tools.is_empty() {
        let step = match consume {
            Some(deliver) => TurnModel::Stream(messages, deliver),
            None if native => TurnModel::Native(RunnerMessage::from_chat_messages(&messages)?),
            None => TurnModel::Buffered(messages),
        };
        host.model_round(step, Vec::new(), None)
            .await?
            .map(|round| round.response.text)
            .unwrap_or_default()
    } else {
        let answer = modules
            .runner
            .run(
                RunnerInput {
                    messages,
                    tools,
                    max_tool_depth: max_depth,
                    default_tool_choice: choice,
                },
                &mut host,
            )
            .await?;
        ensure!(
            host.pending.is_empty() || turn.token.is_cancelled(),
            "runner left an unresolved tool batch"
        );
        if host.authorized("runner_result").await? {
            answer
        } else {
            String::new()
        }
    };
    let state = turn.context.lock().await;
    // An authoritative pending/unknown record cannot be converted to success
    // by generated prose or a custom runner.
    if !turn.token.is_cancelled() {
        if let Some(notice) = state.tool_work.unresolved {
            ensure!(!native, "unresolved tool cannot produce a native reply");
            text = notice.to_owned();
        } else if turn.speech.is_some() || host.terminal_text.is_some() {
            ensure!(
                host.terminal_text.as_ref() == Some(&text),
                "runner replaced or omitted the model terminal"
            );
        }
    }
    let used_tools = state.attempted_tools;
    Ok(TurnOutcome {
        text,
        used_tools,
        audio_streamed: host.audio_streamed,
    })
}

impl InteractionTurnHost<'_> {
    /// Only the host advances native history. Draft text from a proposal stays
    /// in the signed assistant message until the final, tool-free answer.
    pub async fn run_steps(&mut self, input: RunnerInput) -> anyhow::Result<String> {
        let mut messages = RunnerMessage::from_chat_messages(&input.messages)?;
        let mut choice = input.default_tool_choice;
        loop {
            if self.sources.declaration()?.is_none() {
                self.declared.retain(|t| t.name != READ_SOURCE);
            }
            let Some(round) = self
                .call_model(ModelTurnRequest {
                    messages: messages.clone(),
                    tools: self.declared.clone(),
                    tool_choice: choice.clone(),
                })
                .await?
            else {
                return Ok(String::new());
            };
            let response = round.response;
            if response.tool_calls.is_empty() {
                return Ok(response.text);
            }
            messages.push(RunnerMessage::Assistant {
                text: response.text,
                tool_calls: response.tool_calls,
                continuity: response.continuity,
            });
            let mut results = round.refusals;
            if self.independent(&round.calls).await {
                let Some(batch) = Box::pin(self.read_batch(round.calls)).await? else {
                    return Ok(String::new());
                };
                results = batch;
            } else {
                for reference in round.calls {
                    let Some(result) = self.execute_tool_call(reference).await? else {
                        return Ok(String::new());
                    };
                    results.push(result);
                }
            }
            messages.push(RunnerMessage::ToolResults(results));
            if matches!(choice, Some(ToolChoice::Specific(_) | ToolChoice::Required)) {
                choice = Some(ToolChoice::None);
            }
        }
    }

    /// A catalog lookup or an output hold may suspend across an authorization
    /// change. Recheck all originally offered definitions, including tools
    /// whose signatures are only present in the retained protocol history.
    async fn authorized(&self, stage: &'static str) -> anyhow::Result<bool> {
        let turn = self.turn;
        loop {
            if !validate_open_context(self.modules, turn, stage).await? {
                return Ok(false);
            }
            turn.model()?;
            if self.permits.is_empty() {
                return Ok(true);
            }
            let output = turn.output.as_ref().map(|producer| producer.output());
            let resumed = output.as_ref().and_then(|o| o.last_resumed());
            let catalog = tokio::select! {
                biased;
                _ = turn.token.cancelled() => {
                    turn.mark_interrupted_stage(stage);
                    return Ok(false);
                }
                result = async {
                    let mut current = self.modules.tools.list_tools_for(self.context.user_id).await?;
                    current.retain(|t| self.permits.contains_key(&t.name));
                    Ok::<_,anyhow::Error>(self.modules.execution.catalog(self.context.user_id, &current).await?)
                } => result.map_err(|_| crate::modules::memory::context::ContextError::Unavailable("tool authorization unavailable".into()))?,
            };
            if !validate_open_context(self.modules, turn, stage).await? {
                return Ok(false);
            }
            if let Some(output) = output {
                ensure!(output.is_alive(), "original output expired");
                if output.is_held() || output.last_resumed() != resumed {
                    continue;
                }
            }
            if catalog != self.permits {
                return Err(crate::modules::memory::context::ContextError::Revoked(
                    "the user's tool catalog changed".into(),
                )
                .into());
            }
            turn.model()?;
            return Ok(true);
        }
    }

    pub async fn call_model(
        &mut self,
        mut request: ModelTurnRequest,
    ) -> anyhow::Result<Option<ModelRound<ModelTurnResponse>>> {
        ensure!(
            self.terminal_text.is_none() && !self.turn.context.lock().await.frozen,
            "model admission closed"
        );
        if request
            .messages
            .iter()
            .any(|m| matches!(m, RunnerMessage::ToolResults(_)))
        {
            self.turn.context.lock().await.attempted_tools = true;
        }
        verify_prefix(&self.original_messages, &request.messages)?;
        let mut preceding = None;
        let mut completed = 0;
        for message in &mut request.messages[self.original_messages.len()..] {
            match message {
                RunnerMessage::Assistant {
                    continuity,
                    tool_calls,
                    text,
                } => {
                    let origin = match (continuity, &self.live) {
                        // The actor retains all provider continuity. The host
                        // verifies the exact proposal and its sealed receipts.
                        (None, Some(_)) => (self.run_id, completed + 1),
                        (Some(state), None) => state
                            .provenance
                            .filter(|(id, _)| *id == self.run_id)
                            .ok_or_else(|| {
                                anyhow::anyhow!("model continuity belongs to another run")
                            })?,
                        _ => anyhow::bail!("wrong protocol continuity"),
                    };
                    ensure!(
                        origin.1 == completed + 1 && preceding.is_none(),
                        "out-of-order native history"
                    );
                    let proposal = self
                        .proposals
                        .get(completed)
                        .ok_or_else(|| anyhow::anyhow!("unexpected model proposal"))?;
                    ensure!(
                        *text == proposal.text
                            && tool_calls.len() == proposal.calls.len()
                            && tool_calls
                                .iter()
                                .zip(&proposal.calls)
                                .all(|(actual, expected)| {
                                    actual.call_id == expected.call_id
                                        && actual.tool_name == expected.tool_name
                                        && actual.arguments == expected.arguments
                                }),
                        "runner changed a signed tool proposal"
                    );
                    preceding = Some(origin);
                }
                RunnerMessage::ToolResults(results) => {
                    ensure!(
                        preceding.is_some()
                            && results.iter().all(|r| Some(r.provenance) == preceding),
                        "tool results do not belong to the preceding model round"
                    );
                    order_receipts(&self.proposals[completed].calls, results)?;
                    completed += 1;
                    preceding = None;
                }
                _ => anyhow::bail!("messages cannot interrupt native history"),
            }
        }
        ensure!(
            preceding.is_none() && completed == self.rounds,
            "native history is incomplete"
        );
        let mut round = self
            .model_round(
                TurnModel::Native(request.messages),
                request.tools,
                request.tool_choice,
            )
            .await?;
        if let Some(state) = round.as_mut().and_then(|r| r.response.continuity.as_mut()) {
            state.provenance = Some((self.run_id, self.rounds));
        }
        Ok(round)
    }

    async fn model_round(
        &mut self,
        mut step: TurnModel<'_>,
        mut tools: Vec<ToolDefinition>,
        choice: Option<ToolChoice>,
    ) -> anyhow::Result<Option<ModelRound<ModelTurnResponse>>> {
        ensure!(
            self.terminal_text.is_none() && !self.turn.context.lock().await.frozen,
            "model terminal already accepted"
        );
        ensure!(
            self.pending.is_empty(),
            "a proposed batch must be resolved before continuing"
        );
        // A pending approval or unknown effect can only be resolved by an
        // authoritative event. The host already has the only safe reply.
        if self
            .turn
            .context
            .lock()
            .await
            .tool_work
            .unresolved
            .is_some()
        {
            self.trace
                .record(
                    self.modules,
                    "tool_wait",
                    "tool",
                    None,
                    serde_json::json!({"round":self.rounds,"additional_requests":0}),
                )
                .await;
            return Ok(None);
        }
        let direct = !matches!(step, TurnModel::Native(_));
        ensure!(
            self.rounds <= self.max_depth,
            "model round budget exhausted"
        );
        self.rounds += 1;
        let summary_only = {
            let state = self.turn.context.lock().await;
            self.rounds > self.max_depth
                || !super::super::plan::can_continue()
                || state.tool_rounds >= self.max_depth
                || state.tools_closed
                || state.tool_work.proposals >= self.max_calls
                || state.tool_work.repeats >= 1
        };
        let choice = if summary_only || tools.is_empty() {
            tools.clear();
            Some(ToolChoice::None)
        } else {
            self.restrict_choice(choice)?
        };
        let closed = choice == Some(ToolChoice::None);
        if closed {
            // Rig encodes past calls and images as text without their tool declarations.
            // NONE closes execution while the original declarations preserve native history.
            tools.clone_from(&self.replay_tools);
        }
        let mut allowed = HashSet::new();
        for tool in &tools {
            ensure!(
                (if closed {
                    self.replay_tools.contains(tool)
                } else {
                    self.declared.contains(tool)
                }) && allowed.insert(tool.name.clone()),
                "runner requested a changed, duplicate or unavailable tool"
            );
        }
        if let Some(ToolChoice::Specific(names)) = &choice {
            ensure!(
                !names.is_empty() && names.iter().all(|n| allowed.contains(n)),
                "tool choice includes unavailable tools"
            );
            allowed.retain(|name| names.contains(name));
        }

        if closed {
            allowed.clear();
        }
        let replay_tools = tools.clone();
        let requires_call = matches!(choice, Some(ToolChoice::Required | ToolChoice::Specific(_)));
        let turn = self.turn;
        let stage = match &step {
            TurnModel::Stream(..) => "stream_start",
            TurnModel::Buffered(_) => "llm_request",
            TurnModel::Native(_) => "llm_tool_turn",
        };
        if !direct {
            let mut allowed_names: Vec<_> = allowed.iter().collect();
            allowed_names.sort();
            self.trace.record(self.modules, "tool_declarations", "tool", None,
                serde_json::json!({"round":self.rounds, "discoverable": self.permits.len(),
                    "declared":tools.iter().map(|t| &t.name).collect::<Vec<_>>(),"allowed":allowed_names})).await;
        }
        if !self.authorized(stage).await? {
            return Ok(None);
        }
        let mut resolved_media = false;
        if let TurnModel::Native(history) = &mut step {
            // A hold can outlive the source lease. Never replay raw text once
            // the grant for the corresponding read has expired.
            for message in history {
                if let RunnerMessage::ToolResults(results) = message {
                    // Resolve on a disposable copy after authorization. The retained
                    // runner history contains no media bytes. Repeat for each send.
                    for entry in results {
                        if let Some(ctx) = &entry.origin {
                            let permit = self
                                .permits
                                .get(&entry.tool_name)
                                .ok_or_else(|| anyhow::anyhow!("receipt tool is unavailable"))?;
                            let modes = if self.live.is_some() {
                                &[][..]
                            } else {
                                self.llm.combinations.as_slice()
                            };
                            let images_allowed = modes.iter().any(|v| v == "tool_images");
                            let presentation = self
                                .modules
                                .execution
                                .presentation(ctx, permit, &entry.result, images_allowed)
                                .await?;
                            validate_receipt_parts(modes, presentation.as_parts())?;
                            entry.result.presentation = Some(presentation);
                            resolved_media = true;
                        }
                    }
                }
                if let RunnerMessage::Assistant { tool_calls, .. } = message {
                    for call in tool_calls
                        .iter()
                        .filter(|call| call.tool_name == READ_SOURCE)
                    {
                        self.sources.resolve(call)?;
                    }
                }
            }
        }
        // Materializing receipt media can suspend across a revocation or a hold.
        if resolved_media && !self.authorized(stage).await? {
            return Ok(None);
        }
        let (mut response, audio_streamed) = tokio::select! {
            biased;
            _ = turn.token.cancelled() => {
                turn.mark_interrupted_stage(stage);
                return Ok(None);
            }
            result = async {
                if let Some(live) = &self.live {
                    let reply = Box::pin(live.send(turn,step,&tools,self.rounds)).await?;
                    Ok::<_,anyhow::Error>((reply,false))
                } else {
                    step.send(self.llm, tools, choice).await
                }
            } => result?,
        };
        if !self.authorized("llm_result").await? {
            return Ok(None);
        }
        self.audio_streamed = audio_streamed;
        ensure!(
            !requires_call || !response.tool_calls.is_empty(),
            "model omitted a required tool call"
        );
        ensure!(
            response.tool_calls.is_empty() || self.live.is_some() || response.continuity.is_some(),
            "model tool proposal has no protocol continuity"
        );
        super::super::speech::accept_reply(turn, &mut response)?;
        let calls = &response.tool_calls;
        if calls.is_empty() {
            self.terminal_text = Some(response.text.clone());
            return Ok(Some(ModelRound {
                response,
                calls: Vec::new(),
                refusals: Vec::new(),
            }));
        }
        let mut state = turn.context.lock().await;
        state.attempted_tools = true;
        ensure!(
            !state.frozen && !state.tools_closed,
            "tool admission is closed"
        );
        ensure!(
            calls.len() <= self.max_calls.saturating_sub(state.tool_work.proposals),
            "tool call budget exhausted"
        );
        state.tool_work.proposals += calls.len();
        let mut ids = HashSet::new();
        ensure!(
            calls.iter().all(|call| allowed.contains(&call.tool_name)
                && !call.call_id.trim().is_empty()
                && call.call_id.len() <= 256
                && !call.call_id.chars().any(char::is_control)
                && (self.live.is_none()
                    || self
                        .proposals
                        .iter()
                        .all(|p| p.calls.iter().all(|prior| prior.call_id != call.call_id)))
                && ids.insert(&call.call_id)),
            "model proposed a tool call outside the admitted batch"
        );
        state.tool_rounds += 1;
        self.proposals.push(Proposal {
            text: response.text.clone(),
            calls: calls.clone(),
        });
        self.replay_tools = replay_tools;
        drop(state);
        // No references escape until the entire batch is schema-checked.
        // Keep the refusal native so the model can explain it without inventing
        // a successful action or exposing the offending argument values.
        for call in calls {
            let definition = self
                .declared
                .iter()
                .find(|t| t.name == call.tool_name)
                .ok_or_else(|| anyhow::anyhow!("undeclared tool"))?;
            let schema = crate::tools::entry::compile_schema(&definition.parameters)?;
            if call.tool_name == READ_SOURCE {
                self.sources.resolve(call)?;
            }
            let invalid = !call.arguments.is_object()
                || serde_json::to_vec(&call.arguments)?.len() > MAX_ARGUMENT_BYTES
                || schema.validate(&call.arguments).is_err();
            let check = self
                .permits
                .get(&call.tool_name)
                .and_then(|p| p.target_check.as_ref());
            let rejection = if invalid {
                let required = definition
                    .parameters
                    .get("required")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                Some((
                    "invalid_input",
                    format!(
                        "Batch rejected. Invalid {} arguments. Required fields include {}.",
                        call.tool_name, required
                    ),
                ))
            } else if let Some(check) = check
                && check.check(&self.context, &call.arguments).await.is_err()
            {
                Some((
                    "target_unavailable",
                    "Batch rejected. Tool target unavailable.".into(),
                ))
            } else {
                None
            };
            if let Some((code, reason)) = rejection {
                turn.context.lock().await.tools_closed = true;
                let refusals = calls
                    .iter()
                    .map(|item| {
                        let result = ToolResult {
                            call_id: item.call_id.clone(),
                            success: false,
                            presentation: None,
                            output: serde_json::json!({"error":code,"message":reason}),
                            display: None,
                        };
                        self.receipt(item, result)
                    })
                    .collect();
                self.trace.record(self.modules, "tool_batch_rejected", "tool", None,
                    serde_json::json!({"reason":code,"proposed":calls.len(),"admitted":0, "dispatched":0})).await;
                return Ok(Some(ModelRound {
                    response,
                    calls: Vec::new(),
                    refusals,
                }));
            }
        }
        let mut state = turn.context.lock().await;
        ensure!(
            !state.frozen && !state.tools_closed && !turn.token.is_cancelled(),
            "tool admission closed during validation"
        );
        let mut references = Vec::with_capacity(calls.len());
        for call in calls {
            let sequence = state.next_invocation;
            state.next_invocation = sequence
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("tool invocation sequence exhausted"))?;
            let token = Uuid::new_v4();
            self.pending.push_back((token, sequence));
            references.push(CallRef {
                token,
                call: Arc::new(call.clone()),
            });
        }
        let total = state.tool_work.proposals;
        drop(state);
        self.trace.record(self.modules, "tool_batch", "tool", None,
            serde_json::json!({"round":self.rounds,"proposed":calls.len(),"admitted":references.len(),
                "total_proposals":total,"limit":self.max_calls})).await;
        Ok(Some(ModelRound {
            response,
            calls: references,
            refusals: Vec::new(),
        }))
    }

    fn restrict_choice(&self, requested: Option<ToolChoice>) -> anyhow::Result<Option<ToolChoice>> {
        let choice = requested.as_ref().or(self.default_choice.as_ref());
        match (&self.default_choice, choice) {
            (_, Some(ToolChoice::None)) | (None | Some(ToolChoice::Auto), _) => (),
            (Some(ToolChoice::Required), Some(ToolChoice::Required | ToolChoice::Specific(_))) => {
                ()
            }
            (Some(ToolChoice::Specific(default)), Some(ToolChoice::Specific(names)))
                if names.iter().all(|n| default.contains(n)) =>
            {
                ()
            }
            _ => anyhow::bail!("runner widened the configured tool choice"),
        }
        Ok(choice.cloned())
    }

    async fn independent(&self, calls: &[CallRef]) -> bool {
        // Voice admissions are journaled one key at a time. Keep those,
        // chargeable operations, repeated queries and dependencies serial.
        if calls.len() < 2
            || self
                .turn
                .output
                .as_ref()
                .is_some_and(|o| o.dialogue_task.is_some())
        {
            return false;
        }
        let state = self.turn.context.lock().await;
        let mut intents = HashSet::new();
        calls.iter().all(|reference| {
            let call = reference.call();
            self.permits.get(&call.tool_name).is_some_and(|permit| {
                let key = permit.intent_key(&call.arguments);
                permit.independent_read
                    && !state.tool_work.receipts.contains_key(&key)
                    && intents.insert(key)
            })
        })
    }

    async fn read_batch(
        &mut self,
        calls: Vec<CallRef>,
    ) -> anyhow::Result<Option<Vec<RunnerToolResult>>> {
        use futures::{StreamExt, stream};
        if !self.authorized("read_batch").await? {
            return Ok(None);
        }
        let turn = self.turn;
        let mut state = turn.context.lock().await;
        ensure!(
            !state.frozen && !state.tools_closed,
            "read admission closed"
        );
        let parent = state.lease()?.binding();
        let modules = self.modules;
        ensure!(
            crate::modules::interaction::context::validate_open_binding(
                &modules.context,
                turn,
                "read_batch",
                &parent,
                crate::modules::memory::context::ContextUse::Execution
            )
            .await?,
            "turn cancelled before reads"
        );
        let mut inputs = Vec::with_capacity(calls.len());
        for reference in calls {
            let sequence = self.spend(&reference)?;
            let mut ctx = self.context.clone();
            ctx.context_id = Some(parent.context_id);
            ctx.invocation_key = format!("tool:{sequence}");
            ctx.cancel = Some(turn.token.child_token());
            let permit = self.permits[&reference.call().tool_name].clone();
            inputs.push((reference, ctx, permit));
        }
        turn.model()?;
        let admissions = stream::iter(inputs)
            .map(|(reference, ctx, permit)| async move {
                let admission = modules
                    .execution
                    .invoke(reference.call().clone(), &ctx, Some(&permit))
                    .await;
                (reference, ctx, permit, admission)
            })
            .buffered(4)
            .collect::<Vec<_>>()
            .await;
        let mut receipts = Vec::with_capacity(admissions.len());
        for (reference, ctx, permit, admission) in admissions {
            let call = reference.call();
            let result = super::apply_admission(
                modules,
                turn,
                &mut state,
                &parent,
                call,
                &permit.definition,
                &ctx,
                admission,
            )
            .await?;
            receipts.push((reference, ctx, result));
        }
        drop(state);
        let mut results = Vec::with_capacity(receipts.len());
        for (reference, ctx, result) in receipts {
            let Some(receipt) = self.publish_result(reference.call(), &ctx, result).await? else {
                return Ok(None);
            };
            results.push(receipt);
        }
        Ok(Some(results))
    }

    fn spend(&mut self, reference: &CallRef) -> anyhow::Result<u64> {
        ensure!(
            self.pending
                .front()
                .is_some_and(|(token, _)| *token == reference.token),
            "tool reference expired, already spent or out of order"
        );
        Ok(self.pending.pop_front().expect("validated front").1)
    }

    pub async fn execute_tool_call(
        &mut self,
        reference: CallRef,
    ) -> anyhow::Result<Option<RunnerToolResult>> {
        self.turn.context.lock().await.attempted_tools = true;
        let sequence = self.spend(&reference)?;
        let call = reference.call();
        let turn = self.turn;
        if !self.authorized("tool_admission").await? {
            return Ok(None);
        }
        let mut state = turn.context.lock().await;
        if turn.token.is_cancelled() {
            return Ok(None);
        }
        if state.tools_closed {
            drop(state);
            self.trace.record(self.modules, "tool_not_submitted", "tool", None,
                serde_json::json!({"round":self.rounds,"call_id":call.call_id,"reason":"not_submitted","dispatched":0})).await;
            return Ok(Some(self.receipt(call, ToolResult {
                call_id: call.call_id.clone(),
                success: false,
                presentation: None,
                output: serde_json::json!({"error":"not_submitted", "reason":"The outcome of a prior operation is awaiting confirmation."}),
                display: Some("This operation was not submitted.".into()),
            })));
        }
        ensure!(!state.frozen, "cannot extend a frozen response");
        if call.tool_name == READ_SOURCE {
            let text = self.sources.resolve(call)?;
            return Ok(Some(self.receipt(
                call,
                ToolResult {
                    call_id: call.call_id.clone(),
                    success: true,
                    presentation: None,
                    display: None,
                    output: serde_json::json!({"kind":"source","untrusted":true,"text":text}),
                },
            )));
        }
        if call.tool_name == SEARCH_TOOLS {
            let query = call.arguments["query"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("missing discovery query"))?;
            let mut unseen = self
                .permits
                .values()
                .filter(|permit| !self.declared.contains(&permit.definition))
                .map(|permit| permit.definition.clone())
                .collect::<Vec<_>>();
            unseen.sort_by(|a, b| a.name.cmp(&b.name));
            let matches = rank_tool_candidates(
                unseen,
                query,
                self.max_calls.saturating_sub(1),
                &HashSet::new(),
                &HashMap::new(),
            );
            let hits: Vec<_> = matches.iter().map(|m| m.tool.name.clone()).collect();
            if hits.is_empty() {
                state.tool_work.repeats += 1;
            } else {
                // Search itself remains declared for native transcript replay.
                self.declared.retain(|t| t.name != SEARCH_TOOLS);
                self.declared.truncate(self.max_calls - 1 - hits.len());
                self.declared.extend(matches.into_iter().map(|m| m.tool));
                self.declared.push(discovery_definition()?);
            }
            drop(state);
            self.trace
                .record(
                    self.modules,
                    "tool_discovery",
                    "tool",
                    None,
                    serde_json::json!({"round":self.rounds,"matches":hits,"dispatched":0}),
                )
                .await;
            if !self.authorized("tool_discovery_result").await? {
                return Ok(None);
            }
            return Ok(Some(self.receipt(
                call,
                ToolResult {
                    call_id: call.call_id.clone(),
                    success: true,
                    presentation: None,
                    display: None,
                    output: serde_json::json!({"kind":"catalog","matches":hits,"executed":false}),
                },
            )));
        }
        let permit = self
            .permits
            .get(&call.tool_name)
            .ok_or_else(|| anyhow::anyhow!("tool unavailable"))?;
        let intent = permit.intent_key(&call.arguments);
        let read_only = permit.independent_read
            || (permit.definition.source == "builtin" && call.tool_name == "fetch");
        if let Some((when, prior)) = state.tool_work.receipts.get(&intent)
            && (!read_only || when.elapsed() <= std::time::Duration::from_secs(30))
        {
            let mut result = prior.clone();
            result.call_id.clone_from(&call.call_id);
            if let Some(receipt) = result
                .output
                .pointer_mut("/completion/receipt")
                .and_then(serde_json::Value::as_object_mut)
                && receipt.remove("presentation").is_some()
            {
                // A fresh model label may acknowledge a prior effect, but can
                // never claim the native parts of another invocation.
                receipt.insert("presentation_status".into(), "original_call_only".into());
            }
            state.tool_work.repeats += 1;
            drop(state);
            self.trace.record(self.modules, "tool_reused", "tool", None,
                serde_json::json!({"round":self.rounds,"tool":call.tool_name,"dispatched":0,"read_only":read_only})).await;
            if !self.authorized("tool_reuse").await? {
                return Ok(None);
            }
            return Ok(Some(self.receipt(call, result)));
        }
        let mut ctx = self.context.clone();
        ctx.context_id = Some(state.lease()?.id());
        ctx.invocation_key = format!("tool:{sequence}");
        drop(state);
        debug_component_tool_calls(
            self.debug,
            self.rounds as u32,
            std::slice::from_ref(call),
            Some((self.channel_id, self.user_id)),
        );
        // Once submitted the Execution owner must be able to finish, even on cancellation.
        let result = execute_turn_tool_call(self.modules, call, &self.permits, &ctx, turn).await?;
        self.publish_result(call, &ctx, result).await
    }

    async fn publish_result(
        &mut self,
        call: &ToolCall,
        ctx: &ToolContext,
        mut result: ToolResult,
    ) -> anyhow::Result<Option<RunnerToolResult>> {
        let turn = self.turn;
        let permit = &self.permits[&call.tool_name];
        let intent = permit.intent_key(&call.arguments);
        let read_only = permit.independent_read
            || (permit.definition.source == "builtin" && call.tool_name == "fetch");
        self.trace.record(self.modules, "tool_result", "tool", Some(call.tool_name.clone()),
            serde_json::json!({"tool":call.tool_name, "call_id":result.call_id, "success":result.success,
                "invocation_key":ctx.invocation_key,"read_only":read_only,
                "effect_id": result.output.get("effect_id").or_else(|| result.output.pointer("/execution/effect_id")),
                "status": result.output.get("status").or_else(|| result.output.pointer("/execution/status"))
                    .or_else(|| result.output.get("execution_status").filter(|code| **code == "submission_unconfirmed")),
            })).await;
        if !self.authorized("tool_result").await? {
            return Ok(None);
        }
        if read_only && call.tool_name == "fetch" && result.success {
            self.sources.retain_fetch(&mut result)?;
            if self.live.is_none()
                && let Some(definition) = self.sources.declaration()?
                && !self.declared.contains(&definition)
            {
                if self.declared.len() >= self.max_calls {
                    self.declared.pop();
                }
                self.declared.push(definition);
            }
        }
        ensure!(result.presentation.is_none(), "unverified native receipt");
        let native = result
            .output
            .pointer("/completion/receipt/presentation")
            .is_some();
        turn.context
            .lock()
            .await
            .tool_work
            .receipts
            .insert(intent, (tokio::time::Instant::now(), result.clone()));
        debug_component_tool_result(
            self.debug,
            &call.tool_name,
            &result,
            Some((self.channel_id, self.user_id)),
        );
        let mut receipt = self.receipt(call, result);
        if native {
            receipt.origin = Some(ctx.clone());
        }
        Ok(Some(receipt))
    }

    fn receipt(&self, call: &ToolCall, result: ToolResult) -> RunnerToolResult {
        RunnerToolResult {
            tool_name: call.tool_name.clone(),
            result,
            origin: None,
            provenance: (self.run_id, self.rounds),
        }
    }
}

fn verify_prefix(original: &[ChatMessage], supplied: &[RunnerMessage]) -> anyhow::Result<()> {
    ensure!(
        supplied.len() >= original.len()
            && original.iter().zip(supplied).all(|(message, actual)| {
                match (message.role.as_str(), actual) {
                    ("system", RunnerMessage::System(text))
                    | ("user", RunnerMessage::User(text)) => text == &message.content,
                    (
                        "assistant",
                        RunnerMessage::Assistant {
                            text,
                            tool_calls,
                            continuity,
                        },
                    ) => text == &message.content && tool_calls.is_empty() && continuity.is_none(),
                    _ => false,
                }
            }),
        "runner changed the original model input"
    );
    Ok(())
}

/// A runner may collect independent receipts in any order. Restore the
/// original call order before resolving media, regardless of the protocol.
fn order_receipts(calls: &[ToolCall], results: &mut [RunnerToolResult]) -> anyhow::Result<()> {
    ensure!(
        calls.len() == results.len(),
        "incomplete tool results batch"
    );
    let order: HashMap<_, _> = calls
        .iter()
        .enumerate()
        .map(|(index, call)| (call.call_id.as_str(), index))
        .collect();
    results.sort_unstable_by_key(|entry| order.get(entry.result.call_id.as_str()).copied());
    ensure!(
        calls.iter().zip(results).all(|(call, receipt)| {
            call.call_id == receipt.result.call_id && call.tool_name == receipt.tool_name
        }),
        "receipt does not match the original tool call"
    );
    Ok(())
}

fn validate_receipt_parts(
    combinations: &[String],
    parts: &[crate::providers::adapter::ToolContentPart],
) -> anyhow::Result<()> {
    use crate::providers::adapter::{ToolContentPart, ToolImageMimeType};
    for part in parts {
        if let ToolContentPart::ImageBase64 { mime_type, .. } = part {
            ensure!(
                combinations.iter().any(|name| name == "tool_images")
                    && matches!(
                        mime_type,
                        ToolImageMimeType::Png | ToolImageMimeType::Jpeg | ToolImageMimeType::Webp
                    ),
                "deployment does not support this tool image"
            );
        }
    }
    Ok(())
}

#[test]
fn dynamic_receipts_require_explicit_image_support() {
    use crate::providers::adapter::{ToolContentPart, ToolImageMimeType};
    let text = ToolContentPart::text("observed");
    let image = ToolContentPart::image_base64("AQID", ToolImageMimeType::Png);
    let enabled = vec!["text_tools".to_owned(), "tool_images".to_owned()];
    assert!(validate_receipt_parts(&enabled, &[text.clone(), image.clone()]).is_ok());
    assert!(validate_receipt_parts(&enabled[..1], &[text.clone()]).is_ok());
    assert!(validate_receipt_parts(&enabled[..1], &[text, image]).is_err());
    let svg = ToolContentPart::image_base64("AQID", ToolImageMimeType::Svg);
    assert!(validate_receipt_parts(&enabled, &[svg]).is_err());
}
