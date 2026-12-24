//! Production Live adapter against a loopback WebSocket protocol peer.
//! Cross-layer counterparts run under duplex_playback::realtime.
#![cfg(feature = "llm-gemini")]
#[path = "realtime_live/peer.rs"]
mod peer;
#[path = "realtime_live/pressure.rs"]
mod pressure;

use alia_server::providers::{
    ToolDefinition, ToolResult,
    realtime::{LiveEvent, LiveInput, RealtimeSession},
};
use peer::{Endpoint, MODEL, Peer, bounded, jpeg, pcm};
use serde_json::json;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

async fn connect(
    server: &Endpoint,
    tools: &[ToolDefinition],
    cancel: CancellationToken,
) -> (RealtimeSession, Peer) {
    let url = server.url();
    let (session, (peer, setup)) = tokio::join!(
        bounded(RealtimeSession::connect(&url, MODEL, "", "", tools, cancel)),
        server.accept()
    );
    if !tools.is_empty() {
        let f = &setup["tools"][0]["functionDeclarations"][0];
        assert!(f["name"] == "probe" && f["behavior"] == "BLOCKING");
        assert!(f["parametersJsonSchema"]["properties"]["value"]["type"] == "integer");
    }
    (session.expect("loopback setup"), peer)
}

async fn start(session: &RealtimeSession, peer: &mut Peer, marker: i16) {
    let up = session.sender();
    up.send(LiveInput::Start).await.unwrap();
    assert!(peer.input("activityStart").await == json!({}));
    let voice = pcm(marker, 1_600);
    up.send(LiveInput::Audio(voice.clone())).await.unwrap();
    peer.expect_blob("audio", &voice).await;
}

async fn end(session: &RealtimeSession, peer: &mut Peer) {
    session.sender().send(LiveInput::End).await.unwrap();
    assert!(peer.input("activityEnd").await == json!({}));
}

async fn audio(session: &mut RealtimeSession, expected: &[u8]) {
    let LiveEvent::Audio(decoded) = bounded(session.recv()).await.unwrap() else {
        panic!("expected native PCM");
    };
    assert_eq!(decoded.len(), expected.len());
    assert!(decoded == expected, "downlink sample mismatch");
}

#[tokio::test]
async fn p4_01_barge_in_before_turn_complete_and_exchange_two_turns_on_one_socket() {
    let server = Endpoint::bind().await;
    let (mut session, mut peer) = connect(&server, &[], CancellationToken::new()).await;
    let up = session.sender();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    up.send(LiveInput::Start).await.unwrap();
    assert!(peer.input("activityStart").await == json!({}));
    for marker in 1..=2 {
        tick.tick().await;
        let voice = pcm(marker.into(), 16_000);
        let camera = jpeg(marker);
        up.send(LiveInput::Audio(voice.clone())).await.unwrap();
        up.send(LiveInput::Video(camera.clone())).await.unwrap();
        peer.expect_blob("audio", &voice).await;
        peer.expect_blob("video", &camera).await;
    }
    tick.tick().await;
    let image = jpeg(3);
    up.send(LiveInput::Image(image.clone())).await.unwrap();
    up.send(LiveInput::Text("fixture".into())).await.unwrap();
    peer.expect_blob("video", &image).await;
    assert!(peer.input("text").await == "fixture");
    end(&session, &mut peer).await;
    let answer = pcm(7, 2_400);
    peer.audio(&answer).await;
    audio(&mut session, &answer).await;
    // No turnComplete is sent until the second voice segment arrives.
    start(&session, &mut peer, 4).await;
    peer.send(json!({"serverContent":{
        "interrupted":true,"turnComplete":true,"interactionStatus":"IDLE"
    }}))
    .await;
    assert!(matches!(
        bounded(session.recv()).await,
        Ok(LiveEvent::Interrupted)
    ));
    assert!(matches!(
        bounded(session.recv()).await,
        Ok(LiveEvent::Complete)
    ));
    end(&session, &mut peer).await;
    let final_audio = pcm(8, 2_400);
    peer.send(json!({"serverContent":{"turnComplete":true,"interactionStatus":"IN_PROGRESS"}}))
        .await;
    peer.audio(&final_audio).await;
    peer.end().await;
    audio(&mut session, &final_audio).await;
    assert!(matches!(
        bounded(session.recv()).await,
        Ok(LiveEvent::Complete)
    ));
    bounded(session.close()).await;
    peer.closed().await;
    server.no_reconnect().await;
    eprintln!(
        "P4-01 ws=1 boundaries=2 camera_samples=[0,16000] selected_image=1 texts=1 down_frames=2 barge_in_before_complete=true"
    );
}

#[tokio::test]
async fn p4_01_rejected_setup_never_uploads_media() {
    let server = Endpoint::bind().await;
    let url = server.url();
    let client = RealtimeSession::connect(&url, MODEL, "", "", &[], CancellationToken::new());
    let (result, ()) = tokio::join!(bounded(client), async {
        let (mut peer, _) = server.setup().await;
        peer.send(json!({"error":{"code":403,"status":"PERMISSION_DENIED"}}))
            .await;
        peer.closed().await;
    });
    assert!(result.is_err());
    server.no_reconnect().await;
}

async fn tool_turn(server: &Endpoint) -> (RealtimeSession, Peer) {
    let probe = ToolDefinition::new(
        "probe",
        "Synthetic counter",
        json!({"type":"object","properties":{"value":{"type":"integer"}},"required":["value"]}),
        "builtin",
    )
    .unwrap();
    let (session, mut peer) = connect(server, &[probe], CancellationToken::new()).await;
    start(&session, &mut peer, 2).await;
    end(&session, &mut peer).await;
    (session, peer)
}

#[tokio::test]
async fn p4_03_fragmented_batch_is_atomic_and_results_keep_call_identity() {
    let server = Endpoint::bind().await;
    let (mut session, mut peer) = tool_turn(&server).await;
    // Poll at each partial argument to ensure no incomplete call escapes.
    let cuts = [
        r#"{"toolCall":{"functionCalls":[{"id":"a","name":"probe","args":{"value":"#,
        r#"1}},{"id":"b","name":"probe","args":{"value":"#,
        r#"2}}]}}"#,
    ];
    for (i, cut) in cuts.iter().enumerate() {
        if i != 2 {
            tokio::select! {
                biased;
                _ = session.recv() => panic!("incomplete batch escaped"),
                _ = peer.fragment(i as u8, cut, false) => {},
            }
        } else {
            peer.fragment(i as u8, cut, true).await;
        }
    }
    let LiveEvent::Calls(calls) = bounded(session.recv()).await.unwrap() else {
        panic!("expected one complete batch")
    };
    assert_eq!(calls.len(), 2);
    let results: Vec<_> = calls
        .iter()
        .enumerate()
        .map(|(i, call)| {
            assert!(call.call_id == ["a", "b"][i] && call.tool_name == "probe");
            assert!(call.arguments == json!({"value":i+1}));
            (
                call.tool_name.clone(),
                ToolResult {
                    call_id: call.call_id.clone(),
                    success: true,
                    output: json!({"echo": i+1}),
                    presentation: None,
                    display: None,
                },
            )
        })
        .rev()
        .collect();
    session
        .sender()
        .send(LiveInput::Results(results.clone()))
        .await
        .unwrap();
    let result = peer.next().await;
    let replies = result["toolResponse"]["functionResponses"]
        .as_array()
        .unwrap();
    assert_eq!(replies.len(), 2);
    for (id, value) in [("a", 1), ("b", 2)] {
        let reply = replies
            .iter()
            .find(|f| f["id"] == id)
            .expect("original call id");
        assert!(reply["name"] == "probe");
        let response = &reply["response"];
        assert!(response["output"]["echo"] == value);
    }
    peer.end().await;
    assert!(matches!(
        bounded(session.recv()).await,
        Ok(LiveEvent::Complete)
    ));
    // There is no outstanding batch. A second receipt cannot acquire
    // the authorization for another invocation, or even reach this peer.
    assert!(
        session
            .sender()
            .send(LiveInput::Results(results))
            .await
            .is_err()
    );
    bounded(session.close()).await;
    peer.closed().await;
}

#[tokio::test]
async fn p4_03_invalid_member_or_unsupported_call_delta_never_releases_valid_prefix() {
    let server = Endpoint::bind().await;
    for invalid in [
        json!({"id":"b","name":"probe","args":"corrupt"}),
        json!({"id":"a","name":"probe","args":{"value":2}}),
        json!({"id":"b","name":"probe","partialArgs":[{"jsonPath":"$.value","numberValue":1}],"willContinue":true}),
    ] {
        let (mut session, mut peer) = tool_turn(&server).await;
        peer.send(json!({"toolCall":{"functionCalls":[
            {"id":"a","name":"probe","args":{"value":1}},invalid
        ]}}))
        .await;
        assert!(bounded(session.recv()).await.is_err());
        bounded(session.close()).await;
        peer.closed().await;
    }
}

#[tokio::test]
async fn p4_05_socket_loss_invalidates_the_old_sender_and_no_payload_is_replayed() {
    let server = Endpoint::bind().await;
    let (mut session, mut first) = tool_turn(&server).await;
    first
        .send(json!({"toolCall":{"functionCalls":[
            {"id":"a","name":"probe","args":{"value":1}}
        ]}}))
        .await;
    assert!(matches!(
        bounded(session.recv()).await,
        Ok(LiveEvent::Calls(_))
    ));
    let old = session.sender();
    drop(first);
    assert!(bounded(session.recv()).await.is_err());
    bounded(session.close()).await;
    server.no_reconnect().await;
    let (fresh, mut second) = connect(&server, &[], CancellationToken::new()).await;
    assert!(old.send(LiveInput::Audio(pcm(3, 1_600))).await.is_err());
    start(&fresh, &mut second, 9).await;
    end(&fresh, &mut second).await;
    bounded(fresh.close()).await;
    second.closed().await;
}
