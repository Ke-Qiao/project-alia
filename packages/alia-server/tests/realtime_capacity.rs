//! Isolated process so no other test is borrowing provider slots.
#![cfg(feature = "llm-gemini")]
use alia_server::providers::realtime::{RealtimeSession, SESSION_LIMIT, active_sessions};
use std::time::Duration;
use tokio::{net::TcpListener, task::JoinSet, time::timeout};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn p4_04_stalled_handshakes_are_counted_and_all_slots_return() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let stop = CancellationToken::new();
    let mut attempts = JoinSet::new();
    let mut sockets = Vec::new();
    assert_eq!(active_sessions(), 0);
    timeout(Duration::from_secs(5), async {
        for _ in 0..SESSION_LIMIT {
            let cancel = stop.clone();
            let endpoint = url.clone();
            attempts.spawn(async move {
                let failure =
                    RealtimeSession::connect(&endpoint, "gemini-4-live", "", "", &[], cancel)
                        .await
                        .err()
                        .unwrap();
                assert!(failure.to_string().contains("cancelled"));
            });
            sockets.push(listener.accept().await.unwrap().0);
        }
        assert_eq!(active_sessions(), SESSION_LIMIT);
        let failure = RealtimeSession::connect(&url, "gemini-4-live", "", "", &[], stop.clone())
            .await
            .err()
            .unwrap();
        assert!(failure.to_string().contains("connection limit"));
        stop.cancel();
        while let Some(joined) = attempts.join_next().await {
            joined.unwrap();
        }
    })
    .await
    .expect("overload must fail before the 10 second handshake timer");
    drop(sockets);
    assert_eq!(active_sessions(), 0);
    eprintln!(
        "P4-04 sessions_before=0 handshake_peak={SESSION_LIMIT} overflow_rejected=1 sessions_after=0"
    );
}
