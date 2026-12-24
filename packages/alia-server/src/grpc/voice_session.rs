//! Authenticated continuous capture. One live session owns each device channel.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use alia_core::capture::{CaptureSnapshot, CaptureWindow, MAX_FRAME_SAMPLES};
use alia_core::delivery::VoiceScope;
use alia_core::output_control::VOICE_CONTRACT_VERSION;
use alia_core::playback_control::{MAX_HOLD_MS, ResumeAuthorization, ResumeKind};
use alia_core::turn::TurnController;
use alia_core::voice::{TurnObservation, TurnState};
use alia_proto::voice::voice_session_server::VoiceSession;
use alia_proto::voice::{self, DeviceFrame, SessionEvent, device_frame, session_event};
use futures::{FutureExt, Stream, StreamExt};
use tokio::sync::{Mutex, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status};
use uuid::Uuid;

use super::voice_auth::{AdmittedSource, VoiceIngressAuth};
use crate::channels::adapter::ChannelAdapter;
use crate::modules::delivery::{DeliveryService, VoiceOutput};
use crate::modules::interaction::initiative::VoiceInitiativeHandle;
use crate::modules::interaction::turn_detector::{DetectionError, TurnDetector};
use crate::modules::interaction::voice_input::{
    CaptureOrigin, RecognizedVoiceInput, RecognizedVoiceOutput, VoiceClip, VoiceInputHandle,
};
use crate::modules::memory::context::ContextService;

mod dialogue;
mod initiative;
mod intent;
mod journal;
mod live;
use dialogue::VoiceTask;

const STREAM_IDLE: Duration = Duration::from_secs(10);
const MAX_SESSIONS: usize = 16;
const AUTH_RECHECK: Duration = Duration::from_secs(30);
const AUTH_DEADLINE: Duration = Duration::from_secs(5);
const MAX_PENDING_FRAMES: usize = 64;
type Sessions = Arc<std::sync::Mutex<HashMap<String, Arc<SessionSlot>>>>;
#[derive(Default)]
struct SessionSlot {
    owner: Mutex<Option<(Uuid, CancellationToken)>>,
}
type Detection = Pin<
    Box<dyn Future<Output = (CaptureSnapshot, Result<TurnObservation, DetectionError>)> + Send>,
>;

pub struct VoiceSessionService {
    auth: VoiceIngressAuth,
    detector: Option<Arc<dyn TurnDetector>>,
    input: VoiceInputHandle,
    delivery: Arc<DeliveryService>,
    hold_budget: Duration,
    barge_in_enabled: bool,
    conversational: bool,
    shutdown: CancellationToken,
    runtime_tasks: Arc<crate::modules::platform::lifecycle::RuntimeTasks>,
    sessions: Sessions,
    initiatives: Option<(VoiceInitiativeHandle, Arc<ContextService>)>,
}

impl VoiceSessionService {
    pub fn new(
        auth: VoiceIngressAuth,
        detector: Option<Arc<dyn TurnDetector>>,
        input: VoiceInputHandle,
        delivery: Arc<DeliveryService>,
        hold_budget: Duration,
        shutdown: CancellationToken,
        runtime_tasks: Arc<crate::modules::platform::lifecycle::RuntimeTasks>,
    ) -> Self {
        Self {
            auth,
            detector,
            input,
            delivery,
            hold_budget,
            barge_in_enabled: false,
            conversational: false,
            shutdown,
            runtime_tasks,
            sessions: Arc::default(),
            initiatives: None,
        }
    }

    pub fn with_conversational(mut self, enabled: bool) -> Self {
        self.conversational = enabled;
        self
    }

    /// Ordinary replies are not interrupted by microphone input unless enabled.
    pub fn with_barge_in_enabled(mut self, enabled: bool) -> Self {
        self.barge_in_enabled = enabled;
        self
    }

    /// Explicit wiring only; the default service never advertises initiatives.
    pub fn with_initiatives(
        mut self,
        handle: VoiceInitiativeHandle,
        context: Arc<ContextService>,
    ) -> Self {
        self.initiatives = Some((handle, context));
        self
    }
}

struct OutputRuntime {
    #[cfg(test)]
    receipt_checks: Option<mpsc::UnboundedSender<(usize, usize)>>,
    conversational: bool,
    delivery: Arc<DeliveryService>,
    hold_budget: Duration,
    barge_in_enabled: bool,
    maximum_hold_ms: u64,
    initiatives: Option<(VoiceInitiativeHandle, Arc<ContextService>)>,
    initiative_output_enabled: bool,
    initiative_capture_gate_version: u32,
}

struct CapturePolicy {
    conversational: bool,
    overlapped_reply: bool,
    barge_in_enabled: bool,
    wait_for_silence: bool,
}

impl CapturePolicy {
    fn suppress(&mut self, output: Option<&VoiceOutput>, speech: bool) -> bool {
        let active = output.filter(|output| output.is_alive());
        // Proactive output retains its separate user-presence protection.
        if self.conversational
            || self.barge_in_enabled
            || active.is_some_and(VoiceOutput::is_initiative)
        {
            self.wait_for_silence = false;
            return false;
        }
        let suppressed = active.is_some() || self.wait_for_silence;
        if suppressed && speech && !self.wait_for_silence {
            tracing::debug!(
                "voice input suppressed until ordinary reply and current speech finish"
            );
        }
        // An utterance starting during output must not become a truncated new
        // request when the last native media owner finishes halfway through it.
        self.wait_for_silence = suppressed && speech;
        suppressed
    }
}

fn negotiated_hold_limit(open: &voice::OpenSession) -> Result<u64, Status> {
    if open.protocol_version != VOICE_CONTRACT_VERSION {
        return Err(Status::failed_precondition(
            "unsupported voice protocol version",
        ));
    }
    if !open.software_hold || !(1..=MAX_HOLD_MS).contains(&open.max_hold_ms) {
        return Err(Status::failed_precondition(
            "voice software hold capabilities are incompatible",
        ));
    }
    Ok(open.max_hold_ms)
}

use intent::{Listening, SemanticRequest, semantic_request};

struct SessionLease {
    channel: String,
    id: Uuid,
    sessions: Sessions,
    cancel: CancellationToken,
    slot: Arc<SessionSlot>,
}

impl SessionLease {
    async fn acquire(
        sessions: Sessions,
        channel: String,
        shutdown: &CancellationToken,
    ) -> Result<Self, Status> {
        let slot = {
            let mut active = sessions.lock().unwrap_or_else(|e| e.into_inner());
            active.retain(|_, slot| Arc::strong_count(slot) > 1);
            if !active.contains_key(&channel) && active.len() >= MAX_SESSIONS {
                return Err(Status::resource_exhausted("voice session capacity reached"));
            }
            active.entry(channel.clone()).or_default().clone()
        };
        let mut owner = slot.owner.lock().await;
        let id = Uuid::new_v4();
        let cancel = shutdown.child_token();
        if let Some((_, previous)) = owner.replace((id, cancel.clone())) {
            previous.cancel();
        }
        drop(owner);
        Ok(Self {
            channel,
            id,
            sessions,
            cancel,
            slot,
        })
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        self.cancel.cancel();
        let mut active = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if Arc::strong_count(&self.slot) == 2
            && active
                .get(&self.channel)
                .is_some_and(|slot| Arc::ptr_eq(slot, &self.slot))
        {
            active.remove(&self.channel);
        }
    }
}

#[tonic::async_trait]
impl VoiceSession for VoiceSessionService {
    type StreamStream = ReceiverStream<Result<SessionEvent, Status>>;

    async fn stream(
        &self,
        request: Request<tonic::Streaming<DeviceFrame>>,
    ) -> Result<Response<Self::StreamStream>, Status> {
        // Authenticate before waiting for client audio or allocating a model window.
        let mut auth_request = Request::new(());
        *auth_request.metadata_mut() = request.metadata().clone();
        let channel_id = self.auth.authenticate_ingress(&auth_request, None).await?;
        self.auth.owner_user_id(&channel_id).await?;
        let mut stream = request.into_inner();
        let first = tokio::time::timeout(Duration::from_secs(5), stream.message())
            .await
            .map_err(|_| Status::deadline_exceeded("voice handshake deadline"))??
            .ok_or_else(|| Status::invalid_argument("voice stream requires a handshake"))?;
        let Some(device_frame::Payload::Open(open)) = first.payload else {
            return Err(Status::invalid_argument(
                "first voice frame must open a session",
            ));
        };
        let maximum_hold_ms = negotiated_hold_limit(&open)?;
        let detector = if open.live {
            if open.dialogue_tasks
                || open.initiative_admission
                || !self
                    .input
                    .snapshot_for_admission()
                    .map_err(|_| Status::unavailable("deployment unavailable"))?
                    .is_some_and(|s| s.live.is_some())
            {
                return Err(Status::failed_precondition(
                    "manual Live session not configured or ambiguous",
                ));
            }
            None
        } else {
            Some(self.detector.clone().ok_or_else(|| {
                Status::failed_precondition("server turn detector is not configured")
            })?)
        };
        let claimed_channel = self
            .auth
            .authenticate_ingress(&auth_request, Some(&open.channel_id))
            .await?;
        if claimed_channel != channel_id {
            return Err(Status::permission_denied(
                "voice handshake binding mismatch",
            ));
        }
        let boot = Uuid::parse_str(&open.device_boot_id)
            .map_err(|_| Status::invalid_argument("invalid device boot UUID"))?;
        if boot.is_nil() {
            return Err(Status::invalid_argument("device boot UUID must not be nil"));
        }
        let lease =
            SessionLease::acquire(self.sessions.clone(), channel_id, &self.shutdown).await?;
        let (tx, rx) = mpsc::channel(8);
        let auth = self.auth.clone();
        let input = self.input.clone();
        let output_runtime = OutputRuntime {
            #[cfg(test)]
            receipt_checks: None,
            delivery: self.delivery.clone(),
            hold_budget: self.hold_budget.min(Duration::from_millis(maximum_hold_ms)),
            barge_in_enabled: self.barge_in_enabled,
            conversational: self.conversational && open.dialogue_tasks,
            maximum_hold_ms,
            initiatives: open
                .initiative_admission
                .then(|| self.initiatives.clone())
                .flatten(),
            initiative_output_enabled: self.initiatives.is_some(),
            initiative_capture_gate_version: if open.initiative_capture_gate_version
                == alia_core::output_control::INITIATIVE_CAPTURE_GATE_VERSION
            {
                open.initiative_capture_gate_version
            } else {
                0
            },
        };
        self.runtime_tasks
            .try_spawn("voice_session", async move {
                let credentials = SessionCredentials {
                    auth,
                    request: auth_request,
                    channel: lease.channel.clone(),
                    source: None,
                    last_frame_at: tokio::time::Instant::now(),
                };
                let result = match detector {
                    Some(detector) => {
                        run_session(
                            stream,
                            &tx,
                            &lease,
                            boot,
                            detector,
                            input,
                            credentials,
                            output_runtime,
                            AUTH_RECHECK,
                        )
                        .await
                    }
                    None => {
                        live::run(
                            stream,
                            &tx,
                            &lease,
                            boot,
                            input,
                            credentials,
                            output_runtime,
                        )
                        .await
                    }
                };
                if let Err(error) = result {
                    let _ = tx.try_send(Err(error));
                }
                Ok(())
            })
            .map_err(|_| Status::unavailable("server is stopping"))?;
        Ok(Response::new(ReceiverStream::new(rx)))
    }
}

/// A stream owns its credential state. Refresh and revalidation run in this
/// actor, so an old in-flight verification cannot overwrite a newer credential.
struct SessionCredentials {
    auth: VoiceIngressAuth,
    request: Request<()>,
    channel: String,
    /// Captured once before Ready. Refresh may invalidate, never replace it.
    source: Option<AdmittedSource>,
    last_frame_at: tokio::time::Instant,
}

impl SessionCredentials {
    async fn verify(&self, request: &Request<()>) -> Result<(), Status> {
        let channel = tokio::time::timeout(
            AUTH_DEADLINE,
            self.auth.authenticate_ingress(request, Some(&self.channel)),
        )
        .await
        .map_err(|_| Status::deadline_exceeded("voice authentication deadline"))??;
        if channel != self.channel {
            return Err(Status::permission_denied(
                "voice credential binding changed",
            ));
        }
        if let Some(source) = &self.source {
            self.auth.revalidate_source(&self.channel, source).await?;
        }
        Ok(())
    }

    async fn revalidate(&self) -> Result<(), Status> {
        self.verify(&self.request).await
    }

    async fn refresh(&mut self, token: String) -> Result<(), Status> {
        if token.is_empty() || token.len() > 4096 {
            return Err(Status::unauthenticated("invalid voice refresh credential"));
        }
        let mut next = Request::new(());
        *next.metadata_mut() = self.request.metadata().clone();
        next.metadata_mut().insert(
            "authorization",
            format!("Bearer {token}")
                .parse()
                .map_err(|_| Status::unauthenticated("invalid voice refresh credential"))?,
        );
        self.verify(&next).await?;
        self.request = next;
        Ok(())
    }
}

async fn fence_output(
    channel: &Arc<dyn ChannelAdapter>,
    scope: VoiceScope,
    close_session: bool,
    reason: &str,
) -> Result<(), Status> {
    tokio::time::timeout(
        Duration::from_secs(1),
        channel.fence_voice(scope, close_session, reason),
    )
    .await
    .map_err(|_| Status::deadline_exceeded("voice playback fence deadline"))?
    .map_err(|_| Status::unavailable("voice playback fence failed"))
}

async fn send_event(
    tx: &mpsc::Sender<Result<SessionEvent, Status>>,
    lease: &SessionLease,
    boot: Uuid,
    epoch: u64,
    payload: session_event::Payload,
) -> Result<(), Status> {
    let event = SessionEvent {
        session_id: lease.id.to_string(),
        device_boot_id: boot.to_string(),
        generation_epoch: epoch,
        payload: Some(payload),
    };
    tokio::select! {
        biased;
        _ = lease.cancel.cancelled() => Err(Status::cancelled("voice session cancelled")),
        result = tokio::time::timeout(Duration::from_secs(1), tx.send(Ok(event))) => {
            result.map_err(|_| Status::resource_exhausted("voice control receiver stalled"))?
                .map_err(|_| Status::cancelled("voice receiver closed"))
        }
    }
}

async fn accept_capture(
    frame: DeviceFrame,
    window: &mut CaptureWindow,
    credentials: &mut SessionCredentials,
    output: Option<&VoiceOutput>,
    policy: &mut CapturePolicy,
) -> Result<bool, Status> {
    // Only an actual peer frame refreshes transport liveness. Internal
    // opportunity requests must not keep a stalled capture session alive.
    credentials.last_frame_at = tokio::time::Instant::now();
    match frame.payload {
        Some(device_frame::Payload::Audio(frame)) => {
            if window.is_idle() && frame.speech_active {
                policy.overlapped_reply =
                    output.is_some_and(|out| out.is_alive() && !out.is_initiative());
            }
            let suppressed = policy.suppress(output, frame.speech_active);
            if suppressed {
                window.finish_utterance();
            }
            window
                .push(
                    frame.sequence,
                    frame.sample_offset,
                    &frame.pcm_s16le,
                    frame.speech_active,
                    std::time::SystemTime::now(),
                )
                .map_err(|error| Status::invalid_argument(error.to_string()))?;
            if suppressed {
                // Keep real sequence, sample, speech revision and receiver time;
                // discard only the utterance bytes, never the capture stream.
                window.finish_utterance();
            } else if frame.speech_active
                && let Some(output) = output
            {
                if policy.conversational && !output.is_initiative() {
                    output.observe_speech(frame.sequence);
                } else {
                    output.near_end_speech(frame.sequence).map_err(|_| {
                        Status::unavailable("original output pause queue unavailable")
                    })?;
                }
            }
            Ok(true)
        }
        Some(device_frame::Payload::Close(_)) => Ok(false),
        Some(device_frame::Payload::RefreshAuth(refresh)) => {
            credentials.refresh(refresh.bearer_token).await?;
            Ok(true)
        }
        _ => Err(Status::invalid_argument(
            "unexpected voice frame after handshake",
        )),
    }
}

async fn drain_pending<S>(
    stream: &mut S,
    window: &mut CaptureWindow,
    credentials: &mut SessionCredentials,
    output: Option<&VoiceOutput>,
    policy: &mut CapturePolicy,
) -> Result<bool, Status>
where
    S: Stream<Item = Result<DeviceFrame, Status>> + Unpin,
{
    for drained in 0..MAX_PENDING_FRAMES {
        match stream.next().now_or_never() {
            None => break,
            Some(None) => return Ok(false),
            Some(Some(frame)) => {
                if !accept_capture(frame?, window, credentials, output, policy).await? {
                    return Ok(false);
                }
                if drained == MAX_PENDING_FRAMES - 1 {
                    return Err(Status::resource_exhausted(
                        "capture backlog exceeded semantic commit budget",
                    ));
                }
            }
        }
    }
    Ok(true)
}

async fn run_session<S>(
    stream: S,
    tx: &mpsc::Sender<Result<SessionEvent, Status>>,
    lease: &SessionLease,
    boot: Uuid,
    detector: Arc<dyn TurnDetector>,
    input: VoiceInputHandle,
    mut credentials: SessionCredentials,
    output_runtime: OutputRuntime,
    auth_recheck_interval: Duration,
) -> Result<(), Status>
where
    S: Stream<Item = Result<DeviceFrame, Status>> + Unpin,
{
    let source = credentials.auth.admit_source(&lease.channel).await?;
    let channel = source.channel();
    credentials.source = Some(source);
    let result = tokio::select! {
        biased;
        _ = lease.cancel.cancelled() => Ok(()),
        result = run_session_inner(
        stream,
        tx,
        lease,
        boot,
        detector,
        input,
        credentials,
        output_runtime,
        auth_recheck_interval,
    )
    => result,
    };
    lease.cancel.cancel();
    let closed = fence_output(
        &channel,
        VoiceScope {
            session_id: lease.id,
            device_boot_id: boot,
            generation_epoch: 1,
        },
        true,
        "voice_session_closed",
    )
    .await;
    if let Err(error) = &closed {
        tracing::warn!(%error, "voice close fence failed");
    }
    result.and(closed)
}

async fn run_session_inner<S>(
    mut stream: S,
    tx: &mpsc::Sender<Result<SessionEvent, Status>>,
    lease: &SessionLease,
    boot: Uuid,
    detector: Arc<dyn TurnDetector>,
    input: VoiceInputHandle,
    mut credentials: SessionCredentials,
    output_runtime: OutputRuntime,
    auth_recheck_interval: Duration,
) -> Result<(), Status>
where
    S: Stream<Item = Result<DeviceFrame, Status>> + Unpin,
{
    let source = credentials
        .source
        .as_ref()
        .expect("source admitted before session loop");
    let channel = source.channel();
    let owner_user_id = source.user_id;
    let source_privacy_epoch = source.privacy_epoch;
    let source_relationship_epoch = source.relationship_epoch;
    // A channel can be replaced between the initial handshake authentication
    // and admission. Verify the credential and pinned source together before
    // allowing capture or model work.
    credentials.revalidate().await?;
    let initial_owner = lease.slot.owner.lock().await;
    if lease.cancel.is_cancelled()
        || !initial_owner
            .as_ref()
            .is_some_and(|(id, _)| *id == lease.id)
    {
        return Err(Status::cancelled(
            "original voice session replaced before Ready",
        ));
    }
    let mut initiatives = output_runtime
        .initiatives
        .clone()
        .map(|(handle, context)| initiative::Session::new(handle, context, lease, boot));
    let db = output_runtime.delivery.dialogue_db();
    let journal::Recovered {
        mut pending,
        mut wait_for_continue,
        mut watching,
    } = if output_runtime.conversational {
        journal::recover(
            db,
            owner_user_id,
            &lease.channel,
            source_privacy_epoch,
            source_relationship_epoch,
            input
                .snapshot_for_admission()
                .map_err(|_| Status::unavailable("voice deployment unavailable"))?,
        )
        .await?
    } else {
        Default::default()
    };
    drop(initial_owner);
    send_event(
        tx,
        lease,
        boot,
        1,
        session_event::Payload::Ready(voice::SessionReady {
            dialogue_tasks: output_runtime.conversational,
            live: false,
            protocol_version: VOICE_CONTRACT_VERSION,
            software_hold: true,
            max_hold_ms: output_runtime.maximum_hold_ms,
            sample_rate_hz: 16_000,
            channels: 1,
            max_frame_samples: MAX_FRAME_SAMPLES as u32,
            initiative_admission: initiatives.is_some(),
            initiative_capture_gate_version: output_runtime.initiative_capture_gate_version,
        }),
    )
    .await?;
    credentials.last_frame_at = tokio::time::Instant::now();
    let mut window = CaptureWindow::with_extended_endpoint(output_runtime.conversational);
    let mut capture_policy = CapturePolicy {
        barge_in_enabled: output_runtime.barge_in_enabled,
        conversational: output_runtime.conversational,
        overlapped_reply: false,
        wait_for_silence: false,
    };
    let origin = Arc::new(CaptureOrigin {
        session: lease.id,
        boot,
        channel: channel.clone(),
        owner: owner_user_id,
        privacy: source_privacy_epoch,
        relationship: source_relationship_epoch,
        budget: input.audio_budget.clone(),
    });
    let mut controller = TurnController::default();
    let mut detection: Option<Detection> = None;
    let mut response_cancel = lease.cancel.child_token();
    let mut output: Option<VoiceOutput> = None;
    let mut active: Option<VoiceTask> = None;
    let mut listening = Listening::default();
    let mut asked = std::collections::HashSet::new();
    let mut receipts = journal::ReceiptWait::default();
    let mut retry_at: Option<tokio::time::Instant> = None;
    let mut busy_deadline: Option<tokio::time::Instant> = None;
    let mut timed_out_revision = None;
    let mut auth_recheck = tokio::time::interval_at(
        tokio::time::Instant::now() + auth_recheck_interval,
        auth_recheck_interval,
    );
    auth_recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        if lease.cancel.is_cancelled() || tx.is_closed() {
            return Ok(());
        }
        if window.needs_restatement() && detection.is_none() {
            // The bounded model window lost speech. No substring of it can
            // become a new task. Only queue a fixed non-tool clarification.
            credentials.revalidate().await?;
            if !drain_pending(
                &mut stream,
                &mut window,
                &mut credentials,
                output.as_ref(),
                &mut capture_policy,
            )
            .await?
            {
                return Ok(());
            }
            if !window.needs_restatement() {
                continue;
            }
            let guard = lease.slot.owner.lock().await;
            if lease.cancel.is_cancelled() || !guard.as_ref().is_some_and(|(id, _)| *id == lease.id)
            {
                return Ok(());
            }
            if !pending
                .iter()
                .any(|item| item.notice.as_deref() == Some(intent::RESTATE))
            {
                let received = window
                    .source_received_at()
                    .ok_or_else(|| Status::internal("missing long utterance source"))?;
                dialogue::enqueue(VoiceTask::notice(intent::RESTATE, received), &mut pending);
                journal::save(
                    db,
                    owner_user_id,
                    &lease.channel,
                    source_privacy_epoch,
                    source_relationship_epoch,
                    wait_for_continue,
                    pending.iter(),
                )
                .await?;
            }
            listening = Listening::default();
            window.finish_utterance();
            retry_at = None;
            busy_deadline = None;
            continue;
        }
        if detection.is_none()
            && retry_at.is_none()
            && let Some(audio) = window.take_ready()
        {
            // Check the original authority again before sending any bytes to the detector.
            credentials.revalidate().await?;
            let id = controller.begin_detection(audio.revision());
            listening.detector_calls = listening.detector_calls.saturating_add(1);
            let detector = detector.clone();
            let cancel = lease.cancel.child_token();
            detection = Some(Box::pin(async move {
                let result = detector.detect(id, audio.pcm(), &cancel).await;
                (audio, result)
            }));
        }
        receipts.arm(db, &watching).await?;
        tokio::select! {
            _ = lease.cancel.cancelled() => return Ok(()),
            _ = tx.closed() => return Ok(()),
            wake = receipts.wait(), if !watching.is_empty() && !wait_for_continue && active.is_none() && window.is_idle() && detection.is_none() => {
                let now = wake?;
                credentials.revalidate().await?;
                let guard = lease.slot.owner.lock().await;
                if lease.cancel.is_cancelled() || !guard.as_ref().is_some_and(|(id, _)| *id == lease.id) { return Ok(()); }
                receipts.deadline = journal::queue_final_receipts(db, &mut watching, &mut pending, now).await?;
                #[cfg(test)]
                if let Some(checks) = &output_runtime.receipt_checks {
                    let _ = checks.send((watching.len(), pending.len()));
                }
            }
            _ = async { if let Some(old) = &output { old.wait_finished().await; } }, if !wait_for_continue && (pending.iter().any(|t|dialogue::ready(t,&asked)) || (output_runtime.conversational && active.is_some())) && window.has_frames() && window.is_idle() && detection.is_none() => {
                credentials.revalidate().await?;
                if !drain_pending(&mut stream, &mut window, &mut credentials, output.as_ref(), &mut capture_policy).await? { return Ok(()); }
                if !window.is_idle() { continue; }
                let guard = lease.slot.owner.lock().await;
                if lease.cancel.is_cancelled() || !guard.as_ref().is_some_and(|(id, _)| *id == lease.id) { return Ok(()); }
                if let Some(done) = active.take() { journal::release_output(db,&done,&mut watching).await?; }
                let Some(index) = pending.iter().position(|t|dialogue::ready(t,&asked)) else {continue;};
                let mut next=if dialogue::needs_time(&pending[index]) {
                    asked.insert(pending[index].id);
                    VoiceTask::notice(dialogue::TIME_PROMPT, std::time::SystemTime::now())
                }else{let task=pending.remove(index).unwrap();asked.remove(&task.id);task};
                response_cancel = lease.cancel.child_token();
                let watermark = window.through_sequence();
                let start = next.start(lease, boot, &mut controller, &channel, owner_user_id, source_privacy_epoch, source_relationship_epoch, &output_runtime, &input, response_cancel.clone());
                let Some(started) = dialogue::capturing(start, &mut stream, &mut window, &mut credentials, &mut capture_policy, &lease.cancel).await? else { return Ok(()) };
                output = Some(started);
                send_event(tx, lease, boot, controller.generation_epoch(), next.admission(watermark)).await?;
                active = Some(next);
            }
            request = async { initiatives.as_mut().expect("select guard").receiver.recv().await }, if initiatives.is_some() => {
                if let Some(request) = request {
                    initiatives.as_mut().expect("initiative receiver").handle(
                        request, &mut stream, tx, lease, &mut credentials, &mut window,
                        &mut capture_policy, &mut controller,
                        detection.is_some() || retry_at.is_some() || busy_deadline.is_some() || !pending.is_empty() || wait_for_continue,
                        &mut output, &mut response_cancel, &output_runtime,
                    ).await;
                }
            },
            _ = auth_recheck.tick() => {
                // Refresh already queued with capture takes precedence over a
                // periodic check of the old token. This drain is also bounded.
                if !drain_pending(&mut stream, &mut window, &mut credentials, output.as_ref(), &mut capture_policy).await? { return Ok(()); }
                credentials.revalidate().await?;
            },
            _ = async { tokio::time::sleep_until(retry_at.expect("select guard")).await }, if retry_at.is_some() => {
                retry_at = None;
            }
            frame = tokio::time::timeout_at(credentials.last_frame_at + STREAM_IDLE, stream.next()) => {
                let frame = frame.map_err(|_| Status::deadline_exceeded("voice capture stalled"))?;
                let Some(frame) = frame else { return Ok(()); };
                if !accept_capture(frame?, &mut window, &mut credentials, output.as_ref(), &mut capture_policy).await? { return Ok(()); }
            }
            (snapshot, result) = async { detection.as_mut().expect("select guard").await }, if detection.is_some() => {
                detection = None;
                if snapshot.revision() != window.revision() { continue; }
                let through_sequence = snapshot.through_sequence();
                if output_runtime.conversational && matches!(&result, Err(DetectionError::Timeout)) && timed_out_revision != Some(window.revision()) {
                    timed_out_revision = Some(window.revision());
                    window.retry_after_busy();
                    retry_at = Some(tokio::time::Instant::now() + Duration::from_millis(100));
                    continue;
                }
                if matches!(&result, Err(DetectionError::Busy)) {
                    let now = tokio::time::Instant::now();
                    let deadline = *busy_deadline.get_or_insert(now + Duration::from_secs(3));
                    if now >= deadline {
                        return Err(Status::resource_exhausted("turn model remained busy for 3 seconds"));
                    }
                    window.retry_after_busy();
                    retry_at = Some(now + Duration::from_millis(100));
                    continue;
                }
                busy_deadline = None;
                let observation = result.map_err(|error| match error {
                    DetectionError::Busy => Status::resource_exhausted("turn model busy"),
                    DetectionError::Timeout => Status::deadline_exceeded("turn model deadline"),
                    DetectionError::Cancelled => Status::cancelled("turn model cancelled"),
                    _ => Status::unavailable("turn model failed"),
                })?;
                // Give already-arrived speech a chance to invalidate this
                // snapshot before committing a response. The drain is bounded;
                // a producer that never yields must not monopolize the runtime.
                if !drain_pending(&mut stream, &mut window, &mut credentials, output.as_ref(), &mut capture_policy).await? { return Ok(()); }
                // Revalidation may revoke the original source but cannot replace
                // it. Drain again after that await before consuming freshness.
                if output_runtime.conversational || observation.state != TurnState::Incomplete {
                    credentials.revalidate().await?;
                    if !drain_pending(&mut stream, &mut window, &mut credentials, output.as_ref(), &mut capture_policy).await? { return Ok(()); }
                }
                if !controller.accept_evidence(&observation, window.revision()) { continue; }
                let owner = lease.slot.owner.lock().await;
                if lease.cancel.is_cancelled() || !owner.as_ref().is_some_and(|(id, _)| *id == lease.id) {
                    return Ok(());
                }
                let ongoing = output_runtime.conversational && active.is_some() && output.as_ref().is_some_and(|out| !out.is_initiative() && (out.is_alive() || capture_policy.overlapped_reply));
                let semantic = if output_runtime.conversational {
                    let current = active.as_ref().filter(|_| ongoing).map(|task| task.text.as_str());
                    listening.decide(&observation, &mut window, current, wait_for_continue, !watching.is_empty(), &pending)
                } else {
                    semantic_request(&observation)
                };
                let semantic = listening.freeze(
                    semantic, &origin, snapshot, observation.id, &input, window.source_received_at()
                )?;
                let was_waiting = wait_for_continue;
                let mut accepted_task_ids = Vec::new();
                let mut clarification = String::new();
                let (response_enqueued, output_decision) = match semantic {
                    SemanticRequest::HoldCorrection => {
                        let held = output.as_ref().unwrap().near_end_speech(through_sequence).map_err(|_| Status::unavailable("voice correction hold unavailable"))?;
                        (false, if held { voice::OutputDecision::PauseRequested } else { voice::OutputDecision::Unchanged })
                    },
                    SemanticRequest::Listen => (false, voice::OutputDecision::Unchanged),
                    SemanticRequest::Ignore => {
                        window.finish_utterance();
                        (false, voice::OutputDecision::Unchanged)
                    }
                    SemanticRequest::Clarify(message) => {
                        let received = window.source_received_at().ok_or_else(|| Status::internal("missing clarification source"))?;
                        clarification = message.to_owned();
                        dialogue::enqueue(VoiceTask::notice(message, received), &mut pending);
                        journal::save(db,owner_user_id,&lease.channel,source_privacy_epoch,source_relationship_epoch,wait_for_continue,pending.iter()).await?;
                        window.finish_utterance();
                        (false, voice::OutputDecision::Unchanged)
                    }
                    SemanticRequest::Pause => {
                        wait_for_continue |= ongoing || !pending.is_empty() || !watching.is_empty();
                        let requested = output.as_ref().filter(|output| output.is_alive())
                            .map(|output| output.explicit_wait(observation.id.request_id, through_sequence))
                            .transpose().map_err(|_| Status::unavailable("original output pause queue unavailable"))?
                            .unwrap_or(false);
                        window.finish_utterance();
                        (false, if requested { voice::OutputDecision::PauseRequested } else { voice::OutputDecision::Unchanged })
                    },
                    SemanticRequest::Resume(kind) => {
                        let live_wait = output.as_ref().is_some_and(|out|out.is_alive() && out.is_held());
                        let requested = output.as_ref().filter(|output| output.is_alive())
                            .map(|output| output.request_resume(ResumeAuthorization {
                                kind, detection_id: observation.id.request_id, through_sequence,
                            }))
                            .transpose().map_err(|_| Status::unavailable("original output resume queue unavailable"))?
                            .unwrap_or(false);
                        window.finish_utterance();
                        if kind == ResumeKind::ExplicitContinue && (!live_wait || requested) {
                            wait_for_continue = false;
                        }
                        // This is only a request. The supervised original owner
                        // waits for the exact receipt before releasing production.
                        (false, if requested { voice::OutputDecision::ResumeRequested } else { voice::OutputDecision::Unchanged })
                    },
                    SemanticRequest::Cancel => {
                        response_cancel.cancel();
                        if output_runtime.conversational {
                            let mut cancelled: Vec<_> = watching.drain().collect();
                            if let Some(stopped) = active.take() { cancelled.push(stopped.id); }
                            // A callback can win the row lock just before Cancel.
                            // Retire its queued notice too, leaving independent tasks intact.
                            pending.retain(|task| {
                                if task.lookup_attempt.is_some() {
                                    cancelled.push(task.id);
                                    false
                                } else {
                                    true
                                }
                            });
                            journal::cancel(db, cancelled).await?;
                        }
                        wait_for_continue = !pending.is_empty();
                        window.finish_utterance();
                        (false, voice::OutputDecision::Cancelled)
                    },
                    SemanticRequest::Respond((mut task, addition)) => {
                        let before: std::collections::HashMap<_,_> = pending.iter().map(|t| (t.id,t.revision)).collect();
                        let next = if output_runtime.conversational && dialogue::resolve_time(&mut task, &mut pending) { None } else if output_runtime.conversational && (ongoing || !pending.is_empty() || wait_for_continue || dialogue::needs_time(&task)) {
                            dialogue::schedule(task, ongoing, wait_for_continue, &mut active, output.as_ref(), &mut pending)
                        } else { Some(task) };
                        if let Some(addition) = addition { dialogue::enqueue(addition, &mut pending); }
                        if output_runtime.conversational {
                            journal::save(db,owner_user_id,&lease.channel,source_privacy_epoch,source_relationship_epoch,wait_for_continue,next.iter().chain(pending.iter())).await?;
                            for item in next.iter().chain(pending.iter().filter(|item|before.get(&item.id)!=Some(&item.revision))) {
                                if let Some(notice) = &item.notice {clarification=notice.clone();} else {accepted_task_ids.push(item.id.to_string()); if dialogue::needs_time(item){clarification=dialogue::TIME_PROMPT.into();}}
                            }
                        }
                        window.finish_utterance();
                        if wait_for_continue && let Some(revision) = next {
                            // A correction invalidates the held reply, but
                            // does not authorize speaking or dispatching its
                            // replacement. Keep the same task at the front.
                            pending.push_front(revision);
                            (false, voice::OutputDecision::Cancelled)
                        } else if let Some(mut task) = next {
                            if output_runtime.conversational && !ongoing && let Some(done)=active.take(){journal::release_output(db,&done,&mut watching).await?;}
                            if let Some(old) = output.take() { old.retire(); }
                            response_cancel.cancel();
                            response_cancel = lease.cancel.child_token();
                            let start = task.start(lease, boot, &mut controller, &channel, owner_user_id, source_privacy_epoch, source_relationship_epoch, &output_runtime, &input, response_cancel.clone());
                            let Some(started) = dialogue::capturing(start, &mut stream, &mut window, &mut credentials, &mut capture_policy, &lease.cancel).await? else { return Ok(()) };
                            output = Some(started);
                            if observation.state != TurnState::Complete {
                                send_event(tx, lease, boot, controller.generation_epoch(), task.admission(through_sequence)).await?;
                            }
                            active = Some(task);
                            (observation.state == TurnState::Complete, voice::OutputDecision::Unchanged)
                        } else { (false, voice::OutputDecision::Unchanged) }
                    },
                };
                if output_runtime.conversational && was_waiting != wait_for_continue {
                    journal::set_waiting(db,owner_user_id,&lease.channel,source_privacy_epoch,source_relationship_epoch,wait_for_continue).await?;
                }
                if output_decision == voice::OutputDecision::Cancelled {
                    if let Some(output) = output.take() { output.retire(); }
                    response_cancel.cancel();
                    let generation_epoch = controller.invalidate().map_err(|_| Status::out_of_range("voice epoch exhausted"))?;
                    let fence = fence_output(&channel,
                        VoiceScope { session_id: lease.id, device_boot_id: boot, generation_epoch },
                        false, "user_stopped_original_output");
                    if dialogue::capturing(fence, &mut stream, &mut window, &mut credentials, &mut capture_policy, &lease.cancel).await?.is_none() { return Ok(()) }
                }
                drop(owner);
                send_event(tx, lease, boot, controller.generation_epoch(), session_event::Payload::Evidence(voice::TurnEvidence {
                    accepted_task_ids, clarification,
                    request_id: observation.id.request_id.to_string(), through_sequence,
                    transcript: observation.transcript, state: match observation.state {
                        TurnState::Complete => voice::TurnState::Complete,
                        TurnState::Incomplete => voice::TurnState::Incomplete,
                        TurnState::Backchannel => voice::TurnState::Backchannel,
                        TurnState::Wait => voice::TurnState::Wait,
                    } as i32,
                    response_enqueued, inference_ms: observation.inference_ms, output_decision: output_decision as i32,
                })).await?;
            }
        }
    }
}

#[cfg(test)]
pub(crate) use tests::test_device_input;

#[cfg(test)]
mod tests {
    mod natural;
    mod restart;

    use super::*;
    use crate::channels::ChannelRegistry;
    use crate::modules::delivery::repository::DeliveryRepository;
    use crate::modules::delivery::transport::DeliveryTransport as _;
    use crate::modules::interaction::voice_input;
    use alia_core::voice::{DetectionId, ModelIdentity, PcmWindow};
    use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection};
    use std::panic::AssertUnwindSafe;
    use tokio::sync::oneshot;

    struct ModelCall(
        DetectionId,
        oneshot::Sender<Result<TurnObservation, DetectionError>>,
        PcmWindow,
    );
    struct ControlledDetector(mpsc::Sender<ModelCall>);
    #[async_trait::async_trait]
    impl TurnDetector for ControlledDetector {
        async fn detect(
            &self,
            id: DetectionId,
            audio: &PcmWindow,
            cancel: &CancellationToken,
        ) -> Result<TurnObservation, DetectionError> {
            let (tx, rx) = oneshot::channel();
            self.0
                .send(ModelCall(id, tx, audio.clone()))
                .await
                .map_err(|_| DetectionError::Cancelled)?;
            tokio::select! {
                _ = cancel.cancelled() => Err(DetectionError::Cancelled),
                result = rx => result.map_err(|_| DetectionError::Cancelled)?,
            }
        }
    }
    impl ModelCall {
        fn answer(self, state: TurnState) {
            self.answer_text(state, "sample");
        }
        fn answer_text(self, state: TurnState, transcript: &str) {
            self.1
                .send(Ok(TurnObservation {
                    id: self.0,
                    state,
                    transcript: transcript.into(),
                    inference_ms: 1.0,
                    model: ModelIdentity {
                        source: "injected-test".into(),
                        revision: "1".into(),
                        device: "test".into(),
                    },
                }))
                .unwrap();
        }
    }

    fn evidence_payload(event: &SessionEvent) -> &voice::TurnEvidence {
        let Some(session_event::Payload::Evidence(evidence)) = &event.payload else {
            panic!("expected semantic evidence");
        };
        evidence
    }

    #[test]
    fn paired_v2_requires_explicit_bounded_software_hold_capabilities() {
        let mut open = voice::OpenSession {
            protocol_version: VOICE_CONTRACT_VERSION,
            software_hold: true,
            max_hold_ms: MAX_HOLD_MS,
            ..Default::default()
        };
        assert_eq!(negotiated_hold_limit(&open).unwrap(), MAX_HOLD_MS);
        open.protocol_version = 1;
        assert_eq!(
            negotiated_hold_limit(&open).unwrap_err().code(),
            tonic::Code::FailedPrecondition
        );
        open.protocol_version = VOICE_CONTRACT_VERSION;
        open.software_hold = false;
        assert!(negotiated_hold_limit(&open).is_err());
        open.software_hold = true;
        for budget in [0, MAX_HOLD_MS + 1, u64::MAX] {
            open.max_hold_ms = budget;
            assert!(negotiated_hold_limit(&open).is_err());
        }
        open.max_hold_ms = 1;
        assert_eq!(negotiated_hold_limit(&open).unwrap(), 1);
    }

    #[test]
    fn semantic_controls_match_whole_complete_utterances_not_substrings() {
        let observation = |state, transcript: &str| TurnObservation {
            id: DetectionId::new(1),
            state,
            transcript: transcript.into(),
            inference_ms: 1.0,
            model: ModelIdentity {
                source: "test".into(),
                revision: "1".into(),
                device: "test".into(),
            },
        };
        for phrase in [
            "继续",
            " 请继续！ ",
            "Continue.",
            "please   continue",
            "接着说",
        ] {
            assert_eq!(
                semantic_request(&observation(TurnState::Complete, phrase)),
                SemanticRequest::Resume(ResumeKind::ExplicitContinue)
            );
        }
        for phrase in [
            "继续讲这个问题",
            "为什么你说 continue",
            "\"continue\"",
            "stop sign 是什么意思",
        ] {
            assert_eq!(
                semantic_request(&observation(TurnState::Complete, phrase)),
                SemanticRequest::Respond(phrase.into())
            );
        }
        assert_eq!(
            semantic_request(&observation(TurnState::Complete, "不要继续")),
            SemanticRequest::Cancel
        );
        assert_eq!(
            semantic_request(&observation(TurnState::Incomplete, "继续")),
            SemanticRequest::Listen
        );
        assert_eq!(
            semantic_request(&observation(TurnState::Wait, "先停一下")),
            SemanticRequest::Pause
        );
        assert_eq!(
            semantic_request(&observation(TurnState::Backchannel, "嗯")),
            SemanticRequest::Resume(ResumeKind::FreshBackchannel)
        );
    }

    #[cfg(feature = "turn-easy")]
    async fn http_detector() -> (
        Arc<dyn TurnDetector>,
        mpsc::UnboundedReceiver<Vec<u8>>,
        tokio::task::JoinHandle<()>,
    ) {
        use crate::adapters::easy_turn::{EasyTurnConfig, EasyTurnDetector};
        use axum::{Json, Router, routing::post};
        use base64::{Engine, engine::general_purpose::STANDARD};
        use serde_json::{Value, json};
        let (tx, rx) = mpsc::unbounded_channel();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = EasyTurnConfig {
            endpoint: format!("http://{}", socket.local_addr().unwrap()),
            ..Default::default()
        };
        let route = Router::new().route("/v1/detect",post(move |Json(request): Json<Value>| async move {
            let audio = &request["audio"];
            assert_eq!(audio["encoding"], "pcm_s16le");
            assert_eq!(audio["sample_rate_hz"],16_000);
            assert_eq!(audio["channels"],1);
            let bytes = STANDARD.decode(audio["data_base64"].as_str().unwrap()).unwrap();
            tx.send(bytes).unwrap();
            Json(json!({
                "request_id":request["request_id"],"generation_epoch":request["generation_epoch"],
                "transcript":"","state":"complete","inference_ms":1.0,
                "model":{"source":"fixture","revision":"1","device":"loopback"}
            }))
        }));
        let task = tokio::spawn(async move { axum::serve(socket, route).await.unwrap() });
        (Arc::new(EasyTurnDetector::new(&config).unwrap()), rx, task)
    }

    /// Keep the returned guard alive through the local model call. Dropping
    /// it disconnects the original actor and invalidates its audio lease.
    pub(crate) async fn test_device_input(
        delivery: Arc<DeliveryService>,
        deployment: Arc<crate::deployment::DeploymentManager>,
        owner: Uuid,
        privacy: i64,
        relationship: i64,
        text: Arc<dyn crate::modules::delivery::transport::DeliveryTransport>,
    ) -> (RecognizedVoiceInput, Vec<i16>, impl Drop) {
        #[cfg(feature = "turn-easy")]
        let (detector, mut requests, server) = http_detector().await;
        let channel = Arc::new(AuthChannel {
            owner,
            privacy_epoch: privacy.into(),
            relationship_epoch: relationship.into(),
            deployment: Some(deployment),
            text: Some(text),
            #[cfg(feature = "turn-easy")]
            detector: Some(detector),
            ..Default::default()
        });
        let mut h = Harness::with_channel(
            channel,
            CancellationToken::new(),
            delivery,
            AUTH_RECHECK,
            None,
            false,
        )
        .await;
        h.samples(false, 30000).await; // outside the 300 ms pre-roll
        let mut expected = Vec::new();
        for (speech, level) in [
            (false, 101),
            (false, 102),
            (false, 103),
            (true, 1050),
            (false, 0),
            (true, -1200),
        ] {
            h.samples(speech, level).await;
            expected.extend(std::iter::repeat_n(level, 1600));
        }
        for _ in 0..7 {
            h.silence().await;
            expected.extend(std::iter::repeat_n(0, 1600));
        }
        #[cfg(not(feature = "turn-easy"))]
        let pcm = {
            let call = h.call().await;
            let bytes = call.2.as_bytes().to_vec();
            call.answer_text(TurnState::Complete, "");
            bytes
        };
        assert!(evidence_payload(&h.event().await).response_enqueued);
        #[cfg(feature = "turn-easy")]
        let pcm = {
            server.abort();
            let bytes = requests.try_recv().expect("one Easy Turn request");
            assert!(requests.try_recv().is_err());
            bytes
        };
        assert!(
            pcm.into_iter()
                .eq(expected.iter().flat_map(|s| s.to_le_bytes()))
        );
        let input = h.input.recv().await.unwrap();
        (input, expected, h)
    }

    struct AuthChannel {
        owner: Uuid,
        detector: Option<Arc<dyn TurnDetector>>,
        text: Option<Arc<dyn crate::modules::delivery::transport::DeliveryTransport>>,
        conversational: bool,
        deployment: Option<Arc<crate::deployment::DeploymentManager>>,
        revoked: std::sync::atomic::AtomicBool,
        privacy_epoch: std::sync::atomic::AtomicI64,
        relationship_epoch: std::sync::atomic::AtomicI64,
        required_token: std::sync::Mutex<Option<String>>,
        checked: std::sync::Mutex<Vec<String>>,
        fences: std::sync::Mutex<Vec<(VoiceScope, bool)>>,
        next_verification: std::sync::Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
    }
    impl Default for AuthChannel {
        fn default() -> Self {
            Self {
                owner: Uuid::from_u128(7),
                detector: None,
                text: None,
                revoked: false.into(),
                conversational: false,
                deployment: None,
                privacy_epoch: 7.into(),
                relationship_epoch: 11.into(),
                required_token: Default::default(),
                checked: Default::default(),
                fences: Default::default(),
                next_verification: Default::default(),
            }
        }
    }
    impl crate::modules::platform::lifecycle::ModuleLifecycle for AuthChannel {
        fn name(&self) -> &'static str {
            "signed_test_device"
        }
    }
    impl AuthChannel {
        async fn retire_model_scope(
            &self,
            target: &crate::modules::delivery::transport::DeliveryTarget,
            _: &str,
        ) -> anyhow::Result<()> {
            assert!(
                target.voice.is_some_and(|scope| scope.is_valid()),
                "must stop only original output scope"
            );
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl crate::modules::delivery::transport::DeliveryTransport for AuthChannel {
        fn owner_user_id(&self) -> Option<Uuid> {
            Some(self.owner)
        }
        fn channel_id(&self) -> &str {
            self.text.as_ref().map_or("device", |t| t.channel_id())
        }

        fn reserve_text(
            &self,
            target: &crate::modules::delivery::transport::DeliveryTarget,
            id: Uuid,
        ) -> anyhow::Result<alia_core::text_delivery::TextIdentity> {
            self.text.as_ref().unwrap().reserve_text(target, id)
        }
        async fn deliver_text(
            &self,
            target: &crate::modules::delivery::transport::DeliveryTarget,
            id: alia_core::text_delivery::TextIdentity,
            text: crate::modules::delivery::transport::TextPayloadStream,
            observer: Arc<dyn crate::modules::delivery::transport::TextObserver>,
            cancel: CancellationToken,
        ) -> anyhow::Result<crate::modules::delivery::transport::TextDeliveryReport> {
            self.text
                .as_ref()
                .unwrap()
                .deliver_text(target, id, text, observer, cancel)
                .await
        }
        async fn cancel_text(
            &self,
            id: alia_core::text_delivery::TextIdentity,
            reason: &str,
        ) -> anyhow::Result<alia_core::text_delivery::TextProgress> {
            self.text.as_ref().unwrap().cancel_text(id, reason).await
        }

        async fn register_output(
            &self,
            binding: alia_core::output_control::OutputBinding,
        ) -> anyhow::Result<alia_core::output_control::OutputRegistration> {
            self.text.as_ref().unwrap().register_output(binding).await
        }

        async fn control_output(
            &self,
            command: &alia_core::output_control::BoundControlCommand,
        ) -> anyhow::Result<alia_core::output_control::BoundControlReceipt> {
            self.text.as_ref().unwrap().control_output(command).await
        }

        async fn observe_output_control(
            &self,
            command: &alia_core::output_control::BoundControlCommand,
        ) -> anyhow::Result<alia_core::output_control::BoundControlReceipt> {
            self.text
                .as_ref()
                .unwrap()
                .observe_output_control(command)
                .await
        }

        async fn retire_voice_output(
            &self,
            request: &alia_core::output_control::OutputRetirementRequest,
        ) -> anyhow::Result<alia_core::output_control::OutputRetirementReceipt> {
            if let Some(transport) = &self.text {
                return transport.retire_voice_output(request).await;
            }
            request.validate()?;
            anyhow::ensure!(
                request.binding.is_none() && request.expected_backend.is_none(),
                "actor fixture never registers a native output"
            );
            anyhow::ensure!(
                self.fences
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(scope, close)| *scope == request.scope && !close),
                "unknown actor output scope"
            );
            self.retire_model_scope(
                &crate::modules::delivery::transport::DeliveryTarget {
                    user_id: self.owner.to_string(),
                    voice: Some(request.scope),
                },
                "original actor output ended",
            )
            .await?;
            Ok(alia_core::output_control::OutputRetirementReceipt {
                scope: request.scope,
                binding: None,
                evidence: alia_core::output_control::OutputRetirementEvidence::NoNativeOwner,
            })
        }
    }

    #[async_trait::async_trait]
    impl crate::channels::adapter::ChannelAdapter for AuthChannel {
        async fn authenticated_source_epochs(
            &self,
        ) -> anyhow::Result<crate::modules::memory::source::SourceEpochs> {
            Ok(crate::modules::memory::source::SourceEpochs {
                privacy_epoch: self.privacy_epoch.load(std::sync::atomic::Ordering::SeqCst),
                relationship_epoch: self
                    .relationship_epoch
                    .load(std::sync::atomic::Ordering::SeqCst),
            })
        }

        async fn authenticated_owner(&self) -> anyhow::Result<Uuid> {
            Ok(self.owner)
        }

        fn channel_type(&self) -> &'static str {
            "embedded"
        }
        fn capabilities(&self) -> crate::channels::adapter::ChannelCapabilities {
            crate::channels::adapter::ChannelCapabilities {
                text: self.text.is_some(),
                voice_input: true,
                ..Default::default()
            }
        }

        async fn execute_action(
            &self,
            action: crate::channels::adapter::ChannelAction,
        ) -> anyhow::Result<serde_json::Value> {
            anyhow::ensure!(
                action.name == "verify_audio_ingress_auth",
                "unexpected action"
            );
            anyhow::ensure!(
                !self.revoked.load(std::sync::atomic::Ordering::SeqCst),
                "device binding revoked"
            );
            let token = action.params["token"].as_str().unwrap();
            let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
            alia_transport::verify_auth_token(
                token,
                key.verifying_key().as_bytes(),
                self.channel_id(),
                alia_transport::EMBEDDED_INGRESS_SCOPE,
                alia_transport::DEFAULT_AUTH_MAX_SKEW,
            )?;
            if let Some(expected) = self.required_token.lock().unwrap().as_ref() {
                anyhow::ensure!(token == expected, "old test credential expired");
            }
            self.checked.lock().unwrap().push(token.to_owned());
            let pause = self.next_verification.lock().unwrap().take();
            if let Some((entered, release)) = pause {
                entered.send(()).unwrap();
                release.await?;
            }
            Ok(serde_json::json!({"authenticated": true}))
        }
        async fn fence_voice(&self, scope: VoiceScope, close: bool, _: &str) -> anyhow::Result<()> {
            self.fences.lock().unwrap().push((scope, close));
            Ok(())
        }
    }
    fn token(revision: u64) -> String {
        token_for("device", revision)
    }
    fn token_for(channel: &str, revision: u64) -> String {
        alia_transport::mint_auth_token(
            &ed25519_dalek::SigningKey::from_bytes(&[7; 32]),
            channel,
            alia_transport::EMBEDDED_INGRESS_SCOPE,
            Duration::from_secs(900 + revision),
        )
        .unwrap()
    }
    fn credentials(channels: Arc<ChannelRegistry>, channel: &str) -> SessionCredentials {
        let mut request = Request::new(());
        request.metadata_mut().insert(
            "authorization",
            format!("Bearer {}", token_for(channel, 0)).parse().unwrap(),
        );
        SessionCredentials {
            auth: VoiceIngressAuth::new(channels),
            request,
            channel: channel.into(),
            source: None,
            last_frame_at: tokio::time::Instant::now(),
        }
    }

    static DATABASE_CASES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

    struct TestDatabase {
        db: DatabaseConnection,
        admin: DatabaseConnection,
        schema: String,
        _permit: tokio::sync::SemaphorePermit<'static>,
    }
    impl TestDatabase {
        async fn new() -> Self {
            let permit = DATABASE_CASES.acquire().await.unwrap();
            let url = std::env::var("ALIA_TEST_DATABASE_URL")
                .expect("voice output actor tests require disposable PostgreSQL");
            let mut options = ConnectOptions::new(url.clone());
            options.max_connections(1).sqlx_logging(false);
            let admin = Database::connect(options).await.unwrap();
            let schema = format!("voice_actor_{}", Uuid::new_v4().simple());
            admin
                .execute_unprepared(&format!("CREATE SCHEMA {schema}"))
                .await
                .unwrap();
            let db = Self::connect_schema(url, &schema).await;
            let database = Self {
                db,
                admin,
                schema,
                _permit: permit,
            };
            if let Err(error) = crate::modules::platform::migrations::run(&database.db).await {
                database.cleanup().await;
                panic!("voice actor migrations failed: {error:#}");
            }
            database.db.execute_unprepared("INSERT INTO users(id,email,name,password_hash,role,status) VALUES('00000000-0000-0000-0000-000000000007','voice@example.test','Voice fixture','disabled','user','active')").await.unwrap();
            database.db.execute_unprepared("INSERT INTO memory_privacy_state(user_id,privacy_epoch) VALUES('00000000-0000-0000-0000-000000000007',7) ON CONFLICT(user_id) DO UPDATE SET privacy_epoch=7; INSERT INTO relationship_authority(owner_id,relationship_epoch) VALUES('00000000-0000-0000-0000-000000000007',11) ON CONFLICT(owner_id) DO UPDATE SET relationship_epoch=11").await.unwrap();
            database
        }

        async fn connect_schema(url: String, schema: &str) -> DatabaseConnection {
            let mut options = ConnectOptions::new(url);
            options
                .max_connections(4)
                .sqlx_logging(false)
                .set_schema_search_path(format!("{schema},public"));
            let db = Database::connect(options).await.unwrap();
            let row = db
                .query_one(sea_orm::Statement::from_string(
                    sea_orm::DatabaseBackend::Postgres,
                    "SELECT current_schema() AS name",
                ))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.try_get::<String>("", "name").unwrap(), schema);
            db
        }
        async fn cleanup(self) {
            self.db.close().await.unwrap();
            self.admin
                .execute_unprepared(&format!("DROP SCHEMA {} CASCADE", self.schema))
                .await
                .unwrap();
            self.admin.close().await.unwrap();
        }
    }

    struct Harness {
        delivery: Arc<DeliveryService>,
        audio: mpsc::Sender<Result<DeviceFrame, Status>>,
        events: mpsc::Receiver<Result<SessionEvent, Status>>,
        calls: mpsc::Receiver<ModelCall>,
        input: mpsc::Receiver<RecognizedVoiceInput>,
        clip_budget: Arc<tokio::sync::Semaphore>,
        receipt_checks: mpsc::UnboundedReceiver<(usize, usize)>,
        cancel: CancellationToken,
        task: Option<tokio::task::JoinHandle<Result<(), Status>>>,
        sequence: u64,
        channel: Arc<AuthChannel>,
        initiatives: Option<VoiceInitiativeHandle>,
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            self.cancel.cancel();
            if let Some(task) = self.task.take() {
                task.abort();
            }
        }
    }

    async fn with_harness<F, Fut>(channel: Arc<AuthChannel>, test: F)
    where
        F: FnOnce(Harness) -> Fut,
        Fut: Future<Output = ()>,
    {
        with_harness_recheck(channel, AUTH_RECHECK, test).await;
    }

    async fn with_harness_recheck<F, Fut>(channel: Arc<AuthChannel>, interval: Duration, test: F)
    where
        F: FnOnce(Harness) -> Fut,
        Fut: Future<Output = ()>,
    {
        with_harness_runtime(channel, interval, false, test).await;
    }

    async fn with_harness_runtime<F, Fut>(
        channel: Arc<AuthChannel>,
        interval: Duration,
        initiatives_enabled: bool,
        test: F,
    ) where
        F: FnOnce(Harness) -> Fut,
        Fut: Future<Output = ()>,
    {
        // Existing interruption cases retain their original explicit contract.
        with_harness_policy(channel, interval, initiatives_enabled, true, test).await;
    }

    async fn with_harness_policy<F, Fut>(
        channel: Arc<AuthChannel>,
        interval: Duration,
        initiatives_enabled: bool,
        barge_in_enabled: bool,
        test: F,
    ) where
        F: FnOnce(Harness) -> Fut,
        Fut: Future<Output = ()>,
    {
        let database = TestDatabase::new().await;
        let cancel = CancellationToken::new();
        let delivery = DeliveryService::new(DeliveryRepository::new(database.db.clone()), &cancel);
        // All cases exercise the real recovery and supervisor path. Keep cleanup
        // outside the caught test future so panic cannot strand its schema.
        let result = AssertUnwindSafe(async {
            delivery.start().await.unwrap();
            let initiatives = initiatives_enabled.then(|| {
                (
                    VoiceInitiativeHandle::default(),
                    Arc::new(ContextService::new(
                        database.db.clone(),
                        Arc::new(crate::providers::embedding::DisabledEmbedding),
                    )),
                )
            });
            test(
                Harness::with_channel(
                    channel,
                    cancel.clone(),
                    delivery.clone(),
                    interval,
                    initiatives,
                    barge_in_enabled,
                )
                .await,
            )
            .await;
        })
        .catch_unwind()
        .await;
        cancel.cancel();
        let stopped = tokio::time::timeout(Duration::from_secs(5), delivery.shutdown()).await;
        database.cleanup().await;
        if let Err(error) = result {
            std::panic::resume_unwind(error);
        }
        stopped
            .expect("voice actor Delivery shutdown deadline")
            .unwrap();
    }

    impl Harness {
        /// Transport-only fixture for virtual clocks. The disconnected database
        /// fails any accidental SQL/output call; no Delivery worker is started.
        async fn idle_transport() -> Self {
            let cancel = CancellationToken::new();
            let delivery = DeliveryService::new(
                DeliveryRepository::new(DatabaseConnection::Disconnected),
                &cancel,
            );
            let context = Arc::new(ContextService::new(
                DatabaseConnection::Disconnected,
                Arc::new(crate::providers::embedding::DisabledEmbedding),
            ));
            Self::with_channel(
                Arc::new(AuthChannel::default()),
                cancel,
                delivery,
                AUTH_RECHECK,
                Some((VoiceInitiativeHandle::default(), context)),
                true,
            )
            .await
        }

        async fn with_channel(
            channel: Arc<AuthChannel>,
            cancel: CancellationToken,
            delivery: Arc<DeliveryService>,
            auth_recheck_interval: Duration,
            initiatives: Option<(VoiceInitiativeHandle, Arc<ContextService>)>,
            barge_in_enabled: bool,
        ) -> Self {
            let lease = SessionLease::acquire(Arc::default(), channel.channel_id().into(), &cancel)
                .await
                .unwrap();
            let (audio, rx) = mpsc::channel(32);
            let (tx, events) = mpsc::channel(8);
            let (call_tx, calls) = mpsc::channel(2);
            let detector = channel
                .detector
                .clone()
                .unwrap_or_else(|| Arc::new(ControlledDetector(call_tx)));
            let (input_handle, input) = match &channel.deployment {
                Some(manager) => voice_input::channel_with_deployment(manager.clone()),
                None => voice_input::channel(),
            };
            let clip_budget = input_handle.audio_budget.clone();
            let channels = Arc::new(ChannelRegistry::new());
            channels.register(channel.clone()).await.unwrap();
            let auth = credentials(channels.clone(), channel.channel_id());
            let (checks, receipt_checks) = mpsc::unbounded_channel();
            let output_runtime = OutputRuntime {
                receipt_checks: Some(checks),
                delivery: delivery.clone(),
                conversational: channel.conversational,
                hold_budget: Duration::from_secs(60),
                barge_in_enabled,
                maximum_hold_ms: MAX_HOLD_MS,
                initiatives: initiatives.clone(),
                initiative_output_enabled: false,
                initiative_capture_gate_version:
                    alia_core::output_control::INITIATIVE_CAPTURE_GATE_VERSION,
            };
            let task = tokio::spawn(async move {
                run_session(
                    ReceiverStream::new(rx),
                    &tx,
                    &lease,
                    Uuid::new_v4(),
                    detector,
                    input_handle,
                    auth,
                    output_runtime,
                    auth_recheck_interval,
                )
                .await
            });
            let mut harness = Self {
                delivery,
                audio,
                events,
                calls,
                input,
                clip_budget,
                receipt_checks,
                cancel,
                task: Some(task),
                sequence: 0,
                channel,
                initiatives: initiatives.map(|(handle, _)| handle),
            };
            assert!(matches!(
                harness.event().await.payload,
                Some(session_event::Payload::Ready(_))
            ));
            harness
        }
        async fn speech(&mut self) {
            self.speech_frame().await;
            for _ in 0..7 {
                self.silence().await;
            }
        }
        async fn silence(&mut self) {
            self.samples(false, 0).await;
        }
        async fn speech_frame(&mut self) {
            self.samples(true, 0).await;
        }
        async fn samples(&mut self, speech_active: bool, level: i16) {
            self.audio
                .send(Ok(DeviceFrame {
                    payload: Some(device_frame::Payload::Audio(voice::CaptureFrame {
                        sequence: self.sequence,
                        sample_offset: self.sequence * 1600,
                        pcm_s16le: level.to_le_bytes().repeat(1600),
                        speech_active,
                    })),
                }))
                .await
                .unwrap();
            self.sequence += 1;
        }
        async fn capture_barrier(&self, revision: u64) {
            // RefreshAuth shares the capture lane. Observing this distinct token
            // proves every preceding audio frame was consumed, without sleeps
            // or adding silence that would accidentally release suppression.
            let fresh = token(revision);
            self.refresh(fresh.clone()).await;
            tokio::time::timeout(Duration::from_secs(2), async {
                while !self.channel.checked.lock().unwrap().contains(&fresh) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("capture/auth barrier was not consumed");
        }
        async fn refresh(&self, token: String) {
            self.audio
                .send(Ok(DeviceFrame {
                    payload: Some(device_frame::Payload::RefreshAuth(voice::RefreshAuth {
                        bearer_token: token,
                    })),
                }))
                .await
                .unwrap();
        }
        async fn checked_token(&mut self, token: &str, count: usize) {
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let checked = self
                        .channel
                        .checked
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|value| *value == token)
                        .count();
                    if checked >= count {
                        return;
                    }
                    self.silence().await;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("refreshed credential was not revalidated");
        }
        async fn call(&mut self) -> ModelCall {
            tokio::time::timeout(Duration::from_secs(2), self.calls.recv())
                .await
                .unwrap()
                .unwrap()
        }
        async fn event(&mut self) -> SessionEvent {
            tokio::time::timeout(Duration::from_secs(2), self.events.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
        }
        async fn join(&mut self) -> Result<(), Status> {
            tokio::time::timeout(Duration::from_secs(3), self.task.take().unwrap())
                .await
                .unwrap()
                .unwrap()
        }
        async fn finish(mut self) {
            self.cancel.cancel();
            self.join().await.unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn initiative_snapshot_polling_cannot_extend_capture_idle_deadline() {
        let mut h = Harness::idle_transport().await;
        let handle = h.initiatives.clone().unwrap();
        let owner = h.channel.owner_user_id().unwrap();
        assert!(handle.snapshot(owner, "device").await.is_err());
        let ready_at = tokio::time::Instant::now();
        // These mailbox requests reach the real capture actor, but no further
        // DeviceFrame arrives. Recreating timeout(STREAM_IDLE, next()) here
        // would postpone expiry until 18 seconds and fail the bounded join.
        for _ in 0..4 {
            tokio::time::advance(Duration::from_secs(2)).await;
            assert!(handle.snapshot(owner, "device").await.is_err());
            assert!(!h.task.as_ref().unwrap().is_finished());
        }
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(
            h.join().await.unwrap_err().code(),
            tonic::Code::DeadlineExceeded
        );
        assert_eq!(tokio::time::Instant::now() - ready_at, STREAM_IDLE);
        assert!(h.calls.try_recv().is_err());
        assert!(h.input.try_recv().is_err());
        assert!(handle.snapshot(owner, "device").await.is_err());
    }

    #[tokio::test]
    async fn initiative_closed_output_gate_cannot_advance_scope_or_read_context() {
        let mut h = Harness::idle_transport().await;
        let handle = h.initiatives.clone().unwrap();
        let owner = h.channel.owner_user_id().unwrap();
        h.silence().await;
        let opportunity = handle.snapshot(owner, "device").await.unwrap();
        let scope = opportunity.scope;
        let deadline = opportunity.expires_at;
        let cancel = CancellationToken::new();
        let error = handle
            .reserve(
                crate::modules::interaction::initiative::VoiceInitiativeRequest::from_permit(
                    crate::modules::companion::live::LiveAdmissionPermit::fixture(
                        opportunity,
                        crate::modules::memory::context::ContextBinding {
                            context_id: Uuid::new_v4(),
                            owner_id: owner,
                            request_id: Uuid::new_v4(),
                            source_event_id: None,
                            source_privacy_epoch: 7,
                        },
                        deadline,
                    ),
                    cancel.clone(),
                ),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("initiative output admission is disabled")
        );
        assert!(cancel.is_cancelled());
        assert_eq!(handle.snapshot(owner, "device").await.unwrap().scope, scope);
        assert!(h.channel.fences.lock().unwrap().is_empty());
        assert!(h.calls.try_recv().is_err());
        assert!(h.input.try_recv().is_err());
        h.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn authenticated_refresh_frame_extends_transport_idle_but_not_capture_freshness() {
        let mut h = Harness::idle_transport().await;
        let handle = h.initiatives.clone().unwrap();
        let owner = h.channel.owner_user_id().unwrap();
        let ready_at = tokio::time::Instant::now();
        tokio::time::advance(Duration::from_secs(6)).await;
        let refreshed_token = token(1);
        h.refresh(refreshed_token.clone()).await;
        // The snapshot drains the real RefreshAuth frame and waits for its
        // authentication. It still cannot manufacture a capture opportunity.
        assert!(handle.snapshot(owner, "device").await.is_err());
        assert!(
            h.channel
                .checked
                .lock()
                .unwrap()
                .iter()
                .any(|value| *value == refreshed_token)
        );
        for elapsed in [5, 4] {
            tokio::time::advance(Duration::from_secs(elapsed)).await;
            assert!(handle.snapshot(owner, "device").await.is_err());
            assert!(!h.task.as_ref().unwrap().is_finished());
        }
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(
            h.join().await.unwrap_err().code(),
            tonic::Code::DeadlineExceeded
        );
        assert_eq!(
            tokio::time::Instant::now() - ready_at,
            Duration::from_secs(16)
        );
        assert!(h.calls.try_recv().is_err());
        assert!(h.input.try_recv().is_err());
    }

    #[tokio::test]
    async fn initiative_snapshot_requires_capture_and_never_allocates_output() {
        with_harness_runtime(
            Arc::new(AuthChannel::default()),
            AUTH_RECHECK,
            true,
            |mut h| async move {
                let handle = h.initiatives.clone().unwrap();
                let owner = h.channel.owner_user_id().unwrap();
                assert!(handle.snapshot(owner, "device").await.is_err());
                let before = chrono::Utc::now();
                h.silence().await;
                assert!(handle.snapshot(Uuid::new_v4(), "device").await.is_err());
                let snapshot = handle.snapshot(owner, "device").await.unwrap();
                assert_eq!(snapshot.scope.generation_epoch, 1);
                assert_eq!(snapshot.speech_revision, 0);
                assert_eq!(snapshot.through_sequence, 0);
                assert!(snapshot.last_capture_at >= before);
                assert!(snapshot.last_capture_at <= snapshot.observed_at);
                assert!(snapshot.expires_at - snapshot.observed_at <= chrono::Duration::seconds(5));
                assert!(h.channel.fences.lock().unwrap().is_empty());
                assert!(h.calls.try_recv().is_err());
                assert!(h.input.try_recv().is_err());
                h.finish().await;
                assert!(handle.snapshot(owner, "device").await.is_err());
            },
        )
        .await;
    }

    #[tokio::test]
    async fn initiative_snapshot_rechecks_speech_arriving_during_authentication() {
        with_harness_runtime(
            Arc::new(AuthChannel::default()),
            AUTH_RECHECK,
            true,
            |mut h| async move {
                let handle = h.initiatives.clone().unwrap();
                let owner = h.channel.owner_user_id().unwrap();
                h.silence().await;
                let (entered, entered_rx) = oneshot::channel();
                let (release, wait) = oneshot::channel();
                *h.channel.next_verification.lock().unwrap() = Some((entered, wait));
                let snapshot = tokio::spawn(async move { handle.snapshot(owner, "device").await });
                entered_rx.await.unwrap();
                h.speech().await;
                release.send(()).unwrap();
                assert!(snapshot.await.unwrap().is_err());
                assert!(h.input.try_recv().is_err());
                assert!(h.channel.fences.lock().unwrap().is_empty());
                h.finish().await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn initiative_snapshot_rejects_original_output_even_when_held() {
        with_harness_runtime(
            Arc::new(AuthChannel::default()),
            AUTH_RECHECK,
            true,
            |mut h| async move {
                let handle = h.initiatives.clone().unwrap();
                let owner = h.channel.owner_user_id().unwrap();
                h.speech().await;
                h.call().await.answer(TurnState::Complete);
                h.event().await;
                let original = h.input.recv().await.unwrap();
                h.silence().await;
                assert!(handle.snapshot(owner, "device").await.is_err());
                h.speech().await;
                h.call().await.answer(TurnState::Wait);
                h.event().await;
                assert!(
                    original
                        .output
                        .as_ref()
                        .unwrap()
                        .producer
                        .output()
                        .is_held()
                );
                assert!(handle.snapshot(owner, "device").await.is_err());
                assert!(!original.cancel.is_cancelled());
                h.finish().await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn disabled_barge_in_keeps_original_reply_and_accepts_the_next_fresh_turn() {
        with_harness_policy(
            Arc::new(AuthChannel::default()),
            AUTH_RECHECK,
            false,
            false,
            |mut h| async move {
                h.speech().await;
                h.call().await.answer(TurnState::Complete);
                assert_eq!(h.event().await.generation_epoch, 2);
                let original = h.input.recv().await.unwrap();
                let output = original.output.as_ref().unwrap().producer.output();
                let fences = h.channel.fences.lock().unwrap().clone();
                // No audio has been emitted: the original generation/producer owner
                // already blocks interruption, and keeps doing so across speech gaps.
                for revision in [1, 2] {
                    h.speech().await;
                    h.capture_barrier(revision).await;
                    assert!(output.is_alive() && !output.is_held());
                    assert!(!original.cancel.is_cancelled());
                    assert!(h.calls.try_recv().is_err() && h.input.try_recv().is_err());
                    assert!(h.events.try_recv().is_err());
                    assert_eq!(*h.channel.fences.lock().unwrap(), fences);
                }
                drop(original);
                assert!(!output.is_alive());
                h.speech().await;
                h.call().await.answer(TurnState::Complete);
                assert_eq!(h.event().await.generation_epoch, 3);
                let next = h.input.recv().await.unwrap();
                assert!(!next.cancel.is_cancelled());
                h.finish().await;
                assert!(next.cancel.is_cancelled());
            },
        )
        .await;
    }

    #[tokio::test]
    async fn disabled_barge_in_discards_speech_crossing_output_end_until_silence() {
        with_harness_policy(
            Arc::new(AuthChannel::default()),
            AUTH_RECHECK,
            false,
            false,
            |mut h| async move {
                h.speech().await;
                h.call().await.answer(TurnState::Complete);
                h.event().await;
                let original = h.input.recv().await.unwrap();
                h.speech_frame().await;
                h.capture_barrier(1).await;
                assert!(!original.cancel.is_cancelled());
                drop(original);
                // The same utterance continues after output finishes; its remaining
                // half must not become a new model request or generation.
                h.speech_frame().await;
                h.capture_barrier(2).await;
                assert!(h.calls.try_recv().is_err());
                for _ in 0..7 {
                    h.silence().await;
                }
                h.capture_barrier(3).await;
                assert!(h.calls.try_recv().is_err() && h.events.try_recv().is_err());
                h.speech().await;
                h.call().await.answer(TurnState::Complete);
                assert_eq!(h.event().await.generation_epoch, 3);
                assert!(!h.input.recv().await.unwrap().cancel.is_cancelled());
                h.finish().await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn disabled_barge_in_preserves_close_and_rejects_broken_capture_clocks() {
        for broken_clock in [false, true] {
            with_harness_policy(
                Arc::new(AuthChannel::default()),
                AUTH_RECHECK,
                false,
                false,
                |mut h| async move {
                    h.speech().await;
                    h.call().await.answer(TurnState::Complete);
                    h.event().await;
                    let original = h.input.recv().await.unwrap();
                    let payload = if broken_clock {
                        device_frame::Payload::Audio(voice::CaptureFrame {
                            sequence: h.sequence + 1,
                            sample_offset: h.sequence * 1600,
                            pcm_s16le: vec![0; 3200],
                            speech_active: true,
                        })
                    } else {
                        device_frame::Payload::Close(voice::CloseSession {})
                    };
                    h.audio
                        .send(Ok(DeviceFrame {
                            payload: Some(payload),
                        }))
                        .await
                        .unwrap();
                    let result = h.join().await;
                    if broken_clock {
                        assert_eq!(result.unwrap_err().code(), tonic::Code::InvalidArgument);
                    } else {
                        result.unwrap();
                    }
                    assert!(original.cancel.is_cancelled());
                    assert!(h.channel.fences.lock().unwrap().last().unwrap().1);
                    assert!(h.calls.try_recv().is_err());
                },
            )
            .await;
        }
    }

    #[tokio::test]
    #[cfg(feature = "turn-easy")]
    #[ignore = "requires local Easy-Turn and four 16 kHz mono s16le conversation clips"]
    async fn conversational_real_easy_turn_chinese_audio() {
        let clips = std::path::PathBuf::from(
            std::env::var_os("ALIA_DIALOGUE_PCM")
                .expect("directory containing 1.raw through 4.raw"),
        );
        let mut config = crate::adapters::easy_turn::EasyTurnConfig::default();
        if let Ok(url) = std::env::var("ALIA_EASY_TURN_URL") {
            config.endpoint = url;
        }
        let detector = crate::adapters::easy_turn::EasyTurnDetector::new(&config).unwrap();
        let channel = Arc::new(AuthChannel {
            conversational: true,
            ..Default::default()
        });
        with_harness(channel, |mut h| async move {
            let mut admitted = Vec::new();
            let mut decisions = Vec::new();
            for index in 1..=4 {
                let pcm = std::fs::read(clips.join(format!("{index}.raw"))).unwrap();
                assert!(!pcm.is_empty() && pcm.len() % 2 == 0);
                for part in pcm.chunks(3200) {
                    let mut bytes = part.to_vec();
                    bytes.resize(3200, 0);
                    h.audio
                        .send(Ok(DeviceFrame {
                            payload: Some(device_frame::Payload::Audio(voice::CaptureFrame {
                                sequence: h.sequence,
                                sample_offset: h.sequence * 1600,
                                pcm_s16le: bytes,
                                speech_active: true,
                            })),
                        }))
                        .await
                        .unwrap();
                    h.sequence += 1;
                }
                for _ in 0..7 {
                    h.silence().await;
                }
                loop {
                    let call = h.call().await;
                    let observed = detector.detect(call.0, &call.2, &h.cancel).await;
                    if let Ok(result) = &observed {
                        println!(
                            "clip={index} state={:?} inference_ms={:.3}",
                            result.state, result.inference_ms
                        );
                    }
                    let retrying = matches!(
                        observed,
                        Err(DetectionError::Busy | DetectionError::Timeout)
                    );
                    call.1.send(observed).unwrap();
                    if !retrying {
                        break;
                    }
                    h.silence().await;
                }
                let event = loop {
                    let event = h.event().await;
                    if matches!(event.payload, Some(session_event::Payload::Evidence(_))) {
                        break event;
                    }
                };
                decisions.push(event.generation_epoch);
                if let Ok(input) = h.input.try_recv() {
                    admitted.push(input);
                }
            }
            println!("epochs={decisions:?} inputs={}", admitted.len());
            assert_eq!(decisions[0], 2);
            assert_eq!(decisions[1], decisions[2], "附和不得替换原答");
            assert_eq!(decisions[3], 3, "稳定转写后必须恰好修订一次");
            assert_eq!(admitted.len(), 2);
            assert!(admitted[0].cancel.is_cancelled());
            assert!(admitted[1].transcript.contains("后天"));
            assert!(
                admitted[1]
                    .audio
                    .as_ref()
                    .unwrap()
                    .validate(&admitted[1])
                    .is_ok()
            );
            assert!(admitted[0].audio.as_ref().unwrap().wav().is_err());
            assert!(!admitted[1].transcript.contains("身份证"));
            assert!(!admitted[1].cancel.is_cancelled());
            drop(admitted);
            let added = tokio::time::timeout(Duration::from_secs(2), h.input.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(added.transcript == dialogue::TIME_PROMPT);
            h.finish().await;
        })
        .await;
    }

    #[tokio::test]
    async fn conversational_reconnect_reads_effect_and_requires_fresh_followup() {
        booking_recovery(BookingScenario::Early).await;
    }

    #[tokio::test]
    async fn two_reconnects_with_late_booking_receipt() {
        booking_recovery(BookingScenario::Late).await;
    }

    #[tokio::test]
    async fn booking_partial_receipts_and_disconnect_during_final_playback() {
        booking_recovery(BookingScenario::Interrupted).await;
    }

    #[tokio::test]
    async fn voice_recovery_distinguishes_rejection_from_missing_and_earlier_receipts() {
        booking_recovery(BookingScenario::RejectedOnly).await;
        booking_recovery(BookingScenario::RejectedAfterSuccess).await;
    }

    #[derive(PartialEq)]
    enum BookingScenario {
        RejectedOnly,
        RejectedAfterSuccess,
        Early,
        Late,
        Interrupted,
    }

    async fn booking_recovery(scenario: BookingScenario) {
        let database = TestDatabase::new().await;
        let stop = CancellationToken::new();
        let delivery = DeliveryService::new(DeliveryRepository::new(database.db.clone()), &stop);
        delivery.start().await.unwrap();
        let channel = Arc::new(AuthChannel {
            conversational: true,
            ..Default::default()
        });
        let connect = || {
            Harness::with_channel(
                channel.clone(),
                stop.child_token(),
                delivery.clone(),
                AUTH_RECHECK,
                None,
                true,
            )
        };
        let mut first = connect().await;
        first.speech().await;
        first
            .call()
            .await
            .answer_text(TurnState::Complete, "预订车票");
        first.event().await;
        let booking = first.input.recv().await.unwrap();
        let producer = &booking.output.as_ref().unwrap().producer;
        if scenario == BookingScenario::RejectedAfterSuccess {
            producer.claim_tool_admission("earlier").await.unwrap();
            producer
                .record_tool_rejection("earlier", "invalid_input")
                .await
                .unwrap();
        }
        producer.claim_tool_admission("booking").await.unwrap();
        let request = booking.request_id;
        if scenario != BookingScenario::RejectedOnly {
            database.db.execute(sea_orm::Statement::from_sql_and_values(sea_orm::DatabaseBackend::Postgres,
            "INSERT INTO execution_effects(effect_id,user_id,request_id,invocation_key,model_call_id,source_received_at,source,tool_name,arguments,tool_digest,policy_digest,catalog_digest,intent_digest,requires_confirmation,status,approved_by,approval_kind,approved_at,approval_expires_at,claim_id,worker_id,deadline_at) VALUES(gen_random_uuid(),$1,$2,'booking','call',now(),'fixture','book_ticket','{}',repeat('a',64),repeat('b',64),repeat('c',64),repeat('d',64),false,'dispatched',$1,'automatic',now(),now(),gen_random_uuid(),gen_random_uuid(),now())", [Uuid::from_u128(7).into(),request.into()])).await.unwrap();
        }
        if matches!(
            scenario,
            BookingScenario::RejectedOnly | BookingScenario::RejectedAfterSuccess
        ) {
            let key = if scenario == BookingScenario::RejectedAfterSuccess {
                database.db.execute(sea_orm::Statement::from_sql_and_values(sea_orm::DatabaseBackend::Postgres,
                    "UPDATE execution_effects SET status='succeeded',completion='{}' WHERE request_id=$1",
                    [request.into()])).await.unwrap();
                producer.claim_tool_admission("later").await.unwrap();
                "later"
            } else {
                "booking"
            };
            first.events.close();
            first.join().await.unwrap();
            let recover = || async {
                journal::recover(&database.db, Uuid::from_u128(7), "device", 7, 11, None)
                    .await
                    .map(|recovered| recovered.pending)
            };
            let pending = recover().await.unwrap().pop_front().unwrap();
            assert!(pending.awaiting_receipt);
            assert!(
                pending
                    .notice
                    .as_deref()
                    .unwrap()
                    .contains("最近一次工具提交尚待确认")
            );
            let mut watching = std::collections::HashSet::from([pending.id]);
            let mut ready = Default::default();
            journal::queue_final_receipts(
                &database.db,
                &mut watching,
                &mut ready,
                chrono::Utc::now(),
            )
            .await
            .unwrap();
            assert!(
                ready.is_empty(),
                "an earlier completed call settled a later submission"
            );
            producer
                .record_tool_rejection(key, "unauthorized")
                .await
                .unwrap();
            journal::queue_final_receipts(
                &database.db,
                &mut watching,
                &mut ready,
                chrono::Utc::now(),
            )
            .await
            .unwrap();
            assert_eq!(ready.len(), 1);
            assert!(ready[0].notice.as_deref().unwrap().contains("没有执行权限"));
            for _ in 0..2 {
                let done = recover().await.unwrap().pop_front().unwrap();
                let message = done.notice.as_deref().unwrap();
                assert!(!done.awaiting_receipt && message.contains("没有执行权限"));
                assert_eq!(
                    message.contains("book_ticket：成功"),
                    scenario == BookingScenario::RejectedAfterSuccess
                );
                assert_eq!(
                    message.contains("参数不符合要求"),
                    scenario == BookingScenario::RejectedAfterSuccess
                );
                assert!(producer.claim_tool_admission("retry").await.is_err());
            }
            journal::release_output(&database.db, &ready[0], &mut watching)
                .await
                .unwrap();
            assert!(recover().await.unwrap().is_empty());
            println!(
                "voice_admission previous_succeeded={} before_rejection=unconfirmed first_notification=blocked after_rejection=denied reconnect_checks=2 resubmissions=0",
                scenario == BookingScenario::RejectedAfterSuccess
            );
            stop.cancel();
            delivery.shutdown().await.unwrap();
            database.cleanup().await;
            return;
        }
        if scenario != BookingScenario::Early {
            use sea_orm::{DatabaseBackend, Statement};
            let original = producer.dialogue_task.unwrap().0;
            let effect = database
                .db
                .query_one(Statement::from_sql_and_values(
                    DatabaseBackend::Postgres,
                    "SELECT effect_id FROM execution_effects WHERE request_id=$1",
                    [request.into()],
                ))
                .await
                .unwrap()
                .unwrap()
                .try_get::<Uuid>("", "effect_id")
                .unwrap();
            println!(
                "session=initial id={} booking_task={original} request={request} effect={effect} simulated_dispatches=1 receipt=absent",
                booking.session_id
            );
            first.events.close();
            first.join().await.unwrap();
            let mut second = connect().await;
            second.silence().await;
            let lookup = tokio::time::timeout(Duration::from_secs(3), second.input.recv())
                .await
                .unwrap()
                .unwrap();
            let reader = &lookup.output.as_ref().unwrap().producer;
            assert_eq!(reader.dialogue_task.unwrap().0, original);
            assert!(
                reader
                    .dialogue_notice
                    .as_deref()
                    .unwrap()
                    .contains("已发出，等待结果")
            );
            assert!(
                reader.claim_tool_admission("booking").await.is_err()
                    && producer.claim_tool_admission("booking").await.is_err()
            );
            second.event().await;
            second.speech().await;
            second
                .call()
                .await
                .answer_text(TurnState::Complete, "还有，提醒我带身份证");
            let intake = second.event().await;
            let admitted = &evidence_payload(&intake).accepted_task_ids;
            assert_eq!(admitted.len(), 1);
            let added = Uuid::parse_str(&admitted[0]).unwrap();
            println!(
                "session=reconnect1 id={} booking_task={original} status=dispatched receipt=absent old_and_lookup_dispatch_denied=true added={added}",
                lookup.session_id
            );
            drop(lookup);
            let prompt = tokio::time::timeout(Duration::from_secs(3), second.input.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(prompt.transcript, dialogue::TIME_PROMPT);
            second.events.close();
            second.join().await.unwrap();
            drop(prompt);
            let mut third = connect().await;
            third.silence().await;
            let mut notice = tokio::time::timeout(Duration::from_secs(3), third.input.recv())
                .await
                .unwrap()
                .unwrap();
            third.event().await;
            let queried_again = notice
                .output
                .as_ref()
                .unwrap()
                .producer
                .dialogue_task
                .unwrap()
                .0
                == original;
            if queried_again {
                let reader = &notice.output.as_ref().unwrap().producer;
                assert!(
                    reader
                        .dialogue_notice
                        .as_deref()
                        .unwrap()
                        .contains("已发出，等待结果")
                );
                assert!(reader.claim_tool_admission("booking").await.is_err());
                drop(notice);
                notice = tokio::time::timeout(Duration::from_secs(3), third.input.recv())
                    .await
                    .unwrap()
                    .unwrap();
                third.event().await;
            }
            assert_eq!(notice.transcript, journal::RESTORE_PROMPT);
            let restored = &notice.output.as_ref().unwrap().producer;
            assert_eq!(restored.dialogue_task, Some((added, 1)));
            assert!(
                restored
                    .claim_tool_admission("stale-followup")
                    .await
                    .is_err()
            );
            assert!(notice.audio.is_none());
            third.speech().await;
            third
                .call()
                .await
                .answer_text(TurnState::Complete, "明早八点提醒我带身份证");
            let fresh = evidence_payload(&third.event().await)
                .accepted_task_ids
                .clone();
            assert_eq!(fresh.len(), 1);
            let fresh = Uuid::parse_str(&fresh[0]).unwrap();
            assert_ne!(fresh, added);
            drop(notice);
            let reminder = tokio::time::timeout(Duration::from_secs(3), third.input.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                reminder.output.as_ref().unwrap().producer.dialogue_task,
                Some((fresh, 1))
            );
            assert!(reminder.audio.as_ref().unwrap().validate(&reminder).is_ok());
            assert!(
                reminder.transcript.contains("带身份证")
                    && reminder.transcript.contains("明早八点")
            );
            let stored = database
                .db
                .query_one(Statement::from_sql_and_values(
                    DatabaseBackend::Postgres,
                    "SELECT count(*) AS n FROM voice_todos WHERE id=$1 AND notice IS NULL AND revision=1",
                    [fresh.into()],
                ))
                .await
                .unwrap()
                .unwrap()
                .try_get::<i64>("", "n")
                .unwrap();
            assert_eq!(stored, 1);
            println!(
                "session=reconnect2 id={} original_queried_again={queried_again} stale_task_reused=false revision=1 matching_todos={stored}",
                reminder.session_id
            );
            let session = reminder.session_id;
            if scenario == BookingScenario::Interrupted {
                database.db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                    "INSERT INTO execution_effects(effect_id,user_id,request_id,invocation_key,model_call_id,source_received_at,source,tool_name,arguments,tool_digest,policy_digest,catalog_digest,intent_digest,requires_confirmation,status) SELECT gen_random_uuid(),user_id,request_id,'receipt','receipt',source_received_at,source,'receipt_email',arguments,tool_digest,policy_digest,catalog_digest,intent_digest,false,'proposed' FROM execution_effects WHERE effect_id=$1",[effect.into()])).await.unwrap();
            }
            let tail = reminder
                .output
                .as_ref()
                .unwrap()
                .producer
                .output()
                .simulated_playback_tail();
            third.event().await;
            drop(reminder);
            let updated=database.db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,"UPDATE execution_effects SET status='succeeded',completion='{}' WHERE effect_id=$1 AND request_id=$2 AND status='dispatched'",[effect.into(),request.into()])).await.unwrap();
            assert_eq!(updated.rows_affected(), 1);
            let row=database.db.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,"SELECT (SELECT count(*) FROM execution_effects WHERE tool_name='book_ticket') AS effects, EXISTS(SELECT 1 FROM execution_effects e JOIN voice_todos t ON e.request_id IN(t.lookup_attempt,t.attempt) AND e.user_id=t.owner_id WHERE e.effect_id=$1 AND t.id=$2 AND e.status='succeeded') AS linked",[effect.into(),original.into()])).await.unwrap().unwrap();
            let count = row.try_get::<i64>("", "effects").unwrap();
            let linked = row.try_get::<bool>("", "linked").unwrap();
            assert_eq!(count, 1);
            println!(
                "late_receipt=succeeded matched_effect={effect} matched_request={request} booking_effect_rows={count} linked_to_original_voice_task={linked}"
            );
            assert!(
                tokio::time::timeout(Duration::from_millis(1250), third.input.recv())
                    .await
                    .is_err()
            );
            println!(
                "receipt arrived while reminder playback held; no overlap; releasing playback; no user input or reconnect follows"
            );
            drop(tail);
            if scenario == BookingScenario::Interrupted {
                assert!(
                    tokio::time::timeout(Duration::from_millis(2200), third.input.recv())
                        .await
                        .is_err()
                );
                let update=database.db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,"UPDATE execution_effects SET status='cancelled' WHERE request_id=$1 AND invocation_key='receipt' AND status='proposed'",[request.into()])).await.unwrap();
                assert_eq!(update.rows_affected(), 1);
                println!(
                    "one success plus pending: no premature final announcement; second effect now cancelled"
                );
            }
            let announced = tokio::time::timeout(Duration::from_secs(3), third.input.recv())
                .await
                .expect("late receipt was not announced in the still-open session")
                .unwrap();
            assert_eq!(announced.session_id, session);
            let reader = &announced.output.as_ref().unwrap().producer;
            assert_eq!(reader.dialogue_task.unwrap().0, original);
            let spoken = reader.dialogue_notice.as_deref().unwrap();
            assert!(spoken.contains("成功") || spoken.contains("succeeded"));
            assert!(reader.claim_tool_admission("booking").await.is_err());
            println!(
                "online_result session={session} original_task={original} spoken={spoken:?} tool_dispatch_denied=true"
            );
            third.event().await;
            if scenario == BookingScenario::Interrupted {
                assert!(spoken.contains("已取消"));
                let tail = reader.output().simulated_playback_tail();
                drop(announced);
                third.events.close();
                third.join().await.unwrap();
                drop(tail);
                third = connect().await;
                third.silence().await;
                let replay = tokio::time::timeout(Duration::from_secs(3), third.input.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_ne!(replay.session_id, session);
                let reader = &replay.output.as_ref().unwrap().producer;
                assert_eq!(reader.dialogue_task.unwrap().0, original);
                let spoken = reader.dialogue_notice.as_deref().unwrap();
                assert!(
                    spoken.contains("成功")
                        && spoken.contains("已取消")
                        && !spoken.contains("预订车票"),
                    "{spoken}"
                );
                assert!(reader.claim_tool_admission("booking").await.is_err());
                println!(
                    "result interrupted with playback outstanding; new session={} original_task={original} result_only={spoken:?}",
                    replay.session_id
                );
                third.event().await;
                drop(replay);
            } else {
                drop(announced);
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(2200), third.input.recv())
                    .await
                    .is_err()
            );
            let row=database.db.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,"SELECT (SELECT count(*) FROM execution_effects WHERE tool_name='book_ticket') AS bookings, (SELECT count(*) FROM voice_todos WHERE id=$1) AS remaining",[original.into()])).await.unwrap().unwrap();
            assert_eq!(row.try_get::<i64>("", "bookings").unwrap(), 1);
            assert_eq!(row.try_get::<i64>("", "remaining").unwrap(), 0);
            println!("completed_announcements=1 booking_effects=1 original_todos_remaining=0");
            third.finish().await;
            if scenario == BookingScenario::Interrupted {
                let mut clean = connect().await;
                clean.silence().await;
                assert!(
                    tokio::time::timeout(Duration::from_millis(2200), clean.input.recv())
                        .await
                        .is_err()
                );
                println!("reconnect after completed result: no replay; booking_effects=1");
                clean.finish().await;
            }
            drop(booking);
            stop.cancel();
            delivery.shutdown().await.unwrap();
            database.cleanup().await;
            assert!(
                queried_again && linked,
                "pending external operation must remain queryable by its original voice task after both reconnects"
            );
            return;
        }
        first.speech().await;
        first
            .call()
            .await
            .answer_text(TurnState::Complete, "还有，提醒我带身份证");
        let intake = first.event().await;
        let task = evidence_payload(&intake).accepted_task_ids[0].clone();
        assert_eq!(
            evidence_payload(&intake).clarification,
            dialogue::TIME_PROMPT
        );
        assert!(!booking.cancel.is_cancelled());
        first.events.close();
        first.join().await.unwrap();
        database.db.execute(sea_orm::Statement::from_sql_and_values(sea_orm::DatabaseBackend::Postgres,"UPDATE execution_effects SET status='succeeded',completion='{}' WHERE request_id=$1",[request.into()])).await.unwrap();
        let mut second = connect().await;
        second.silence().await;
        let result = second.input.recv().await.unwrap();
        assert_ne!(result.session_id, booking.session_id);
        let receipt = &result.output.as_ref().unwrap().producer;
        assert!(
            receipt
                .dialogue_notice
                .as_deref()
                .unwrap()
                .contains("book_ticket：成功")
        );
        assert!(receipt.claim_tool_admission("booking").await.is_err());
        assert!(producer.claim_tool_admission("booking").await.is_err());
        second.event().await;
        drop(result);
        let prompt = second.input.recv().await.unwrap();
        second.event().await;
        assert_eq!(prompt.transcript, journal::RESTORE_PROMPT);
        assert!(prompt.audio.is_none());
        assert_eq!(
            prompt
                .output
                .as_ref()
                .unwrap()
                .producer
                .dialogue_task
                .unwrap()
                .0
                .to_string(),
            task
        );
        second.speech().await;
        second
            .call()
            .await
            .answer_text(TurnState::Complete, "明早八点提醒我带身份证");
        let reply = second.event().await;
        let fresh = &evidence_payload(&reply).accepted_task_ids;
        assert_eq!(fresh.len(), 1);
        assert_ne!(fresh[0], task);
        drop(prompt);
        let reminder = second.input.recv().await.unwrap();
        assert!(reminder.audio.as_ref().unwrap().validate(&reminder).is_ok());
        assert_eq!(
            reminder
                .output
                .as_ref()
                .unwrap()
                .producer
                .dialogue_task
                .unwrap()
                .0
                .to_string(),
            fresh[0]
        );
        assert!(
            reminder.transcript.contains("带身份证") && reminder.transcript.contains("明早八点")
        );
        let count = database
            .db
            .query_one(sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Postgres,
                "SELECT count(*) AS n FROM execution_effects WHERE request_id=$1",
                [request.into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i64>("", "n")
            .unwrap();
        assert_eq!(count, 1);
        println!(
            "actor disconnect before simulated booking receipt; old_session={} new_session={}; original_request={request}; ledger_rows={count}; lookup=succeeded; old_dispatch_rejected=true; lookup_dispatch_rejected=true; retained_task=false; fresh_input=1",
            booking.session_id, reminder.session_id
        );
        second.finish().await;
        drop((reminder, booking));
        stop.cancel();
        delivery.shutdown().await.unwrap();
        database.cleanup().await;
    }

    #[tokio::test]
    async fn conversational_timeout_retries_without_admitting_twice_and_stop_holds_pending() {
        let channel = Arc::new(AuthChannel {
            conversational: true,
            ..Default::default()
        });
        with_harness(channel, |mut h| async move {
            h.speech().await;
            h.call().await.1.send(Err(DetectionError::Timeout)).unwrap();
            h.call().await.answer_text(TurnState::Complete, "查车票");
            h.event().await;
            let original = h.input.recv().await.unwrap();
            h.speech().await;
            h.call().await.answer_text(TurnState::Complete, "另外查天气");
            h.event().await;
            h.speech().await;
            h.call().await.answer_text(TurnState::Complete, "别说了");
            h.event().await;
            assert!(original.cancel.is_cancelled());
            h.speech().await;
            h.call().await.answer_text(TurnState::Complete, "嗯嗯");
            h.event().await;
            assert!(h.input.try_recv().is_err());
            h.speech().await;
            h.call().await.answer_text(TurnState::Complete, "继续");
            h.event().await;
            let admission = h.event().await;
            assert!(matches!(admission.payload, Some(session_event::Payload::TaskAdmitted(_))));
            assert_eq!(h.input.recv().await.unwrap().transcript, "另外查天气");
            println!("one detector timeout: admitted once; stop + acknowledgement: pending task silent; explicit continue: pending task admitted");
            h.finish().await;
        }).await;
    }

    #[tokio::test]
    async fn conversational_ambiguous_revision_never_guesses_or_repeats_tool() {
        let channel = Arc::new(AuthChannel {
            conversational: true,
            ..Default::default()
        });
        with_harness(channel, |mut h| async move {
            h.speech().await;
            h.call()
                .await
                .answer_text(TurnState::Complete, "预订明天的车票");
            h.event().await;
            let first = h.input.recv().await.unwrap();
            let guard = first.output.as_ref().unwrap().producer.output();
            guard.mark_tool_started().await.unwrap();
            for text in [
                "不，是后天",
                "还有，提醒我带证件",
                "换周五",
                "把提醒改到周六",
            ] {
                h.speech().await;
                h.call().await.answer_text(TurnState::Complete, text);
                assert!(!evidence_payload(&h.event().await).response_enqueued);
                assert!(!first.cancel.is_cancelled());
            }
            drop(first);
            for expected in ["你想改哪一件事", "原任务已经开始调用工具", "把提醒改到周六"]
            {
                let admitted = h.event().await;
                assert!(matches!(
                    admitted.payload,
                    Some(session_event::Payload::TaskAdmitted(_))
                ));
                let input = h.input.recv().await.unwrap();
                let output = &input.output.as_ref().unwrap().producer;
                let result = output
                    .dialogue_notice
                    .as_deref()
                    .unwrap_or(&input.transcript);
                assert!(result.starts_with(expected));
                println!(
                    "task decision: {:?}; fixed_notice={}",
                    result,
                    output.dialogue_notice.is_some()
                );
            }
            h.finish().await;
        })
        .await;
    }

    #[tokio::test]
    async fn conversational_revision_addition_and_backchannel_share_one_session() {
        let channel = Arc::new(AuthChannel {
            conversational: true,
            ..Default::default()
        });
        with_harness(channel, |mut h| async move {
            h.speech().await;
            h.call()
                .await
                .answer_text(TurnState::Complete, "查明天去上海的车票");
            h.event().await;
            let original = h.input.recv().await.unwrap();
            println!(
                "epoch={} accepted={}",
                original.generation_epoch, original.transcript
            );
            h.speech().await;
            h.call()
                .await
                .answer_text(TurnState::Backchannel, "嗯，不是明天，是后天");
            let Some(session_event::Payload::TaskAdmitted(task)) = h.event().await.payload else {
                panic!("missing revised task")
            };
            assert_eq!(task.revision, 2);
            h.event().await;
            let revised = h.input.recv().await.unwrap();
            let original_task = original
                .output
                .as_ref()
                .unwrap()
                .producer
                .dialogue_task
                .unwrap();
            assert_eq!(
                revised.output.as_ref().unwrap().producer.dialogue_task,
                Some((original_task.0, 2))
            );
            assert!(original.cancel.is_cancelled());
            assert_eq!(revised.transcript, "嗯，不是明天，是后天");
            assert!(
                original
                    .output
                    .as_ref()
                    .unwrap()
                    .producer
                    .wait_open()
                    .await
                    .is_err()
            );
            println!(
                "epoch={} correction={:?} old_output_closed=true",
                revised.generation_epoch, revised.transcript
            );
            h.speech().await;
            let detection = h.call().await;
            let output = revised.output.as_ref().unwrap().producer.output();
            assert!(!output.is_held());
            detection.answer_text(TurnState::Complete, "嗯嗯");
            assert_eq!(h.event().await.generation_epoch, revised.generation_epoch);
            assert!(!output.is_held());
            println!("backchannel=嗯嗯 paused=false");
            h.speech().await;
            h.call()
                .await
                .answer_text(TurnState::Complete, "还有，提醒我带身份证");
            let event = h.event().await;
            let evidence = evidence_payload(&event);
            assert_eq!(evidence.clarification, dialogue::TIME_PROMPT);
            let added = evidence.accepted_task_ids[0].clone();
            h.speech().await;
            h.call().await.answer_text(TurnState::Complete, "明早八点");
            assert_eq!(
                evidence_payload(&h.event().await).accepted_task_ids,
                [added]
            );
            println!("原回答仍在生成：追加已持久受理，立即收到澄清；明早八点合入同一待办");
            assert!(h.input.try_recv().is_err());
            assert!(!revised.cancel.is_cancelled());
            drop(revised);
            let next = tokio::time::timeout(Duration::from_secs(2), h.input.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(next.transcript, "还有，提醒我带身份证，明早八点");
            assert_eq!(next.session_id, original.session_id);
            let facts = next.audio.as_ref().unwrap().facts();
            assert_eq!(facts["intervals"].as_array().unwrap().len(), 2);
            assert_eq!(facts["detector_calls"], 2);
            println!(
                "epoch={} addition={} original_task_preserved=true",
                next.generation_epoch, next.transcript
            );
            h.finish().await;
        })
        .await;
    }

    #[tokio::test]
    async fn recognized_speech_bypasses_stt_and_backchannel_preserves_generation() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            h.speech().await;
            h.call().await.answer(TurnState::Complete);
            assert_eq!(h.event().await.generation_epoch, 2);
            let first = h.input.recv().await.unwrap();
            assert!(!first.request_id.is_nil());
            let producer = &first.output.as_ref().unwrap().producer;
            assert_eq!(producer.request_id(), first.request_id);
            assert_eq!(producer.scope().generation_epoch, first.generation_epoch);
            let pinned: Arc<dyn crate::modules::delivery::transport::DeliveryTransport> =
                h.channel.clone();
            assert!(Arc::ptr_eq(&producer.channel(), &pinned));
            assert!(
                producer.output().response_id().is_none(),
                "actor alone cannot invent a Response"
            );
            assert_eq!(first.transcript, "sample");
            assert_eq!(first.source_privacy_epoch, 7);
            assert_eq!(first.source_relationship_epoch, 11);
            h.speech().await;
            h.call().await.answer(TurnState::Backchannel);
            let backchannel = h.event().await;
            assert_eq!(backchannel.generation_epoch, 2);
            assert_eq!(
                evidence_payload(&backchannel).output_decision,
                voice::OutputDecision::ResumeRequested as i32
            );
            tokio::time::timeout(Duration::from_secs(2), producer.wait_open())
                .await
                .unwrap()
                .unwrap();
            assert!(!first.cancel.is_cancelled());
            assert!(h.input.try_recv().is_err());
            h.speech().await;
            h.call().await.answer(TurnState::Wait);
            let wait = h.event().await;
            assert_eq!(wait.generation_epoch, 2);
            assert_eq!(
                evidence_payload(&wait).output_decision,
                voice::OutputDecision::PauseRequested as i32
            );
            assert!(!first.cancel.is_cancelled());
            assert_eq!(
                first
                    .output
                    .as_ref()
                    .unwrap()
                    .producer
                    .output()
                    .hold_reason(),
                Some(alia_core::playback_control::HoldReason::ExplicitWait)
            );
            h.finish().await;
        })
        .await;
    }

    #[tokio::test]
    async fn explicit_wait_needs_complete_explicit_continue_and_stop_never_resumes() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            h.speech().await;
            h.call().await.answer(TurnState::Complete);
            h.event().await;
            let original = h.input.recv().await.unwrap();
            let producer = &original.output.as_ref().unwrap().producer;
            h.speech().await;
            h.call().await.answer(TurnState::Wait);
            let paused = h.event().await;
            assert_eq!(paused.generation_epoch, original.generation_epoch);
            assert_eq!(
                evidence_payload(&paused).output_decision,
                voice::OutputDecision::PauseRequested as i32
            );
            h.speech().await;
            h.call().await.answer(TurnState::Backchannel);
            let backchannel = h.event().await;
            assert_eq!(
                evidence_payload(&backchannel).output_decision,
                voice::OutputDecision::Unchanged as i32
            );
            assert_eq!(
                producer.output().hold_reason(),
                Some(alia_core::playback_control::HoldReason::ExplicitWait)
            );
            h.speech().await;
            h.call().await.answer_text(TurnState::Complete, "请继续。");
            let resumed = h.event().await;
            assert_eq!(resumed.generation_epoch, original.generation_epoch);
            assert_eq!(
                evidence_payload(&resumed).output_decision,
                voice::OutputDecision::ResumeRequested as i32
            );
            tokio::time::timeout(Duration::from_secs(2), producer.wait_open())
                .await
                .unwrap()
                .unwrap();
            assert!(!original.cancel.is_cancelled());
            assert!(h.input.try_recv().is_err());
            h.speech().await;
            h.call().await.answer_text(TurnState::Complete, "别说了");
            let stopped = h.event().await;
            assert_eq!(stopped.generation_epoch, original.generation_epoch + 1);
            assert_eq!(
                evidence_payload(&stopped).output_decision,
                voice::OutputDecision::Cancelled as i32
            );
            assert!(original.cancel.is_cancelled());
            h.speech().await;
            h.call().await.answer_text(TurnState::Complete, "继续");
            let gone = h.event().await;
            assert_eq!(gone.generation_epoch, stopped.generation_epoch);
            assert_eq!(
                evidence_payload(&gone).output_decision,
                voice::OutputDecision::Unchanged as i32
            );
            assert!(h.input.try_recv().is_err());
            h.finish().await;
        })
        .await;
    }

    #[tokio::test]
    async fn newer_captured_speech_rejects_old_continue_and_new_topic_replaces_original_owner() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            h.speech().await;
            h.call().await.answer(TurnState::Complete);
            h.event().await;
            let original = h.input.recv().await.unwrap();
            h.speech().await;
            let stale = h.call().await;
            h.speech().await;
            stale.answer_text(TurnState::Complete, "继续");
            let fresh = h.call().await;
            assert!(h.events.try_recv().is_err());
            assert!(
                original
                    .output
                    .as_ref()
                    .unwrap()
                    .producer
                    .output()
                    .is_held()
            );
            fresh.answer_text(TurnState::Complete, "继续讲这个问题");
            let event = h.event().await;
            assert_eq!(event.generation_epoch, original.generation_epoch + 1);
            assert!(evidence_payload(&event).response_enqueued);
            assert_eq!(
                evidence_payload(&event).output_decision,
                voice::OutputDecision::Unchanged as i32
            );
            let replacement = h.input.recv().await.unwrap();
            assert_ne!(replacement.request_id, original.request_id);
            assert_eq!(replacement.transcript, "继续讲这个问题");
            assert!(original.cancel.is_cancelled());
            assert!(!replacement.cancel.is_cancelled());
            h.finish().await;
        })
        .await;
    }

    #[tokio::test]
    async fn speech_queued_during_resume_revalidation_invalidates_the_original_detection() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            h.speech().await;
            h.call().await.answer(TurnState::Complete);
            h.event().await;
            let original = h.input.recv().await.unwrap();
            h.speech().await;
            let old = h.call().await;
            let (entered, checking) = oneshot::channel();
            let (release, wait) = oneshot::channel();
            *h.channel.next_verification.lock().unwrap() = Some((entered, wait));
            old.answer_text(TurnState::Complete, "继续");
            tokio::time::timeout(Duration::from_secs(2), checking)
                .await
                .unwrap()
                .unwrap();
            h.speech().await;
            release.send(()).unwrap();
            let fresh = h.call().await;
            assert!(
                h.events.try_recv().is_err(),
                "old Continue must not emit semantic permission"
            );
            assert!(
                original
                    .output
                    .as_ref()
                    .unwrap()
                    .producer
                    .output()
                    .is_held()
            );
            fresh.answer(TurnState::Wait);
            assert_eq!(
                evidence_payload(&h.event().await).output_decision,
                voice::OutputDecision::PauseRequested as i32
            );
            assert!(!original.cancel.is_cancelled());
            assert!(h.input.try_recv().is_err());
            h.finish().await;
        })
        .await;
    }

    #[tokio::test]
    async fn resume_revalidates_original_privacy_relationship_and_binding_before_enqueue() {
        for domain in 0..3 {
            with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
                h.speech().await;
                h.call().await.answer(TurnState::Complete);
                h.event().await;
                let original = h.input.recv().await.unwrap();
                h.speech().await;
                h.call().await.answer(TurnState::Wait);
                h.event().await;
                h.speech().await;
                let continuing = h.call().await;
                match domain {
                    0 => h
                        .channel
                        .privacy_epoch
                        .store(8, std::sync::atomic::Ordering::SeqCst),
                    1 => h
                        .channel
                        .relationship_epoch
                        .store(12, std::sync::atomic::Ordering::SeqCst),
                    _ => h
                        .channel
                        .revoked
                        .store(true, std::sync::atomic::Ordering::SeqCst),
                }
                continuing.answer_text(TurnState::Complete, "继续");
                let error = h.join().await.unwrap_err();
                assert_eq!(
                    error.code(),
                    if domain == 2 {
                        tonic::Code::Unauthenticated
                    } else {
                        tonic::Code::PermissionDenied
                    }
                );
                assert!(original.cancel.is_cancelled());
                assert!(h.input.try_recv().is_err());
                assert!(
                    h.events.try_recv().is_err(),
                    "revoked source must not announce ResumeRequested"
                );
            })
            .await;
        }
    }

    #[tokio::test]
    async fn dropping_last_producer_ends_output_even_while_voice_session_stays_alive() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            h.speech().await;
            h.call().await.answer(TurnState::Complete);
            let admitted = h.event().await;
            let original = h.input.recv().await.unwrap();
            let control = original.output.as_ref().unwrap().producer.output();
            drop(original);
            assert!(!control.is_alive());
            h.speech().await;
            h.call().await.answer_text(TurnState::Complete, "继续");
            let no_output = h.event().await;
            assert_eq!(no_output.generation_epoch, admitted.generation_epoch);
            assert_eq!(
                evidence_payload(&no_output).output_decision,
                voice::OutputDecision::Unchanged as i32
            );
            assert!(h.input.try_recv().is_err());
            h.finish().await;
        })
        .await;
    }

    #[tokio::test]
    async fn saturated_recognized_queue_fails_closed_without_leaking_output_producer() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            for _ in 0..8 {
                h.speech().await;
                h.call().await.answer(TurnState::Complete);
                assert!(evidence_payload(&h.event().await).response_enqueued);
            }
            h.speech().await;
            h.call().await.answer(TurnState::Complete);
            assert_eq!(
                h.join().await.unwrap_err().code(),
                tonic::Code::ResourceExhausted
            );
            for _ in 0..8 {
                let queued = h.input.try_recv().unwrap();
                assert!(queued.cancel.is_cancelled());
                assert!(!queued.output.as_ref().unwrap().producer.output().is_alive());
            }
        })
        .await;
    }

    #[tokio::test]
    async fn speech_arriving_during_inference_rejects_old_snapshot_and_reevaluates() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            let received_after = chrono::Utc::now();
            h.speech().await;
            let old = h.call().await;
            let received_before = chrono::Utc::now();
            h.speech().await;
            tokio::time::timeout(Duration::from_secs(2), async {
                while h.audio.capacity() != h.audio.max_capacity() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            old.answer(TurnState::Complete);
            let current = h.call().await;
            assert!(h.input.try_recv().is_err());
            let detector_id = current.0.request_id;
            let detector_bytes = current.2.clone();
            current.answer(TurnState::Complete);
            assert_eq!(h.event().await.generation_epoch, 2);
            let input = h.input.recv().await.unwrap();
            let audio = input.audio.as_ref().unwrap();
            assert_eq!(&audio.wav().unwrap()[44..], detector_bytes.as_bytes());
            let facts = audio.facts();
            assert_eq!(facts["detector_calls"], 2);
            assert_eq!(facts["intervals"][0]["revision"], 2);
            assert_eq!(
                facts["intervals"][0]["detector_request_id"],
                detector_id.to_string()
            );
            assert!(input.source_received_at >= received_after);
            assert!(input.source_received_at <= received_before);
            assert_eq!(input.source_privacy_epoch, 7);
            assert_eq!(input.source_relationship_epoch, 11);
            h.finish().await;
        })
        .await;
    }

    #[tokio::test]
    async fn capture_gap_fails_and_invalidates_already_enqueued_response() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            h.speech().await;
            h.call().await.answer(TurnState::Complete);
            h.event().await;
            let response = h.input.recv().await.unwrap();
            h.audio
                .send(Ok(DeviceFrame {
                    payload: Some(device_frame::Payload::Audio(voice::CaptureFrame {
                        sequence: 999,
                        sample_offset: 0,
                        pcm_s16le: vec![0; 2],
                        speech_active: true,
                    })),
                }))
                .await
                .unwrap();
            let error = h.join().await.unwrap_err();
            assert_eq!(error.code(), tonic::Code::InvalidArgument);
            assert!(response.cancel.is_cancelled());
        })
        .await;
    }

    #[tokio::test]
    async fn busy_model_retries_bounded_window_without_requiring_another_utterance() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            let received_after = chrono::Utc::now();
            h.speech().await;
            let busy = h.call().await;
            let received_before = chrono::Utc::now();
            busy.1.send(Err(DetectionError::Busy)).unwrap();
            h.call().await.answer(TurnState::Complete);
            assert_eq!(h.event().await.generation_epoch, 2);
            let input = h.input.recv().await.unwrap();
            assert!(input.source_received_at >= received_after);
            assert!(input.source_received_at <= received_before);
            assert_eq!(input.source_privacy_epoch, 7);
            assert_eq!(input.source_relationship_epoch, 11);
            h.finish().await;
        })
        .await;
    }

    #[tokio::test]
    async fn privacy_change_during_detection_retires_session_and_new_session_gets_new_epoch() {
        changed_epoch_during_detection_retires_session(true).await;
    }

    #[tokio::test]
    async fn relationship_change_during_detection_retires_session_and_new_session_gets_new_epoch() {
        changed_epoch_during_detection_retires_session(false).await;
    }

    async fn changed_epoch_during_detection_retires_session(privacy: bool) {
        let channel = Arc::new(AuthChannel::default());
        with_harness(channel.clone(), |mut old| async move {
            old.speech().await;
            let call = old.call().await;
            let channel = old.channel.clone();
            let (changed, domain, epoch) = if privacy {
                (&channel.privacy_epoch, "privacy", 8)
            } else {
                (&channel.relationship_epoch, "relationship", 12)
            };
            changed.store(epoch, std::sync::atomic::Ordering::SeqCst);
            call.answer(TurnState::Complete);
            let error = old.join().await.unwrap_err();
            assert_eq!(error.code(), tonic::Code::PermissionDenied);
            assert!(error.message().contains(&format!("{domain} epoch changed")));
            assert!(old.input.try_recv().is_err());
            assert!(channel.fences.lock().unwrap().last().unwrap().1);
        })
        .await;

        with_harness(channel, |mut fresh| async move {
            fresh.speech().await;
            fresh.call().await.answer(TurnState::Complete);
            fresh.event().await;
            let input = fresh.input.recv().await.unwrap();
            assert_eq!(input.source_privacy_epoch, if privacy { 8 } else { 7 });
            assert_eq!(
                input.source_relationship_epoch,
                if privacy { 11 } else { 12 }
            );
            fresh.finish().await;
        })
        .await;
    }

    #[tokio::test]
    async fn source_epoch_is_fixed_at_ready_before_first_audio_and_not_renewed_by_auth() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            h.channel
                .privacy_epoch
                .store(8, std::sync::atomic::Ordering::SeqCst);
            h.refresh(token(1)).await;
            let error = h.join().await.unwrap_err();
            assert_eq!(error.code(), tonic::Code::PermissionDenied);
            assert!(h.channel.fences.lock().unwrap().last().unwrap().1);
        })
        .await;
    }

    #[tokio::test]
    async fn privacy_change_retires_idle_session_and_cancels_queued_response() {
        with_harness_recheck(
            Arc::new(AuthChannel::default()),
            Duration::from_millis(100),
            |mut h| async move {
                h.speech().await;
                h.call().await.answer(TurnState::Complete);
                h.event().await;
                h.channel
                    .privacy_epoch
                    .store(8, std::sync::atomic::Ordering::SeqCst);
                let error = h.join().await.unwrap_err();
                assert_eq!(error.code(), tonic::Code::PermissionDenied);
                let queued = h.input.recv().await.unwrap();
                assert_eq!(queued.source_privacy_epoch, 7);
                assert!(queued.cancel.is_cancelled());
                assert!(h.channel.fences.lock().unwrap().last().unwrap().1);
            },
        )
        .await;
    }

    #[tokio::test]
    async fn continuously_ready_capture_does_not_starve_model_or_control() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            h.speech().await;
            let call = h.call().await;
            let audio = h.audio.clone();
            let mut sequence = h.sequence;
            let feeder = tokio::spawn(async move {
                loop {
                    let frame = DeviceFrame {
                        payload: Some(device_frame::Payload::Audio(voice::CaptureFrame {
                            sequence,
                            sample_offset: sequence * 1600,
                            pcm_s16le: vec![0; 3200],
                            speech_active: false,
                        })),
                    };
                    if audio.send(Ok(frame)).await.is_err() {
                        return;
                    }
                    sequence += 1;
                }
            });
            call.answer(TurnState::Backchannel);
            assert!(matches!(
                h.event().await.payload,
                Some(session_event::Payload::Evidence(_))
            ));
            h.finish().await;
            tokio::time::timeout(Duration::from_secs(2), feeder)
                .await
                .unwrap()
                .unwrap();
        })
        .await;
    }

    #[tokio::test]
    async fn replacing_a_session_cancels_the_old_owner_and_old_drop_preserves_new_owner() {
        let sessions = Arc::default();
        let cancel = CancellationToken::new();
        let old = SessionLease::acquire(Arc::clone(&sessions), "device".into(), &cancel)
            .await
            .unwrap();
        let new = SessionLease::acquire(Arc::clone(&sessions), "device".into(), &cancel)
            .await
            .unwrap();
        assert!(old.cancel.is_cancelled());
        drop(old);
        assert_eq!(new.slot.owner.lock().await.as_ref().unwrap().0, new.id);
        drop(new);
        assert!(sessions.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn slow_control_blocks_same_channel_replacement_but_not_other_channels() {
        let sessions = Arc::default();
        let cancel = CancellationToken::new();
        let old = SessionLease::acquire(Arc::clone(&sessions), "a".into(), &cancel)
            .await
            .unwrap();
        let control = old.slot.owner.lock().await;
        let replacement = SessionLease::acquire(Arc::clone(&sessions), "a".into(), &cancel);
        tokio::pin!(replacement);
        assert!(futures::poll!(&mut replacement).is_pending());
        let other = SessionLease::acquire(Arc::clone(&sessions), "b".into(), &cancel)
            .await
            .unwrap();
        assert!(!other.cancel.is_cancelled());
        drop(control);
        let new = replacement.await.unwrap();
        assert!(old.cancel.is_cancelled());
        assert!(!new.cancel.is_cancelled());
    }
    #[tokio::test]
    async fn renewed_credentials_survive_repeated_periodic_revalidation() {
        with_harness_recheck(
            Arc::new(AuthChannel::default()),
            Duration::from_millis(100),
            |mut h| async move {
                for revision in 1..=3 {
                    let fresh = token(revision);
                    h.refresh(fresh.clone()).await;
                    // This is a short real-clock scheduling test. Signed token-age
                    // rejection is covered separately; do not advance live PG timers.
                    h.checked_token(&fresh, 1).await;
                    *h.channel.required_token.lock().unwrap() = Some(fresh.clone());
                    h.checked_token(&fresh, 5).await;
                    assert!(!h.task.as_ref().unwrap().is_finished());
                    // Allow the next explicitly authenticated credential to replace it.
                    *h.channel.required_token.lock().unwrap() = None;
                }
                h.finish().await;
            },
        )
        .await;
    }

    #[tokio::test]
    async fn binding_revocation_closes_on_periodic_revalidation() {
        with_harness_recheck(
            Arc::new(AuthChannel::default()),
            Duration::from_millis(100),
            |mut h| async move {
                let channel = h.channel.clone();
                channel
                    .revoked
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                let error = h.join().await.unwrap_err();
                assert_eq!(error.code(), tonic::Code::Unauthenticated);
                assert!(channel.fences.lock().unwrap().last().unwrap().1);
            },
        )
        .await;
    }

    #[tokio::test]
    async fn wrong_or_stale_signed_refresh_is_rejected_and_closes_scoped_output() {
        use base64::Engine;
        for invalid_case in 0..4 {
            with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
                let channel = h.channel.clone();
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs();
                let claims = alia_transport::AuthTokenClaims {
                    version: 1,
                    server_id: if invalid_case == 2 {
                        "different-device"
                    } else {
                        "device"
                    }
                    .into(),
                    scope: if invalid_case == 3 {
                        "different-scope"
                    } else {
                        alia_transport::EMBEDDED_INGRESS_SCOPE
                    }
                    .into(),
                    iat: if invalid_case == 1 { now - 301 } else { now },
                    exp: now + 900,
                };
                let payload = serde_json::to_vec(&claims).unwrap();
                let key = ed25519_dalek::SigningKey::from_bytes(
                    &[if invalid_case == 0 { 9 } else { 7 }; 32],
                );
                let signature = alia_transport::sign_payload(&key, &payload);
                let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
                h.refresh(format!(
                    "{}.{}",
                    engine.encode(payload),
                    engine.encode(signature)
                ))
                .await;
                let error = h.join().await.unwrap_err();
                assert_eq!(error.code(), tonic::Code::Unauthenticated);
                assert!(channel.fences.lock().unwrap().last().unwrap().1);
            })
            .await;
        }
    }

    #[tokio::test]
    async fn complete_wait_keeps_owner_and_only_close_sends_terminal_fence() {
        with_harness(Arc::new(AuthChannel::default()), |mut h| async move {
            h.speech().await;
            h.call().await.answer(TurnState::Complete);
            let response = h.event().await;
            let input = h.input.recv().await.unwrap();
            h.speech().await;
            h.call().await.answer(TurnState::Wait);
            let wait = h.event().await;
            assert_eq!(wait.generation_epoch, response.generation_epoch);
            assert!(!input.cancel.is_cancelled());
            assert_eq!(
                evidence_payload(&wait).output_decision,
                voice::OutputDecision::PauseRequested as i32
            );
            let channel = h.channel.clone();
            h.finish().await;
            let fences = channel.fences.lock().unwrap();
            assert_eq!(fences.len(), 2);
            for (scope, _) in fences.iter() {
                assert_eq!(scope.session_id.to_string(), response.session_id);
                assert_eq!(scope.device_boot_id.to_string(), response.device_boot_id);
            }
            assert_eq!((fences[0].0.generation_epoch, fences[0].1), (2, false));
            assert!(fences[1].1);
            assert!(input.cancel.is_cancelled());
        })
        .await;
    }
}
