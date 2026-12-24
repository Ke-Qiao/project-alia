use super::*;
use alia_server::providers::realtime::{PACKET_LIMIT, RX_LIMIT, TX_LIMIT};
use tokio::task::JoinSet;

async fn fill_downstream(session: &mut RealtimeSession, peer: &mut Peer) {
    for n in 1..=RX_LIMIT + 1 {
        peer.audio(&pcm(n as i16, 480)).await;
    }
    // Drain one packet, leaving exactly a full queue of complete packets.
    audio(session, &pcm(1, 480)).await;
    // A peak can precede the drain. Require that the peer has processed
    // the last sent marker before changing the activity state.
    peer.barrier(0).await;
    assert_eq!(session.stats().rx_peak, RX_LIMIT);
}

#[tokio::test]
async fn p4_04_consumer_timeout_discards_the_backlog_without_replay() {
    let endpoint = Endpoint::bind().await;
    let (mut session, mut peer) = connect(&endpoint, &[], CancellationToken::new()).await;
    start(&session, &mut peer, 1).await;
    end(&session, &mut peer).await;
    fill_downstream(&mut session, &mut peer).await;
    // One extra packet cannot enter the full queue. No receiver or
    // explicit cancellation can relieve the wait before its deadline.
    let started = tokio::time::Instant::now();
    peer.audio(&pcm(22, 480)).await;
    peer.closed().await;
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_secs(2));
    assert_eq!(session.stats().rx_peak, RX_LIMIT);
    assert!(bounded(session.recv()).await.is_err());
    bounded(session.close()).await;
    endpoint.no_reconnect().await;
    eprintln!(
        "P4-04 stalled_consumer_ms={} queued_after_timeout=0",
        elapsed.as_millis()
    );
}

#[tokio::test]
async fn p4_04_full_consumer_queue_resumes_in_order_or_cancels_within_deadline() {
    let endpoint = Endpoint::bind().await;
    for release in [true, false] {
        let stop = CancellationToken::new();
        let (mut session, mut peer) = connect(&endpoint, &[], stop.clone()).await;
        start(&session, &mut peer, 1).await;
        end(&session, &mut peer).await;
        fill_downstream(&mut session, &mut peer).await;
        let stats = session.stats();
        assert_eq!(stats.rx_peak, RX_LIMIT);
        assert!(stats.rx_bytes_peak > 0 && stats.rx_bytes_peak <= RX_LIMIT * PACKET_LIMIT);
        if release {
            for n in 2..=RX_LIMIT + 1 {
                audio(&mut session, &pcm(n as i16, 480)).await;
            }
            peer.end().await;
            assert!(matches!(
                bounded(session.recv()).await,
                Ok(LiveEvent::Complete)
            ));
        } else {
            stop.cancel();
            assert!(
                bounded(session.recv()).await.is_err(),
                "queued audio survived cancellation"
            );
        }
        tokio::time::timeout(Duration::from_secs(1), session.close())
            .await
            .unwrap();
        peer.closed().await;
        eprintln!(
            "P4-04 release={release} rx_peak={} rx_bytes_peak={} frame_limit={RX_LIMIT} closed=1",
            stats.rx_peak, stats.rx_bytes_peak
        );
    }
}

#[tokio::test]
async fn p4_04_stalled_tcp_reader_and_consumer_recover_or_cancel() {
    let endpoint = Endpoint::bind().await;
    for (block_downstream, release) in [(false, true), (false, false), (true, true), (true, false)]
    {
        let stop = CancellationToken::new();
        let (mut session, mut peer) = connect(&endpoint, &[], stop.clone()).await;
        start(&session, &mut peer, 1).await;
        if block_downstream {
            end(&session, &mut peer).await;
            fill_downstream(&mut session, &mut peer).await;
            session.sender().send(LiveInput::Start).await.unwrap();
        }
        // The peer deliberately stops reading. Writers own one bounded frame
        // each. The cap is a safety guard, not a memory-filling allocation.
        let mut writers = JoinSet::new();
        let sender = session.sender();
        let (blocked, wait) = tokio::sync::oneshot::channel();
        writers.spawn(async move {
            for index in 1..=512 {
                let packet = sender.send(LiveInput::Audio(pcm(1, 16_000)));
                tokio::pin!(packet);
                tokio::select! {
                    biased;
                    result = &mut packet => result.unwrap(),
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {
                        blocked.send(index).unwrap();
                        if release { packet.await.unwrap(); } else { let _ = packet.await; }
                        return;
                    }
                }
            }
            panic!("peer TCP window did not apply backpressure");
        });
        let prefix = bounded(wait).await.unwrap();
        for id in 2..=TX_LIMIT {
            let sender = session.sender();
            writers.spawn(async move {
                let packet = sender.send(LiveInput::Audio(pcm(id as i16, 16_000))).await;
                if release {
                    packet.unwrap();
                }
            });
        }
        bounded(async {
            while session.stats().tx_peak < TX_LIMIT {
                tokio::task::yield_now().await;
            }
        })
        .await;
        let stats = session.stats();
        assert!(stats.tx_peak <= TX_LIMIT);
        assert!(stats.tx_bytes_peak > 0 && stats.tx_bytes_peak <= TX_LIMIT * PACKET_LIMIT);
        assert!(stats.rx_peak <= RX_LIMIT);
        if release {
            if block_downstream {
                assert!(peer.input("activityStart").await == json!({}));
            }
            for _ in 0..prefix {
                peer.expect_blob("audio", &pcm(1, 16_000)).await;
            }
            let mut markers = std::collections::HashSet::new();
            for _ in 1..TX_LIMIT {
                use base64::{Engine, engine::general_purpose::STANDARD};
                let blob = peer.input("audio").await;
                let raw = STANDARD.decode(blob["data"].as_str().unwrap()).unwrap();
                let marker = i16::from_le_bytes([raw[0], raw[1]]);
                assert!((2..=TX_LIMIT as i16).contains(&marker));
                assert!(markers.insert(marker) && raw == pcm(marker, 16_000));
            }
            if block_downstream {
                peer.send(json!({"serverContent":{
                    "interrupted":true,"turnComplete":true,"interactionStatus":"IDLE"
                }}))
                .await;
                for n in 2..=RX_LIMIT + 1 {
                    audio(&mut session, &pcm(n as i16, 480)).await;
                }
                assert!(matches!(
                    bounded(session.recv()).await,
                    Ok(LiveEvent::Interrupted)
                ));
                assert!(matches!(
                    bounded(session.recv()).await,
                    Ok(LiveEvent::Complete)
                ));
            }
            end(&session, &mut peer).await;
            peer.end().await;
            assert!(matches!(
                bounded(session.recv()).await,
                Ok(LiveEvent::Complete)
            ));
        }
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(1), async {
            session.close().await;
            while let Some(task) = writers.join_next().await {
                task.unwrap();
            }
        })
        .await
        .unwrap();
        if release {
            peer.closed().await;
        }
        drop(peer);
        endpoint.no_reconnect().await;
        assert!(writers.is_empty());
        eprintln!(
            "P4-04 release={release} blocked_rx={block_downstream} tx_peak={} tx_bytes_peak={} frame_limit={TX_LIMIT} writers_left=0",
            stats.tx_peak, stats.tx_bytes_peak
        );
    }
}
