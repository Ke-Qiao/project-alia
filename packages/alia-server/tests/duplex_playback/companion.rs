//! Complete scanner -> live actor -> fixed TTS -> paired PlaybackService path.
//! PostgreSQL, both gRPC services and ownership are real. Detector/TTS/native
//! samples are controlled fixtures; this is not acoustic or model validation.
use super::*;
use alia_core::voice::{DetectionId, ModelIdentity, PcmWindow, TurnObservation, TurnState};
use alia_proto::voice::{
    self, device_frame, session_event, voice_session_client::VoiceSessionClient,
    voice_session_server::VoiceSessionServer,
};
use alia_server::modules::interaction::conversation::ConversationStore;
use alia_server::{
    bootstrap::ServerBuilder,
    grpc::{voice_auth::VoiceIngressAuth, voice_session::VoiceSessionService},
    modules::{
        companion::types::{CompanionMode, CompanionPolicy},
        delivery::audio::EncodedAudio,
        interaction::turn_detector::{DetectionError, TurnDetector},
        memory::{context::ContextSource, source::capture_source_epochs},
    },
    providers::adapter::{TtsAdapter, TtsAudioStream, TtsRequest},
};
use sea_orm::{DatabaseBackend, Statement};
use tokio::sync::{mpsc, oneshot};
use tokio_stream::wrappers::ReceiverStream;

pub(super) fn binding_service(
    binding: Arc<BindingManager>,
    directory: &std::path::Path,
    device_id: &str,
    device_key: ed25519_dalek::VerifyingKey,
) -> alia_embedded::grpc::DeviceBindingService {
    let mut config = alia_embedded::config::EmbeddedConfig::default();
    config.identity.device_id = device_id.into();
    config.config_path = directory.join("embedded.toml");
    alia_embedded::grpc::DeviceBindingService::new(
        binding,
        config.identity.clone(),
        Arc::new(alia_embedded::module::noop::NoopDiscovery),
        Arc::new(alia_embedded::plugin::PluginRegistry::new(
            directory.join("plugins"),
        )),
        Arc::new(alia_embedded::module::motion::MotionRuntime::disabled(
            config.motion.clone(),
        )),
        Arc::new(alia_embedded::settings::EmbeddedSettingsManager::new(
            &config,
        )),
        device_key.to_bytes().to_vec(),
    )
}

#[derive(Clone)]
struct FixedTts {
    calls: Arc<AtomicUsize>,
    entered: Arc<Semaphore>,
    release: Arc<Semaphore>,
}
#[tonic::async_trait]
impl ServerLifecycle for FixedTts {
    fn name(&self) -> &'static str {
        "fixed-companion-tts"
    }
}
#[tonic::async_trait]
impl TtsAdapter for FixedTts {
    async fn synthesize_request(
        &self,
        request: &TtsRequest,
        budget: ResponseAudioBudget,
    ) -> anyhow::Result<EncodedAudio> {
        assert_eq!(request.text, "如果你愿意，我们可以再聊一会儿。");
        assert_eq!(
            self.calls.fetch_add(1, Ordering::SeqCst),
            0,
            "invitation must never synthesize twice"
        );
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        // A small valid mono PCM16 WAV; the real channel decodes this header.
        let samples = [17i16; 160];
        let data: Vec<_> = samples.into_iter().flat_map(i16::to_le_bytes).collect();
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36u32 + data.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&32000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data);
        budget.copy_from_slice(&wav).await
    }
    async fn synthesize_stream_request(
        &self,
        request: &TtsRequest,
        budget: ResponseAudioBudget,
    ) -> anyhow::Result<TtsAudioStream> {
        let audio = self.synthesize_request(request, budget).await?;
        Ok(Box::pin(futures::stream::iter([Ok(audio)])))
    }
}
struct ModelCall(DetectionId, oneshot::Sender<TurnObservation>);
impl ModelCall {
    fn answer(self, state: TurnState, transcript: &str) {
        self.1
            .send(TurnObservation {
                id: self.0,
                state,
                transcript: transcript.into(),
                inference_ms: 1.0,
                model: ModelIdentity {
                    source: "paired-test".into(),
                    revision: "1".into(),
                    device: "test".into(),
                },
            })
            .unwrap();
    }
}
struct ControlledDetector(mpsc::Sender<ModelCall>);
#[tonic::async_trait]
impl TurnDetector for ControlledDetector {
    async fn detect(
        &self,
        id: DetectionId,
        _: &PcmWindow,
        cancel: &CancellationToken,
    ) -> Result<TurnObservation, DetectionError> {
        let (reply, receive) = oneshot::channel();
        self.0
            .send(ModelCall(id, reply))
            .await
            .map_err(|_| DetectionError::Cancelled)?;
        tokio::select! {
            _=cancel.cancelled()=>Err(DetectionError::Cancelled),
            result=receive=>result.map_err(|_|DetectionError::Cancelled),
        }
    }
}
enum CaptureCommand {
    Speech {
        upload: bool,
        reply: oneshot::Sender<u64>,
    },
    Flush(oneshot::Sender<u64>),
}
async fn speech(capture: &mpsc::Sender<CaptureCommand>, upload: bool) -> u64 {
    let (reply, receive) = oneshot::channel();
    capture
        .send(CaptureCommand::Speech { upload, reply })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), receive)
        .await
        .unwrap()
        .unwrap()
}
async fn next_detection(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    tokio::time::timeout(Duration::from_secs(2), calls.recv())
        .await
        .unwrap()
        .unwrap()
}
#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Complete,
    Revoke,
    ResumeRace,
}

async fn resume_race(
    s: &Scene,
    response: &ResponseRecord,
    capture: &mpsc::Sender<CaptureCommand>,
    calls: &mut mpsc::Receiver<ModelCall>,
    runtime_tasks: &alia_server::modules::platform::lifecycle::RuntimeTasks,
) {
    let original = s.submission().unwrap();
    let original_control = s.device.control.lock().unwrap().clone().unwrap();
    let generation = original.generation;
    s.device
        .submit_frames(&original.identity.playback_id.to_string(), 40);
    assert_eq!(original.snapshot(1).submitted_source_frames, Some(40));
    let capture_started = std::time::Instant::now();
    speech(capture, true).await;
    s.command_count(response, 1).await;
    let first = next_detection(calls).await;
    s.wire.hold_resume_ack.store(true, Ordering::SeqCst);
    let answer_at = std::time::Instant::now();
    first.answer(TurnState::Backchannel, "嗯");
    match tokio::time::timeout(Duration::from_secs(3), s.wire.resume_applied.acquire()).await {
        Ok(permit) => permit.unwrap().forget(),
        Err(_) => {
            let snapshot = original_control.snapshot();
            let controls: Vec<_> = s
                .wire
                .controls
                .lock()
                .unwrap()
                .iter()
                .map(|command| {
                    json!({
                        "sequence": command.command.sequence,
                        "action": match command.command.action {
                            ControlAction::Pause { .. } => "pause",
                            ControlAction::Resume { .. } => "resume",
                            ControlAction::ConfirmExplicitWait { .. } => "confirm_wait",
                        },
                    })
                })
                .collect();
            panic!(
                "original Resume acknowledgement timeout; {}",
                json!({
                    "capture_to_answer_ms": answer_at.duration_since(capture_started).as_millis(),
                    "answer_wait_ms": answer_at.elapsed().as_millis(),
                    "clock": "test_process_monotonic",
                    "native_phase": snapshot.phase,
                    "native_retired": snapshot.retired,
                    "native_remaining_ms": snapshot.remaining_ms,
                    "local_remaining_ms": snapshot.local_capture_hold.map(|hold| hold.remaining_ms),
                    "native_sequence": snapshot.sequence,
                    "original_scope_active": s.session.active_scope().ok().flatten() == Some(s.scope),
                    "server_runtime_tasks_active": runtime_tasks.active(),
                    "wire_controls": controls,
                })
            );
        }
    }
    let newer = speech(capture, false).await;
    let local = s.session.observe_control(&s.scope).unwrap();
    assert_eq!(local.phase, ControlPhase::Held);
    assert_eq!(
        local.hold_id, None,
        "old formal H1 really completed on the device"
    );
    assert_eq!(local.local_capture_hold.unwrap().through_sequence, newer);
    assert_eq!(
        original.try_begin_output().unwrap_err(),
        OutputBlocked::Held
    );
    s.wire.release_resume.add_permits(1);
    s.command_count(response, 3).await;
    assert_eq!(
        s.wire.observations.load(Ordering::SeqCst),
        1,
        "lost ACK is observed, not replayed"
    );
    let commands = s.wire.controls.lock().unwrap().clone();
    assert_eq!(commands.len(), 3);
    assert!(
        commands.iter().all(|c| c.binding == commands[0].binding
            && c.expected_backend == commands[0].expected_backend)
    );
    assert_eq!(commands[0].command.sequence, 1);
    assert_eq!(commands[1].command.sequence, 2);
    assert_eq!(commands[2].command.sequence, 3);
    assert_eq!(commands[0].command.hold_id, commands[1].command.hold_id);
    assert_ne!(commands[0].command.hold_id, commands[2].command.hold_id);
    assert!(
        matches!(commands[2].command.action,ControlAction::Pause{reason:HoldReason::AcousticCandidate,through_sequence,..} if through_sequence==newer)
    );
    assert_eq!(commands[2].binding.scope, s.scope);
    let held = s.session.observe_control(&s.scope).unwrap();
    assert_eq!(held.phase, ControlPhase::Held);
    assert_eq!(held.hold_id, Some(commands[2].command.hold_id));
    assert_eq!(original.snapshot(2).submitted_source_frames, Some(40));
    assert_eq!(original.generation, generation);
    let (reply, receive) = oneshot::channel();
    capture.send(CaptureCommand::Flush(reply)).await.unwrap();
    assert_eq!(receive.await.unwrap(), newer);
    next_detection(calls)
        .await
        .answer(TurnState::Complete, "继续");
    s.command_count(response, 4).await;
    let running = s.session.observe_control(&s.scope).unwrap();
    assert_eq!(running.phase, ControlPhase::Running);
    assert_eq!(running.local_capture_hold, None);
    let commands = s.wire.controls.lock().unwrap();
    assert_eq!(commands.len(), 4);
    assert_eq!(commands[3].command.hold_id, commands[2].command.hold_id);
    assert_eq!(commands[3].binding, commands[0].binding);
    assert!(matches!(
        commands[3].command.action,
        ControlAction::Resume {
            authorization: ResumeAuthorization {
                kind: ResumeKind::ExplicitContinue,
                ..
            }
        }
    ));
    assert_eq!(original.snapshot(3).submitted_source_frames, Some(40));
}
async fn count(s: &Scene, table: &str) -> i64 {
    s.f.db
        .query_one(Statement::from_string(
            DatabaseBackend::Postgres,
            format!("SELECT count(*) AS n FROM {table}"),
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "n")
        .unwrap()
}

/// Failure-only evidence before shutdown changes candidate states. Never print
/// identities, source text, private grants or raw database errors.
async fn failure_state(
    db: &sea_orm::DatabaseConnection,
    shadow_scan: impl std::fmt::Debug,
) -> String {
    let started = std::time::Instant::now();
    let rows = tokio::time::timeout(Duration::from_secs(1), async {
        let row =
            db
                .query_one(Statement::from_string(
                    DatabaseBackend::Postgres,
                    "SELECT jsonb_build_object(
                'appraisals', (SELECT count(*) FROM appraisal_records),
                'responses', (SELECT count(*) FROM delivery_responses),
                'source_claims', (SELECT coalesce(jsonb_agg(v), '[]'::jsonb) FROM (
                    SELECT origin_mode, count(*) AS count
                    FROM companion_source_claims GROUP BY origin_mode ORDER BY origin_mode) v),
                'rejected_sources', (SELECT count(*) FROM companion_rejected_sources),
                'pending', (SELECT coalesce(jsonb_agg(v), '[]'::jsonb) FROM (
                    SELECT state, retirement_reason, count(*) AS count
                    FROM companion_live_pending GROUP BY state, retirement_reason
                    ORDER BY state, retirement_reason) v),
                'admissions', (SELECT coalesce(jsonb_agg(v), '[]'::jsonb) FROM (
                    SELECT state, retirement_reason, count(*) AS count
                    FROM companion_admissions GROUP BY state, retirement_reason
                    ORDER BY state, retirement_reason) v),
                'output_controls', (SELECT coalesce(jsonb_agg(v), '[]'::jsonb) FROM (
                    SELECT status, last_command_sequence,
                    floor(extract(epoch FROM (deadline_at-clock_timestamp()))*1000) AS remaining_ms,
                    latest_receipt #>> '{receipt,snapshot,phase}' AS receipt_phase
                    FROM output_control_scopes ORDER BY created_at) v),
                'control_commands', (SELECT coalesce(jsonb_agg(v), '[]'::jsonb) FROM (
                    SELECT sequence, status,
                    floor(extract(epoch FROM (deadline_at-clock_timestamp()))*1000) AS remaining_ms,
                    latest_receipt #>> '{receipt,snapshot,phase}' AS receipt_phase
                    FROM output_control_commands ORDER BY created_at, sequence) v),
                'task_db_waits', (SELECT coalesce(jsonb_agg(v), '[]'::jsonb) FROM (
                    SELECT state, wait_event_type, count(*) AS count
                    FROM pg_stat_activity WHERE datname=current_database()
                    GROUP BY state, wait_event_type ORDER BY state, wait_event_type) v)) AS summary"
                        .to_string(),
                ))
                .await?
                .ok_or_else(|| anyhow::anyhow!("missing diagnostic row"))?;
        Ok::<serde_json::Value, anyhow::Error>(row.try_get("", "summary")?)
    })
    .await;
    let rows = match rows {
        Ok(Ok(rows)) => rows.to_string(),
        Ok(Err(_)) => "unavailable".into(),
        Err(_) => "diagnostic deadline exceeded".into(),
    };
    format!(
        "shadow_scan={shadow_scan:?}; diagnostic_wait_ms={} (test_process_monotonic, pool/query combined); rows={rows}",
        started.elapsed().as_millis()
    )
}

async fn seed(state: &alia_server::state::AppState, owner: Uuid) -> Uuid {
    let conversation = state
        .modules
        .conversation
        .get_or_create_active_session("test-device", &owner.to_string())
        .await
        .unwrap();
    let stamps = capture_source_epochs(&state.db, owner).await.unwrap();
    let text = "thank you";
    let source = state
        .modules
        .conversation
        .append_sourced_message(
            owner,
            conversation,
            alia_server::providers::adapter::ChatMessage::new("user", text),
            chrono::Utc::now(),
            stamps.privacy_epoch,
            stamps.relationship_epoch,
        )
        .await
        .unwrap();
    let received = state
        .db
        .query_one(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT source_received_at FROM chat_messages WHERE id=$1",
            [source.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "source_received_at")
        .unwrap();
    let context = state
        .modules
        .context
        .materialize(
            ContextSource {
                owner_id: owner,
                request_id: Uuid::new_v4(),
                channel_id: "test-device".into(),
                conversation_id: Some(conversation),
                source_event_id: Some(source),
                source_received_at: received,
                source_privacy_epoch: stamps.privacy_epoch,
            },
            text,
        )
        .await
        .unwrap();
    state
        .modules
        .expression
        .observe_context_user(&state.modules.context, &context)
        .await
        .unwrap();
    source
}

#[derive(Default)]
struct CompanionFixture {
    paired: Option<Runtime>,
    runtime: Option<alia_server::bootstrap::ServerRuntime>,
    shutdown: Option<alia_server::bootstrap::ShutdownHandle>,
    voice_server: Option<RpcServer>,
    heartbeat: Option<tokio::task::JoinHandle<()>>,
    stop: CancellationToken,
    tts: Option<FixedTts>,
    stage: &'static str,
    verify_revoke: bool,
}
impl CompanionFixture {
    async fn initialize(
        &mut self,
        f: Fixture,
    ) -> (
        Scene,
        alia_server::state::AppState,
        FixedTts,
        String,
        mpsc::Receiver<ModelCall>,
    ) {
        self.stage = "initialize paired runtime";
        Runtime::initialize(&mut self.paired, f, 4096).await;
        let paired = self.paired.as_ref().unwrap();
        let mut s = paired.scene.clone();
        // This case uses the builder-owned Delivery/Companion lifecycle.
        self.stage = "replace paired Delivery owner";
        s.service.shutdown().await.unwrap();
        let mut config: alia_server::config::ServerConfig =
            toml::from_str(include_str!("../../../../config/server.example.toml")).unwrap();
        config.config_dir = paired._directory.0.clone();
        config.auth.server_keypair_path = paired._directory.0.join("server.key");
        config.server.id = "server".into();
        config.server.host = "127.0.0.1".into();
        config.server.port = 0;
        config.server.grpc_port = None;
        config.server.discovery_enabled = false;
        config.server.shutdown_grace_ms = 5000;
        config.channels.clear();
        #[cfg(not(feature = "harness-rig"))]
        {
            config.modules.runner = Some("noop".into());
        }
        config.policies.insights.enabled = false;
        config.plugins.home_assistant.enabled = false;
        config.deployment.easy_turn.enabled = false;
        let tts = FixedTts {
            calls: Arc::new(AtomicUsize::new(0)),
            entered: Arc::new(Semaphore::new(0)),
            release: Arc::new(Semaphore::new(0)),
        };
        self.tts = Some(tts.clone());
        self.stage = "build server runtime";
        let startup = ServerBuilder::new(
            Arc::new(config),
            s.f.db.clone(),
            EventBus::new(64),
            CancellationToken::new(),
        )
        .with_tts(tts.clone())
        .start_build();
        self.shutdown = Some(startup.shutdown_handle());
        self.runtime = Some(startup.wait().await.unwrap());
        let state = self.runtime.as_ref().unwrap().state().clone();
        self.stage = "register paired channel";
        state.channels.register(s.channel.clone()).await.unwrap();
        // The real connection hydrates its bound peer from DeviceBindingService;
        // a configured pin alone cannot replace that runtime identity.
        self.stage = "hydrate paired binding";
        s.channel.binding_client().await.unwrap();
        s.service = state.delivery.clone();
        let stop = self.stop.clone();
        let auth = VoiceIngressAuth::new(state.channels.clone());
        let (model_tx, model_calls) = mpsc::channel(2);
        let voice = VoiceSessionService::new(
            auth,
            Some(Arc::new(ControlledDetector(model_tx))),
            state.voice_input.clone(),
            state.delivery.clone(),
            Duration::from_secs(30),
            stop.clone(),
            state.runtime_tasks.clone(),
        )
        .with_barge_in_enabled(true)
        .with_initiatives(
            state.voice_initiatives.clone(),
            state.modules.context.clone(),
        );
        self.stage = "bind voice listener";
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let shutdown = stop.clone();
        let task = tokio::spawn(async move {
            let incoming = async_stream::stream! {loop {yield listener.accept().await.map(|(stream,_)|stream);}};
            tonic::transport::Server::builder()
                .add_service(VoiceSessionServer::new(voice))
                .serve_with_incoming_shutdown(incoming, shutdown.cancelled())
                .await
                .unwrap();
        });
        self.voice_server = Some(RpcServer {
            stop,
            task: Some(task),
        });
        (s, state, tts, endpoint, model_calls)
    }

    async fn close(mut self) {
        if self.stage != "body complete" {
            eprintln!("Companion fixture cleanup entered at {}", self.stage);
        }
        self.stop.cancel();
        if let Some(tts) = &self.tts {
            tts.release.add_permits(1);
        }
        let scene = self.paired.as_ref().map(|paired| paired.scene.clone());
        let mut failed = Vec::new();
        if let Some(scene) = &scene {
            scene.wire.release_registration.add_permits(8);
            scene.wire.release_resume.add_permits(8);
            if !matches!(
                std::panic::catch_unwind(AssertUnwindSafe(|| scene.session.revoke_all())),
                Ok(Ok(()))
            ) {
                failed.push("revoke playback");
            }
        }
        if let Some(task) = self.heartbeat.take() {
            if task.await.is_err() {
                failed.push("heartbeat join");
            }
        }
        if let Some(runtime) = self.runtime.take() {
            if !matches!(
                AssertUnwindSafe(runtime.shutdown()).catch_unwind().await,
                Ok(Ok(()))
            ) {
                failed.push("server shutdown");
            }
        }
        if let Some(server) = self.voice_server.take() {
            if AssertUnwindSafe(server.close())
                .catch_unwind()
                .await
                .is_err()
            {
                failed.push("voice RPC join");
            }
        }
        if let Some(paired) = self.paired.take() {
            if AssertUnwindSafe(paired.close())
                .catch_unwind()
                .await
                .is_err()
            {
                failed.push("paired cleanup");
            }
        }
        // The existing shutdown owner survives an incomplete waiter; join before SQL teardown.
        if let Some(shutdown) = &self.shutdown {
            if shutdown.wait().await.is_err() {
                failed.push("server cleanup completion");
            }
            assert!(
                shutdown.is_finished(),
                "server owner must finish before database cleanup"
            );
        }
        if self.verify_revoke {
            assert_eq!(scene.unwrap().wire.pushes.load(Ordering::SeqCst), 0);
        }
        assert!(failed.is_empty(), "Companion cleanup failed at {failed:?}");
    }
}

async fn complete_invitation(scenario: Scenario) {
    // Only fixed, identity-free admission diagnostics are enabled. Never
    // inherit a broad RUST_LOG filter that could include requests or grants.
    let _ = tracing_subscriber::fmt()
        .with_env_filter("off,alia_server::modules::companion::runner=debug,alia_server::modules::companion::service=warn")
        .without_time()
        .with_ansi(false)
        .with_test_writer()
        .try_init();
    let revoke_during_tts = scenario == Scenario::Revoke;
    with_db_context(CompanionFixture::default(), move |f, owner| Box::pin(async move {
        let (mut s, state, tts, endpoint, mut model_calls) = owner.initialize(f).await;
        let stop = owner.stop.clone();
        owner.stage="connect voice client";
        let result=AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(25),async {
            let (tx,rx)=mpsc::channel(8);
            let boot=Uuid::new_v4();
            tx.send(voice::DeviceFrame{payload:Some(device_frame::Payload::Open(voice::OpenSession{
                dialogue_tasks:false,
                live: false,
                protocol_version:VOICE_CONTRACT_VERSION,device_boot_id:boot.to_string(),channel_id:"test-device".into(),software_hold:true,max_hold_ms:MAX_HOLD_MS,initiative_admission:true,initiative_capture_gate_version:INITIATIVE_CAPTURE_GATE_VERSION,
            }))}).await.unwrap();
            let key=ed25519_dalek::SigningKey::from_bytes(&[19;32]);
            let subject=alia_transport::embedded_device_auth_subject("companion-paired-device",key.verifying_key().as_bytes());
            let token=alia_transport::mint_auth_token(&key,&subject,alia_transport::EMBEDDED_INGRESS_SCOPE,Duration::from_secs(60)).unwrap();
            let mut request=Request::new(ReceiverStream::new(rx));
            request.metadata_mut().insert("authorization",format!("Bearer {token}").parse().unwrap());
            request.metadata_mut().insert("x-alia-channel-id", "test-device".parse().unwrap());
            let mut client=VoiceSessionClient::connect(endpoint).await.unwrap();
            owner.stage="open voice stream";
            let mut events=client.stream(request).await.unwrap().into_inner();
            owner.stage="receive Ready";
            let ready=events.message().await.unwrap().unwrap();
            assert!(matches!(ready.payload,Some(session_event::Payload::Ready(ref v)) if v.initiative_capture_gate_version==1));
            s.scope=VoiceScope{session_id:ready.session_id.parse().unwrap(),device_boot_id:boot,generation_epoch:ready.generation_epoch};
            s.capture=CaptureControlBarrier::default();
            s.session.activate_with_capture(&s.scope,s.capture.clone(),MAX_HOLD_MS).unwrap();
            let capture=s.capture.clone();let session=s.session.clone();let shutdown=stop.clone();
            let (capture_tx,mut capture_rx)=mpsc::channel(2);
            owner.heartbeat=Some(tokio::spawn(async move {
                let mut sequence=0;let mut tick=tokio::time::interval(Duration::from_millis(100));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut withheld:Option<(voice::DeviceFrame,u64)>=None;
                loop {
                    let command=tokio::select! { biased;
                        _=shutdown.cancelled()=>break,
                        command=capture_rx.recv()=>match command {Some(command)=>Some(command),None=>break},
                        _=tick.tick(),if withheld.is_none()=>None,
                    };
                    let (speech_active,upload,reply)=match command {
                        Some(CaptureCommand::Flush(reply))=>{
                            let (frame,n)=withheld.take().expect("original local frame must be retained");
                            if tokio::select! { biased; _=shutdown.cancelled()=>true, result=tx.send(frame)=>result.is_err() } {break;}
                            let _=reply.send(n);continue;
                        },
                        Some(CaptureCommand::Speech{upload,reply})=>(true,upload,Some(reply)),
                        None=>(false,true,None),
                    };
                    assert!(withheld.is_none(),"capture may not skip its original queued frame");
                    let frame=voice::DeviceFrame{payload:Some(device_frame::Payload::Audio(voice::CaptureFrame{
                        sequence,sample_offset:sequence*1600,pcm_s16le:vec![0;3200],speech_active,
                    }))};
                    if session.accept_capture(&capture,sequence,speech_active,||Ok(())).is_err(){break;}
                    if upload { if tokio::select! { biased; _=shutdown.cancelled()=>true, result=tx.send(frame)=>result.is_err() } {break;} }
                    else {withheld=Some((frame,sequence));}
                    if let Some(reply)=reply {let _=reply.send(sequence);}
                    sequence+=1;
                }
            }));
            owner.stage="enable companion policy";
            let policy=state.modules.companion.policy(s.f.user).await.unwrap();
            assert_eq!(policy.policy.mode,CompanionMode::Shadow);
            state.modules.companion.replace_policy(s.f.user,policy.revision,CompanionPolicy{mode:CompanionMode::Enabled,..policy.policy}).await.unwrap();
            owner.stage="seed source and appraisal";
            let source=seed(&state,s.f.user).await;
            owner.stage="receive InitiativeAdmitted";
            let event=events.message().await.unwrap().unwrap();
            let admission=match event.payload {Some(session_event::Payload::InitiativeAdmitted(v))=>v,other=>panic!("expected initiative: {other:?}")};
            s.scope.generation_epoch=event.generation_epoch;
            s.session.admit_initiative_event(&s.scope,InitiativeCapture{initiative_id:admission.initiative_id.parse().unwrap(),request_id:admission.request_id.parse().unwrap(),through_sequence:admission.through_sequence},admission.context_id.parse().unwrap()).unwrap();
            owner.stage="enter original TTS";
            signal(&tts.entered).await;
            owner.stage="verify original admission";
            assert_eq!(count(&s,"companion_admissions").await,1);
            assert_eq!(count(&s,"delivery_responses").await,1);
            assert_eq!(s.wire.registrations.lock().unwrap().len(),1);
            let row=s.f.db.query_one(Statement::from_string(DatabaseBackend::Postgres,"SELECT response_id,request_id,source_event_id,context_id FROM delivery_responses".to_string())).await.unwrap().unwrap();
            let response_id:Uuid=row.try_get("","response_id").unwrap();
            assert_eq!(row.try_get::<Uuid>("","source_event_id").unwrap(),source);
            assert_eq!(row.try_get::<Uuid>("","request_id").unwrap().to_string(),admission.request_id);
            let registered=s.wire.registrations.lock().unwrap()[0].clone();
            assert_eq!(registered.binding.scope,s.scope);
            assert_eq!(registered.binding.response_id,response_id);
            assert_eq!(registered.binding.context_id,row.try_get::<Uuid>("","context_id").unwrap());
            assert_eq!(registered.binding.context_id.to_string(),admission.context_id);
            assert_eq!(registered.binding.initiative_capture.unwrap().through_sequence,admission.through_sequence);
            if revoke_during_tts {
                owner.stage="revoke original source";
                state.modules.context.clear_relationship(s.f.user,Uuid::new_v4(),0).await.unwrap();
            }
            tts.release.add_permits(1);
            if revoke_during_tts {
                owner.stage="observe retired admission";
                eventually(||async {
                    let row=s.f.db.query_one(Statement::from_string(DatabaseBackend::Postgres,"SELECT state FROM companion_admissions".to_string())).await.unwrap().unwrap();
                    row.try_get::<String>("","state").unwrap()=="retired"
                }).await;
                assert_eq!(s.wire.pushes.load(Ordering::SeqCst),0);
                assert_eq!(count(&s,"companion_admissions").await,1,"erasure cannot refund charge");
            } else {
                owner.stage="accept original media end";
                eventually(||async {s.submission().is_some_and(|v|v.snapshot(1).end_accepted)}).await;
                if scenario == Scenario::ResumeRace {
                    owner.stage="complete H1 to H2 handoff";
                    let response=s.service.get_response(s.f.user,response_id).await.unwrap();
                    resume_race(&s,&response,&capture_tx,&mut model_calls,&state.runtime_tasks).await;
                    assert_eq!(s.drain(),vec![17;120],"resume must keep exactly the original unsubmitted suffix");
                } else {
                    assert!(model_calls.try_recv().is_err(),"silent invitation cannot invoke turn inference");
                    assert_eq!(s.drain(),vec![17;160]);
                }
                owner.stage="observe original submission";
                eventually(||async {
                    let records=s.service.list_deliveries(s.f.user,response_id).await.unwrap();
                    records.len()==1 && records[0].status==DeliveryStatus::Submitted
                }).await;
                let records=s.service.list_deliveries(s.f.user,response_id).await.unwrap();
                submitted(&records[0],160);
                assert_eq!(count(&s,"chat_messages").await,2);
                let linked=s.f.db.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                    "SELECT count(*) AS linked FROM companion_admissions a
                     JOIN delivery_responses r ON r.request_id=a.initiative_request_id AND r.user_id=a.owner_id
                         AND r.output_key=a.output_key AND r.conversation_id=a.conversation_id
                     JOIN chat_messages u ON u.id=r.source_event_id AND u.role='user' AND u.session_id=a.conversation_id
                     JOIN chat_messages m ON m.id=r.assistant_message_id AND m.role='assistant' AND m.session_id=a.conversation_id
                     JOIN deliveries d ON d.response_id=r.response_id
                     WHERE a.owner_id=$1 AND u.id=$2 AND r.response_id=$3 AND d.submitted_frames=160",
                    [s.f.user.into(),source.into(),response_id.into()])).await.unwrap().unwrap();
                assert_eq!(linked.try_get::<i64>("","linked").unwrap(),1);
                assert_eq!(s.wire.pushes.load(Ordering::SeqCst),1);
                assert_eq!(s.device.submissions.lock().unwrap().len(),1);
            }
            owner.stage="verify completed output";
            assert_eq!(tts.calls.load(Ordering::SeqCst),1);
            assert_eq!(count(&s,"delivery_responses").await,1,"H2 must retain the sole original Response");
            assert_eq!(count(&s,"companion_admissions").await,1,"control recovery cannot charge another initiative");
            assert_eq!(count(&s,"execution_effects").await,0);
        })).catch_unwind().await;
        let failure_diagnostic = if !matches!(&result, Ok(Ok(()))) {
            let diagnostic = failure_state(&s.f.db, state.modules.companion.scan_progress()).await;
            eprintln!("complete companion path failed before cleanup at {}; {diagnostic}", owner.stage);
            Some(diagnostic)
        } else {
            None
        };
        owner.verify_revoke = revoke_during_tts;
        match result {
            Ok(Ok(())) => owner.stage = "body complete",
            Ok(Err(_)) => panic!("complete companion path exceeded 25 seconds at {}; {}", owner.stage, failure_diagnostic.unwrap()),
            Err(error) => std::panic::resume_unwind(error),
        }
    }), CompanionFixture::close).await;
}
#[tokio::test]
async fn scanner_commits_one_fixed_invitation_through_real_voice_and_paired_playback() {
    complete_invitation(Scenario::Complete).await;
}
#[tokio::test]
async fn source_erasure_during_original_tts_prevents_first_media_and_preserves_charge() {
    complete_invitation(Scenario::Revoke).await;
}

#[tokio::test]
async fn applied_resume_lost_ack_and_new_local_speech_handoff_to_h2_on_original_output() {
    complete_invitation(Scenario::ResumeRace).await;
}

#[tokio::test]
async fn failure_diagnostic_reports_live_claims_without_private_values() {
    with_db(|f| async move {
        let source = Uuid::new_v4();
        let appraisal = Uuid::new_v4();
        let generator = "private-diagnostic-generator";
        f.db.execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO companion_source_claims(owner_id,source_event_id,kind,generator_version,origin_mode,policy_revision) VALUES($1,$2,'follow_up_invitation',$3,'enabled',1)",
            vec![f.user.into(), source.into(), generator.into()],
        )).await.unwrap();
        f.db.execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO companion_rejected_sources(owner_id,appraisal_id) VALUES($1,$2)",
            vec![f.user.into(), appraisal.into()],
        )).await.unwrap();
        let companion = alia_server::modules::companion::CompanionService::new(
            f.db.clone(),
            alia_server::modules::interaction::initiative::VoiceInitiativeHandle::default(),
            CancellationToken::new(),
        );
        let progress = companion.scan_progress();
        assert_eq!((progress.batches_started, progress.batches_completed), (0, 0));
        let summary = failure_state(&f.db, progress).await;
        assert!(summary.starts_with("shadow_scan="));
        let rows: serde_json::Value =
            serde_json::from_str(summary.split_once("; rows=").unwrap().1).unwrap();
        assert_eq!(rows["source_claims"], json!([{"origin_mode":"enabled","count":1}]));
        assert_eq!(rows["rejected_sources"], 1);
        assert_eq!(rows["output_controls"], json!([]));
        assert_eq!(rows["control_commands"], json!([]));
        for private in [f.user.to_string(), source.to_string(), appraisal.to_string(), generator.into()] {
            assert!(!summary.contains(&private), "diagnostic leaked a private value");
        }

        f.db.execute_unprepared("ALTER TABLE companion_source_claims RENAME COLUMN origin_mode TO private_missing_origin_mode")
            .await.unwrap();
        let unavailable = failure_state(&f.db, companion.scan_progress()).await;
        assert_eq!(unavailable.split_once("; rows=").unwrap().1, "unavailable");
    }).await;
}

async fn injected_outer_failure(timeout: bool) {
    let evidence = Arc::new(Mutex::new(None));
    let owners_cleaned_before_database = Arc::new(AtomicBool::new(false));
    let cleanup_verified = owners_cleaned_before_database.clone();
    let observed = evidence.clone();
    let before_database_cleanup = evidence.clone();
    let (heartbeat_gone, mut heartbeat_exit) = oneshot::channel();
    let result = AssertUnwindSafe(with_db_context(
        CompanionFixture::default(),
        move |f, owner| {
            Box::pin(async move {
                let (scene, state, _, endpoint, _) = owner.initialize(f).await;
                let directory = owner.paired.as_ref().unwrap()._directory.0.clone();
                let shutdown = owner.shutdown.as_ref().unwrap().clone();
                *observed.lock().unwrap() = Some((scene, state, shutdown, directory, endpoint));
                let stop = owner.stop.clone();
                let (entered, entry) = oneshot::channel();
                owner.heartbeat = Some(tokio::spawn(async move {
                    let _exit = HeartbeatExit(Some(heartbeat_gone));
                    entered.send(()).unwrap();
                    if !timeout {
                        panic!("injected heartbeat failure");
                    }
                    stop.cancelled().await;
                }));
                entry.await.unwrap();
                owner.stage = "injected setup boundary before inner timer";
                if timeout {
                    // Real runtime/database timers must not be advanced by a test clock.
                    std::future::pending::<()>().await;
                } else {
                    panic!("injected primary failure");
                }
            })
        },
        move |owner| async move {
            let cleanup = AssertUnwindSafe(owner.close()).catch_unwind().await;
            let (scene, state, shutdown, directory, _) = before_database_cleanup
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .clone();
            assert!(shutdown.is_finished());
            assert_eq!(state.runtime_tasks.active(), 0);
            assert!(!state.delivery.shutdown_pending());
            assert!(!scene.service.shutdown_pending());
            assert!(!scene.session.is_active());
            assert!(!directory.exists());
            assert!(
                scene.f.db.execute_unprepared("SELECT 1").await.is_ok(),
                "owners must finish while the database is still open"
            );
            cleanup_verified.store(true, Ordering::SeqCst);
            if let Err(error) = cleanup {
                std::panic::resume_unwind(error);
            }
        },
    ))
    .catch_unwind()
    .await;
    let error = result.expect_err("injected boundary must remain a test failure");
    let text = error
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| error.downcast_ref::<&str>().copied())
        .unwrap();
    assert_eq!(
        text,
        if timeout {
            "Delivery test exceeded 45s"
        } else {
            "injected primary failure"
        }
    );
    assert!(
        owners_cleaned_before_database.load(Ordering::SeqCst),
        "cleanup assertions must not be masked by the expected body failure"
    );
    assert!(
        heartbeat_exit.try_recv().is_ok(),
        "heartbeat must actually exit"
    );
    let (scene, state, shutdown, directory, endpoint) = evidence.lock().unwrap().take().unwrap();
    assert!(shutdown.is_finished());
    assert!(shutdown.failures().is_empty());
    assert_eq!(state.runtime_tasks.active(), 0);
    assert!(!state.delivery.shutdown_pending());
    assert!(!scene.service.shutdown_pending());
    assert!(!scene.session.is_active());
    assert!(!directory.exists());
    let address = endpoint.strip_prefix("http://").unwrap();
    let _listener = tokio::net::TcpListener::bind(address).await.unwrap();
    assert!(
        scene.f.db.execute_unprepared("SELECT 1").await.is_err(),
        "work pool must be closed after owner cleanup"
    );
}
struct HeartbeatExit(Option<oneshot::Sender<()>>);
impl Drop for HeartbeatExit {
    fn drop(&mut self) {
        if let Some(exit) = self.0.take() {
            let _ = exit.send(());
        }
    }
}

#[tokio::test]
async fn outer_45_second_timeout_joins_real_owners_before_database_cleanup() {
    injected_outer_failure(true).await;
}

#[tokio::test]
async fn heartbeat_cleanup_failure_preserves_primary_and_joins_other_owners() {
    injected_outer_failure(false).await;
}
