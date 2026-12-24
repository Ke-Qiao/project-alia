//! Run the field generator and signed Playback RPC locally. The simulated
//! backend reports callback submissions, never an ALSA or audible result.
use super::*;
use futures::StreamExt;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn field_stream_crosses_signed_playback_and_stays_live_until_stop() {
    with_scene(6400, |s| async move {
        let (producer, response) = s.output().await;
        let budget = ResponseAudioBudget::for_response(response.response_id).unwrap();
        let mut live = Live {
            channel: Some(s.channel.clone()),
            service: Some(s.service.clone()),
            ..Default::default()
        };
        let mut reference = field_media_stream(
            budget.clone(),
            CancellationToken::new(),
            Arc::new(AtomicBool::new(true)),
        );
        let first = reference.next().await.unwrap().unwrap();
        let expected: Vec<_> = first.data.chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]])).collect();
        drop(first);
        drop(reference);
        assert_eq!(expected.len(), 6400);
        assert!(expected[..3200].iter().any(|&v| v != 0));
        assert!(expected[3200..].iter().all(|&v| v == 0));

        let tone = start_media(&mut live, &s.f, &response, producer.scope()).await;
        let mut delivery = live.media.pop().unwrap();
        tokio::select! {
            ready = &mut delivery => {
                let row = ready.unwrap().unwrap();
                panic!("early field termination: {:?} offered={} accepted={} submitted={:?}",row.status,row.offered_frames,row.accepted_frames,row.submitted_frames);
            },
            () = eventually(|| async { s.device.state.lock().unwrap().1.len() == 6400 }) => {}
        }
        assert!(!tone.load(Ordering::Acquire));
        let playback = s.submission().unwrap();
        assert_eq!(playback.identity.scope, producer.scope());
        assert_eq!(playback.backend.boundary, SubmissionBoundary::CpalCallbackBuffer);
        assert!(s.drain() == expected, "first field PCM changed during delivery");
        eventually(|| async {
            let rows = s.service.list_deliveries(s.f.user, response.response_id).await.unwrap();
            rows.iter().any(|row| row.submitted_frames == Some(6400) && row.presented_frames.is_none())
        }).await;
        assert!(!delivery.is_finished());
        producer.output().retire();
        let result = tokio::time::timeout(Duration::from_secs(5), delivery).await.unwrap().unwrap().unwrap();
        assert_eq!(result.status, DeliveryStatus::Cancelled);
        assert_eq!(result.submitted_frames, Some(6400));
        assert_eq!(result.presented_frames, None);
        assert_eq!(s.wire.pushes.load(Ordering::SeqCst), 1);
        assert_eq!(budget.reserved_bytes(), 0);
        eprintln!("field_stream backend=callback initial_frames=6400 tone_frames=3200 submitted=6400 cancelled=1 pushes=1 reserved=0");
    }).await;
}
