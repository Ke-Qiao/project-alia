//! Manual Live branch of the authenticated VoiceSession RPC. No detector,
//! proactive admission, automatic grant, reconnect, or batch fallback.
use super::*;
use crate::{
    providers::realtime::LiveInput,
    realtime::{self, Link, Uplink},
};
use tokio::{sync::RwLock, task::JoinHandle, time::Instant};
use voice::{LiveFrame, LiveGrant, live_action::Kind, live_frame::Event};

const IDLE: Duration = Duration::from_secs(60);
const FUTURE_TOLERANCE_US: u64 = 250_000;

struct Active {
    work: VoiceTask,
    output: VoiceOutput,
    uplink: Arc<Uplink>,
    replace: CancellationToken,
    worker: JoinHandle<anyhow::Result<Option<Link>>>,
    hold: Option<u64>,
    submitted: bool,
    sample: u64,
    origin: Option<u64>,
}

impl Active {
    async fn finish(
        self,
        keep: bool,
        delivery: &DeliveryService,
        owner: Uuid,
    ) -> Result<Option<Link>, Status> {
        use crate::modules::delivery::types::{DeliveryMedium, DeliveryStatus};
        if keep && self.submitted {
            self.replace.cancel();
        }
        self.output.retire();
        let result = self
            .worker
            .await
            .map_err(|_| Status::internal("Live worker ended"))?;
        match result {
            Ok(Some(link)) => {
                // The outstanding provider response has a protocol interruption
                // fence. For a finished response there is no truncate-by-sample
                // operation. Never reuse a provider copy of an unheard tail.
                if keep && link.waiting_for_interrupt() {
                    return Ok(Some(link));
                }
                if keep
                    && let Some(response) = self.output.response_id()
                    && let Ok(rows) = delivery.list_deliveries(owner, response).await
                    && let [audio] = rows.as_slice()
                    && audio.media_kind == DeliveryMedium::Audio
                    && audio.status == DeliveryStatus::Completed
                    && audio.end_accepted
                    && audio.offered_frames > 0
                    && audio.presented_frames == Some(audio.offered_frames)
                {
                    return Ok(Some(link));
                }
                link.close().await;
                Ok(None)
            }
            _ => Ok(None),
        }
    }
}

struct Session<'a> {
    lease: &'a SessionLease,
    boot: Uuid,
    tx: &'a mpsc::Sender<Result<SessionEvent, Status>>,
    credentials: Arc<RwLock<SessionCredentials>>,
    input: VoiceInputHandle,
    runtime: OutputRuntime,
    channel: Arc<dyn ChannelAdapter>,
    owner: Uuid,
    privacy: i64,
    relationship: i64,
    controller: TurnController,
    active: Option<Active>,
    start: Instant,
    grant: LiveGrant,
    // Consent pins a single provider across activities and reconnects.
    // A newly published model is only considered after fresh consent.
    pinned: Option<Arc<crate::deployment::DeploymentSnapshot>>,
    generation: u64,
    sequence: u64,
    turn: u64,
    last_capture: u64,
}

pub(super) async fn run(
    stream: tonic::Streaming<DeviceFrame>,
    tx: &mpsc::Sender<Result<SessionEvent, Status>>,
    lease: &SessionLease,
    boot: Uuid,
    input: VoiceInputHandle,
    mut credentials: SessionCredentials,
    runtime: OutputRuntime,
) -> Result<(), Status> {
    let source = credentials.auth.admit_source(&lease.channel).await?;
    let channel = source.channel();
    let (owner, privacy, relationship) = (
        source.user_id,
        source.privacy_epoch,
        source.relationship_epoch,
    );
    credentials.source = Some(source);
    credentials.revalidate().await?;
    {
        let slot = lease.slot.owner.lock().await;
        if lease.cancel.is_cancelled() || slot.as_ref().is_none_or(|(id, _)| *id != lease.id) {
            return Err(Status::cancelled("Live source replaced before Ready"));
        }
        journal::reconcile_live(runtime.delivery.dialogue_db(), owner, &lease.channel).await?;
    }
    send_event(
        tx,
        lease,
        boot,
        1,
        session_event::Payload::Ready(voice::SessionReady {
            protocol_version: VOICE_CONTRACT_VERSION,
            software_hold: true,
            live: true,
            max_hold_ms: runtime.maximum_hold_ms,
            sample_rate_hz: 16000,
            channels: 1,
            max_frame_samples: MAX_FRAME_SAMPLES as u32,
            ..Default::default()
        }),
    )
    .await?;
    let mut session = Session {
        lease,
        boot,
        tx,
        credentials: Arc::new(RwLock::new(credentials)),
        input,
        runtime,
        channel: channel.clone(),
        owner,
        privacy,
        relationship,
        controller: TurnController::default(),
        active: None,
        start: Instant::now(),
        grant: LiveGrant::default(),
        pinned: None,
        generation: 0,
        sequence: 0,
        turn: 0,
        last_capture: 0,
    };
    let result = session.pump(stream).await;
    lease.cancel.cancel();
    let cleanup = session.retire(false).await;
    let fence = fence_output(
        &channel,
        VoiceScope {
            session_id: lease.id,
            device_boot_id: boot,
            generation_epoch: session.controller.generation_epoch(),
        },
        true,
        "live_session_closed",
    )
    .await;
    result.and(cleanup.map(drop)).and(fence)
}

impl Session<'_> {
    async fn retire(&mut self, keep: bool) -> Result<Option<Link>, Status> {
        match self.active.take() {
            Some(active) => {
                active
                    .finish(keep, &self.runtime.delivery, self.owner)
                    .await
            }
            None => Ok(None),
        }
    }

    async fn pump(&mut self, mut stream: tonic::Streaming<DeviceFrame>) -> Result<(), Status> {
        let mut recheck = tokio::time::interval(AUTH_RECHECK);
        recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut deadline = Instant::now() + IDLE;
        loop {
            let frame = tokio::select! {
                biased;
                _=self.lease.cancel.cancelled()=>return Ok(()),
                _=self.tx.closed()=>return Ok(()),
                _=recheck.tick()=>{ self.credentials.read().await.revalidate().await?; continue; }
                frame=tokio::time::timeout_at(deadline,stream.message())=>frame.map_err(|_|Status::deadline_exceeded("Live device stalled"))??,
            };
            deadline = Instant::now() + IDLE;
            match frame.and_then(|f| f.payload) {
                Some(device_frame::Payload::Live(frame)) => self.accept(frame).await?,
                Some(device_frame::Payload::RefreshAuth(refresh)) => {
                    self.credentials
                        .write()
                        .await
                        .refresh(refresh.bearer_token)
                        .await?
                }
                Some(device_frame::Payload::Close(_)) | None => return Ok(()),
                _ => return Err(Status::invalid_argument("ambiguous Live boundary source")),
            }
        }
    }

    async fn accept(&mut self, frame: LiveFrame) -> Result<(), Status> {
        if frame.sequence <= self.sequence {
            return Ok(());
        }
        if frame.sequence != self.sequence + 1 {
            return Err(Status::data_loss("Live sequence gap"));
        }
        self.sequence = frame.sequence;
        let Some(event) = frame.event else {
            return Err(Status::invalid_argument("empty Live event"));
        };
        if let Event::Grant(grant) = event {
            if frame.generation <= self.generation {
                return Ok(());
            }
            if frame.generation != self.generation + 1 {
                return Err(Status::invalid_argument("Live authorization gap"));
            }
            // Invalidate before any asynchronous work. No retained image, PCM,
            // tool result or old peer context survives a consent generation.
            self.generation = frame.generation;
            self.grant = grant;
            self.pinned = None;
            self.retire(false).await?;
            return Ok(());
        }
        if self.generation == 0 || frame.generation != self.generation || frame.turn < self.turn {
            tracing::debug!(
                sequence = frame.sequence,
                "Live frame outside grant or turn"
            );
            return Ok(());
        }
        if let Event::Action(action) = event {
            let kind = Kind::try_from(action.kind)
                .map_err(|_| Status::invalid_argument("unknown Live action"))?;
            if matches!(kind, Kind::Begin | Kind::Correct) {
                if frame.turn == self.turn {
                    return Ok(());
                }
                if frame.turn != self.turn + 1 {
                    return Err(Status::invalid_argument("Live turn gap"));
                }
                self.begin(kind == Kind::Correct).await?;
                self.turn = frame.turn;
                return Ok(());
            }
            if frame.turn == self.turn {
                self.control(kind, action).await?;
            }
            return Ok(());
        }
        let Some(active) = self
            .active
            .as_mut()
            .filter(|a| frame.turn == self.turn && !a.submitted && a.output.is_alive())
        else {
            return Ok(());
        };
        let now = self.start.elapsed().as_micros() as u64;
        if frame.captured_us > now + FUTURE_TOLERANCE_US || frame.captured_us < self.last_capture {
            if matches!(event, Event::CameraJpeg(_)) {
                active.uplink.drop_video();
                return Ok(());
            }
            return Err(Status::invalid_argument("invalid Live capture clock"));
        }
        let captured = self.start + Duration::from_micros(frame.captured_us.min(now));
        let input = match event {
            Event::Audio(audio) if self.grant.microphone => {
                let samples = audio.pcm_s16le.len() / 2;
                if samples == 0
                    || samples > MAX_FRAME_SAMPLES
                    || !audio.pcm_s16le.len().is_multiple_of(2)
                    || audio.sample_offset != active.sample
                {
                    return Err(Status::data_loss("Live sample gap or invalid format"));
                }
                let origin = *active.origin.get_or_insert(frame.captured_us);
                let deviation = frame
                    .captured_us
                    .abs_diff(origin + active.sample * 1_000_000 / 16_000);
                if deviation > 100_000 {
                    return Err(Status::data_loss("Live audio clock drift"));
                }
                tracing::trace!(
                    sequence = self.sequence,
                    sample = active.sample,
                    samples,
                    deviation,
                    "Live PCM timeline"
                );
                active.sample += samples as u64;
                LiveInput::Audio(audio.pcm_s16le)
            }
            Event::CameraJpeg(data) if self.grant.camera => {
                if data.len() > 512 * 1024 {
                    return Err(Status::invalid_argument("Live camera frame too large"));
                }
                tracing::trace!(
                    sequence = self.sequence,
                    captured_us = frame.captured_us,
                    audio_sample = active.sample,
                    skew_us = active.origin.map(|at| frame
                        .captured_us
                        .abs_diff(at + active.sample * 1_000_000 / 16000)),
                    "Live camera timeline"
                );
                LiveInput::Video(data)
            }
            Event::ImageJpeg(data) if data.len() <= 512 * 1024 => {
                if !self
                    .pinned
                    .as_ref()
                    .and_then(|d| d.live.as_ref())
                    .is_some_and(|b| b.audiovisual)
                {
                    return Ok(());
                }
                LiveInput::Image(data)
            }
            Event::Text(text)
                if !text.trim().is_empty() && text.len() <= 16 * 1024 && !text.contains('\0') =>
            {
                LiveInput::Text(text)
            }
            Event::Audio(_) | Event::CameraJpeg(_) => {
                tracing::debug!(sequence = self.sequence, "Live source not granted");
                return Ok(());
            }
            _ => return Err(Status::invalid_argument("invalid Live media")),
        };
        self.last_capture = frame.captured_us;
        active
            .uplink
            .push(input, captured)
            .map_err(|_| Status::resource_exhausted("Live uplink gap: queue full"))
    }

    async fn control(&mut self, kind: Kind, action: voice::LiveAction) -> Result<(), Status> {
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        let out = &active.output;
        let seq = self.sequence;
        let failed = |_| Status::unavailable("Live control admission failed");
        let decision = match kind {
            Kind::End if !active.submitted => {
                active
                    .uplink
                    .push(LiveInput::End, Instant::now())
                    .map_err(failed)?;
                active.submitted = true;
                return Ok(());
            }
            Kind::End => return Ok(()),
            Kind::Stop => {
                out.retire();
                self.retire(false).await?;
                voice::OutputDecision::Cancelled
            }
            Kind::Candidate if out.near_end_speech(seq).map_err(failed)? => {
                active.hold = Some(seq);
                voice::OutputDecision::PauseRequested
            }
            Kind::Hold if out.explicit_wait(Uuid::new_v4(), seq).map_err(failed)? => {
                active.hold = Some(seq);
                voice::OutputDecision::PauseRequested
            }
            Kind::Continue | Kind::Backchannel
                if active.hold == Some(action.hold_sequence)
                    && action.through_sequence == seq
                    && seq > action.hold_sequence
                    && out.is_held() =>
            {
                self.credentials.read().await.revalidate().await?;
                if !out
                    .request_resume(ResumeAuthorization {
                        kind: if kind == Kind::Continue {
                            ResumeKind::ExplicitContinue
                        } else {
                            ResumeKind::FreshBackchannel
                        },
                        detection_id: Uuid::new_v4(),
                        through_sequence: seq,
                    })
                    .map_err(failed)?
                {
                    return Ok(());
                }
                active.hold = None;
                voice::OutputDecision::ResumeRequested
            }
            Kind::Unspecified => return Err(Status::invalid_argument("unspecified Live control")),
            _ => voice::OutputDecision::Unchanged,
        };
        send_event(
            self.tx,
            self.lease,
            self.boot,
            self.controller.generation_epoch(),
            session_event::Payload::Evidence(voice::TurnEvidence {
                through_sequence: seq,
                output_decision: decision as i32,
                ..Default::default()
            }),
        )
        .await
    }

    async fn begin(&mut self, correction: bool) -> Result<(), Status> {
        self.credentials.read().await.revalidate().await?;
        let (mut task, previous) = if correction {
            let old = self
                .active
                .take()
                .ok_or_else(|| Status::failed_precondition("no active Live task to correct"))?;
            if old.work.revision >= 8 || !old.output.retire_for_revision() {
                self.active = Some(old);
                return Err(Status::failed_precondition(
                    "Live revision already charged an effect",
                ));
            }
            if let Ok(Ok(Some(link))) = old.worker.await {
                link.close().await;
            }
            let mut task = old.work;
            task.revision += 1;
            task.attempt = None;
            (task, None)
        } else {
            let mut task = VoiceTask::new(String::new(), std::time::SystemTime::now());
            if self.pinned.is_none() {
                use crate::deployment::{PartKind, TurnDemand};
                let snapshot = self
                    .input
                    .snapshot_for_admission()
                    .map_err(|_| Status::unavailable("deployment unavailable"))?
                    .ok_or_else(|| Status::failed_precondition("Live not enabled"))?;
                let demand = TurnDemand {
                    owner: self.owner.to_string(),
                    session: self.lease.id.to_string(),
                    parts: vec![if self.grant.camera {
                        PartKind::VideoAudio
                    } else if self.grant.microphone {
                        PartKind::DeviceAudio
                    } else {
                        PartKind::Image
                    }],
                    ..Default::default()
                };
                self.pinned=Some(snapshot.select_node("live",&demand,Instant::now())
                    .map_err(|_|Status::failed_precondition("No authorized Live connection for the requested media and duplex mode"))?);
            }
            task.deployment = self.pinned.clone();
            (task, self.retire(true).await?)
        };
        let selected = task
            .deployment
            .clone()
            .ok_or_else(|| Status::failed_precondition("Live not enabled"))?;
        selected
            .check_authority()
            .map_err(|_| Status::permission_denied("Live grant withdrawn"))?;
        let binding = task
            .deployment
            .as_ref()
            .and_then(|d| d.live.clone())
            .ok_or_else(|| Status::failed_precondition("Live not enabled"))?;
        let epoch = self
            .controller
            .invalidate()
            .map_err(|_| Status::out_of_range("Live epoch exhausted"))?;
        let scope = VoiceScope {
            session_id: self.lease.id,
            device_boot_id: self.boot,
            generation_epoch: epoch,
        };
        fence_output(&self.channel, scope, false, "live_turn_replaced").await?;
        let slot = self.lease.slot.owner.lock().await;
        if self.lease.cancel.is_cancelled()
            || slot.as_ref().is_none_or(|(id, _)| *id != self.lease.id)
        {
            return Err(Status::cancelled("Live session replaced"));
        }
        let cancel = self.lease.cancel.child_token();
        let id = Uuid::new_v4();
        let mut producer = self
            .runtime
            .delivery
            .begin_voice_output(
                self.owner,
                id,
                scope,
                self.channel.clone(),
                cancel.clone(),
                Some(self.runtime.hold_budget),
            )
            .map_err(|_| Status::resource_exhausted("Live delivery admission"))?;
        let meta = Arc::get_mut(&mut producer).unwrap();
        let db = self.runtime.delivery.dialogue_db();
        journal::begin_live(
            db,
            &task,
            meta,
            self.privacy,
            self.relationship,
            binding.generation,
        )
        .await?;
        meta.dialogue_db = Some(db.clone());
        meta.dialogue_task = Some((task.id, task.revision));
        task.attempt = Some(id);
        let output = producer.output();
        let credentials = self.credentials.clone();
        let gate = output.clone();
        let (ledger, task_id, owner) = (db.clone(), task.id, self.owner);
        let (live, driver) = realtime::channel(
            binding,
            cancel.clone(),
            Arc::new(move || {
                let credentials = credentials.clone();
                let gate = gate.clone();
                let ledger = ledger.clone();
                let selected = selected.clone();
                Box::pin(async move {
                    loop {
                        gate.wait_open().await?;
                        selected.check_authority()?;
                        credentials
                            .read()
                            .await
                            .revalidate()
                            .await
                            .map_err(|_| anyhow::anyhow!("Live authority changed"))?;
                        tokio::time::timeout(
                            Duration::from_secs(2),
                            journal::verify_live(&ledger, task_id, id, owner),
                        )
                        .await??;
                        anyhow::ensure!(gate.is_alive(), "Live output closed during authorization");
                        if !gate.is_held() {
                            return Ok(());
                        }
                    }
                })
            }),
        );
        self.input
            .try_submit(RecognizedVoiceInput {
                live: Some(live),
                audio: None,
                deployment: task.deployment.clone(),
                request_id: id,
                output: Some(RecognizedVoiceOutput {
                    producer,
                    channel: self.channel.clone(),
                }),
                channel_id: self.lease.channel.clone(),
                user_id: self.owner.to_string(),
                transcript: String::new(),
                source_received_at: task.received,
                source_privacy_epoch: self.privacy,
                source_relationship_epoch: self.relationship,
                session_id: self.lease.id,
                device_boot_id: self.boot,
                generation_epoch: epoch,
                cancel,
            })
            .map_err(|_| Status::resource_exhausted("Live Host capacity reached"))?;
        let admission = task.admission(self.sequence);
        self.active = Some(Active {
            work: task,
            output,
            uplink: driver.uplink.clone(),
            replace: driver.replace.clone(),
            worker: tokio::spawn(async move { driver.run(previous).await }),
            hold: None,
            submitted: false,
            sample: 0,
            origin: None,
        });
        drop(slot);
        send_event(self.tx, self.lease, self.boot, epoch, admission).await
    }
}
