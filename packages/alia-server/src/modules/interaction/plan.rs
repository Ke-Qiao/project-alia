//! One admission window includes queueing, context, all model steps and delivery.
//! Polling a stream or continuing after a tool never grants a fresh allowance.
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Result, ensure};
use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{InteractionServices, trace::AgentTrace, turn::VoiceTurn};
use crate::{
    deployment::{LiveBinding, ModelBinding},
    providers::llm::LlmService,
};

pub(crate) const TURN_DEADLINE: Duration = Duration::from_secs(120);
const MAX_REQUESTS: usize = crate::graph::MAX_REQUESTS as usize;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_REPORTED_USD: f64 = 1.0;

tokio::task_local! {
    static DEADLINE: Instant;
    static PLAN: Arc<ExecutionPlan>;
}

pub(super) fn deadline(received: DateTime<Utc>) -> Instant {
    let elapsed = (Utc::now() - received).to_std().unwrap_or_default();
    Instant::now() + TURN_DEADLINE.saturating_sub(elapsed)
}

/// Stop admission immediately on expiry. A dispatched effect belongs to its
/// durable worker, which can still commit the receipt after cancellation.
pub(crate) async fn supervise(
    expires: Instant,
    token: CancellationToken,
    work: impl Future<Output = ()>,
) {
    if expires <= Instant::now() {
        token.cancel();
        return;
    }
    DEADLINE
        .scope(expires, async {
            tokio::pin!(work);
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(expires) => {
                    token.cancel();
                    // Give cancellation branches a bounded chance to flush the audit.
                    let _ = tokio::time::timeout(Duration::from_secs(2), work).await;
                }
                _ = &mut work => {}
            }
        })
        .await;
}

/// Tools need a second model step for their receipt. Close proposals before
/// the last available request, accounting for previous attempts and converters.
pub(super) fn can_continue() -> bool {
    PLAN.try_with(|plan| {
        let used = plan
            .prior_steps
            .saturating_add(plan.budget.lock().unwrap().steps.len());
        used.saturating_add(1) < plan.limit
    })
    .unwrap_or(cfg!(test))
}

pub(super) enum Binding {
    Request(Arc<ModelBinding>),
    Live(Arc<LiveBinding>, Arc<crate::realtime::LiveTurn>),
}

impl Binding {
    pub(super) fn for_turn(turn: &VoiceTurn) -> Result<Self> {
        if let Some(live) = &turn.live {
            let binding = turn
                .live_binding()?
                .ok_or_else(|| anyhow::anyhow!("missing Live binding"))?;
            Ok(Self::Live(binding.clone(), live.clone()))
        } else {
            let deployment = turn
                .deployment
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("missing deployment"))?;
            Ok(Self::Request(deployment.conversation.clone()))
        }
    }

    pub(super) fn metadata(&self) -> (Uuid, u64, &str) {
        match self {
            Self::Request(model) => (model.generation, model.version, &model.protocol),
            Self::Live(model, _) => (
                model.generation,
                model.version,
                "gemini/v1beta/BidiGenerateContent",
            ),
        }
    }
}

pub(super) struct ExecutionPlan {
    binding: Binding,
    deployment: Option<Arc<crate::deployment::DeploymentSnapshot>>,
    converters: super::admission::Converters,
    work_id: Uuid,
    turn_id: Option<Uuid>,
    purpose: &'static str,
    revision: usize,
    output: Option<Arc<crate::modules::delivery::OutputProducer>>,
    // Pin the exact ordered parts without extending the PCM lease into
    // delivery or background work. A tool step may never replace the input.
    device_parts: Option<std::sync::Weak<[crate::media::NativePart]>>,
    speech_output: Option<super::speech::SpeechOutput>,
    prior_steps: usize,
    deadline: Instant,
    cancel: CancellationToken,
    limit: usize,
    budget: Mutex<Budget>,
}

#[derive(Default)]
struct Budget {
    steps: Vec<StepRecord>,
    input_bytes: usize,
    reported_usd: f64,
}

#[derive(Clone, Serialize)]
struct StepRecord {
    model_step: usize,
    #[serde(skip)]
    destination: Option<Arc<crate::deployment::DeploymentSnapshot>>,
    mode: &'static str,
    started_at: DateTime<Utc>,
    node_path: Option<String>,
    source_ordinal: Option<usize>,
    request_bytes: usize,
    cumulative_request_bytes: usize,
    declared_tools: usize,
    proposed_tools: Option<usize>,
    first_event_ms: Option<u64>,
    elapsed_ms: Option<u64>,
    terminal: &'static str,
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    uncached_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cost_usd: Option<f64>,
}

impl ExecutionPlan {
    fn destination(&self) -> Option<&Arc<crate::deployment::DeploymentSnapshot>> {
        if matches!(self.binding, Binding::Live(..)) {
            return None;
        }
        match super::graph_run::converter_kind() {
            Some(node) => self.converters.get(node),
            None => self.deployment.as_ref(),
        }
    }

    pub(super) fn conversation(turn: &VoiceTurn, depth: u32) -> Result<Arc<Self>> {
        let (work_id, revision) = turn
            .output
            .as_ref()
            .and_then(|o| o.dialogue_task)
            .unwrap_or((turn.id, 1));
        let binding = Binding::for_turn(turn)?;
        let conversions = super::graph_run::validate(turn)?;
        let ceiling = turn.graph().map_or(MAX_REQUESTS, |g| g.budget as usize);
        ensure!(conversions < ceiling, "graph has no budget for its result");
        let output = turn.output.clone();
        let device_parts = if turn.live.is_none()
            && turn
                .speech
                .as_ref()
                .is_some_and(|p| p.input_facts.is_some())
        {
            let parts = crate::media::current_parts()
                .ok_or_else(|| anyhow::anyhow!("device audio lost before planning"))?;
            ensure!(
                matches!(parts.first(), Some(crate::media::NativePart::Audio { .. })),
                "missing device audio"
            );
            Some(Arc::downgrade(&parts))
        } else {
            None
        };
        let prior_steps = output.as_ref().map_or(0, |o| o.prior_steps);
        let budget = Budget {
            input_bytes: output.as_ref().map_or(0, |o| o.prior_bytes),
            reported_usd: output.as_ref().map_or(0.0, |o| o.prior_cost_usd),
            steps: Vec::new(),
        };
        Ok(Arc::new(Self {
            binding,
            deployment: turn.deployment.clone(),
            converters: turn.converters.clone(),
            work_id,
            turn_id: Some(turn.id),
            purpose: "conversation",
            revision,
            deadline: DEADLINE
                .try_with(|d| *d)
                .unwrap_or_else(|_| deadline(turn.received_at)),
            cancel: turn.token.clone(),
            // Each confirmed Live revision authorizes one new initial input.
            // All revisions share the tool depth, absolute step, time, byte
            // and cost ceilings. Ordinary retries gain no such allowance.
            limit: (depth as usize)
                .saturating_add(if turn.live.is_some() {
                    revision.min(8)
                } else {
                    1
                })
                .saturating_add(conversions)
                .min(ceiling)
                .min(MAX_REQUESTS),
            budget: Mutex::new(budget),
            output,
            device_parts,
            speech_output: turn.speech.as_ref().map(|p| p.output),
            prior_steps,
        }))
    }

    pub(super) async fn run<T>(self: &Arc<Self>, work: impl Future<Output = T>) -> T {
        PLAN.scope(self.clone(), work).await
    }

    pub(super) async fn record(&self, modules: &InteractionServices, trace: &mut AgentTrace) {
        let records = self.budget.lock().unwrap().steps.clone();
        let attempt = self
            .output
            .as_ref()
            .map_or(1, |o| o.dialogue_attempt.max(1));
        if let Some(output) = &self.output
            && output.dialogue_db.is_some()
            && let Err(error) = output
                .record_turn_usage(self.binding.metadata().0, serde_json::json!(&records))
                .await
        {
            tracing::warn!(turn_id=?self.turn_id, %error, "failed to persist attempt usage");
        }
        let expected_steps = records.len();
        for step in records {
            trace
                .record(
                    modules,
                    "model_step",
                    "llm",
                    None,
                    self.payload(step, attempt),
                )
                .await;
        }
        // A separate count makes a missing (even the last) event detectable.
        // Do not infer free usage from an incomplete sequence of step records.
        trace
            .record(
                modules,
                "model_attempt_finished",
                "llm",
                None,
                serde_json::json!({
                    "work_id": self.work_id, "revision": self.revision, "attempt": attempt,
                    "prior_steps": self.prior_steps, "expected_steps": expected_steps,
                }),
            )
            .await;
    }

    fn payload(&self, step: StepRecord, attempt: usize) -> serde_json::Value {
        let (generation, version, protocol) = self.binding.metadata();
        let mut payload = serde_json::json!({
            "work_id": self.work_id, "turn_id": self.turn_id, "revision": self.revision,
            "attempt": attempt, "model_generation": generation,
            "deployment_version": version, "protocol": protocol,
            "step_limit": self.limit, "purpose": self.purpose,
        });
        if let Some(destination) = &step.destination {
            let bound = &destination.conversation;
            // The SQL work ledger joins model_generation to the admitted
            // turn owner. A converter can spend a step on a different client.
            payload["node_generation"] = serde_json::json!(bound.generation);
            payload["protocol"] = bound.protocol.clone().into();
            payload["deployment_id"] = bound.profile.clone().into();
            payload["model"] = bound.model.clone().into();
            if matches!(step.terminal, "rate_limited" | "timeout") {
                payload["cooldown_seconds"] = 30.into();
                payload["recovery"] = "new_admission_after_expiry".into();
            }
        }
        if let Some(output) = self.speech_output {
            payload["speech_output"] = serde_json::json!(output);
            payload["device_audio"] = self.device_parts.is_some().into();
            if let Binding::Live(model, live) = &self.binding {
                payload["device_audio"] = (live.audio_frames() > 0).into();
                // A tool receipt resumes the same Live response. The original
                // microphone, camera and commit were sent only on the first step.
                if step.model_step == self.prior_steps + 1 {
                    payload["sent_ports"] = serde_json::json!(live.sent_ports());
                }
                payload["model"] = model.model.clone().into();
                payload["deployment_id"] = model.provider.clone().into();
                payload["node_generation"] = serde_json::json!(model.generation);
            }
        }
        if let Some(fields) = serde_json::json!(step).as_object() {
            payload.as_object_mut().unwrap().extend(fields.clone());
        }
        payload
    }
}

/// Derived work owns its own allowance. Keep the plan outside the cancellable
/// future so that even a timed-out phase can log the steps it already started.
pub(crate) struct BackgroundWork {
    id: Uuid,
    turn_id: Option<Uuid>,
    plans: Vec<Arc<ExecutionPlan>>,
    deadline: Instant,
}

impl BackgroundWork {
    pub(crate) fn new(id: Uuid, turn_id: Option<Uuid>) -> Self {
        let limit = Instant::now() + Duration::from_secs(30);
        Self {
            id,
            turn_id,
            plans: Vec::new(),
            deadline: DEADLINE.try_with(|d| limit.min(*d)).unwrap_or(limit),
        }
    }

    pub(crate) fn run<T>(
        &mut self,
        purpose: &'static str,
        binding: Option<&Arc<ModelBinding>>,
        work: impl Future<Output = T>,
    ) -> impl Future<Output = T> {
        // Keep the large SQL and provider futures off the caller's task frame.
        let work = Box::pin(work);
        async move {
            let Some(binding) = binding else {
                return work.await;
            };
            let plan = Arc::new(ExecutionPlan {
                binding: Binding::Request(binding.clone()),
                deployment: None,
                converters: Default::default(),
                work_id: self.id,
                turn_id: self.turn_id,
                purpose,
                revision: 1,
                output: None,
                device_parts: None,
                speech_output: None,
                prior_steps: 0,
                deadline: self.deadline,
                cancel: CancellationToken::new(),
                limit: if purpose == "cache_review" {
                    MAX_REQUESTS
                } else {
                    1
                },
                budget: Mutex::new(Budget::default()),
            });
            self.plans.push(plan.clone());
            plan.run(work).await
        }
    }

    pub(crate) fn payloads(&self) -> Vec<serde_json::Value> {
        let mut entries = Vec::new();
        for plan in &self.plans {
            for step in plan.budget.lock().unwrap().steps.iter() {
                entries.push(plan.payload(step.clone(), 1));
            }
        }
        entries
    }
}

/// One profile may serve online and optional work. A 429 in one lane
/// must never cause retries, sleeping workers or rejections in the other.
#[derive(Default)]
pub(crate) struct RateLimits {
    online: Arc<Mutex<Cooldown>>,
    background: Arc<Mutex<Cooldown>>,
}

#[derive(Default)]
struct Cooldown {
    until: Option<Instant>,
    strikes: u32,
}

impl Cooldown {
    fn limited(&mut self, now: Instant) {
        if self
            .until
            .is_some_and(|end| now.saturating_duration_since(end) >= Duration::from_secs(60))
        {
            self.strikes = 0;
        }
        self.until = Some(now + Duration::from_secs((1 << self.strikes).min(30)));
        self.strikes = (self.strikes + 1).min(5);
    }
}

/// This guard follows the provider stream, including when another task polls
/// it. No prompt, media, credentials, tool arguments or generated text enter it.
pub(crate) struct Step {
    lane: Arc<Mutex<Cooldown>>,
    plan: Option<Arc<ExecutionPlan>>,
    index: usize,
    start: Instant,
    first: Option<u64>,
    terminal: Option<&'static str>,
}

#[derive(Default)]
pub(crate) struct StepUsage {
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

impl Step {
    pub(crate) fn begin(
        service: &LlmService,
        mode: &'static str,
        bytes: usize,
        tools: usize,
    ) -> Result<Self> {
        let start = Instant::now();
        let plan = PLAN.try_with(Arc::clone).ok();
        let lane = if plan.as_ref().is_some_and(|p| p.purpose != "conversation") {
            service.limits.background.clone()
        } else {
            service.limits.online.clone()
        };
        // Conversation cooldowns exclude future admissions only. Already
        // bound tool receipts must stay on their authorized transport.
        ensure!(
            plan.as_ref()
                .and_then(|p| p.destination())
                .is_some_and(|d| d.decision.is_some())
                || lane.lock().unwrap().until.is_none_or(|t| start >= t),
            "model request rate limited"
        );
        if let Some(plan) = &plan {
            let Binding::Request(binding) = &plan.binding else {
                anyhow::bail!("Live turns cannot dispatch a request model")
            };
            if let Some(destination) = plan.destination() {
                destination.check_authority()?;
                service.check_binding(&destination.conversation, mode)?;
            } else {
                ensure!(
                    super::graph_run::converter_kind().is_none(),
                    "unbound converter"
                );
                service.check_binding(binding, mode)?;
            }
        }
        Self::open(lane, plan, start, mode, bytes, tools)
    }

    pub(super) fn begin_live(turn: &VoiceTurn, bytes: usize, tools: usize) -> Result<Self> {
        let plan = PLAN
            .try_with(Arc::clone)
            .map_err(|_| anyhow::anyhow!("missing Live execution plan"))?;
        let Binding::Live(binding, live) = &plan.binding else {
            anyhow::bail!("request plan cannot open a Live turn")
        };
        ensure!(
            turn.live
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, live))
                && turn
                    .live_binding()?
                    .is_some_and(|current| Arc::ptr_eq(current, binding))
                && plan.turn_id == Some(turn.id)
                && plan.output.as_ref().is_some_and(|out| {
                    turn.output
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, out))
                        && out.output().is_alive()
                        && !out.output().is_held()
                }),
            "Live request changed its admitted owner or output"
        );
        Self::open(
            Arc::default(),
            Some(plan),
            Instant::now(),
            "live",
            bytes,
            tools,
        )
    }

    fn open(
        lane: Arc<Mutex<Cooldown>>,
        plan: Option<Arc<ExecutionPlan>>,
        start: Instant,
        mode: &'static str,
        bytes: usize,
        tools: usize,
    ) -> Result<Self> {
        let mut index = 0;
        if let Some(plan) = &plan {
            ensure!(
                plan.output
                    .as_ref()
                    .is_none_or(|out| out.dialogue_notice.is_none()),
                "a recovered receipt cannot reopen model admission"
            );
            ensure!(
                !plan.cancel.is_cancelled() && start < plan.deadline,
                "turn is closed"
            );
            if let Some(original) = &plan.device_parts {
                ensure!(
                    crate::media::current_parts()
                        .is_some_and(|now| std::ptr::eq(original.as_ptr(), Arc::as_ptr(&now)))
                        && plan
                            .output
                            .as_ref()
                            .is_some_and(|p| p.output().is_alive() && !p.output().is_held()),
                    "device audio scope changed before dispatch"
                );
            }
            let mut budget = plan.budget.lock().unwrap();
            index = budget.steps.len();
            ensure!(
                plan.prior_steps.saturating_add(index) < plan.limit,
                "model step budget exhausted"
            );
            ensure!(
                budget.reported_usd < MAX_REPORTED_USD,
                "reported model cost limit reached"
            );
            // The session actor meters at most 8 MiB of upstream media.
            // Check room for the entire allowance before authorizing ingress,
            // then charge actual observed bytes once, including cancellation.
            let media_limit = if index == 0 && matches!(plan.binding, Binding::Live(..)) {
                crate::realtime::MAX_UPLINK
            } else {
                0
            };
            ensure!(
                bytes.saturating_add(media_limit)
                    <= MAX_TOTAL_BYTES.saturating_sub(budget.input_bytes),
                "turn request byte budget exceeded"
            );
            budget.input_bytes += bytes;
            let cumulative_request_bytes = budget.input_bytes;
            budget.steps.push(StepRecord {
                model_step: plan.prior_steps + index + 1,
                destination: plan.destination().cloned(),
                started_at: Utc::now(),
                node_path: super::graph_run::node_path(),
                source_ordinal: super::graph_run::source_ordinal(),
                mode,
                request_bytes: bytes,
                cumulative_request_bytes,
                declared_tools: tools,
                proposed_tools: None,
                first_event_ms: None,
                elapsed_ms: None,
                terminal: "unknown",
                input_tokens: None,
                cached_input_tokens: None,
                uncached_input_tokens: None,
                output_tokens: None,
                cost_usd: None,
            });
        }
        Ok(Self {
            lane,
            plan,
            index,
            start,
            first: None,
            terminal: None,
        })
    }

    pub(crate) fn deadline(&self, local: Duration) -> Instant {
        let end = self.start + local;
        self.plan
            .as_ref()
            .map_or(end, |plan| plan.deadline.min(end))
    }

    pub(crate) fn timed_out(&mut self) {
        self.terminal = Some("timeout");
    }

    pub(crate) fn rate_limited(&mut self) {
        self.first_event();
        self.terminal = Some("rate_limited");
        self.lane.lock().unwrap().limited(Instant::now());
    }

    pub(crate) fn first_event(&mut self) {
        self.first
            .get_or_insert_with(|| self.start.elapsed().as_millis() as u64);
    }

    pub(crate) fn finish(&mut self, terminal: &'static str, proposals: usize, usage: StepUsage) {
        self.first_event();
        self.terminal = Some(terminal);
        if matches!(terminal, "completed" | "tool_proposal") {
            *self.lane.lock().unwrap() = Cooldown::default();
        }
        if let Some(plan) = &self.plan {
            let mut budget = plan.budget.lock().unwrap();
            let usd = usage.cost_usd.filter(|v| v.is_finite() && *v >= 0.0);
            if let Some(cost) = usd {
                budget.reported_usd += cost;
            }
            let record = &mut budget.steps[self.index];
            record.proposed_tools = Some(proposals);
            record.input_tokens = usage.input_tokens;
            record.cached_input_tokens = usage.cached_input_tokens;
            record.uncached_input_tokens = usage
                .input_tokens
                .zip(usage.cached_input_tokens)
                .and_then(|(all, cached)| all.checked_sub(cached));
            record.output_tokens = usage.output_tokens;
            record.cost_usd = usd;
        }
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        if let Some(plan) = &self.plan {
            let mut budget = plan.budget.lock().unwrap();
            if self.index == 0
                && let Binding::Live(_, live) = &plan.binding
            {
                let media = live.media_bytes();
                budget.input_bytes += media;
                budget.steps[0].request_bytes += media;
                budget.steps[0].cumulative_request_bytes += media;
            }
            let record = &mut budget.steps[self.index];
            if self.terminal.is_none() && Instant::now() >= plan.deadline {
                self.terminal = Some("timeout");
            }
            if matches!(self.terminal, Some("rate_limited" | "timeout"))
                && let Some(destination) = &record.destination
            {
                destination.cooldown(Instant::now());
            }
            record.first_event_ms = self.first;
            record.elapsed_ms = Some(self.start.elapsed().as_millis() as u64);
            record.terminal = self.terminal.unwrap_or_else(|| {
                if plan.cancel.is_cancelled() {
                    "cancelled"
                } else {
                    "failed"
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deployment::DeploymentManager;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn turn(count: &Arc<AtomicUsize>) -> VoiceTurn {
        let count = count.clone();
        let service = LlmService::test_text("counted", move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            async { Ok("done".into()) }
        });
        let mut turn = VoiceTurn::request(CancellationToken::new());
        turn.deployment = Some(
            DeploymentManager::injected(Arc::new(service))
                .snapshot()
                .unwrap(),
        );
        turn
    }

    #[tokio::test(start_paused = true)]
    async fn p1_06_quota_separates_background_and_turns_and_recovers() {
        let calls = Arc::new(AtomicUsize::new(0));
        let turn = turn(&calls);
        let binding = &turn.deployment.as_ref().unwrap().conversation;
        let llm = binding.client.as_ref();
        let mut work = BackgroundWork::new(Uuid::new_v4(), None);
        work.run("memory_capture", Some(binding), async {
            let mut step = Step::begin(llm, "text", 12, 0).unwrap();
            step.rate_limited();
        })
        .await;
        assert_eq!(work.payloads()[0]["terminal"], "rate_limited");
        work.run("cache_review", Some(binding), async {
            assert!(llm.text(&[]).await.is_err());
        })
        .await;
        assert_eq!(work.payloads().len(), 1);
        llm.text(&[]).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        tokio::time::advance(Duration::from_secs(1)).await;
        work.run("cache_review", Some(binding), llm.text(&[]))
            .await
            .unwrap();
        let gate = &llm.limits.background;
        assert_eq!(gate.lock().unwrap().strikes, 0);
        for seconds in [1, 2, 4, 8, 16, 30, 30] {
            let now = Instant::now();
            gate.lock().unwrap().limited(now);
            let duration = Duration::from_secs(seconds);
            assert_eq!(gate.lock().unwrap().until, Some(now + duration));
            tokio::time::advance(duration).await;
        }
        tokio::time::advance(Duration::from_secs(60)).await;
        gate.lock().unwrap().limited(Instant::now());
        assert_eq!(gate.lock().unwrap().strikes, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn p1_03_queue_and_remaining_time_do_not_reset_on_resume() {
        let token = CancellationToken::new();
        supervise(
            deadline(Utc::now() - chrono::Duration::seconds(125)),
            token.clone(),
            async {
                panic!("expired work entered the running stage");
            },
        )
        .await;
        assert!(token.is_cancelled());
        let count = Arc::new(AtomicUsize::new(0));
        let turn = turn(&count);
        let token = turn.token.clone();
        let start = Instant::now();
        supervise(
            deadline(Utc::now() - chrono::Duration::seconds(115)),
            token.clone(),
            async {
                let plan = ExecutionPlan::conversation(&turn, 2).unwrap();
                plan.run(async {
                    let llm = turn.model().unwrap();
                    llm.text(&[]).await.unwrap();
                    tokio::time::sleep(Duration::from_secs(4)).await;
                    let mut step = Step::begin(llm, "text", 123, 0).unwrap();
                    assert!(
                        step.deadline(Duration::from_secs(60)) <= start + Duration::from_secs(5)
                    );
                    step.first_event();
                    token.cancelled().await;
                    assert!(llm.text(&[]).await.is_err());
                })
                .await;
                let budget = plan.budget.lock().unwrap();
                assert_eq!(budget.steps.len(), 2);
                assert_eq!(budget.steps[1].terminal, "cancelled");
            },
        )
        .await;
        assert!(token.is_cancelled());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(start.elapsed() <= Duration::from_millis(5001));
    }

    #[tokio::test]
    async fn p1_03_binding_and_cumulative_limits_block_before_transport() {
        let count = Arc::new(AtomicUsize::new(0));
        let admitted = turn(&count);
        let wrong = turn(&count);
        let llm = admitted.model().unwrap();
        let plan = ExecutionPlan::conversation(&admitted, 0).unwrap();
        plan.run(async {
            assert!(wrong.model().unwrap().text(&[]).await.is_err());
            llm.text(&[]).await.unwrap();
            assert!(llm.text(&[]).await.is_err());
        })
        .await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let plan = ExecutionPlan::conversation(&admitted, u32::MAX).unwrap();
        assert_eq!(plan.limit, MAX_REQUESTS);
        plan.run(async {
            for _ in 0..4 {
                drop(Step::begin(llm, "text", 4 * 1024 * 1024, 0).unwrap());
            }
            assert!(llm.text(&[]).await.is_err());
        })
        .await;
        assert_eq!(plan.budget.lock().unwrap().input_bytes, MAX_TOTAL_BYTES);
        let plan = ExecutionPlan::conversation(&admitted, 2).unwrap();
        plan.budget.lock().unwrap().reported_usd = MAX_REPORTED_USD;
        assert!(plan.run(llm.text(&[])).await.is_err());
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }
}
