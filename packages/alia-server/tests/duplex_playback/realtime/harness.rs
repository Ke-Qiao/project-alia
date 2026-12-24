use super::*;
#[path = "device.rs"]
mod device;
use alia_proto::voice::{
    self, device_frame, session_event, voice_session_client::VoiceSessionClient,
};
use alia_server::{
    bootstrap::{ServerBuilder, ShutdownHandle},
    config::ServerConfig,
    modules::{delivery::audio::EncodedAudio, memory::source::capture_source_epochs},
    providers::{
        AudioEncoding, SttAdapter, TranscribeChunk, TranscriptionResult, TtsAdapter,
        TtsAudioStream, TtsRequest,
    },
};
use futures::Stream;
use sea_orm::{DatabaseBackend, Statement};
use std::{pin::Pin, time::Instant};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

// Calibrate the actual installed adapter boundaries before each scene. Any
// accidental side path subsequently fails, even if its error is swallowed.
#[derive(Clone, Default)]
struct SpeechPorts {
    stt: Arc<AtomicUsize>,
    tts: Arc<AtomicUsize>,
}
#[tonic::async_trait]
impl ServerLifecycle for SpeechPorts {
    fn name(&self) -> &'static str {
        "live-test-ports"
    }
}
#[tonic::async_trait]
impl SttAdapter for SpeechPorts {
    async fn transcribe_result(
        &self,
        _: &[u8],
        _: AudioEncoding,
    ) -> anyhow::Result<TranscriptionResult> {
        self.stt.fetch_add(1, Ordering::SeqCst);
        anyhow::bail!("STT probe")
    }
    async fn transcribe_stream(
        &self,
        _: Pin<Box<dyn Stream<Item = Vec<u8>> + Send>>,
        _: AudioEncoding,
    ) -> anyhow::Result<Pin<Box<dyn Stream<Item = anyhow::Result<TranscribeChunk>> + Send>>> {
        self.stt.fetch_add(1, Ordering::SeqCst);
        anyhow::bail!("streaming STT probe")
    }
}
#[tonic::async_trait]
impl TtsAdapter for SpeechPorts {
    async fn synthesize_request(
        &self,
        _: &TtsRequest,
        _: ResponseAudioBudget,
    ) -> anyhow::Result<EncodedAudio> {
        self.tts.fetch_add(1, Ordering::SeqCst);
        anyhow::bail!("TTS probe")
    }
    async fn synthesize_stream_request(
        &self,
        _: &TtsRequest,
        _: ResponseAudioBudget,
    ) -> anyhow::Result<TtsAudioStream> {
        self.tts.fetch_add(1, Ordering::SeqCst);
        anyhow::bail!("streaming TTS probe")
    }
}

#[derive(Default)]
struct Harness {
    pairs: Vec<Option<Runtime>>,
    shutdown: Option<ShutdownHandle>,
    runtime: Option<tokio::task::JoinHandle<anyhow::Result<()>>>,
    cancel: CancellationToken,
    ports: SpeechPorts,
    state: Option<AppState>,
    speech: Option<Arc<alia_embedded::module::speech::SpeechPipeline>>,
}

pub(super) struct Rig {
    pub state: AppState,
    pub endpoint: Endpoint,
    pub devices: Vec<DeviceLink>,
}

pub(super) struct DeviceLink {
    pub scene: Scene,
    grpc: String,
    id: String,
    key: ed25519_dalek::SigningKey,
    pub sequence: u64,
    pub turn: u64,
    pub generation: u64,
    pub sample_offset: u64,
    pub ready: Instant,
    pub sender: mpsc::Sender<voice::DeviceFrame>,
    pub events: tonic::Streaming<voice::SessionEvent>,
}

impl Harness {
    async fn server(
        &mut self,
        f: Fixture,
        count: usize,
        capacity: usize,
        tools: bool,
    ) -> (
        AppState,
        Endpoint,
        String,
        Vec<(String, ed25519_dalek::SigningKey)>,
    ) {
        let endpoint = Endpoint::bind().await;
        let mut keys = Vec::new();
        for n in 0..count {
            let mut owner = f.clone();
            if n != 0 {
                owner.user = Uuid::new_v4();
                owner.db.execute(Statement::from_sql_and_values(
                    DatabaseBackend::Postgres,
                    "INSERT INTO users(id,email,name,password_hash,role,status) VALUES($1,$2,'Live test','disabled','user','active')",
                    [owner.user.into(),format!("{}@live.test",owner.user).into()]
                )).await.unwrap();
                capture_source_epochs(&owner.db, owner.user).await.unwrap();
            }
            let key = ed25519_dalek::SigningKey::from_bytes(&rand::random());
            let id = format!("live-device-{n}");
            self.pairs.push(None);
            Runtime::initialize_for(
                &mut self.pairs[n],
                owner,
                capacity,
                &id,
                &id,
                key.verifying_key(),
            )
            .await;
            self.pairs[n]
                .as_ref()
                .unwrap()
                .scene
                .service
                .shutdown()
                .await
                .unwrap();
            keys.push((id, key));
        }
        let directory = &self.pairs[0].as_ref().unwrap()._directory.0;
        let path = directory.join("server.toml");
        let mut conf: toml::Value =
            toml::from_str(include_str!("../../../../../config/server.example.toml")).unwrap();
        conf["server"]["id"] = "server".into();
        conf["server"]["host"] = "127.0.0.1".into();
        conf["server"]["port"] = 0.into();
        conf["server"]["discovery_enabled"] = false.into();
        conf["channels"] = toml::Value::Array(vec![]);
        let deployment = conf["deployment"].as_table_mut().unwrap();
        deployment.insert(
            "live".into(),
            toml::Value::try_from(json!({
                "provider":"live","model":peer::MODEL,"combination":"manual_av_image_text_audio","tools":tools
            }))
            .unwrap(),
        );
        // Even an erroneous fallback can only reach the test listener.
        deployment["providers"]["local"]["base_url"] = format!("{}/v1", endpoint.url()).into();
        deployment["providers"].as_table_mut().unwrap().insert(
            "live".into(),
            toml::Value::try_from(json!({
                "type":"gemini","base_url":endpoint.url(),"credential_env":""
            }))
            .unwrap(),
        );
        std::fs::write(&path, toml::to_string(&conf).unwrap()).unwrap();
        let mut config = ServerConfig::load(&path).unwrap();
        config.policies.duplex.barge_in_enabled = true;
        config.policies.insights.enabled = false;
        config.plugins.home_assistant.enabled = false;
        assert!(
            config.deployment.stt.is_none()
                && config.deployment.tts.is_none()
                && !config.deployment.easy_turn.enabled
        );
        let startup = ServerBuilder::new(
            Arc::new(config),
            f.db.clone(),
            EventBus::new(64),
            self.cancel.clone(),
        )
        .with_stt(self.ports.clone())
        .with_tts(self.ports.clone())
        .start_build();
        self.shutdown = Some(startup.shutdown_handle());
        let runtime = startup.wait().await.unwrap();
        let state = runtime.state().clone();
        self.state = Some(state.clone());
        assert!(
            state
                .modules
                .stt
                .transcribe_result(&pcm(3, 320), AudioEncoding::Pcm16kMono)
                .await
                .is_err()
        );
        let budget = ResponseAudioBudget::for_standalone_request(Uuid::new_v4()).unwrap();
        assert!(state.modules.tts.synthesize("probe", budget).await.is_err());
        assert_eq!(self.ports.stt.swap(0, Ordering::SeqCst), 1);
        assert_eq!(self.ports.tts.swap(0, Ordering::SeqCst), 1);
        let grpc = format!("http://{}", runtime.grpc_addr().unwrap());
        self.runtime = Some(tokio::spawn(runtime.run()));
        (state, endpoint, grpc, keys)
    }

    async fn start(&mut self, f: Fixture, count: usize, capacity: usize, tools: bool) -> Rig {
        let (state, endpoint, grpc, keys) = self.server(f, count, capacity, tools).await;
        let mut devices = Vec::new();
        for ((id, key), pair) in keys.into_iter().zip(&self.pairs) {
            let mut scene = pair.as_ref().unwrap().scene.clone();
            state
                .channels
                .register(scene.channel.clone())
                .await
                .unwrap();
            scene.channel.binding_client().await.unwrap();
            scene.service = state.delivery.clone();
            devices.push(DeviceLink::connect(scene, &grpc, &id, &key).await);
        }
        Rig {
            state,
            endpoint,
            devices,
        }
    }

    async fn close(mut self) {
        let speech = if let Some(speech) = self.speech.take() {
            Some(speech.stop().await)
        } else {
            None
        };
        self.cancel.cancel();
        for pair in self.pairs.iter().flatten() {
            pair.scene.wire.release_registration.add_permits(8);
            pair.scene.wire.release_resume.add_permits(8);
            let _ = pair.scene.session.revoke_all();
        }
        let runtime = if let Some(task) = self.runtime.take() {
            Some(task.await)
        } else {
            None
        };
        let shutdown = if let Some(shutdown) = self.shutdown.take() {
            Some(shutdown.wait().await)
        } else {
            None
        };
        let cleanup = futures::future::join_all(
            self.pairs
                .into_iter()
                .flatten()
                .map(|pair| AssertUnwindSafe(pair.close()).catch_unwind()),
        )
        .await;
        assert!(cleanup.iter().all(Result::is_ok));
        if let Some(speech) = speech {
            speech.unwrap();
        }
        if let Some(runtime) = runtime {
            runtime.unwrap().unwrap();
        }
        if let Some(shutdown) = shutdown {
            shutdown.unwrap();
        }
        if let Some(state) = self.state {
            assert_eq!(state.runtime_tasks.active(), 0);
            assert!(!state.delivery.shutdown_pending());
        }
        assert_eq!(self.ports.stt.load(Ordering::SeqCst), 0);
        assert_eq!(self.ports.tts.load(Ordering::SeqCst), 0);
    }
}

pub(super) async fn with_live<F: Future<Output = ()> + 'static>(
    devices: usize,
    capacity: usize,
    tools: bool,
    test: impl FnOnce(Rig) -> F + 'static,
) {
    with_db_context(
        Harness::default(),
        move |fixture, h| {
            Box::pin(async move {
                let rig = h.start(fixture, devices, capacity, tools).await;
                test(rig).await;
            })
        },
        Harness::close,
    )
    .await;
}

impl DeviceLink {
    async fn connect(
        mut scene: Scene,
        grpc: &str,
        id: &str,
        key: &ed25519_dalek::SigningKey,
    ) -> Self {
        let mut client = VoiceSessionClient::connect(grpc.to_owned()).await.unwrap();
        let (sender, rx) = mpsc::channel(8);
        let boot = Uuid::new_v4();
        sender
            .send(voice::DeviceFrame {
                payload: Some(device_frame::Payload::Open(voice::OpenSession {
                    protocol_version: VOICE_CONTRACT_VERSION,
                    device_boot_id: boot.to_string(),
                    channel_id: id.into(),
                    software_hold: true,
                    max_hold_ms: MAX_HOLD_MS,
                    live: true,
                    ..Default::default()
                })),
            })
            .await
            .unwrap();
        let subject =
            alia_transport::embedded_device_auth_subject(id, key.verifying_key().as_bytes());
        let token = alia_transport::mint_auth_token(
            key,
            &subject,
            alia_transport::EMBEDDED_INGRESS_SCOPE,
            Duration::from_secs(60),
        )
        .unwrap();
        let mut request = Request::new(ReceiverStream::new(rx));
        request
            .metadata_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        request
            .metadata_mut()
            .insert("x-alia-channel-id", id.parse().unwrap());
        let mut events = bounded(client.stream(request)).await.unwrap().into_inner();
        let ready = bounded(events.message()).await.unwrap().unwrap();
        assert!(matches!(ready.payload,Some(session_event::Payload::Ready(ref v)) if v.live));
        scene.scope = VoiceScope {
            session_id: ready.session_id.parse().unwrap(),
            device_boot_id: boot,
            generation_epoch: ready.generation_epoch,
        };
        scene.capture = CaptureControlBarrier::default();
        scene
            .session
            .accept_capture(&scene.capture, 0, false, || Ok(()))
            .unwrap();
        scene
            .session
            .activate_with_capture(&scene.scope, scene.capture.clone(), MAX_HOLD_MS)
            .unwrap();
        Self {
            scene,
            grpc: grpc.into(),
            id: id.into(),
            key: key.clone(),
            sequence: 0,
            turn: 0,
            generation: 0,
            sample_offset: 0,
            ready: Instant::now(),
            sender,
            events,
        }
    }

    pub async fn reopen(&mut self) {
        *self = Self::connect(self.scene.clone(), &self.grpc, &self.id, &self.key).await;
    }

    pub async fn send(&mut self, event: Event) {
        self.sequence += 1;
        let speech = matches!(event, Event::Audio(_))
            || matches!(&event, Event::Action(a) if matches!(a.kind(),Kind::Continue|Kind::Hold|Kind::Backchannel|Kind::Candidate));
        let frame = voice::LiveFrame {
            sequence: self.sequence,
            generation: self.generation,
            turn: self.turn,
            captured_us: self.ready.elapsed().as_micros().try_into().unwrap(),
            event: Some(event),
        };
        self.scene
            .session
            .accept_capture(&self.scene.capture, self.sequence, speech, || Ok(()))
            .unwrap();
        bounded(self.sender.send(voice::DeviceFrame {
            payload: Some(device_frame::Payload::Live(frame)),
        }))
        .await
        .unwrap();
    }

    pub async fn grant(&mut self, microphone: bool, camera: bool) {
        self.generation += 1;
        self.send(Event::Grant(voice::LiveGrant { microphone, camera }))
            .await;
    }

    pub async fn action(&mut self, kind: Kind, hold_sequence: u64) {
        if kind == Kind::Begin {
            self.turn += 1;
            self.sample_offset = 0;
        }
        self.send(Event::Action(voice::LiveAction {
            kind: kind as i32,
            hold_sequence,
            through_sequence: self.sequence + 1,
        }))
        .await;
    }

    pub async fn audio(&mut self, marker: i16) {
        self.send(Event::Audio(voice::LiveAudio {
            sample_offset: self.sample_offset,
            pcm_s16le: pcm(marker, 1600),
        }))
        .await;
        self.sample_offset += 1600;
    }

    pub async fn admitted(&mut self) {
        let event = loop {
            let event = bounded(self.events.message()).await.unwrap().unwrap();
            match &event.payload {
                Some(session_event::Payload::Evidence(e))
                    if e.output_decision() == voice::OutputDecision::Unchanged =>
                {
                    continue;
                }
                Some(session_event::Payload::TaskAdmitted(_)) => break event,
                _ => panic!("unexpected Live event before admission"),
            }
        };
        self.scene.scope.generation_epoch = event.generation_epoch;
    }

    pub async fn decision(&mut self, expected: voice::OutputDecision) {
        let event = bounded(self.events.message()).await.unwrap().unwrap();
        let Some(session_event::Payload::Evidence(e)) = event.payload else {
            panic!("missing control evidence");
        };
        assert_eq!(e.through_sequence, self.sequence);
        assert_eq!(e.output_decision(), expected);
    }

    pub async fn response(&self) -> ResponseRecord {
        let current = || {
            self.scene
                .wire
                .registrations
                .lock()
                .unwrap()
                .iter()
                .find(|r| r.binding.scope == self.scene.scope)
                .map(|r| r.binding.response_id)
        };
        eventually(|| async { current().is_some() }).await;
        let id = current().unwrap();
        self.scene
            .service
            .get_response(self.scene.f.user, id)
            .await
            .unwrap()
    }

    pub async fn check_delivery(&self, bytes: &[u8]) {
        let scene = &self.scene;
        let response = self.response().await;
        signal(&scene.device.ended_event).await;
        // Production converts 24 kHz to the embedded 16 kHz contract.
        // Compare the sample count and the interior of each plateau to
        // independent markers, leaving room for anti-alias filtering.
        let data = scene.drain();
        assert_eq!(data.len(), bytes.len().div_ceil(3));
        for (i, sample) in data.iter().enumerate() {
            let src = i * 3 / 2;
            if (12..28).contains(&(src % 40)) {
                let target = i16::from_le_bytes([bytes[2 * src], bytes[2 * src + 1]]);
                assert!(
                    sample.abs_diff(target) <= target.unsigned_abs() / 10 + 2,
                    "wrong native waveform or marker"
                );
            }
        }
        eventually(|| async {
            let rows = scene
                .service
                .list_deliveries(scene.f.user, response.response_id)
                .await
                .unwrap();
            rows.iter()
                .any(|d| d.status.is_terminal() && d.media_kind == DeliveryMedium::Audio)
        })
        .await;
        let rows = scene
            .service
            .list_deliveries(scene.f.user, response.response_id)
            .await
            .unwrap();
        let mut deliveries = rows
            .iter()
            .filter(|d| d.media_kind == DeliveryMedium::Audio);
        let delivery = deliveries.next().unwrap();
        assert!(deliveries.next().is_none());
        assert_eq!(delivery.status, DeliveryStatus::Submitted);
        assert!(delivery.content["source"] == "native" && delivery.content.get("text").is_none());
        let count = data.len() as u64;
        assert_eq!(delivery.source_sample_rate, Some(16_000));
        assert_eq!(
            (
                delivery.offered_frames,
                delivery.accepted_frames,
                delivery.submitted_frames
            ),
            (count, count, Some(count))
        );
        assert_eq!(delivery.presented_frames, None);
    }
}
