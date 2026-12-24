//! VoiceSession gRPC -> Live adapter -> Host/Execution -> Delivery ->
//! Embedded PlaybackService. Only the model WebSocket, hardware and effects
//! are synthetic. Each test owns fresh SQL schemas and simulated device stores.
use super::*;
use alia_proto::voice::{OutputDecision, live_action::Kind, live_frame::Event};
use alia_server::state::AppState;
use harness::{DeviceLink, with_live};
use peer::{Endpoint, Peer, bounded, jpeg, pcm};

#[path = "realtime/effects.rs"]
mod effects;
#[path = "realtime/extra.rs"]
mod extra;
#[path = "realtime/harness.rs"]
mod harness;
#[path = "../realtime_live/peer.rs"]
mod peer;
#[path = "realtime/saturation.rs"]
mod saturation;

async fn first_turn(device: &mut DeviceLink, endpoint: &Endpoint, marker: i16) -> Peer {
    device.grant(true, false).await;
    device.action(Kind::Begin, 0).await;
    device.audio(marker).await;
    device.action(Kind::End, 0).await;
    device.admitted().await;
    let (mut peer, _) = endpoint.accept().await;
    assert!(peer.input("activityStart").await == json!({}));
    peer.expect_blob("audio", &pcm(marker, 1600)).await;
    assert!(peer.input("activityEnd").await == json!({}));
    peer
}

#[tokio::test]
async fn p4_01_manual_av_interrupts_one_response_and_submits_the_next_once() {
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        d.grant(true, true).await;
        d.action(Kind::Begin, 0).await;
        d.admitted().await;
        let (mut peer, setup) = rig.endpoint.accept().await;
        assert!(setup.get("tools").is_none());
        assert!(peer.input("activityStart").await == json!({}));
        let start = tokio::time::Instant::now();
        for tick in 0..=12 {
            tokio::time::sleep_until(start + Duration::from_millis(tick * 100)).await;
            let marker = 1 + tick as u8;
            assert_eq!(d.sample_offset, tick * 1600);
            d.audio(marker.into()).await;
            if tick == 0 || tick == 12 {
                d.send(Event::CameraJpeg(jpeg(marker))).await;
            }
            peer.expect_blob("audio", &pcm(marker.into(), 1600)).await;
            if tick == 0 || tick == 12 {
                peer.expect_blob("video", &jpeg(marker)).await;
            }
        }
        tokio::time::sleep(Duration::from_millis(1010)).await;
        d.send(Event::ImageJpeg(jpeg(15))).await;
        d.send(Event::Text("fixture".into())).await;
        d.action(Kind::End, 0).await;
        d.action(Kind::End, 0).await;
        peer.expect_blob("video", &jpeg(15)).await;
        assert!(peer.input("text").await == "fixture");
        assert!(peer.input("activityEnd").await == json!({}));
        peer.audio(&pcm(511, 2400)).await;
        // No registration or effect admission for an unfinished candidate.
        assert!(d.scene.wire.registrations.lock().unwrap().is_empty());
        d.action(Kind::Begin, 0).await;
        d.audio(22).await;
        d.admitted().await;
        assert!(peer.input("activityStart").await == json!({}));
        peer.expect_blob("audio", &pcm(22, 1_600)).await;
        peer.send(json!({"serverContent":{"interrupted":true,"turnComplete":true,"interactionStatus":"IDLE"}})).await;
        d.action(Kind::End, 0).await;
        d.action(Kind::End, 0).await;
        assert!(peer.input("activityEnd").await == json!({}));
        let a = pcm(2800, 2400);
        let b = pcm(900, 2400);
        peer.audio(&a).await;
        peer.audio(&b).await;
        peer.end().await;
        d.check_delivery(&[a, b].concat()).await;
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 1);
        assert_eq!(d.scene.wire.registrations.lock().unwrap().len(), 1);
        assert_eq!(d.turn, 2);
        rig.endpoint.no_reconnect().await;
        eprintln!(
            "P4-01 grpc=1 ws=1 turns=2 camera_samples=[0,19200] outputs=1 pushes=1 sent=received=submitted=3200 presented=unknown"
        );
    }
    with_live(1, 4096, false, exercise).await;
}

#[tokio::test]
async fn p4_02_paused_playback_checks_original_hold_then_retires_without_replay() {
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        let mut peer = first_turn(d, &rig.endpoint, 2).await;
        peer.audio(&pcm(1200, 4800)).await;
        peer.end().await;
        let response = d.response().await;
        signal(&d.scene.device.ended_event).await;
        let original = d.scene.submission().unwrap();
        let id = original.identity.playback_id.to_string();
        d.scene.device.submit_frames(&id, 320);
        d.scene.wire.lose_control_ack.store(true, Ordering::SeqCst);
        d.action(Kind::Hold, 0).await;
        d.decision(OutputDecision::PauseRequested).await;
        let hold = d.sequence;
        d.scene.command_count(&response, 1).await;
        assert_eq!(d.scene.wire.observations.load(Ordering::SeqCst), 1);
        assert_eq!(d.scene.wire.last_observed_control.load(Ordering::SeqCst), 5);
        d.action(Kind::Continue, hold - 1).await;
        d.decision(OutputDecision::Unchanged).await;
        assert_eq!(
            original.try_begin_output().unwrap_err(),
            OutputBlocked::Held
        );
        assert_eq!(original.snapshot(1).submitted_source_frames, Some(320));
        d.action(Kind::Continue, hold).await;
        d.decision(OutputDecision::ResumeRequested).await;
        d.scene.command_count(&response, 2).await;
        d.action(Kind::Continue, hold).await;
        d.decision(OutputDecision::Unchanged).await;
        eventually(|| async {
            d.scene
                .session
                .observe_control(&d.scene.scope)
                .is_ok_and(|v| v.phase == ControlPhase::Running)
        })
        .await;
        d.scene.device.submit_frames(&id, 160);
        d.action(Kind::Stop, 0).await;
        d.decision(OutputDecision::Cancelled).await;
        eventually(|| async { !original.is_live() }).await;
        assert_eq!(original.snapshot(2).submitted_source_frames, Some(480));
        // Reinject a complete native payload on the original response, with
        // a distinct key so idempotent lookup alone cannot satisfy this test.
        let mut late = d.scene.native(&response).await;
        late.output_key = "late-native-after-stop".into();
        let result = bounded(d.scene.service.deliver_audio(late)).await;
        assert!(result.is_err() || result.is_ok_and(|r| r.status == DeliveryStatus::Cancelled));
        // A callback that already captured the device submission can also
        // arrive after retirement. Neither its samples nor End are accepted.
        let accepted = original.accepted();
        assert_eq!(accepted, 3200);
        assert!(
            !d.scene
                .device
                .submit_audio(&original, accepted, &[17; 160])
                .unwrap()
        );
        assert!(!d.scene.device.end_submission(&original, accepted).unwrap());
        assert_eq!(original.accepted(), accepted);
        assert_eq!(original.snapshot(3).submitted_source_frames, Some(480));
        assert!(original.try_begin_output().is_err());
        assert!(d.scene.device.queued.lock().unwrap().is_empty());
        assert_eq!(d.scene.wire.controls.lock().unwrap().len(), 2);
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 1);
        peer.closed().await;
        rig.endpoint.no_reconnect().await;
        eprintln!(
            "P4-02 hold=1 invalid_continue=1 applied_continue=1 stop=1 submitted=[320,320,480,480] pause_ack_lost=1 observe=1 late_audio=0 late_end=0"
        );
    }
    with_live(1, 4096, false, exercise).await;
}

#[tokio::test]
async fn p4_04_slow_setup_conflates_video_and_keeps_audio_and_stop_deliverable() {
    use rand::{Rng, SeedableRng};
    const SEED: u64 = 0x414c_4941;
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        d.grant(true, true).await;
        d.action(Kind::Begin, 0).await;
        d.admitted().await;
        let (mut peer, _) = rig.endpoint.setup().await;
        let mut rng = rand::rngs::StdRng::seed_from_u64(SEED);
        let mut inputs = Vec::new();
        let mut latest = 0;
        let mut capture = std::time::Instant::now();
        let mut age_ms = 0;
        let mut cameras = 0;
        let start = tokio::time::Instant::now();
        for n in 1..=127 {
            if inputs.len() < 7 && (rng.random_ratio(1, 4) || n == 1) {
                tokio::time::sleep_until(start + Duration::from_millis(inputs.len() as u64 * 100))
                    .await;
                d.audio(n).await;
                inputs.push(n);
            } else {
                // Reserve one distinct image for the last capture in the burst.
                latest = if n == 127 { 31 } else { (n % 31) as u8 };
                capture = std::time::Instant::now();
                d.send(Event::CameraJpeg(jpeg(latest))).await;
                cameras += 1;
            }
        }
        assert_eq!((latest, cameras, inputs.len()), (31, 120, 7));
        d.action(Kind::End, 0).await;
        // Observe a rejected Continue after the queued End before allowing setup.
        d.action(Kind::Continue, 0).await;
        d.decision(OutputDecision::Unchanged).await;
        peer.send(json!({"setupComplete":{}})).await;
        assert!(peer.input("activityStart").await == json!({}));
        let mut received = 0;
        let mut frames = 0;
        loop {
            let packet = peer.next().await;
            let message = &packet["realtimeInput"];
            if message.get("activityEnd").is_some() {
                break;
            }
            if let Some(blob) = message.get("video") {
                frames += 1;
                age_ms = capture.elapsed().as_millis();
                assert!(age_ms < 1500, "stale camera burst");
                assert!(
                    blob["data"]
                        == base64::Engine::encode(
                            &base64::engine::general_purpose::STANDARD,
                            jpeg(latest)
                        )
                );
            } else {
                assert!(
                    message["audio"]["data"]
                        == base64::Engine::encode(
                            &base64::engine::general_purpose::STANDARD,
                            pcm(inputs[received], 1600)
                        )
                );
                received += 1;
            }
        }
        assert_eq!(frames, 1);
        assert_eq!(inputs.len(), received);
        peer.audio(&pcm(4000, 9600)).await;
        peer.end().await;
        signal(&d.scene.device.blocked_event).await;
        let original = d.scene.submission().unwrap();
        let peak = d.scene.device.state.lock().unwrap().1.len();
        assert_eq!(peak, 1600);
        let response = d.response().await;
        bounded(async {
            d.action(Kind::Hold, 0).await;
            d.scene.command_count(&response, 1).await;
            d.action(Kind::Stop, 0).await;
            eventually(|| async {
                !original.is_live() && d.scene.device.blocked.load(Ordering::SeqCst) == 0
            })
            .await;
        })
        .await;
        assert!(d.scene.device.queued.lock().unwrap().is_empty());
        eprintln!(
            "P4-04 seed={SEED:#x} camera={cameras} dropped={} max_age_ms={age_ms} voice={received} native_peak={peak} blocked_after_stop=0",
            cameras - frames
        );
    }
    with_live(1, 1600, false, exercise).await;
}

#[tokio::test]
async fn p4_06_two_owners_revoke_independent_grants_without_cross_device_output() {
    async fn exercise(mut rig: harness::Rig) {
        let (a, b) = rig.devices.split_at_mut(1);
        let (a, b) = (&mut a[0], &mut b[0]);
        assert_ne!(a.scene.f.user, b.scene.f.user);
        a.grant(true, true).await;
        a.action(Kind::Begin, 0).await;
        a.audio(17).await;
        a.send(Event::CameraJpeg(jpeg(5))).await;
        a.admitted().await;
        let (mut first, _) = rig.endpoint.accept().await;
        assert!(first.input("activityStart").await == json!({}));
        first.expect_blob("audio", &pcm(17, 1600)).await;
        first.expect_blob("video", &jpeg(5)).await;
        let mut second = first_turn(b, &rig.endpoint, 21).await;
        a.grant(true, false).await;
        first.closed().await;
        a.action(Kind::Begin, 0).await;
        // A compromised sender tries both an old and a fresh camera
        // sequence after revocation. Neither may precede the new voice.
        a.generation -= 1;
        a.send(Event::CameraJpeg(jpeg(6))).await;
        a.generation += 1;
        a.send(Event::CameraJpeg(jpeg(7))).await;
        a.audio(7).await;
        a.admitted().await;
        let (mut fresh, _) = rig.endpoint.accept().await;
        assert!(fresh.input("activityStart").await == json!({}));
        fresh.expect_blob("audio", &pcm(7, 1600)).await;
        a.grant(false, false).await;
        fresh.closed().await;
        a.action(Kind::Begin, 0).await;
        a.audio(9).await;
        a.send(Event::CameraJpeg(jpeg(9))).await;
        a.send(Event::Text("independent".into())).await;
        a.action(Kind::End, 0).await;
        a.admitted().await;
        let (mut restricted, _) = rig.endpoint.accept().await;
        assert!(restricted.input("activityStart").await == json!({}));
        assert!(restricted.input("text").await == "independent");
        assert!(restricted.input("activityEnd").await == json!({}));
        a.action(Kind::Stop, 0).await;
        restricted.closed().await;
        let answer = pcm(1700, 2400);
        second.audio(&answer).await;
        second.end().await;
        b.check_delivery(&answer).await;
        assert_eq!(a.scene.wire.pushes.load(Ordering::SeqCst), 0);
        assert_eq!(b.scene.wire.pushes.load(Ordering::SeqCst), 1);
        rig.endpoint.no_reconnect().await;
        eprintln!(
            "P4-06 devices=2 owners=2 camera_revoke=1 mic_revoke=1 post_revoke_uploads=0 pushes=[0,1]"
        );
    }
    with_live(2, 4096, false, exercise).await;
}

#[tokio::test]
async fn p4_06_online_update_pins_inflight_then_rebuilds_for_the_next_turn() {
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        let mut old = first_turn(d, &rig.endpoint, 1).await;
        let next = Endpoint::bind().await;
        let mut deployment = rig.state.config.deployment.clone();
        let version = deployment.version;
        deployment.version += 1;
        let alia_server::config::LlmProviderProfileSection::Gemini(provider) =
            deployment.providers.get_mut("live").unwrap()
        else {
            panic!("missing test Live provider")
        };
        provider.base_url = next.url();
        rig.state
            .modules
            .deployment
            .publish(version, deployment)
            .unwrap();
        assert_eq!(
            rig.state.modules.deployment.snapshot().unwrap().version,
            version + 1
        );
        let answer = pcm(1300, 2400);
        old.audio(&answer).await;
        old.end().await;
        d.check_delivery(&answer).await;
        d.action(Kind::Begin, 0).await;
        d.audio(2).await;
        d.action(Kind::End, 0).await;
        d.admitted().await;
        old.closed().await;
        let (mut fresh, _) = next.accept().await;
        assert!(fresh.input("activityStart").await == json!({}));
        fresh.expect_blob("audio", &pcm(2, 1600)).await;
        assert!(fresh.input("activityEnd").await == json!({}));
        let answer = pcm(2300, 2400);
        fresh.audio(&answer).await;
        fresh.end().await;
        d.check_delivery(&answer).await;
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 2);
        rig.endpoint.no_reconnect().await;
    }
    with_live(1, 4096, false, exercise).await;
}

#[path = "realtime/autoflow.rs"]
mod autoflow;
