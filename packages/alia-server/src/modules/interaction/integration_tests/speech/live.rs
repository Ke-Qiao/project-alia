//! Production Live adapter, real tool Host, fresh SQL store and local output.
use super::*;
use crate::{config::ServerConfig, deployment::DeploymentManager, providers::realtime::LiveInput};
use futures::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Scenario {
    Repeated,
    Invalid,
    Revoke,
    CatalogRevoked,
    Forged,
    Text,
}

impl Scenario {
    fn must_close(self) -> bool {
        matches!(self, Self::Revoke | Self::CatalogRevoked | Self::Forged)
    }
}

async fn receive(ws: &mut WebSocketStream<TcpStream>) -> Value {
    let frame = ws.next().await.unwrap().unwrap();
    serde_json::from_slice(&frame.into_data()).unwrap()
}

async fn emit(ws: &mut WebSocketStream<TcpStream>, frame: Value) {
    ws.send(Message::Text(frame.to_string().into()))
        .await
        .unwrap();
}

fn proposal(invalid: bool) -> Value {
    let args = json!({"query":"fruit","max_results":1,"layers":["core"]});
    let second = if invalid {
        json!({"max_results":1})
    } else {
        args.clone()
    };
    json!({"toolCall":{"functionCalls":[
        {"id":"alpha","name":"memory_search","args":args},
        {"id":"beta","name":"memory_search","args":second}
    ]}})
}

async fn endpoint(listener: TcpListener, scenario: Scenario, f: &Fixture) {
    let mut ws = setup_peer(&listener, scenario != Scenario::Text).await;
    if scenario == Scenario::CatalogRevoked {
        f.conversation
            .db
            .as_ref()
            .unwrap()
            .execute_unprepared("UPDATE tools SET required_role='admin' WHERE name='memory_search'")
            .await
            .unwrap();
    }
    reply(&mut ws, scenario).await;
    if scenario.must_close() {
        return;
    }
    check_closed(&mut ws, scenario, f).await;
}

async fn setup_peer(listener: &TcpListener, tools: bool) -> WebSocketStream<TcpStream> {
    let mut ws = accept_async(listener.accept().await.unwrap().0)
        .await
        .unwrap();
    let setup = receive(&mut ws).await;
    assert!(setup["setup"]["model"] == "models/gemini-4-live");
    let prompt = setup["setup"]["systemInstruction"]["parts"][0]["text"]
        .as_str()
        .unwrap();
    assert!(prompt.contains("native speech") && !prompt.contains("speech-to-text"));
    assert_eq!(setup["setup"].get("tools").is_some(), tools);
    emit(&mut ws, json!({"setupComplete":{}})).await;
    ws
}

async fn reply(ws: &mut WebSocketStream<TcpStream>, scenario: Scenario) {
    assert!(receive(ws).await["realtimeInput"]["activityStart"].is_object());
    let input = receive(ws).await;
    if scenario == Scenario::Text {
        assert!(input["realtimeInput"]["text"].is_string());
    } else {
        let encoded = input["realtimeInput"]["audio"]["data"].as_str().unwrap();
        assert!(STANDARD.decode(encoded).unwrap() == [12u8; 320]);
    }
    assert!(receive(ws).await["realtimeInput"]["activityEnd"].is_object());
    let sound = |bytes: usize| json!({"inlineData":{"mimeType":"audio/pcm;rate=24000","data":STANDARD.encode(vec![10u8;bytes])}});
    if scenario != Scenario::Text {
        emit(
            ws,
            json!({"serverContent":{"modelTurn":{"parts":[sound(1440)]}}}),
        )
        .await;
        emit(ws, proposal(scenario == Scenario::Invalid)).await;
        if scenario.must_close() {
            assert!(
                !matches!(
                    ws.next().await,
                    Some(Ok(Message::Text(_) | Message::Binary(_)))
                ),
                "revoked or tampered batch reached the wire"
            );
            return;
        }
        let receipt = receive(ws).await;
        let results = receipt["toolResponse"]["functionResponses"]
            .as_array()
            .unwrap();
        assert_eq!(results.len(), 2);
        for (entry, id) in results.iter().zip(["alpha", "beta"]) {
            assert!(entry["id"] == id && entry["name"] == "memory_search");
            let key = if scenario == Scenario::Invalid {
                "error"
            } else {
                "output"
            };
            assert!(entry["response"].get(key).is_some());
        }
    }
    emit(
        ws,
        json!({"serverContent":{
            "modelTurn":{"parts":[sound(960)]},"turnComplete":true,"interactionStatus":"IDLE",
            "inputTranscription":{"text":"synthetic"},"outputTranscription":{"text":"synthetic"}
        }}),
    )
    .await;
}

async fn check_closed(ws: &mut WebSocketStream<TcpStream>, scenario: Scenario, f: &Fixture) {
    let frozen = if scenario == Scenario::Repeated {
        // Witness actual delivery before sending a new, valid call. The
        // actor has returned its connection, but the reader is still live.
        while f.output.audio.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        let leases = count(f, "context_leases").await;
        assert_eq!(count(f, "execution_effects").await, 1);
        emit(
            ws,
            json!({"toolCall":{"functionCalls":[{
                "id":"late","name":"memory_search",
                "args":{"query":"after","max_results":1,"layers":["core"]}
            }]}}),
        )
        .await;
        Some(leases)
    } else {
        None
    };
    assert!(
        !matches!(
            ws.next().await,
            Some(Ok(Message::Text(_) | Message::Binary(_)))
        ),
        "unexpected redispatch"
    );
    if let Some(before) = frozen {
        assert_eq!(count(f, "context_leases").await, before);
        assert_eq!(count(f, "execution_effects").await, 1);
        println!("P4-03 post_freeze calls_injected=1 effects_delta=0 leases_delta=0");
    }
}

fn install(f: &mut Fixture, listener: &TcpListener, tools: bool) -> Arc<runner_voice::Speech> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("server.toml");
    let config = include_str!("../../../../../../../config/server.example.toml")
        .replace(r#"["text", "text_stream", "text_tools"]"#, r#"["text"]"#);
    std::fs::write(
        &path,
        format!(
            r#"{config}
[deployment.providers.live]
type="gemini"
base_url="http://{}"
credential_env=""
[deployment.live]
provider="live"
model="gemini-4-live"
combination="manual_av_image_text_audio"
tools={}
"#,
            listener.local_addr().unwrap(),
            tools
        ),
    )
    .unwrap();
    let config = ServerConfig::load(&path).unwrap();
    f.conversation.persist_events.store(true, Ordering::SeqCst);
    let modules = Arc::get_mut(&mut f.modules).unwrap();
    modules.deployment = Arc::new(DeploymentManager::new(&config, Default::default()).unwrap());
    let tts = Arc::new(runner_voice::Speech::default());
    modules.tts = tts.clone();
    tts
}

async fn exercise(mut f: Fixture, scenario: Scenario) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tts = install(&mut f, &listener, scenario != Scenario::Text);
    let modules = Arc::get_mut(&mut f.modules).unwrap();
    if matches!(
        scenario,
        Scenario::Repeated | Scenario::Forged | Scenario::Revoke
    ) {
        modules.runner = Arc::new(Reverse {
            broken: scenario == Scenario::Forged,
            revoke: (scenario == Scenario::Revoke).then(|| f.conversation.db.clone().unwrap()),
        });
    }
    f.policy.tools.max_tool_call_depth = 1;
    let mut request = input("");
    request.user_id = OWNER.to_string();
    request.source_received_at = chrono::Utc::now();
    attach_output(&f.modules, f.output.clone(), &mut request);
    let snapshot = request.deployment.as_ref().unwrap();
    let binding = snapshot.live.as_ref().unwrap().clone();
    let generation = binding.generation;
    assert_ne!(generation, snapshot.conversation.generation);
    let inputs = if scenario == Scenario::Text {
        vec![LiveInput::Text("synthetic".into())]
    } else {
        vec![LiveInput::Audio(vec![12u8; 320])]
    };
    let (result, driver) = if scenario == Scenario::Repeated {
        let (live, actor) = crate::realtime::channel(
            binding,
            request.cancel.clone(),
            Arc::new(|| Box::pin(async { Ok(()) })),
        );
        for item in inputs.into_iter().chain([LiveInput::End]) {
            actor
                .uplink
                .push(item, tokio::time::Instant::now())
                .unwrap();
        }
        request.live = Some(live);
        let (result, (), link) = tokio::join!(
            send(&f, request),
            endpoint(listener, scenario, &f),
            actor.run(None)
        );
        link.unwrap().unwrap().close().await;
        (result, Ok(()))
    } else {
        let (live, actor) = crate::realtime::test_turn(binding, request.cancel.clone(), inputs);
        request.live = Some(live);
        let (result, ()) = tokio::join!(send(&f, request), endpoint(listener, scenario, &f));
        (result, actor.await.unwrap())
    };
    let effects = count(&f, "execution_effects").await;
    assert_eq!(
        effects,
        i64::from(!matches!(
            scenario,
            Scenario::Text | Scenario::Invalid | Scenario::CatalogRevoked
        ))
    );
    assert_eq!(tts.calls(), 0);
    assert!(f.output.texts.lock().unwrap().is_empty());
    assert_eq!(count(&f, "chat_messages WHERE content<>''").await, 0);
    assert_eq!(count(&f, "memory_items").await, 0);
    if scenario.must_close() {
        assert!(result.is_err() && driver.is_err());
        assert_eq!(count(&f, "delivery_responses").await, 0);
        assert!(f.output.audio.lock().unwrap().is_empty());
        println!("P4 Live {scenario:?} effects={effects} returned=0 delivery=0");
        return;
    }
    result.unwrap();
    driver.unwrap();
    let steps = if scenario == Scenario::Text { 1 } else { 2 };
    let accounting = format!(
        "conversation_turn_accounting WHERE audit_complete AND history_committed
         AND model_generation='{generation}' AND model_requests={steps}
         AND native_audio_replies=1 AND detector_calls=0 AND direct_audio_inputs={}
         AND independent_stt_calls=0 AND tts_calls=0",
        usize::from(scenario != Scenario::Text)
    );
    assert_eq!(count(&f, &accounting).await, 1);
    assert_eq!(
        count(
            &f,
            "chat_messages WHERE role='user' AND has_media AND audio_facts->>'sample_frames'='160'"
        )
        .await,
        i64::from(scenario != Scenario::Text)
    );
    assert_eq!(
        count(
            &f,
            "deliveries WHERE media_kind='audio' AND submitted_frames=320"
        )
        .await,
        1
    );
    let played = f.output.audio.lock().unwrap();
    assert_eq!(played.len(), 1);
    assert_eq!(played[0].source, AudioSource::Native);
    println!("P4 Live {scenario:?} steps={steps} effects={effects} played_frames=320 tts=0");
}

#[tokio::test]
async fn p4_03_host_discards_drafts_checks_batch_and_orders_real_receipts() {
    for scenario in [Scenario::Repeated, Scenario::Invalid, Scenario::Forged] {
        memory_search::with_search_fixture(move |f, _| exercise(f, scenario)).await;
    }
}

#[tokio::test]
async fn p4_06_host_rechecks_privacy_before_live_tool_response() {
    memory_search::with_search_fixture(|f, _| exercise(f, Scenario::Revoke)).await;
}

#[tokio::test]
async fn p4_06_tool_permission_revoked_after_setup_blocks_entire_batch() {
    memory_search::with_search_fixture(|f, _| exercise(f, Scenario::CatalogRevoked)).await;
}

#[tokio::test]
async fn p4_01_independent_live_text_has_no_fabricated_audio_or_transcript() {
    with_linked_fixture(|f| exercise(f, Scenario::Text)).await;
}

#[tokio::test]
async fn p4_06_history_growth_reuses_link_but_visibility_change_requires_setup() {
    with_linked_fixture(|mut f| async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tts = install(&mut f, &listener, false);
        let session = Uuid::new_v4();
        let boot = Uuid::new_v4();
        let mut link = None;
        let mut peer = None;
        for epoch in 1..=3 {
            if epoch == 3 {
                let store = f.modules.context.policy_store();
                let mut policy = store.current().await.unwrap();
                policy.policy.max_history_messages = 1;
                store.replace(policy.version, policy.policy).await.unwrap();
            }
            let mut request = input("");
            request.user_id = OWNER.to_string();
            request.source_received_at = chrono::Utc::now();
            request.session_id = session;
            request.device_boot_id = boot;
            request.generation_epoch = epoch;
            attach_output(&f.modules, f.output.clone(), &mut request);
            let binding = request
                .deployment
                .as_ref()
                .unwrap()
                .live
                .as_ref()
                .unwrap()
                .clone();
            let (live, actor) = crate::realtime::channel(
                binding,
                request.cancel.clone(),
                Arc::new(|| Box::pin(async { Ok(()) })),
            );
            for item in [LiveInput::Text("synthetic".into()), LiveInput::End] {
                actor
                    .uplink
                    .push(item, tokio::time::Instant::now())
                    .unwrap();
            }
            request.live = Some(live);
            let remote = async {
                if epoch == 3 {
                    check_closed(peer.as_mut().unwrap(), Scenario::Text, &f).await;
                }
                if epoch != 2 {
                    peer = Some(setup_peer(&listener, false).await);
                }
                reply(peer.as_mut().unwrap(), Scenario::Text).await;
            };
            let (result, (), next) =
                tokio::join!(send(&f, request), remote, actor.run(link.take()));
            result.unwrap();
            link = next.unwrap();
            assert!(link.is_some());
        }
        link.unwrap().close().await;
        let accounting = "conversation_turn_accounting WHERE audit_complete AND history_committed
            AND model_requests=1 AND request_bytes>0 AND native_audio_replies=1";
        assert_eq!(count(&f, accounting).await, 3);
        assert_eq!(tts.calls(), 0);
        println!("P4-06 turns=3 connections=2 reused=1 rotated_on_policy=1");
    })
    .await;
}

#[tokio::test]
async fn p4_06_live_attempt_cannot_reset_step_byte_or_cost_limits() {
    with_linked_fixture(|mut f| async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tts = install(&mut f, &listener, false);
        for limit in ["step", "bytes", "cost"] {
            let mut request = input("");
            request.user_id = OWNER.to_string();
            request.source_received_at = chrono::Utc::now();
            attach_output(&f.modules, f.output.clone(), &mut request);
            let output = Arc::get_mut(&mut request.output.as_mut().unwrap().producer).unwrap();
            match limit {
                "step" => output.prior_steps = 1,
                "bytes" => output.prior_bytes = 16 << 20,
                "cost" => output.prior_cost_usd = 1.0,
                _ => unreachable!(),
            }
            let binding = request
                .deployment
                .as_ref()
                .unwrap()
                .live
                .as_ref()
                .unwrap()
                .clone();
            let (live, actor) = crate::realtime::test_turn(
                binding,
                request.cancel.clone(),
                vec![LiveInput::Audio(vec![12u8; 320])],
            );
            request.live = Some(live);
            tokio::select! {
                _ = listener.accept() => panic!("Live setup exceeded attempt budget"),
                result = send(&f, request) => {
                    let error=result.unwrap_err().to_string();
                    assert!(error.contains("budget") || error.contains("cost limit"));
                }
            }
            assert!(actor.await.unwrap().is_err());
        }
        assert_eq!(count(&f, "execution_effects").await, 0);
        assert_eq!(count(&f, "delivery_responses").await, 0);
        assert_eq!(
            count(&f, "conversation_events WHERE event_type='model_step'").await,
            0
        );
        assert_eq!(tts.calls(), 0);
        println!("P4-06 exhausted_attempts=3 setups=0 effects=0 output=0");
    })
    .await;
}
