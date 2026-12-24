//! Real server Delivery owner and Embedded PlaybackService over loopback gRPC.
//! Only the bounded native queue is simulated. No Presented or acoustic claim.
#![cfg(feature = "channel-embedded")]
use alia_server::modules::delivery::transport::{
    AudioFormat, AudioPayload, AudioSource, DeliveryTarget, DeliveryTransport,
};
mod delivery_support;
use alia_core::{delivery::*, output_control::*, playback_control::*};
use alia_embedded::{
    binding::BindingManager,
    grpc::PlaybackService,
    module::{
        lifecycle::ModuleLifecycle as DeviceLifecycle,
        playback_session::{
            AudioSubmission, CaptureControlBarrier, OutputBlocked, PlaybackControl, PlaybackSession,
        },
        traits::AudioPlaybackBackend,
    },
    storage::EmbeddedStore,
};
use alia_proto::playback::{
    self as proto,
    playback_server::{Playback, PlaybackServer},
};
use alia_server::{
    channels::{
        adapter::*,
        embedded::{EmbeddedChannel, EmbeddedChannelConfig, EmbeddedRuntimeDependencies},
    },
    event::EventBus,
    modules::delivery::audio::ResponseAudioBudget,
    modules::{
        delivery::{AudioDelivery, DeliveryService, OutputProducer, types::*},
        embodiment::sensors::SensorRegistry,
        platform::lifecycle::ModuleLifecycle as ServerLifecycle,
    },
};
use delivery_support::{Fixture, with_db, with_db_context};
use futures::FutureExt;
use sea_orm::ConnectionTrait;
use serde_json::json;
use std::{
    collections::HashMap,
    future::Future,
    panic::AssertUnwindSafe,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status};
use uuid::Uuid;

struct Device {
    state: Mutex<(u64, Vec<i16>)>,
    control: Mutex<Option<Arc<PlaybackControl>>>,
    backend: alia_core::delivery::SubmissionBackend,
    changed: Condvar,
    capacity: usize,
    submissions: Mutex<HashMap<PlaybackIdentity, Arc<AudioSubmission>>>,
    queued: Mutex<Vec<(PlaybackIdentity, Vec<i16>)>>,
    blocked: AtomicUsize,
    blocked_event: tokio::sync::Semaphore,
    ended_event: tokio::sync::Semaphore,
    hold_end: AtomicBool,
    end_entered: AtomicBool,
}
#[tonic::async_trait]
impl DeviceLifecycle for Device {
    fn name(&self) -> &'static str {
        "test-playback"
    }
}
impl AudioPlaybackBackend for Device {
    fn playback_control(
        &self,
        scope: &VoiceScope,
        generation: u64,
    ) -> anyhow::Result<Arc<PlaybackControl>> {
        anyhow::ensure!(self.is_playback_current(generation), "native owner gone");
        let mut control = self.control.lock().unwrap();
        if let Some(control) = control.as_ref() {
            anyhow::ensure!(
                control.scope == *scope && control.generation == generation,
                "scope changed"
            );
            return Ok(control.clone());
        }
        let created = PlaybackControl::new(*scope, generation, self.backend.clone())?;
        *control = Some(created.clone());
        Ok(created)
    }
    fn apply_playback_control(
        &self,
        control: &Arc<PlaybackControl>,
        command: &ControlCommand,
    ) -> anyhow::Result<ControlReceipt> {
        anyhow::ensure!(
            self.is_playback_current(control.generation),
            "native owner gone"
        );
        let receipt = control.apply(command);
        self.changed.notify_all();
        Ok(receipt)
    }
    fn open_submission(
        &self,
        identity: PlaybackIdentity,
        rate: u32,
        generation: u64,
    ) -> anyhow::Result<Arc<AudioSubmission>> {
        let control = self.playback_control(&identity.scope, generation)?;
        let submission = AudioSubmission::with_control(
            identity,
            generation,
            rate,
            self.backend.clone(),
            Some(control),
        )?;
        self.submissions
            .lock()
            .unwrap()
            .insert(identity, submission.clone());
        Ok(submission)
    }
    fn submit_audio(
        &self,
        submission: &Arc<AudioSubmission>,
        offset: u64,
        pcm: &[i16],
    ) -> anyhow::Result<bool> {
        let mut state = self.state.lock().unwrap();
        while state.0 == submission.generation
            && submission.is_live()
            && state.1.len() >= self.capacity
        {
            self.blocked.fetch_add(1, Ordering::SeqCst);
            self.blocked_event.add_permits(1);
            state = self.changed.wait(state).unwrap();
            self.blocked.fetch_sub(1, Ordering::SeqCst);
        }
        if state.0 != submission.generation || !submission.is_live() {
            return Ok(false);
        }
        submission.accept(offset, pcm.len() as u64)?;
        self.queued
            .lock()
            .unwrap()
            .push((submission.identity, pcm.to_vec()));
        state.1.extend_from_slice(pcm);
        Ok(true)
    }
    fn end_submission(
        &self,
        submission: &Arc<AudioSubmission>,
        total: u64,
    ) -> anyhow::Result<bool> {
        let accepted = submission.accept_end(total)?;
        self.end_entered.store(true, Ordering::Release);
        self.ended_event.add_permits(1);
        let mut state = self.state.lock().unwrap();
        while self.hold_end.load(Ordering::Acquire) {
            state = self.changed.wait(state).unwrap();
        }
        Ok(accepted)
    }
    fn cancel_submission(
        &self,
        submission: &Arc<AudioSubmission>,
        reason: &str,
    ) -> anyhow::Result<bool> {
        let mut state = self.state.lock().unwrap();
        if state.0 != submission.generation {
            return Ok(false);
        }
        self.hold_end.store(false, Ordering::Release);
        submission.terminate(ObservationEnd::Cancelled {
            reason: reason.into(),
        });
        let mut queued = self.queued.lock().unwrap();
        queued.retain(|(identity, _)| *identity != submission.identity);
        state.1 = queued
            .iter()
            .flat_map(|(_, pcm)| pcm.iter().copied())
            .collect();
        self.changed.notify_all();
        Ok(true)
    }

    fn is_available(&self) -> bool {
        true
    }
    fn begin_scoped_playback(&self) -> anyhow::Result<u64> {
        let mut state = self.state.lock().unwrap();
        state.0 += 1;
        if let Some(control) = self.control.lock().unwrap().take() {
            control.retire(RetiredReason::Cancelled);
        }
        state.1.clear();
        self.queued.lock().unwrap().clear();
        self.changed.notify_all();
        Ok(state.0)
    }

    fn stop_if_current(&self, generation: u64) -> anyhow::Result<bool> {
        let mut state = self.state.lock().unwrap();
        if state.0 != generation {
            return Ok(false);
        }
        state.0 += 1;
        if let Some(control) = self.control.lock().unwrap().take() {
            control.retire(RetiredReason::Cancelled);
        }
        state.1.clear();
        self.queued.lock().unwrap().clear();
        self.changed.notify_all();
        Ok(true)
    }
    fn is_playback_current(&self, generation: u64) -> bool {
        self.state.lock().unwrap().0 == generation
    }
}

impl Device {
    /// Explicit simulated callback submission, never a sleep-based completion.
    fn submit_frames(&self, id: &str, frames: usize) {
        let mut state = self.state.lock().unwrap();
        let mut queued = self.queued.lock().unwrap();
        let submission = self
            .submissions
            .lock()
            .unwrap()
            .values()
            .find(|s| s.identity.playback_id.to_string() == id)
            .unwrap()
            .clone();
        let write = submission
            .try_begin_output()
            .expect("simulated callback must respect the original gate");
        let mut remaining = frames;
        for (identity, pcm) in queued.iter_mut() {
            if identity.playback_id.to_string() == id {
                let count = remaining.min(pcm.len());
                pcm.drain(..count);
                remaining -= count;
            }
        }
        assert_eq!(remaining, 0);
        state.1 = queued
            .iter()
            .flat_map(|(_, pcm)| pcm.iter().copied())
            .collect();
        write.finish(frames as u64);
        self.changed.notify_all();
    }
}

/// Faults happen after the production service has executed the authenticated
/// command. The proxy never constructs a receipt or executes native state.
struct Wire {
    inner: PlaybackService,
    lose_control_ack: AtomicBool,
    hold_registration: AtomicBool,
    registered: Semaphore,
    release_registration: Semaphore,
    hold_resume_ack: AtomicBool,
    resume_applied: Semaphore,
    release_resume: Semaphore,
    controls: Mutex<Vec<BoundControlCommand>>,
    hold_observation: AtomicBool,
    observation_ready: Semaphore,
    release_observation: Semaphore,
    observations: AtomicUsize,
    last_observed_control: AtomicU64,
    last_observe_status: AtomicI64,
    pushes: AtomicUsize,
    registrations: Mutex<Vec<OutputRegistration>>,
}
#[derive(Clone)]
struct Proxy(Arc<Wire>);
#[tonic::async_trait]
impl Playback for Proxy {
    type PushStream = <PlaybackService as Playback>::PushStream;
    async fn retire_output(
        &self,
        request: Request<proto::RetireOutputRequest>,
    ) -> std::result::Result<Response<proto::RetireOutputReceipt>, Status> {
        self.0.inner.retire_output(request).await
    }
    async fn register_output(
        &self,
        request: Request<proto::RegisterOutputRequest>,
    ) -> std::result::Result<Response<proto::RegisterOutputReceipt>, Status> {
        let result = self.0.inner.register_output(request).await?;
        self.0
            .registrations
            .lock()
            .unwrap()
            .push(alia_proto::output_control::decode_registration(result.get_ref()).unwrap());
        if self.0.hold_registration.swap(false, Ordering::SeqCst) {
            self.0.registered.add_permits(1);
            self.0
                .release_registration
                .acquire()
                .await
                .unwrap()
                .forget();
        }
        Ok(result)
    }
    async fn control(
        &self,
        request: Request<proto::ControlRequest>,
    ) -> std::result::Result<Response<proto::ControlResponse>, Status> {
        let command =
            alia_proto::output_control::decode_control_request(request.get_ref()).unwrap();
        self.0.controls.lock().unwrap().push(command.clone());
        let result = self.0.inner.control(request).await?;
        if matches!(command.command.action, ControlAction::Resume { .. })
            && self.0.hold_resume_ack.swap(false, Ordering::SeqCst)
        {
            let receipt =
                alia_proto::output_control::decode_control_receipt(result.get_ref(), &command)
                    .unwrap();
            assert_eq!(receipt.receipt.outcome, CommandOutcome::Applied);
            self.0.resume_applied.add_permits(1);
            self.0.release_resume.acquire().await.unwrap().forget();
            // Delivery must Observe the original command after this lost ACK.
            return Err(Status::unavailable("injected loss after applied Resume"));
        }
        if self.0.lose_control_ack.swap(false, Ordering::SeqCst) {
            return Err(Status::unavailable(
                "injected loss after native command execution",
            ));
        }
        Ok(result)
    }
    async fn observe_control(
        &self,
        request: Request<proto::ControlRequest>,
    ) -> std::result::Result<Response<proto::ControlResponse>, Status> {
        self.0.observations.fetch_add(1, Ordering::SeqCst);
        if let Some(command) = request
            .get_ref()
            .command
            .as_ref()
            .and_then(|bound| bound.command.as_ref())
        {
            let action = match &command.action {
                Some(proto::control_command::Action::Pause(_)) => 1,
                Some(proto::control_command::Action::Resume(_)) => 2,
                Some(proto::control_command::Action::ConfirmExplicitWait(_)) => 3,
                None => 0,
            };
            self.0.last_observed_control.store(
                command
                    .sequence
                    .checked_mul(4)
                    .and_then(|n| n.checked_add(action))
                    .unwrap_or(u64::MAX),
                Ordering::SeqCst,
            );
        }
        self.0.last_observe_status.store(-1, Ordering::SeqCst);
        let result = self.0.inner.observe_control(request).await;
        if self.0.hold_observation.swap(false, Ordering::SeqCst) {
            assert!(result.is_ok());
            self.0.observation_ready.add_permits(1);
            self.0.release_observation.acquire().await.unwrap().forget();
        }
        self.0.last_observe_status.store(
            result
                .as_ref()
                .map_or_else(|error| error.code() as i64, |_| 0),
            Ordering::SeqCst,
        );
        result
    }
    async fn push(
        &self,
        request: Request<tonic::Streaming<proto::PlaybackFrame>>,
    ) -> std::result::Result<Response<Self::PushStream>, Status> {
        self.0.pushes.fetch_add(1, Ordering::SeqCst);
        self.0.inner.push(request).await
    }
    async fn fence(
        &self,
        request: Request<proto::FenceRequest>,
    ) -> std::result::Result<Response<proto::FenceReceipt>, Status> {
        self.0.inner.fence(request).await
    }
}
struct Directory(PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct RpcServer {
    stop: CancellationToken,
    task: Option<tokio::task::JoinHandle<()>>,
}
impl Drop for RpcServer {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}
impl RpcServer {
    async fn close(mut self) {
        self.stop.cancel();
        let result =
            tokio::time::timeout(Duration::from_secs(3), self.task.as_mut().unwrap()).await;
        if result.is_err() {
            let task = self.task.as_mut().unwrap();
            task.abort();
            let _ = task.await;
        }
        self.task.take();
        result.unwrap().unwrap();
    }
}
#[derive(Clone)]
struct Scene {
    f: Fixture,
    service: Arc<DeliveryService>,
    channel: Arc<EmbeddedChannel>,
    session: Arc<PlaybackSession>,
    device: Arc<Device>,
    volume: alia_embedded::module::volume::AudioVolumeState,
    wire: Arc<Wire>,
    scope: VoiceScope,
    capture: CaptureControlBarrier,
}
struct Runtime {
    scene: Scene,
    binding: Arc<BindingManager>,
    server: RpcServer,
    _directory: Directory,
}
impl Runtime {
    async fn initialize(slot: &mut Option<Self>, f: Fixture, capacity: usize) {
        Self::initialize_for(
            slot,
            f,
            capacity,
            "test-device",
            "companion-paired-device",
            ed25519_dalek::SigningKey::from_bytes(&[19; 32]).verifying_key(),
        )
        .await;
    }

    async fn initialize_for(
        slot: &mut Option<Self>,
        f: Fixture,
        capacity: usize,
        channel_id: &str,
        device_id: &str,
        device_key: ed25519_dalek::VerifyingKey,
    ) {
        let directory =
            Directory(std::env::temp_dir().join(format!("alia-duplex-pair-{}", Uuid::new_v4())));
        std::fs::create_dir(&directory.0).unwrap();
        let key_path = directory.0.join("server.key");
        let keypair = alia_server::auth::ensure_server_keypair(&key_path).unwrap();
        let store = EmbeddedStore::open(directory.0.join("device.sqlite"))
            .await
            .unwrap();
        let binding = Arc::new(BindingManager::new(store, 3, 60));
        let issued = alia_transport::current_unix_timestamp().unwrap();
        let public = keypair.public_key_bytes();
        binding
            .authorize_next_binding(public.as_slice().try_into().unwrap())
            .await
            .unwrap();
        let payload = alia_transport::bind_payload(
            "server",
            "server",
            "http://localhost:1234",
            &public,
            issued,
        );
        binding
            .bind(
                "server",
                "server",
                "http://localhost:1234",
                &public,
                &alia_transport::sign_payload(keypair.signing_key(), &payload),
                issued,
            )
            .await
            .unwrap();
        let device = Arc::new(Device {
            state: Mutex::new((0, Vec::new())),
            control: Mutex::new(None),
            backend: SubmissionBackend {
                instance_id: Uuid::new_v4(),
                boundary: SubmissionBoundary::CpalCallbackBuffer,
                output_sample_rate_hz: 16000,
                output_channels: 1,
            },
            changed: Condvar::new(),
            capacity,
            submissions: Mutex::new(HashMap::new()),
            queued: Mutex::new(Vec::new()),
            blocked: AtomicUsize::new(0),
            blocked_event: Semaphore::new(0),
            ended_event: Semaphore::new(0),
            hold_end: AtomicBool::new(false),
            end_entered: AtomicBool::new(false),
        });
        let session = Arc::new(PlaybackSession::new(device.clone()));
        let scope = VoiceScope {
            device_boot_id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            generation_epoch: 1,
        };
        let capture = CaptureControlBarrier::default();
        session
            .accept_capture(&capture, 0, true, || Ok(()))
            .unwrap();
        session
            .activate_with_capture(&scope, capture.clone(), MAX_HOLD_MS)
            .unwrap();
        let revoked = session.clone();
        binding
            .install_output_revocation(Arc::new(move || revoked.revoke_all().unwrap()))
            .unwrap();
        let volume = alia_embedded::module::volume::AudioVolumeState::new(Default::default());
        let wire = Arc::new(Wire {
            inner: PlaybackService::new(session.clone(), binding.clone(), volume.clone()),
            lose_control_ack: AtomicBool::new(false),
            hold_registration: AtomicBool::new(false),
            registered: Semaphore::new(0),
            release_registration: Semaphore::new(0),
            hold_resume_ack: AtomicBool::new(false),
            resume_applied: Semaphore::new(0),
            release_resume: Semaphore::new(0),
            controls: Mutex::new(Vec::new()),
            hold_observation: AtomicBool::new(false),
            observation_ready: Semaphore::new(0),
            release_observation: Semaphore::new(0),
            observations: AtomicUsize::new(0),
            last_observed_control: AtomicU64::new(0),
            last_observe_status: AtomicI64::new(-1),
            pushes: AtomicUsize::new(0),
            registrations: Mutex::new(Vec::new()),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let stop = CancellationToken::new();
        let shutdown = stop.clone();
        let proxy = Proxy(wire.clone());
        let binding_service =
            companion::binding_service(binding.clone(), &directory.0, device_id, device_key);
        let server = tokio::spawn(async move {
            let incoming = async_stream::stream! { loop { yield listener.accept().await.map(|(stream, _)| stream); } };
            tonic::transport::Server::builder()
                .add_service(PlaybackServer::new(proxy))
                .add_service(
                    alia_proto::binding::device_binding_server::DeviceBindingServer::new(
                        binding_service,
                    ),
                )
                .serve_with_incoming_shutdown(incoming, shutdown.cancelled())
                .await
                .unwrap();
        });
        // This guard exists before fallible channel initialization so a setup
        // panic cannot detach a live test listener.
        let server = RpcServer {
            stop,
            task: Some(server),
        };
        let mut config: alia_server::config::ServerConfig =
            toml::from_str(include_str!("../../../config/server.example.toml")).unwrap();
        config.server.id = "server".into();
        config.auth.server_keypair_path = key_path;
        let events = EventBus::new(16);
        let channel = EmbeddedChannel::new(
            EmbeddedChannelConfig {
                id: channel_id.into(),
                owner_user_id: Some(f.user),
                expected_device_id: Some(device_id.into()),
                expected_device_public_key: Some(base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    device_key.as_bytes(),
                )),
                approved_animations: vec![],
                endpoint,
                discovery_service_name: "_alia-paired-test._tcp".into(),
                discovery_timeout_sec: 1,
                reconnect_interval_sec: 1,
                reconnect_max_backoff_sec: 1,
                grpc_timeout_sec: 30,
            },
            events,
        )
        .with_runtime(EmbeddedRuntimeDependencies {
            db: f.db.clone(),
            sensors: Arc::new(SensorRegistry::new(Default::default())),
            server: config.server,
            server_keypair_path: config.auth.server_keypair_path,
        });
        let service = DeliveryService::new(f.repo(), &CancellationToken::new());
        *slot = Some(Self {
            binding,
            scene: Scene {
                f,
                service,
                channel: Arc::new(channel),
                session,
                device,
                volume,
                wire,
                scope,
                capture,
            },
            server,
            _directory: directory,
        });
        // Retain partial initialization before channel/database awaits can cancel.
        let runtime = slot.as_mut().unwrap();
        Arc::get_mut(&mut runtime.scene.channel)
            .unwrap()
            .init()
            .await
            .unwrap();
        runtime.scene.service.start().await.unwrap();
    }
    async fn close(self) {
        self.scene.wire.release_registration.add_permits(8);
        self.scene.wire.release_resume.add_permits(8);
        self.scene.wire.release_observation.add_permits(8);
        // Attempt every owner before reporting failure; a failed join is not cleanup.
        let revoke = std::panic::catch_unwind(AssertUnwindSafe(|| self.scene.session.revoke_all()));
        let delivery = AssertUnwindSafe(self.scene.service.shutdown())
            .catch_unwind()
            .await;
        if let Ok(Err(error)) = &delivery {
            eprintln!("paired Delivery shutdown error: {error:#}");
        }
        let pending = self.scene.service.shutdown_pending();
        let embedded = AssertUnwindSafe(self.scene.session.stop())
            .catch_unwind()
            .await;
        let channel = AssertUnwindSafe(self.scene.channel.stop())
            .catch_unwind()
            .await;
        let rpc = AssertUnwindSafe(self.server.close()).catch_unwind().await;
        // Never close the database while the retained supervisor still uses it.
        // A deadline failure remains a failure even when the late drain completes.
        if pending {
            while self.scene.service.shutdown_pending() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let _ = AssertUnwindSafe(self.scene.service.shutdown())
                .catch_unwind()
                .await;
        }
        assert!(
            matches!(revoke, Ok(Ok(()))),
            "paired playback revoke failed"
        );
        assert!(
            matches!(delivery, Ok(Ok(()))) && !pending,
            "paired Delivery cleanup failed"
        );
        assert!(
            matches!(embedded, Ok(Ok(()))),
            "paired playback cleanup failed"
        );
        assert!(
            matches!(channel, Ok(Ok(()))),
            "paired channel cleanup failed"
        );
        assert!(rpc.is_ok(), "paired RPC cleanup failed");
    }
}
impl Scene {
    fn retirement(&self, response: &ResponseRecord) -> OutputRetirementRequest {
        let registered = self
            .wire
            .registrations
            .lock()
            .unwrap()
            .iter()
            .find(|registered| registered.binding.response_id == response.response_id)
            .unwrap()
            .clone();
        OutputRetirementRequest {
            scope: registered.binding.scope,
            binding: Some(registered.binding),
            expected_backend: Some(registered.backend),
        }
    }
    fn target(&self) -> DeliveryTarget {
        DeliveryTarget {
            user_id: self.f.user.to_string(),
            voice: Some(self.scope),
        }
    }
    async fn output(&self) -> (Arc<OutputProducer>, ResponseRecord) {
        self.output_until(CancellationToken::new()).await
    }
    async fn output_until(
        &self,
        cancel: CancellationToken,
    ) -> (Arc<OutputProducer>, ResponseRecord) {
        let mut input = self.f.response().await;
        input.content["voice_scope"] = json!(self.scope);
        let producer = self
            .service
            .begin_voice_output(
                self.f.user,
                input.key.request_id,
                self.scope,
                self.channel.clone(),
                cancel,
                Some(Duration::from_secs(30)),
            )
            .unwrap();
        let response = self.service.prepare(input).await.unwrap();
        producer.bind(response.clone()).await.unwrap();
        (producer, response)
    }
    async fn audio(&self, response: &ResponseRecord, pcm: &[i16]) -> AudioDelivery {
        let bytes: Vec<_> = pcm.iter().flat_map(|v| v.to_le_bytes()).collect();
        let data = ResponseAudioBudget::for_response(response.response_id)
            .unwrap()
            .copy_from_slice(&bytes)
            .await
            .unwrap()
            .into_buffer();
        AudioDelivery {
            response_id: response.response_id,
            output_key: "speech:0".into(),
            content: json!({"source":"tts", "text":"paired speech"}),
            channel: self.channel.clone(),
            target: self.target(),
            audio: Box::pin(futures::stream::iter([Ok(AudioPayload {
                source: AudioSource::Tts,
                data,
                sample_rate: 16000,
                channels: 1,
                format: AudioFormat::Pcm16,
            })])),
            cancel: CancellationToken::new(),
        }
    }
    async fn native(&self, response: &ResponseRecord) -> AudioDelivery {
        self.native_pcm(response, &[1, 2, 3, 4]).await
    }
    async fn native_pcm(&self, response: &ResponseRecord, samples: &[i16]) -> AudioDelivery {
        let size = u32::try_from(samples.len() * 2).unwrap();
        let mut wav = b"RIFF".to_vec();
        wav.extend((size + 36).to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data");
        wav.extend(size.to_le_bytes());
        wav.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        let data = ResponseAudioBudget::for_response(response.response_id)
            .unwrap()
            .copy_from_slice(&wav)
            .await
            .unwrap()
            .into_buffer();
        AudioDelivery {
            response_id: response.response_id,
            output_key: "speech:native".into(),
            content: json!({"source":"native","sample_frames":samples.len()}),
            channel: self.channel.clone(),
            target: self.target(),
            audio: Box::pin(futures::stream::iter([Ok(AudioPayload {
                source: AudioSource::Native,
                data,
                sample_rate: 16_000,
                channels: 1,
                format: AudioFormat::Wav,
            })])),
            cancel: CancellationToken::new(),
        }
    }
    async fn command_count(&self, response: &ResponseRecord, count: usize) {
        let observed = AtomicI64::new(-1);
        let started = std::time::Instant::now();
        let result = AssertUnwindSafe(eventually(|| async {
            let rows = self.f.db.query_one(sea_orm::Statement::from_sql_and_values(sea_orm::DatabaseBackend::Postgres,
                "SELECT COUNT(*) AS n FROM output_control_commands WHERE response_id=$1 AND status='receipted'", [response.response_id.into()])).await.unwrap().unwrap();
            let actual = rows.try_get::<i64>("", "n").unwrap();
            observed.store(actual, Ordering::Relaxed);
            actual == count as i64
        }))
        .catch_unwind()
        .await;
        if let Err(primary) = result {
            // Failure-only, in-memory observations. Keep the original polling,
            // deadline and panic; no extra async wait or SQL query.
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                let native = self.session.observe_control(&self.scope).ok().map(|snapshot| {
                json!({
                    "phase":snapshot.phase,
                    "retired":snapshot.retired,
                    "remaining_ms":snapshot.remaining_ms,
                    "local_remaining_ms":snapshot.local_capture_hold.map(|hold| hold.remaining_ms),
                    "sequence":snapshot.sequence,
                })
            });
                let controls = self.wire.controls.try_lock().ok().map(|controls| {
                    controls
                        .iter()
                        .rev()
                        .take(8)
                        .rev()
                        .map(|command| {
                            json!({
                                "sequence":command.command.sequence,
                                "action":match command.command.action {
                                    ControlAction::Pause { .. } => "pause",
                                    ControlAction::Resume { .. } => "resume",
                                    ControlAction::ConfirmExplicitWait { .. } => "confirm_wait",
                                },
                            })
                        })
                        .collect::<Vec<_>>()
                });
                eprintln!(
                    "paired receipt observation failed; {}",
                    json!({
                        "expected_receipted":count,
                        "last_observed_receipted":observed.load(Ordering::Relaxed),
                        "wait_ms":started.elapsed().as_millis(),
                        "clock":"test_process_monotonic",
                        "native_control":native,
                        "wire_controls_last_eight":controls,
                        "wire_observations":self.wire.observations.load(Ordering::SeqCst),
                        "last_observe_sequence":self.wire.last_observed_control.load(Ordering::SeqCst) / 4,
                        "last_observe_action_code":self.wire.last_observed_control.load(Ordering::SeqCst) % 4,
                        "last_observe_grpc_code":self.wire.last_observe_status.load(Ordering::SeqCst),
                        "wire_pushes":self.wire.pushes.load(Ordering::SeqCst),
                        "original_scope_active":self.session.active_scope().ok().flatten()==Some(self.scope),
                    })
                );
            }));
            // A single observer query after the original failure; this pool is
            // independent of the four work connections and owned by the fixture.
            // Emit transaction/lock metadata only, never SQL text or row values.
            let _ = AssertUnwindSafe(async {
                let query = self.f.diagnostic_database().query_one(sea_orm::Statement::from_sql_and_values(
                    sea_orm::DatabaseBackend::Postgres,
                    r#"WITH affected AS (
                        SELECT DISTINCT l.pid FROM pg_locks l JOIN pg_class c ON c.oid=l.relation
                        JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname=$1 AND l.pid IS NOT NULL
                    ), involved AS (
                        SELECT pid FROM affected UNION SELECT unnest(pg_blocking_pids(pid)) FROM affected
                    ) SELECT jsonb_build_object(
                        'activity', (SELECT coalesce(jsonb_agg(v),'[]'::jsonb) FROM (
                            SELECT a.pid,a.state,a.wait_event_type,a.wait_event,
                                floor(extract(epoch FROM (clock_timestamp()-a.xact_start))*1000) AS transaction_ms,
                                floor(extract(epoch FROM (clock_timestamp()-a.query_start))*1000) AS query_ms,
                                pg_blocking_pids(a.pid) AS blocked_by,md5(a.query) AS query_digest,
                                substring(ltrim(a.query) from '^[A-Za-z]+') AS statement_kind,
                                (a.query ILIKE '%delivery_responses%') AS mentions_response,
                                (a.query ILIKE '%output_control%') AS mentions_control,
                                (a.query ILIKE '%context%') AS mentions_context,
                                (a.query ILIKE '%FOR NO KEY UPDATE%') AS for_no_key_update
                            FROM pg_stat_activity a WHERE a.datname=current_database()
                                AND a.pid IN (SELECT pid FROM involved) AND a.pid<>pg_backend_pid()
                            ORDER BY a.pid LIMIT 32
                        ) v),
                        'locks', (SELECT coalesce(jsonb_agg(v),'[]'::jsonb) FROM (
                            SELECT l.pid,l.locktype,l.mode,l.granted,c.relname AS relation,
                                n.nspname=$1 AS failed_schema,l.page,l.tuple
                            FROM pg_locks l LEFT JOIN pg_class c ON c.oid=l.relation
                            LEFT JOIN pg_namespace n ON n.oid=c.relnamespace
                            WHERE l.pid IN (SELECT pid FROM involved)
                            ORDER BY l.granted,l.pid,l.locktype,c.relname LIMIT 128
                        ) v)
                    ) AS record"#,
                    [self.f.schema_name().to_owned().into()],
                ));
                let result = match tokio::time::timeout(Duration::from_secs(2), query).await {
                    Ok(Ok(Some(row))) => row.try_get::<serde_json::Value>("", "record").unwrap_or(json!({"decode_failed":true})),
                    Ok(_) => json!({"query_failed":true}),
                    Err(_) => json!({"observer_deadline_ms":2000,"timed_out":true}),
                };
                eprintln!("paired failed-receipt PostgreSQL metadata: {result}");
            }).catch_unwind().await;
            std::panic::resume_unwind(primary);
        }
    }
    fn continue_output(&self, producer: &OutputProducer) {
        self.session
            .accept_capture(&self.capture, 1, true, || Ok(()))
            .unwrap();
        assert!(
            producer
                .output()
                .request_resume(ResumeAuthorization {
                    kind: ResumeKind::ExplicitContinue,
                    detection_id: Uuid::new_v4(),
                    through_sequence: 1
                })
                .unwrap()
        );
    }
    fn drain(&self) -> Vec<i16> {
        let queued: Vec<_> = self
            .device
            .queued
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, pcm)| !pcm.is_empty())
            .map(|(id, pcm)| (id.playback_id.to_string(), pcm.clone()))
            .collect();
        let samples = queued
            .iter()
            .flat_map(|(_, pcm)| pcm.iter().copied())
            .collect();
        for (id, pcm) in queued {
            self.device.submit_frames(&id, pcm.len());
        }
        samples
    }

    fn submission(&self) -> Option<Arc<AudioSubmission>> {
        self.device
            .submissions
            .lock()
            .unwrap()
            .values()
            .next()
            .cloned()
    }
}
async fn eventually(mut predicate: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !predicate().await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("bounded state observation");
}
async fn signal(semaphore: &Semaphore) {
    tokio::time::timeout(Duration::from_secs(3), semaphore.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
}
async fn media_signal(
    semaphore: &Semaphore,
    delivery: &mut tokio::task::JoinHandle<DeliveryResult<DeliveryRecord>>,
) {
    tokio::select! {
        () = signal(semaphore) => {},
        result = delivery => panic!("media returned before the native checkpoint: {result:#?}"),
    }
}
async fn with_scene<F, Fut>(capacity: usize, test: F)
where
    F: FnOnce(Scene) -> Fut + 'static,
    Fut: Future<Output = ()> + 'static,
{
    with_db_context(
        None,
        move |f, slot| {
            Box::pin(async move {
                Runtime::initialize(slot, f, capacity).await;
                let result = AssertUnwindSafe(tokio::time::timeout(
                    Duration::from_secs(32),
                    test(slot.as_ref().unwrap().scene.clone()),
                ))
                .catch_unwind()
                .await;
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => panic!("paired playback exceeded 32 seconds"),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            })
        },
        |slot| async move {
            if let Some(runtime) = slot {
                runtime.close().await;
            }
        },
    )
    .await;
}
fn submitted(record: &DeliveryRecord, count: u64) {
    assert_eq!(record.status, DeliveryStatus::Submitted, "{record:#?}");
    assert_eq!(record.submitted_frames, Some(count));
    assert_eq!(record.presented_frames, None);
}

#[tokio::test]
async fn native_payload_requires_matching_provenance_and_response_budget_before_start() {
    with_scene(4096, |s| async move {
        let (producer, response) = s.output().await;
        let budget = ResponseAudioBudget::for_response(response.response_id).unwrap();
        let mut wrong_source = s.native(&response).await;
        wrong_source.content["source"] = json!("tts");
        let mut foreign = response.clone();
        foreign.response_id = Uuid::new_v4();
        let other = ResponseAudioBudget::for_response(foreign.response_id).unwrap();
        let mut wrong_owner = s.native(&foreign).await;
        wrong_owner.response_id = response.response_id;
        wrong_owner.output_key = "speech:foreign".into();
        for input in [wrong_source, wrong_owner] {
            let record = s.service.deliver_audio(input).await.unwrap();
            assert_eq!(record.status, DeliveryStatus::Unknown);
            assert_eq!((record.offered_frames, record.accepted_frames), (0, 0));
            assert_eq!(record.presented_frames, None);
            assert!(s.submission().is_none());
            assert_eq!(s.wire.pushes.load(Ordering::SeqCst), 0);
        }
        assert_eq!((budget.reserved_bytes(), other.reserved_bytes()), (0, 0));
        drop(producer);
    })
    .await;
}

#[tokio::test]
async fn native_terminal_sends_exactly_one_original_sample_sequence_without_presentation_evidence()
{
    with_scene(4096, |s| async move {
        let (producer, response) = s.output().await;
        let budget = ResponseAudioBudget::for_response(response.response_id).unwrap();
        let input = s.native(&response).await;
        let service = s.service.clone();
        let mut task = tokio::spawn(async move { service.deliver_audio(input).await });
        media_signal(&s.device.ended_event, &mut task).await;
        assert_eq!(s.drain(), [1, 2, 3, 4]);
        let original = task.await.unwrap().unwrap();
        submitted(&original, 4);
        assert!(original.end_accepted);
        assert_eq!((original.offered_frames, original.accepted_frames), (4, 4));
        assert_eq!(original.content["source"], "native");
        assert!(original.content.get("text").is_none());
        let duplicate = s
            .service
            .deliver_audio(s.native(&response).await)
            .await
            .unwrap();
        assert_eq!(duplicate.delivery_id, original.delivery_id);
        assert_eq!(s.wire.pushes.load(Ordering::SeqCst), 1);
        assert!(s.drain().is_empty());
        assert_eq!(budget.reserved_bytes(), 0);
        drop(producer);
    })
    .await;
}

#[tokio::test]
async fn native_mute_rejection_is_durable_and_unmute_never_replays_the_payload() {
    with_scene(4096, |s| async move {
        let (producer, response) = s.output().await;
        let budget = ResponseAudioBudget::for_response(response.response_id).unwrap();
        s.volume
            .set(alia_embedded::module::volume::AudioVolumeConfig {
                playback_volume: 0.0,
                ..Default::default()
            });
        let rejected = s
            .service
            .deliver_audio(s.native(&response).await)
            .await
            .unwrap();
        assert_eq!(rejected.status, DeliveryStatus::Failed);
        assert_eq!((rejected.offered_frames, rejected.accepted_frames), (0, 0));
        assert_eq!(
            (rejected.submitted_frames, rejected.presented_frames),
            (None, None)
        );
        assert!(matches!(
            rejected.progress.unwrap().observation_end,
            Some(ObservationEnd::Rejected { .. })
        ));
        assert_eq!(budget.reserved_bytes(), 0);
        s.volume.set(Default::default());
        let duplicate = s
            .service
            .deliver_audio(s.native(&response).await)
            .await
            .unwrap();
        assert_eq!(duplicate.delivery_id, rejected.delivery_id);
        assert_eq!(duplicate.status, DeliveryStatus::Failed);
        assert!(s.submission().is_none());
        assert_eq!(s.wire.pushes.load(Ordering::SeqCst), 1);
        assert_eq!(budget.reserved_bytes(), 0);
        drop(producer);
    })
    .await;
}

#[tokio::test]
async fn held_before_first_start_survives_handshake_idle_and_resumes_one_original_output() {
    with_scene(4096, |s| async move {
        let (producer, response) = s.output().await;
        assert!(producer.output().explicit_wait(Uuid::new_v4(), 0).unwrap());
        s.command_count(&response, 1).await;
        let input = s.audio(&response, &[11, 22, 33, 44]).await;
        let budget = ResponseAudioBudget::for_response(response.response_id).unwrap();
        let service = s.service.clone();
        let mut task = tokio::spawn(async move { service.deliver_audio(input).await });
        // Deliberately exceed the real five-second handshake budget. This tests
        // elapsed time, not race scheduling. The original media future waits
        // before reservation, so a held output must not need a Delivery row.
        tokio::time::sleep(Duration::from_millis(5500)).await;
        assert!(!task.is_finished());
        assert_eq!(s.wire.pushes.load(Ordering::SeqCst), 0);
        assert_eq!(budget.reserved_bytes(), 8);
        assert!(s.submission().is_none());
        assert!(
            s.service
                .list_deliveries(s.f.user, response.response_id)
                .await
                .unwrap()
                .is_empty()
        );
        s.continue_output(&producer);
        s.command_count(&response, 2).await;
        media_signal(&s.device.ended_event, &mut task).await;
        assert_eq!(s.drain(), [11, 22, 33, 44]);
        submitted(&task.await.unwrap().unwrap(), 4);
        assert_eq!(s.wire.pushes.load(Ordering::SeqCst), 1);
        assert_eq!(budget.reserved_bytes(), 0);
        drop(producer);
    })
    .await;
}

#[tokio::test]
async fn held_full_native_queue_keeps_original_pcm_and_control_lane_available() {
    with_scene(1600, |s| async move {
        let (producer, response) = s.output().await;
        let pcm: Vec<i16> = (0..6400).map(|n| n as i16).collect();
        let input = s.audio(&response, &pcm).await;
        let service = s.service.clone();
        let mut task = tokio::spawn(async move { service.deliver_audio(input).await });
        media_signal(&s.device.blocked_event, &mut task).await;
        let first = s.device.state.lock().unwrap().1.clone();
        assert_eq!(first, &pcm[..1600]);
        assert!(producer.output().explicit_wait(Uuid::new_v4(), 0).unwrap());
        s.command_count(&response, 1).await;
        let original = s.submission().unwrap();
        assert_eq!(
            original.try_begin_output().unwrap_err(),
            OutputBlocked::Held
        );
        assert_eq!(s.device.state.lock().unwrap().1, first);
        assert!(!task.is_finished());
        s.continue_output(&producer);
        s.command_count(&response, 2).await;
        let native = Mutex::new(Vec::new());
        eventually(|| async {
            native.lock().unwrap().extend(s.drain());
            task.is_finished()
        })
        .await;
        submitted(&task.await.unwrap().unwrap(), 6400);
        assert_eq!(*native.lock().unwrap(), pcm);
        assert_eq!(s.device.submissions.lock().unwrap().len(), 1);
        drop(producer);
    })
    .await;
}

#[tokio::test]
async fn held_after_end_preserves_unsubmitted_tail_beyond_media_idle() {
    with_scene(4096, |s| async move {
        let (producer, response) = s.output().await;
        let input = s.audio(&response, &[8, 7, 6, 5]).await;
        let service = s.service.clone();
        let mut task = tokio::spawn(async move { service.deliver_audio(input).await });
        media_signal(&s.device.ended_event, &mut task).await;
        let original = s.submission().unwrap();
        assert!(original.end_accepted());
        assert_eq!(original.snapshot(0).submitted_source_frames, Some(0));
        assert!(producer.output().explicit_wait(Uuid::new_v4(), 0).unwrap());
        s.command_count(&response, 1).await;
        tokio::time::sleep(Duration::from_millis(5500)).await;
        assert!(!task.is_finished());
        assert_eq!(
            original.try_begin_output().unwrap_err(),
            OutputBlocked::Held
        );
        assert_eq!(s.device.state.lock().unwrap().1, [8, 7, 6, 5]);
        s.continue_output(&producer);
        s.command_count(&response, 2).await;
        assert_eq!(s.drain(), [8, 7, 6, 5]);
        submitted(&task.await.unwrap().unwrap(), 4);
        assert_eq!(s.device.submissions.lock().unwrap().len(), 1);
        drop(producer);
    })
    .await;
}

#[tokio::test]
async fn control_ack_loss_is_observed_from_original_device_command() {
    with_scene(4096, |s| async move {
        let (producer, response) = s.output().await;
        s.wire.lose_control_ack.store(true, Ordering::SeqCst);
        assert!(producer.output().explicit_wait(Uuid::new_v4(), 0).unwrap());
        s.command_count(&response, 1).await;
        assert_eq!(s.wire.controls.lock().unwrap().len(), 1);
        assert!(s.wire.observations.load(Ordering::SeqCst) >= 1);
        assert_eq!(
            s.session.observe_control(&s.scope).unwrap().phase,
            ControlPhase::Held
        );
        assert!(producer.output().is_held());
        let original = s.wire.controls.lock().unwrap()[0].clone();
        let observed = s.channel.observe_output_control(&original).await.unwrap();
        assert_eq!(observed.command, original);
        assert_eq!(observed.receipt.outcome, CommandOutcome::Applied);
        assert_eq!(observed.receipt.snapshot.phase, ControlPhase::Held);
        s.continue_output(&producer);
        // The durable receipt precedes release of the producer's local gate.
        tokio::time::timeout(Duration::from_secs(3), async {
            s.command_count(&response, 2).await;
            eventually(|| async { !producer.output().is_held() }).await;
        })
        .await
        .expect("resume receipt and local gate release");
        assert!(!producer.output().is_held());
        drop(producer);
    })
    .await;
}

#[tokio::test]
async fn registration_reply_after_fence_never_repopulates_obsolete_channel_binding() {
    with_scene(4096, |s| async move {
        let response = s.service.prepare(s.f.response().await).await.unwrap();
        let binding = OutputBinding {
            scope: s.scope,
            response_id: response.response_id,
            context_id: response.context_id.unwrap(),
            server_instance_id: Uuid::new_v4(),
            initiative_capture: None,
        };
        s.wire.hold_registration.store(true, Ordering::SeqCst);
        let channel = s.channel.clone();
        let task = tokio::spawn(async move { channel.register_output(binding).await });
        signal(&s.wire.registered).await;
        assert!(
            s.channel.register_output(binding).await.is_err(),
            "an unresolved Register ACK must not dispatch the intent again"
        );
        assert!(
            !task.is_finished(),
            "the original Register waiter was replaced"
        );
        s.channel
            .fence_voice(
                VoiceScope {
                    generation_epoch: s.target().voice.unwrap().generation_epoch + 1,
                    ..s.target().voice.unwrap()
                },
                false,
                "fence while original registration ACK is delayed",
            )
            .await
            .unwrap();
        s.wire.release_registration.add_permits(1);
        assert!(
            task.await.unwrap().is_err(),
            "late acknowledgement resurrected old local admission"
        );
        assert!(
            s.channel.register_output(binding).await.is_err(),
            "obsolete registration served from late-filled cache"
        );
        assert!(s.session.register_output(&binding).is_err());
    })
    .await;
}

#[tokio::test]
async fn replacement_session_keeps_new_native_owner_when_old_output_is_cleaned_up() {
    with_scene(4096, |s| async move {
        let (old_producer, old_response) = s.output().await;
        let mut conflicting = s.retirement(&old_response);
        conflicting.binding.as_mut().unwrap().context_id = Uuid::new_v4();
        assert!(s.channel.retire_voice_output(&conflicting).await.is_err());
        // Rejected retirement must not delete the valid original local cache:
        // this original output must still reach its normal native Start/End.
        let old_input = s.audio(&old_response, &[4, 3, 2, 1]).await;
        let service = s.service.clone();
        let mut old_delivery = tokio::spawn(async move { service.deliver_audio(old_input).await });
        media_signal(&s.device.ended_event, &mut old_delivery).await;
        let old_submission = s.submission().unwrap();
        let old_control = s.device.control.lock().unwrap().clone().unwrap();

        let next = Scene {
            scope: VoiceScope {
                session_id: Uuid::new_v4(),
                ..s.scope
            },
            capture: CaptureControlBarrier::default(),
            ..s.clone()
        };
        s.session
            .accept_capture(&next.capture, 0, false, || Ok(()))
            .unwrap();
        s.session
            .activate_with_capture(&next.scope, next.capture.clone(), MAX_HOLD_MS)
            .unwrap();
        let (new_producer, new_response) = next.output().await;
        let new_input = next.audio(&new_response, &[9, 8, 7, 6]).await;
        let service = s.service.clone();
        let mut new_delivery = tokio::spawn(async move { service.deliver_audio(new_input).await });
        media_signal(&s.device.ended_event, &mut new_delivery).await;

        let retirement = s.retirement(&old_response);
        let cleanup = s
            .channel
            .retire_voice_output(&retirement)
            .await
            .expect("retired original output must not fail cleanup or fence its replacement");
        let OutputRetirementEvidence::Settled { backend, progress } = cleanup.evidence else {
            panic!("original registered native owner lacks settled evidence");
        };
        assert_eq!(backend, old_submission.backend);
        assert_eq!(progress.len(), 1);
        assert_eq!(progress[0].identity, old_submission.identity);
        assert_eq!(progress[0].submitted_source_frames, Some(0));
        assert_eq!(progress[0].presented_source_frames, None);
        assert_eq!(old_control.snapshot().phase, ControlPhase::Retired);
        assert!(old_control.quiescent());
        let final_old = old_submission.snapshot(0);
        assert_eq!(final_old.submitted_source_frames, Some(0));
        assert_eq!(final_old.presented_source_frames, None);
        assert!(matches!(
            final_old.observation_end,
            Some(ObservationEnd::Cancelled { .. })
        ));
        assert_eq!(s.session.active_scope().unwrap(), Some(next.scope));
        assert_eq!(s.device.state.lock().unwrap().1, [9, 8, 7, 6]);
        assert_eq!(
            old_delivery.await.unwrap().unwrap().status,
            DeliveryStatus::Cancelled
        );
        drop(old_producer);
        eventually(|| async {
            s.f.repo()
                .query_control(s.f.user, &retirement.binding.unwrap())
                .await
                .unwrap()
                .scope
                .status
                == alia_server::modules::delivery::repository::control::OutputControlStatus::Retired
        })
        .await;
        assert_eq!(
            s.session.observe_control(&next.scope).unwrap().phase,
            ControlPhase::Running
        );
        assert_eq!(next.drain(), [9, 8, 7, 6]);
        submitted(&new_delivery.await.unwrap().unwrap(), 4);
        drop(new_producer);
    })
    .await;
}

#[path = "duplex_playback/companion.rs"]
mod companion;

#[path = "duplex_playback/cleanup.rs"]
mod cleanup;

#[path = "duplex_playback/db_cleanup.rs"]
mod db_cleanup;

#[path = "duplex_playback/initialization.rs"]
mod initialization;

#[path = "duplex_playback/partial_runtime.rs"]
mod partial_runtime;

#[path = "duplex_playback/late_drain.rs"]
mod late_drain;

#[path = "duplex_playback/initialization_cancel.rs"]
mod initialization_cancel;

#[path = "duplex_playback/speech.rs"]
mod speech;

#[path = "duplex_playback/r1_live.rs"]
mod r1_live;

#[cfg(all(
    feature = "llm-gemini",
    feature = "llm-openai",
    feature = "harness-rig"
))]
#[path = "duplex_playback/realtime.rs"]
mod realtime;
