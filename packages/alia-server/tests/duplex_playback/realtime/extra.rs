use super::*;

#[tokio::test]
async fn p4_04_saturated_playback_recovers_once_after_observed_resume() {
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        let mut peer = first_turn(d, &rig.endpoint, 1).await;
        peer.audio(&pcm(1500, 9600)).await;
        peer.end().await;
        signal(&d.scene.device.blocked_event).await;
        let response = d.response().await;
        let playback = d.scene.submission().unwrap();
        let first = d.scene.device.state.lock().unwrap().1.clone();
        assert_eq!(first.len(), 1600);
        d.action(Kind::Candidate, 0).await;
        d.decision(OutputDecision::PauseRequested).await;
        d.scene.command_count(&response, 1).await;
        let candidate = d.sequence;
        d.action(Kind::Hold, 0).await;
        d.decision(OutputDecision::PauseRequested).await;
        d.scene.command_count(&response, 2).await;
        let explicit = d.sequence;
        d.action(Kind::Backchannel, candidate).await;
        d.decision(OutputDecision::Unchanged).await;
        assert_eq!(
            playback.try_begin_output().unwrap_err(),
            OutputBlocked::Held
        );
        assert!(*d.scene.device.state.lock().unwrap().1.as_slice() == first);
        d.scene.wire.lose_control_ack.store(true, Ordering::SeqCst);
        d.action(Kind::Continue, explicit).await;
        d.decision(OutputDecision::ResumeRequested).await;
        d.scene.command_count(&response, 3).await;
        assert_eq!(d.scene.wire.observations.load(Ordering::SeqCst), 1);
        assert_eq!(
            d.scene.wire.last_observed_control.load(Ordering::SeqCst),
            3 * 4 + 2
        );
        let samples = Mutex::new(Vec::new());
        eventually(|| async {
            samples.lock().unwrap().extend(d.scene.drain());
            playback.end_accepted() && samples.lock().unwrap().len() >= 6400
        })
        .await;
        let samples = samples.into_inner().unwrap();
        assert_eq!(samples.len(), 6400);
        assert!(samples.starts_with(&first));
        assert_eq!(playback.snapshot(1).submitted_source_frames, Some(6400));
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 1);
        assert_eq!(d.scene.device.blocked.load(Ordering::SeqCst), 0);
        eprintln!("P4-04 full_playback=1600 released=6400 observed_resume=1 duplicate_frames=0");
    }
    with_live(1, 1600, false, exercise).await;
}

#[tokio::test]
async fn p4_05_replacement_during_lost_resume_ack_never_reopens_retired_output() {
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        let mut peer = first_turn(d, &rig.endpoint, 2).await;
        peer.audio(&pcm(700, 4800)).await;
        peer.end().await;
        signal(&d.scene.device.ended_event).await;
        let response = d.response().await;
        let original = d.scene.submission().unwrap();
        d.action(Kind::Hold, 0).await;
        d.decision(OutputDecision::PauseRequested).await;
        d.scene.command_count(&response, 1).await;
        d.scene.wire.lose_control_ack.store(true, Ordering::SeqCst);
        d.scene.wire.hold_observation.store(true, Ordering::SeqCst);
        d.action(Kind::Continue, d.sequence).await;
        d.decision(OutputDecision::ResumeRequested).await;
        signal(&d.scene.wire.observation_ready).await;
        assert_eq!(d.scene.wire.observations.load(Ordering::SeqCst), 1);
        assert_eq!(
            d.scene.wire.last_observed_control.load(Ordering::SeqCst),
            2 * 4 + 2
        );
        let previous = d.scene.scope;
        d.reopen().await;
        assert_ne!(previous.session_id, d.scene.scope.session_id);
        d.scene.wire.release_observation.add_permits(1);
        eventually(|| async { !original.is_live() }).await;
        assert!(original.try_begin_output().is_err());
        let before = original.snapshot(1).submitted_source_frames;
        peer.closed().await;
        rig.endpoint.no_reconnect().await;
        assert_eq!(original.snapshot(2).submitted_source_frames, before);
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 1);
        assert!(d.scene.device.queued.lock().unwrap().is_empty());
        assert_eq!(d.scene.wire.controls.lock().unwrap().len(), 2);
        eprintln!(
            "P4-05 replaced_session=1 resume_ack_lost=1 stale_observe=1 retired_delta=0 replay=0"
        );
    }
    with_live(1, 4096, false, exercise).await;
}

#[tokio::test]
async fn p4_04_stale_camera_and_prior_grant_do_not_cross_the_setup_barrier() {
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        d.grant(true, true).await;
        d.action(Kind::Begin, 0).await;
        d.admitted().await;
        let (mut peer, _) = rig.endpoint.setup().await;
        d.send(Event::CameraJpeg(jpeg(7))).await;
        d.action(Kind::Continue, 0).await;
        d.decision(OutputDecision::Unchanged).await;
        tokio::time::sleep(Duration::from_millis(1550)).await;
        d.audio(300).await;
        d.action(Kind::End, 0).await;
        peer.send(json!({"setupComplete":{}})).await;
        assert!(peer.input("activityStart").await == json!({}));
        peer.expect_blob("audio", &pcm(300, 1600)).await;
        assert!(peer.input("activityEnd").await == json!({}));
        d.grant(false, false).await;
        peer.closed().await;
        d.generation -= 1;
        d.send(Event::CameraJpeg(jpeg(8))).await;
        d.audio(111).await;
        d.generation += 1;
        rig.endpoint.no_reconnect().await;
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 0);
        eprintln!("P4-04 stale_age_ms>=1550 limit_ms=1500 camera_sent=0 late_uploads=0");
    }
    with_live(1, 4096, false, exercise).await;
}

#[tokio::test]
async fn p4_02_correction_retires_draft_and_keeps_the_original_charges() {
    use sea_orm::{DatabaseBackend, Statement};
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        let mut original = first_turn(d, &rig.endpoint, 11).await;
        original.audio(&pcm(123, 2400)).await;
        d.turn += 1;
        d.sample_offset = 0;
        d.action(Kind::Correct, 0).await;
        d.admitted().await;
        original.closed().await;
        let (mut peer, _) = rig.endpoint.accept().await;
        assert!(peer.input("activityStart").await == json!({}));
        d.audio(12).await;
        d.action(Kind::End, 0).await;
        peer.expect_blob("audio", &pcm(12, 1600)).await;
        assert!(peer.input("activityEnd").await == json!({}));
        let reply = pcm(300, 2400);
        peer.audio(&reply).await;
        peer.end().await;
        d.check_delivery(&reply).await;
        let row = d
            .scene
            .f
            .db
            .query_one(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT count(*) AS attempts, count(DISTINCT u.value->>'generation') AS bindings,
                    sum(jsonb_array_length(u.value->'steps')) AS steps
             FROM voice_todos t CROSS JOIN LATERAL jsonb_each(t.attempt_usage) u
             WHERE t.owner_id=$1 AND t.live AND t.revision=2 AND t.attempt_count=2",
                [d.scene.f.user.into()],
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.try_get::<i64>("", "attempts").unwrap(), 2);
        assert_eq!(row.try_get::<i64>("", "bindings").unwrap(), 1);
        assert_eq!(row.try_get::<i64>("", "steps").unwrap(), 2);
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 1);
        eprintln!("P4-02 correction attempts=2 charged_steps=2 bindings=1 connections=2 outputs=1");
    }
    with_live(1, 4096, false, exercise).await;
}

// A completed proposal can reach Playback only after the native turn closes.
// Saturate a concurrent transport on the same runtime while that delivery is
// blocked. This preserves the freeze rule even in the combined stress case.
#[tokio::test]
async fn p4_04_bidirectional_pressure_and_stalled_playback_do_not_starve_controls() {
    use alia_server::providers::realtime::{
        LiveEvent, LiveInput, RX_LIMIT, RealtimeSession, TX_LIMIT,
    };
    use rand::{Rng, SeedableRng};
    use tokio::task::JoinSet;
    const SEED: u64 = 0x414c_4941;
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        let mut original = first_turn(d, &rig.endpoint, 9).await;
        original.audio(&pcm(800, 9600)).await;
        original.end().await;
        signal(&d.scene.device.blocked_event).await;
        let response = d.response().await;
        let playback = d.scene.submission().unwrap();
        let stop = CancellationToken::new();
        let url = rig.endpoint.url();
        let (link, (mut peer, _)) = tokio::join!(
            bounded(RealtimeSession::connect(
                &url,
                peer::MODEL,
                "",
                "",
                &[],
                stop.clone()
            )),
            rig.endpoint.accept()
        );
        let mut link = link.unwrap();
        let sender = link.sender();
        sender.send(LiveInput::Start).await.unwrap();
        assert!(peer.input("activityStart").await == json!({}));
        sender.send(LiveInput::Audio(pcm(31, 1600))).await.unwrap();
        peer.expect_blob("audio", &pcm(31, 1600)).await;
        sender.send(LiveInput::End).await.unwrap();
        assert!(peer.input("activityEnd").await == json!({}));
        for n in 0..=RX_LIMIT {
            peer.audio(&pcm(n as i16, 480)).await;
        }
        assert!(matches!(link.recv().await, Ok(LiveEvent::Audio(_))));
        bounded(async {
            while link.stats().rx_peak != RX_LIMIT {
                tokio::task::yield_now().await;
            }
        })
        .await;
        sender.send(LiveInput::Start).await.unwrap();
        let mut writers = JoinSet::new();
        let mut rng = rand::rngs::StdRng::seed_from_u64(SEED);
        let (notify, blocked) = tokio::sync::oneshot::channel();
        writers.spawn(async move {
            for n in 0..512 {
                let input = LiveInput::Audio(pcm(rng.random_range(1..128), 16000));
                let write = sender.send(input);
                tokio::pin!(write);
                tokio::select! {
                    result=&mut write => result.unwrap(),
                    _=tokio::time::sleep(Duration::from_millis(50)) => {
                        notify.send(n).unwrap();
                        let _=write.await;
                        return;
                    }
                }
            }
            panic!("seed 0x414c4941 failed to saturate the loopback socket")
        });
        let before = bounded(blocked).await.unwrap();
        for _ in 1..TX_LIMIT {
            let sender = link.sender();
            writers.spawn(async move {
                let _ = sender.send(LiveInput::Audio(pcm(1, 16000))).await;
            });
        }
        bounded(async {
            while link.stats().tx_peak != TX_LIMIT {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert_eq!(d.scene.device.state.lock().unwrap().1.len(), 1600);
        let start = tokio::time::Instant::now();
        tokio::time::timeout(Duration::from_millis(950), async {
            d.action(Kind::Hold, 0).await;
            d.decision(OutputDecision::PauseRequested).await;
            d.scene.command_count(&response, 1).await;
            assert_eq!(
                playback.try_begin_output().unwrap_err(),
                OutputBlocked::Held
            );
            d.action(Kind::Stop, 0).await;
            d.decision(OutputDecision::Cancelled).await;
            eventually(|| async {
                !playback.is_live() && d.scene.device.blocked.load(Ordering::SeqCst) == 0
            })
            .await;
        })
        .await
        .expect("seed=0x414c4941 blocked playback + RX + TX -> Hold -> Stop");
        let latency = start.elapsed().as_millis();
        let stats = link.stats();
        assert_eq!((stats.tx_peak, stats.rx_peak), (TX_LIMIT, RX_LIMIT));
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(1), async {
            link.close().await;
            while let Some(done) = writers.join_next().await {
                done.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(writers.is_empty() && d.scene.device.queued.lock().unwrap().is_empty());
        drop(peer);
        original.closed().await;
        rig.endpoint.no_reconnect().await;
        eprintln!(
            "P4-04 seed={SEED:#x} playback=1600 rx_peak={} tx_peak={} tcp_prefix={before} hold_stop_ms={latency} deadline_ms=950 writers=0 pending=0",
            stats.rx_peak, stats.tx_peak
        );
    }
    with_live(1, 1600, false, exercise).await;
}

#[tokio::test]
async fn p4_02_barge_in_during_playback_isolates_an_unheard_provider_tail() {
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        let mut old = first_turn(d, &rig.endpoint, 11).await;
        old.audio(&pcm(1200, 4800)).await;
        old.end().await;
        signal(&d.scene.device.ended_event).await;
        let original = d.scene.submission().unwrap();
        let id = original.identity.playback_id.to_string();
        d.scene.device.submit_frames(&id, 320);
        assert_eq!(original.snapshot(1).submitted_source_frames, Some(320));
        d.action(Kind::Begin, 0).await;
        d.admitted().await;
        old.closed().await;
        assert!(!original.is_live());
        assert!(original.try_begin_output().is_err());
        assert!(d.scene.device.queued.lock().unwrap().is_empty());
        let (mut peer, _) = rig.endpoint.accept().await;
        assert!(peer.input("activityStart").await == json!({}));
        d.audio(22).await;
        d.action(Kind::End, 0).await;
        peer.expect_blob("audio", &pcm(22, 1600)).await;
        assert!(peer.input("activityEnd").await == json!({}));
        let fresh = pcm(2400, 2400);
        peer.audio(&fresh).await;
        peer.end().await;
        d.check_delivery(&fresh).await;
        assert_eq!(original.snapshot(2).submitted_source_frames, Some(320));
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 2);
        eprintln!(
            "P4-02 playback_barge_in=1 submitted_old=320/3200 presented=unknown old_delta=0 new_socket=1"
        );
    }
    with_live(1, 4096, false, exercise).await;
}
