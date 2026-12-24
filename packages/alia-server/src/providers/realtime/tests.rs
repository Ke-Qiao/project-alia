use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use wire::{Intent, Protocol};

fn active() -> Protocol {
    let tool = ToolDefinition::new("probe", "", json!({"type":"object"}), "builtin").unwrap();
    let mut protocol = Protocol::new(&[tool]);
    protocol.sending(Intent::Start).unwrap();
    protocol.sending(Intent::Media).unwrap();
    protocol.sending(Intent::End).unwrap();
    protocol
}

fn incoming(protocol: &mut Protocol, value: Value) -> Result<VecDeque<LiveEvent>> {
    protocol.incoming(&serde_json::to_vec(&value)?)
}

fn batch(ids: &[&str]) -> Value {
    json!({"toolCall":{"functionCalls":ids.iter().map(|id|json!({"name":"probe","args":{},"id":id})).collect::<Vec<_>>()}})
}

fn receipts(ids: &[&str]) -> LiveInput {
    LiveInput::Results(
        ids.iter()
            .map(|id| {
                (
                    "probe".to_string(),
                    ToolResult {
                        call_id: (*id).to_string(),
                        success: true,
                        output: json!(false),
                        display: None,
                        presentation: Some(crate::providers::ToolPresentation::json(json!(true))),
                    },
                )
            })
            .collect(),
    )
}

#[test]
fn only_v1beta_origins_with_transport_and_credential_policy() {
    for url in [
        "ws://127.0.0.1",
        "http://example.invalid",
        "https://example.invalid",
        "http://127.0.0.1:0",
        "https://localhost/v1beta",
        "http://localhost/#fragment",
        "http://user@localhost",
        "http://localhost/?param=value",
    ] {
        assert!(request(url, "").is_err());
    }
    assert!(request("http://localhost", "UNRELATED_ENV").is_err());
    let (r, _) = request("http://127.0.0.1:3210", "").unwrap();
    assert_eq!(r.uri().scheme_str(), Some("ws"));
    assert_eq!(r.uri().path(), PATH);
    assert!(r.uri().query().is_none() && !r.headers().contains_key("x-goog-api-key"));
    let (r, _) = request("https://[::1]/", "").unwrap();
    assert_eq!(r.uri().scheme_str(), Some("wss"));
    assert!(matches!(tls_connector(), Ok(Connector::Rustls(_))));
}

#[tokio::test]
async fn translated_audio_and_cancelled_setup_never_open_a_socket() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    for model in ["gemini-4-live-translate", "gemini-4-live"] {
        let cancel = CancellationToken::new();
        if model == "gemini-4-live" {
            cancel.cancel();
        }
        assert!(
            RealtimeSession::connect(&url, model, "", "", &[], cancel)
                .await
                .is_err()
        );
    }
    assert!(futures::FutureExt::now_or_never(listener.accept()).is_none());
}

#[test]
fn handshake_is_unambiguous_and_does_not_include_host_policy_or_transcription() {
    let tool = ToolDefinition::new("probe", "", json!({"type":"object"}), "builtin").unwrap();
    let data = wire::setup("verified-live-v2", "", &[tool])
        .unwrap()
        .into_data();
    let value: Value = serde_json::from_slice(&data).unwrap();
    let setup = &value["setup"];
    assert_eq!(setup["model"], "models/verified-live-v2");
    let declaration = &setup["tools"][0]["functionDeclarations"][0];
    assert!(
        declaration.get("source").is_none() && declaration.get("require_confirmation").is_none()
    );
    assert!(setup.get("inputAudioTranscription").is_none());
    assert!(setup.get("outputAudioTranscription").is_none());
    wire::accept_setup(br#"{"setupComplete":{}}"#).unwrap();
    for frame in [
        json!({"setupComplete":false}),
        json!({"setupComplete":{},"error":{}}),
        json!({"setupComplete":{},"serverContent":{}}),
        json!({"usageMetadata":{}}),
    ] {
        assert!(wire::accept_setup(&serde_json::to_vec(&frame).unwrap()).is_err());
    }
}

#[test]
fn repeated_empty_terminal_cannot_close_or_start_another_activity() {
    let mut p = active();
    let done = json!({"serverContent":{"turnComplete":true,"interactionStatus":"IDLE"}});
    assert!(matches!(
        incoming(&mut p, done.clone()).unwrap().front(),
        Some(LiveEvent::Complete)
    ));
    assert!(incoming(&mut p, done.clone()).unwrap().is_empty());
    p.sending(Intent::Start).unwrap();
    assert!(incoming(&mut p, done).unwrap().is_empty());
    assert!(incoming(&mut p, batch(&["late"])).is_err());
    let late =
        json!({"serverContent":{"modelTurn":{"parts":[{"text":"late"}]},"turnComplete":true}});
    assert!(incoming(&mut p, late).is_err());
    p.sending(Intent::Media).unwrap();
    p.sending(Intent::End).unwrap();
}

#[test]
fn unsupported_argument_deltas_never_release_a_valid_prefix() {
    let mut p = active();
    for key in ["partialArgs", "willContinue"] {
        let mut packet = batch(&["first", "second"]);
        packet["toolCall"]["functionCalls"][1][key] = if key == "partialArgs" {
            json!([])
        } else {
            json!(true)
        };
        assert!(incoming(&mut p, packet).is_err());
    }
    let valid = incoming(&mut p, batch(&["first", "second"])).unwrap();
    assert!(matches!(valid.front(), Some(LiveEvent::Calls(calls)) if calls.len()==2));
}

#[test]
fn interrupted_generation_cannot_cross_activity_fence() {
    let mut p = active();
    p.sending(Intent::Start).unwrap();
    p.sending(Intent::Camera).unwrap();
    assert!(p.sending(Intent::End).is_err());
    p.sending(Intent::Media).unwrap();
    assert!(p.sending(Intent::End).is_err());
    let late = json!({"serverContent":{"modelTurn":{"parts":[{"text":"fixture"}]}}});
    assert!(incoming(&mut p, late).unwrap().is_empty());
    assert!(incoming(&mut p, batch(&["before"])).is_err());
    let cancelled = incoming(
        &mut p,
        json!({"serverContent":{"interrupted":true,"turnComplete":true}}),
    )
    .unwrap();
    assert!(matches!(
        &cancelled.into_iter().collect::<Vec<_>>()[..],
        [LiveEvent::Interrupted, LiveEvent::Complete]
    ));
    p.sending(Intent::End).unwrap();
    assert!(p.sending(Intent::End).is_err());
}

#[test]
fn native_audio_text_and_transcripts_remain_distinct_without_thoughts() {
    let mut p = active();
    let frame = json!({"serverContent":{"inputTranscription":{"text":"a"},"outputTranscription":{"text":"b"},
        "modelTurn":{"parts":[{"text":"c","thoughtSignature":"signature"},{"text":"hidden","thought":true},
            {"inlineData":{"mimeType":"audio/pcm;rate=24000","data":STANDARD.encode([0u8,1])}}]},
        "generationComplete":true},"usageMetadata":{"totalTokenCount":1}});
    let mut out = incoming(&mut p, frame).unwrap();
    assert!(matches!(out.pop_front(),Some(LiveEvent::InputTranscript(t)) if t == "a"));
    assert!(matches!(out.pop_front(),Some(LiveEvent::Text(t)) if t == "c"));
    assert!(matches!(out.pop_front(),Some(LiveEvent::Audio(b)) if b == [0,1]));
    assert!(matches!(out.pop_front(),Some(LiveEvent::OutputTranscript(t)) if t == "b"));
    assert!(out.is_empty());
    assert!(
        incoming(
            &mut p,
            json!({"sessionResumptionUpdate":{"resumable":true,"newHandle":"fixture"}})
        )
        .unwrap()
        .is_empty()
    );
    assert!(incoming(&mut p, json!({"goAway":{"timeLeft":"10s"}})).is_err());
}

#[test]
fn malformed_or_excessive_media_rejects_the_entire_packet() {
    assert!(wire::encode(LiveInput::Audio(vec![0; 32_000])).is_ok());
    assert!(wire::encode(LiveInput::Audio(vec![0; 32_002])).is_err());
    assert!(wire::encode(LiveInput::Audio(vec![0; 3])).is_err());
    assert!(wire::encode(LiveInput::Video(vec![0; 128])).is_err());
    assert!(wire::encode(LiveInput::Image(vec![0; 128])).is_err());
    for (rate, data) in [
        (16_000, STANDARD.encode([0, 0])),
        (24_000, "bad".into()),
        (24_000, STANDARD.encode([0])),
        (24_000, STANDARD.encode(vec![0; 48_002])),
    ] {
        let frame = json!({"serverContent":{"modelTurn":{"parts":[{"text":"discard"},
            {"inlineData":{"mimeType":format!("audio/pcm;rate={rate}"),"data":data}}]},"turnComplete":true}});
        assert!(incoming(&mut active(), frame).is_err());
    }
}

#[test]
fn invalid_batch_and_duplicate_cross_turn_or_cancelled_receipts_are_rejected() {
    let mut p = active();
    for invalid in [
        batch(&["a", "a"]),
        batch(&[""]),
        batch(&["x"; 33]),
        json!({"toolCall":{
        "functionCalls":[{"name":"probe","args":{},"id":"a"},{"name":"probe","args":{"x":"a".repeat(16*1024)},"id":"b"}]}}),
    ] {
        assert!(incoming(&mut p, invalid).is_err());
    }
    incoming(&mut p, batch(&["a", "b"])).unwrap();
    assert!(wire::encode(receipts(&["a", "a"])).is_err());
    for ids in [&["a"][..], &["b", "c"][..]] {
        assert!(p.sending(wire::encode(receipts(ids)).unwrap().0).is_err());
    }
    let (results, packet) = wire::encode(receipts(&["b", "a"])).unwrap();
    let sent: Value = serde_json::from_slice(&packet.into_data()).unwrap();
    assert!(sent["toolResponse"]["functionResponses"][0]["response"]["output"] == true);
    p.sending(results).unwrap();
    assert!(
        p.sending(wire::encode(receipts(&["a", "b"])).unwrap().0)
            .is_err()
    );
    incoming(&mut p, json!({"serverContent":{"turnComplete":true}})).unwrap();
    p.sending(Intent::Start).unwrap();
    p.sending(Intent::Media).unwrap();
    p.sending(Intent::End).unwrap();
    assert!(incoming(&mut p, batch(&["a"])).is_err());
    incoming(&mut p, batch(&["c"])).unwrap();
    assert!(
        p.sending(wire::encode(receipts(&["a"])).unwrap().0)
            .is_err()
    );
    let mut cancelled = incoming(&mut p, json!({"toolCallCancellation":{"ids":["c"]}})).unwrap();
    assert!(matches!(cancelled.pop_front(), Some(LiveEvent::Cancelled(ids)) if ids == ["c"]));
    assert!(
        p.sending(wire::encode(receipts(&["c"])).unwrap().0)
            .is_err()
    );
}

#[tokio::test(start_paused = true)]
async fn dropped_or_timed_out_unacknowledged_write_retires_all_clones() {
    for drop_waiter in [false, true] {
        let (queue, mut writes) = mpsc::channel(TX_LIMIT);
        let sender = LiveSender {
            queue,
            stop: CancellationToken::new(),
            failure: Arc::default(),
            tx: Budget::new(TX_LIMIT),
            rx_count: Arc::default(),
        };
        let old = sender.clone();
        let pending = tokio::spawn(async move { old.send(LiveInput::Start).await });
        let slot = writes.recv().await.unwrap();
        assert_eq!(sender.stats().tx_current, 1);
        assert!(sender.stats().tx_bytes > 0);
        if drop_waiter {
            pending.abort();
            assert!(pending.await.unwrap_err().is_cancelled());
        } else {
            tokio::time::advance(WRITE_TIMEOUT).await;
            assert!(pending.await.unwrap().is_err());
        }
        assert!(sender.stop.is_cancelled());
        assert!(sender.send(LiveInput::End).await.is_err());
        drop(slot);
        assert_eq!(sender.tx.slots.available_permits(), TX_LIMIT);
        let stats = sender.stats();
        assert_eq!((stats.tx_current, stats.tx_bytes), (0, 0));
    }
}
