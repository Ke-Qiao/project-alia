//! One production WebSocket, one native delivery and one cancellation scope.
//! Inject pressure at the adapter boundary. A real VoiceSession Begin would
//! retire an unheard response before starting another activity. Keep that
//! policy intact and never hand the injected traffic to the Host.
use super::*;
use alia_core::resampler::PcmResampler;
use alia_server::providers::realtime::{
    LiveEvent, LiveInput, LiveStats, PACKET_LIMIT, RX_LIMIT, RealtimeSession, TX_LIMIT,
};
use futures::{StreamExt, stream::FuturesOrdered};
use rand::{Rng, SeedableRng};
use tokio::time::{Instant, timeout};

const SEED: u64 = 0x414c_4941;
const PLAYBACK: usize = 1600;
const DEADLINE: Duration = Duration::from_millis(950);

async fn activity(link: &RealtimeSession, peer: &mut Peer, marker: i16) {
    let sender = link.sender();
    sender.send(LiveInput::Start).await.unwrap();
    assert!(peer.input("activityStart").await == json!({}));
    sender
        .send(LiveInput::Audio(pcm(marker, 1600)))
        .await
        .unwrap();
    peer.expect_blob("audio", &pcm(marker, 1600)).await;
    sender.send(LiveInput::End).await.unwrap();
    assert!(peer.input("activityEnd").await == json!({}));
}

async fn native_reply(link: &mut RealtimeSession, peer: &mut Peer) -> Vec<i16> {
    activity(link, peer, 1).await;
    let mut resampler = PcmResampler::new(24_000, 16_000).unwrap();
    let mut samples = Vec::new();
    for marker in [300, 600, 900, 1200] {
        let expected = pcm(marker, 2400);
        peer.audio(&expected).await;
        let LiveEvent::Audio(bytes) = bounded(link.recv()).await.unwrap() else {
            panic!("expected native Live audio");
        };
        assert!(bytes == expected);
        let chunk: Vec<_> = bytes
            .chunks_exact(2)
            .map(|b| f64::from(i16::from_le_bytes([b[0], b[1]])))
            .collect();
        samples.extend(resampler.push(&chunk).unwrap());
    }
    peer.end().await;
    assert!(matches!(
        bounded(link.recv()).await,
        Ok(LiveEvent::Complete)
    ));
    samples.extend(resampler.finish().unwrap());
    assert_eq!(samples.len(), 4 * PLAYBACK);
    samples.into_iter().map(|v| v.round() as i16).collect()
}

fn simultaneous(scene: &Scene, link: &RealtimeSession) -> LiveStats {
    // Hold the device queue lock across the adapter's joint RX/TX snapshot.
    // Three independent high water marks cannot establish this condition.
    let queue = scene.device.state.lock().unwrap();
    assert_eq!(queue.1.len(), scene.device.capacity);
    assert_eq!(scene.device.blocked.load(Ordering::SeqCst), 1);
    let stats = link.stats();
    assert_eq!((stats.rx_current, stats.tx_current), (RX_LIMIT, TX_LIMIT));
    assert_eq!((stats.rx_peak, stats.tx_peak), (RX_LIMIT, TX_LIMIT));
    assert_eq!(
        (stats.rx_bytes, stats.tx_bytes),
        (stats.rx_bytes_peak, stats.tx_bytes_peak)
    );
    assert!((1..=PACKET_LIMIT * RX_LIMIT).contains(&stats.rx_bytes_peak));
    assert!((1..=PACKET_LIMIT * TX_LIMIT).contains(&stats.tx_bytes_peak));
    stats
}

async fn exercise(scene: Scene, resume: bool) {
    let endpoint = Endpoint::bind().await;
    let cancel = CancellationToken::new();
    let url = endpoint.url();
    let (connected, (mut peer, _)) = tokio::join!(
        bounded(RealtimeSession::connect(
            &url,
            peer::MODEL,
            "",
            "",
            &[],
            cancel.clone()
        )),
        endpoint.accept(),
    );
    let mut link = connected.unwrap();
    let (producer, response) = scene.output_until(cancel.clone()).await;
    let budget = ResponseAudioBudget::for_response(response.response_id).unwrap();
    let samples = native_reply(&mut link, &mut peer).await;
    let mut input = scene.native_pcm(&response, &samples).await;
    input.cancel = cancel.clone();
    let service = scene.service.clone();
    let mut delivery = tokio::spawn(async move { service.deliver_audio(input).await });
    media_signal(&scene.device.blocked_event, &mut delivery).await;
    let playback = scene.submission().unwrap();
    assert_eq!(playback.identity.scope, producer.scope());
    assert!(scene.device.state.lock().unwrap().1 == samples[..PLAYBACK]);

    // The peer fills the same socket's receive queue and stops reading.
    // The ping confirms the last marker entered RX before the next Start.
    activity(&link, &mut peer, 2).await;
    for i in 1..=RX_LIMIT {
        peer.audio(&pcm(i as i16, 480)).await;
    }
    peer.barrier(1).await;
    assert_eq!(link.stats().rx_current, RX_LIMIT);
    let sender = link.sender();
    sender.send(LiveInput::Start).await.unwrap();
    assert!(peer.input("activityStart").await == json!({}));
    let mut rng = rand::rngs::StdRng::seed_from_u64(SEED);
    let mut markers = Vec::new();
    let mut writes = FuturesOrdered::new();
    loop {
        while writes.len() < TX_LIMIT {
            assert!(markers.len() < 512, "seed=0x414c4941 no TCP pressure");
            let marker = rng.random_range(2000..30000);
            markers.push(marker);
            writes.push_back(sender.send(LiveInput::Audio(pcm(marker, 16000))));
        }
        // The in-flight send and all three queued sends remain pending
        // together. Preserve their futures until the recovery or stop.
        let Ok(ack) = timeout(Duration::from_millis(50), writes.next()).await else {
            break;
        };
        ack.unwrap().unwrap();
    }
    let stats = simultaneous(&scene, &link);
    let start = Instant::now();
    let elapsed = timeout(DEADLINE, async {
        assert!(producer.output().explicit_wait(Uuid::new_v4(), 0).unwrap());
        scene.command_count(&response, 1).await;
        assert_eq!(
            playback.try_begin_output().unwrap_err(),
            OutputBlocked::Held
        );
        simultaneous(&scene, &link);
        assert!(!delivery.is_finished());
        if resume {
            scene.continue_output(&producer);
            scene.command_count(&response, 2).await;
            eventually(|| async { !producer.output().is_held() }).await;
            simultaneous(&scene, &link);
        } else {
            // The same retirement cancels playback and the bound socket.
            producer.output().retire();
            assert!(cancel.is_cancelled());
            while let Some(write) = writes.next().await {
                assert!(write.is_err(), "retired write was acknowledged");
            }
            assert!(link.recv().await.is_err(), "retired RX packet escaped");
            eventually(|| async {
                !playback.is_live() && scene.device.blocked.load(Ordering::SeqCst) == 0
            })
            .await;
            assert_eq!(link.stats().tx_current, 0);
        }
        start.elapsed()
    })
    .await
    .expect("seed=0x414c4941 full RX+TX+playback -> Hold -> Continue/Stop");
    assert!(elapsed < DEADLINE);

    if resume {
        for marker in &markers {
            peer.expect_blob("audio", &pcm(*marker, 16000)).await;
        }
        while let Some(write) = writes.next().await {
            write.unwrap();
        }
        for i in 1..=RX_LIMIT {
            assert!(
                matches!(bounded(link.recv()).await, Ok(LiveEvent::Audio(bytes)) if bytes == pcm(i as i16, 480))
            );
        }
        peer.send(json!({"serverContent":{"interrupted":true,"turnComplete":true,"interactionStatus":"IDLE"}})).await;
        assert!(matches!(
            bounded(link.recv()).await,
            Ok(LiveEvent::Interrupted)
        ));
        assert!(matches!(
            bounded(link.recv()).await,
            Ok(LiveEvent::Complete)
        ));
        sender.send(LiveInput::End).await.unwrap();
        assert!(peer.input("activityEnd").await == json!({}));
        peer.end().await;
        assert!(matches!(
            bounded(link.recv()).await,
            Ok(LiveEvent::Complete)
        ));
        let drained = link.stats();
        assert_eq!((drained.rx_current, drained.tx_current), (0, 0));
        let mut played = Vec::new();
        eventually(async || {
            played.extend(scene.drain());
            delivery.is_finished()
        })
        .await;
        assert!(
            played == samples,
            "native samples missing, reordered or repeated"
        );
        submitted(&delivery.await.unwrap().unwrap(), samples.len() as u64);
    } else {
        let accepted = playback.accepted();
        assert!(
            !scene
                .device
                .submit_audio(&playback, accepted, &[17; 160])
                .unwrap()
        );
        assert!(!scene.device.end_submission(&playback, accepted).unwrap());
        assert_eq!(playback.snapshot(1).submitted_source_frames, Some(0));
        let record = bounded(delivery).await.unwrap().unwrap();
        assert_eq!(record.status, DeliveryStatus::Cancelled);
    }
    assert!(writes.is_empty());
    timeout(Duration::from_secs(1), link.close()).await.unwrap();
    let released = sender.stats();
    assert_eq!((released.rx_current, released.tx_current), (0, 0));
    assert_eq!((released.rx_bytes, released.tx_bytes), (0, 0));
    assert!(sender.send(LiveInput::Start).await.is_err());
    if resume {
        peer.closed().await;
    }
    drop(producer);
    eventually(|| async {
        cancel.is_cancelled() && scene.device.queued.lock().unwrap().is_empty()
    })
    .await;
    endpoint.no_reconnect().await;
    assert_eq!(scene.device.blocked.load(Ordering::SeqCst), 0);
    assert!(scene.device.queued.lock().unwrap().is_empty());
    assert_eq!(scene.wire.registrations.lock().unwrap().len(), 1);
    assert_eq!(scene.wire.pushes.load(Ordering::SeqCst), 1);
    assert_eq!(budget.reserved_bytes(), 0);
    eprintln!(
        "P4-04 single_ws=1 seed={SEED:#x} resume={resume} playback={PLAYBACK} rx={}/{} tx={}/{} rx_bytes_peak={} tx_bytes_peak={} hold_control_ms={} deadline_ms=950 writers=0 rx_after=0 tx_after=0 queued_bytes_after=0 blocked=0 reserved=0 pushes=1 replay=0",
        stats.rx_current,
        RX_LIMIT,
        stats.tx_current,
        TX_LIMIT,
        stats.rx_bytes_peak,
        stats.tx_bytes_peak,
        elapsed.as_millis()
    );
}

#[tokio::test]
async fn p4_04_single_socket_rx_tx_and_playback_saturate_then_resume() {
    with_scene(PLAYBACK, |scene| exercise(scene, true)).await;
}

#[tokio::test]
async fn p4_04_single_socket_rx_tx_and_playback_saturate_then_stop() {
    with_scene(PLAYBACK, |scene| exercise(scene, false)).await;
}
