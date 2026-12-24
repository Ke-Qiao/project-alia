//! Drive the signed embedded client, including its actual microphone
//! ownership and camera callbacks. No hardware or stored capture is used.
use super::*;
use alia_embedded::{
    config::{IdentityConfig, SpeechConfig, SpeechTrigger},
    module::{
        context::{AudioBus, AudioFrame, EventBus as DeviceEvents},
        noop::{NoopDirectResponse, NoopVad, NoopWakeWord},
        speech::SpeechPipeline,
        traits::AudioCaptureBackend,
    },
};
use std::io::Write;

#[derive(Default)]
struct Microphone {
    bus: Mutex<Option<AudioBus>>,
    started: AtomicUsize,
    stopped: AtomicUsize,
}

#[tonic::async_trait]
impl DeviceLifecycle for Microphone {
    fn name(&self) -> &'static str {
        "simulated-live-microphone"
    }
}

impl AudioCaptureBackend for Microphone {
    fn start_capture(&self, bus: &AudioBus) -> anyhow::Result<()> {
        assert!(self.bus.lock().unwrap().replace(bus.clone()).is_none());
        self.started.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn stop_capture(&self) -> anyhow::Result<()> {
        if self.bus.lock().unwrap().take().is_some() {
            self.stopped.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
    fn is_available(&self) -> bool {
        self.bus.lock().unwrap().is_some()
    }
}

fn voice(bus: &AudioBus, marker: i16) {
    bus.publish(AudioFrame {
        pcm: pcm(marker, 1600)
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect(),
        sample_rate: 16000,
        timestamp_us: 0,
        timing: None,
    });
}

async fn signed_pipeline(f: Fixture, h: &mut Harness) {
    let (state, endpoint, grpc, mut keys) = h.server(f, 1, 4096, false).await;
    let (id, key) = keys.pop().unwrap();
    let paired = h.pairs[0].as_ref().unwrap();
    let scene = &paired.scene;
    let binding = paired.binding.clone();
    // The production embedded client derives the gRPC port as HTTP+1.
    let address: std::net::SocketAddr = grpc.strip_prefix("http://").unwrap().parse().unwrap();
    let origin = format!("http://127.0.0.1:{}", address.port() - 1);
    let signer =
        alia_server::auth::ensure_server_keypair(&paired._directory.0.join("server.key")).unwrap();
    binding.unbind("server").await.unwrap();
    let issued = alia_transport::current_unix_timestamp().unwrap();
    let public = signer.public_key_bytes();
    binding
        .authorize_next_binding(public.as_slice().try_into().unwrap())
        .await
        .unwrap();
    let payload = alia_transport::bind_payload("server", "server", &origin, &public, issued);
    binding
        .bind(
            "server",
            "server",
            &origin,
            &public,
            &alia_transport::sign_payload(signer.signing_key(), &payload),
            issued,
        )
        .await
        .unwrap();
    assert!(!binding.status().await.dev_skip_auth);
    state
        .channels
        .register(scene.channel.clone())
        .await
        .unwrap();
    scene.channel.binding_client().await.unwrap();

    let mut identity_file = tempfile::NamedTempFile::new_in(&paired._directory.0).unwrap();
    identity_file.write_all(&key.to_bytes()).unwrap();
    let identity = IdentityConfig {
        device_id: id.clone(),
        device_name: "loopback".into(),
        keypair_path: identity_file.path().into(),
    };
    let mic = Arc::<Microphone>::default();
    let camera = AtomicUsize::new(0);
    let speech = Arc::new(
        SpeechPipeline::new(
            AudioBus::new(8),
            DeviceEvents::new(8),
            Arc::new(NoopWakeWord),
            Arc::new(NoopVad),
            Arc::new(NoopDirectResponse),
            scene.session.clone(),
            Uuid::new_v4(),
            binding,
            &SpeechConfig {
                channel_id: id,
                trigger: SpeechTrigger::LiveManual,
                ..Default::default()
            },
            &identity,
            h.cancel.clone(),
        )
        .with_live_microphone(mic.clone()),
    );
    h.speech = Some(speech.clone());
    speech.start().await.unwrap();
    let live = bounded(speech.open_live()).await.unwrap();
    assert!(!live.status().microphone && !live.status().camera);
    assert!(live.begin().is_err());
    assert_eq!(mic.started.load(Ordering::SeqCst), 0);
    live.set_grants(true, true).unwrap();
    let first = live.begin().unwrap();
    eventually(|| async { live.status().recording }).await;
    let original = mic.bus.lock().unwrap().clone().unwrap();
    voice(&original, 101);
    eventually(|| async { live.status().audio_samples == 1600 }).await;
    let frame = || {
        camera.fetch_add(1, Ordering::SeqCst);
        Ok(jpeg(1))
    };
    assert!(first.camera(frame).unwrap());
    for _ in 0..100 {
        assert!(!first.camera(frame).unwrap());
    }
    let (mut peer, _) = endpoint.accept().await;
    assert!(peer.input("activityStart").await == json!({}));
    peer.expect_blob("audio", &pcm(101, 1600)).await;
    peer.expect_blob("video", &jpeg(1)).await;
    assert_eq!(live.status().dropped_video, 100);
    live.set_grants(true, false).unwrap();
    assert!(first.camera(frame).is_err());
    peer.closed().await;
    eventually(|| async { !live.status().recording }).await;
    let second = live.begin().unwrap();
    eventually(|| async { live.status().recording }).await;
    assert!(second.camera(frame).is_err());
    assert_eq!(camera.load(Ordering::SeqCst), 1);
    // The old source can still emit but cannot attach to the new owner.
    voice(&original, 201);
    let current = mic.bus.lock().unwrap().clone().unwrap();
    voice(&current, 202);
    eventually(|| async { live.status().audio_samples == 1600 }).await;
    let (mut peer, _) = endpoint.accept().await;
    assert!(peer.input("activityStart").await == json!({}));
    peer.expect_blob("audio", &pcm(202, 1600)).await;
    second.image(jpeg(8)).unwrap();
    second.text("fixture".into()).unwrap();
    second.end().unwrap();
    assert!(second.end().is_err());
    peer.expect_blob("video", &jpeg(8)).await;
    assert!(peer.input("text").await == "fixture");
    assert!(peer.input("activityEnd").await == json!({}));
    peer.audio(&pcm(2200, 4800)).await;
    peer.end().await;
    signal(&scene.device.ended_event).await;
    let submission = scene.submission().unwrap();
    let response_id = scene
        .wire
        .registrations
        .lock()
        .unwrap()
        .iter()
        .find(|r| r.binding.scope == submission.identity.scope)
        .unwrap()
        .binding
        .response_id;
    let response = state
        .delivery
        .get_response(scene.f.user, response_id)
        .await
        .unwrap();
    second.command("等一下").unwrap();
    scene.command_count(&response, 1).await;
    assert_eq!(
        submission.try_begin_output().unwrap_err(),
        OutputBlocked::Held
    );
    second.command("继续").unwrap();
    scene.command_count(&response, 2).await;
    assert!(second.command("继续").is_err());
    let id = submission.identity.playback_id.to_string();
    scene.device.submit_frames(&id, 320);
    second.command("停").unwrap();
    eventually(|| async { !submission.is_live() }).await;
    assert!(second.command("继续").is_err());
    assert_eq!(submission.snapshot(1).submitted_source_frames, Some(320));
    peer.closed().await;

    live.set_grants(false, false).unwrap();
    eventually(|| async { !live.status().recording && live.status().queued_frames == 0 }).await;
    assert_eq!(mic.started.load(Ordering::SeqCst), 2);
    assert_eq!(mic.stopped.load(Ordering::SeqCst), 2);
    let snapshot = live.status();
    assert_eq!(snapshot.queued_bytes, 0);
    assert!(
        snapshot.peak_frames <= 64
            && snapshot.peak_bytes <= 1024 * 1024
            && snapshot.peak_audio_bytes <= 32000
    );
    assert_eq!(snapshot.audio_gaps, 0);
    bounded(live.close()).await.unwrap();
    endpoint.no_reconnect().await;
    assert_eq!(scene.wire.pushes.load(Ordering::SeqCst), 1);
    eprintln!(
        "P4-06 embedded camera_callbacks=1 throttled=100 mic_start_stop=2/2 peak_frames={} peak_bytes={} peak_audio={} video_age_ms={} queue_after=0",
        snapshot.peak_frames,
        snapshot.peak_bytes,
        snapshot.peak_audio_bytes,
        snapshot.max_video_age_ms
    );
}

#[tokio::test]
async fn p4_06_real_device_client_grants_callbacks_and_local_controls() {
    with_db_context(
        Harness::default(),
        |f, h| Box::pin(signed_pipeline(f, h)),
        Harness::close,
    )
    .await;
}
