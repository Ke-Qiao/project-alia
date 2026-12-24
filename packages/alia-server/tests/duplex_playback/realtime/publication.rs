//! The HTTP actor, device and effect share a real deployment and schema.
//! The publisher has administrative access but cannot read this owner's turn.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{Client, Method};
use sea_orm::DatabaseBackend::Postgres;

const MARKER: &str = "synthetic-input-mark";
const NOTE: &str = "synthetic-note-mark";

struct Actor {
    base: String,
    client: Client,
    session: String,
}

impl Actor {
    async fn login(state: &AppState, owner: Option<Uuid>) -> Self {
        let role = if owner.is_some() { "user" } else { "admin" };
        let id = owner.unwrap_or_else(Uuid::new_v4);
        let sid = Uuid::new_v4();
        let email = format!("{id}@graph.test");
        if owner.is_none() {
            state.db.execute(Statement::from_sql_and_values(Postgres,
                "INSERT INTO users(id,email,name,password_hash,role,status) VALUES($1,$2,'Graph test','disabled','admin','active')",
                [id.into(), email.clone().into()])).await.unwrap();
        }
        state
            .db
            .execute(Statement::from_sql_and_values(
                Postgres,
                "INSERT INTO account_sessions(id,user_id) VALUES($1,$2)",
                [sid.into(), id.into()],
            ))
            .await
            .unwrap();
        Self {
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
            base: format!(
                "http://127.0.0.1:{}/api/v1/graphs",
                state.config.server.port
            ),
            session: state
                .jwt_keys
                .encode_session(id, &email, "Graph test", role, 1, sid)
                .unwrap(),
        }
    }

    async fn request(&self, method: Method, path: &str, body: Option<Value>, status: u16) -> Value {
        let request = self
            .client
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.session);
        let request = if let Some(body) = body {
            request.json(&body)
        } else {
            request
        };
        let response = request.send().await.unwrap();
        assert_eq!(response.status().as_u16(), status, "graph HTTP {path}");
        if path.starts_with("/turns") && status != 401 {
            assert_eq!(response.headers()["cache-control"], "private, no-store");
        }
        let value = response.json::<Value>().await.unwrap();
        if path.starts_with("/turns") {
            let json = value.to_string();
            for marker in [
                MARKER,
                NOTE,
                PROBE,
                "private-call-mark",
                "recorded",
                &self.session,
                "inlineData",
                &STANDARD.encode(pcm(2, 1600)),
                &STANDARD.encode(jpeg(2)),
                &STANDARD.encode(jpeg(3)),
                &STANDARD.encode(pcm(311, 4800)),
            ] {
                assert!(!json.contains(marker), "private marker in replay");
            }
        }
        value
    }

    async fn publish(&self, group: &str) -> Value {
        let state = self.request(Method::GET, "", None, 200).await;
        let mut graph = state["templates"]["live"].clone();
        graph["groups"] = json!([{"id":group,"members":["live"]}]);
        let mut layout = state["layout"].clone();
        layout["notes"] = json!({"live":NOTE});
        let draft = self
            .request(
                Method::PUT,
                "",
                Some(json!({
                    "expected_version":state["version"],"expected_revision":state["revision"],
                    "graph":graph,"layout":layout
                })),
                200,
            )
            .await;
        let mut basis =
            json!({"expected_version":draft["version"],"expected_revision":draft["revision"]});
        let preview = self
            .request(Method::POST, "/preview", Some(basis.clone()), 200)
            .await;
        assert!(preview["preview_digest"].is_string());
        basis["preview_digest"] = preview["preview_digest"].clone();
        let published = self
            .request(Method::POST, "/publish", Some(basis), 200)
            .await;
        assert_eq!(published["live"]["plan"], preview["plan"]);
        assert_eq!(published["live"]["graph"], graph);
        published["live"].clone()
    }
}

// A statement trigger sees updates and same-value writes, even if a subsequent
// rollback would hide them from a row-count comparison. Calibrate every table
// in this isolated schema with an empty write before measuring the reads.
async fn watch_writes(f: &Fixture) -> i64 {
    f.sql(
        "CREATE SEQUENCE replay_writes;
           CREATE FUNCTION count_replay_writes() RETURNS TRIGGER AS $$
           BEGIN PERFORM nextval('replay_writes'); RETURN NULL; END;
           $$ LANGUAGE plpgsql;",
    )
    .await;
    let tables = [
        "conversation_events",
        "chat_messages",
        "execution_effects",
        "execution_events",
        "delivery_responses",
        "deliveries",
        "delivery_events",
        "llm_cache",
        "llm_cache_embeddings",
        "memory_items",
        "memory_sources",
        "context_leases",
        "voice_todos",
    ];
    for table in tables {
        f.sql(&format!(
            "CREATE TRIGGER watch_writes AFTER INSERT OR UPDATE OR DELETE ON {table}
               FOR EACH STATEMENT EXECUTE FUNCTION count_replay_writes();
               INSERT INTO {table} SELECT * FROM {table} WHERE FALSE;"
        ))
        .await;
    }
    let baseline = writes(f).await;
    assert_eq!(baseline, tables.len() as i64);
    baseline
}

async fn writes(f: &Fixture) -> i64 {
    f.db.query_one(Statement::from_string(
        Postgres,
        "SELECT last_value FROM replay_writes",
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "last_value")
    .unwrap()
}

async fn verify_interruption(owner: &Actor, index: &Value, delivered: Uuid) {
    let turns = index.as_array().unwrap();
    assert_eq!(turns.len(), 2);
    let first = turns
        .iter()
        .find(|row| row["turn_id"] != json!(delivered))
        .unwrap();
    let session = first["session_id"].as_str().unwrap();
    let turn = first["turn_id"].as_str().unwrap();
    let replay = owner
        .request(Method::GET, &format!("/turns/{session}/{turn}"), None, 200)
        .await;
    assert_eq!(replay["version"], 2);
    assert_eq!(replay["model_requests"], 1);
    assert_eq!(replay["dispatched"], 0);
    assert!(replay["submitted_frames"].is_null() && replay["presented_frames"].is_null());
    let events = replay["events"].as_array().unwrap();
    let model = events.iter().find(|e| e["phase"] == "model").unwrap();
    assert_eq!(model["path"], "original/live");
    assert_eq!(model["reason"], "cancelled");
    let edges = model["edges"].as_array().unwrap();
    assert!(edges.contains(&json!("session.audio")) && edges.contains(&json!("session.commit")));
    for idle in ["session.image", "session.frame", "session.text"] {
        assert!(
            !edges.contains(&json!(idle)),
            "unobserved Live input in replay"
        );
    }
    assert!(!events.iter().any(|e| matches!(
        e["phase"].as_str(),
        Some("submitted" | "delivered" | "synthesis")
    )));
}

#[tokio::test]
async fn p5_06_published_live_av_barge_in_tool_native_delivery_then_read_only_replay() {
    async fn exercise(mut rig: harness::Rig) {
        let device = &mut rig.devices[0];
        let f = device.scene.f.clone();
        let publisher = Actor::login(&rig.state, None).await;
        let owner = Actor::login(&rig.state, Some(f.user)).await;
        let probe = register(&rig.state, f.user, Completion::Immediate).await;
        let first = publisher.publish("original").await;
        assert_eq!(first["version"], 2);
        assert_eq!(first["plan"]["steps"]["live"], "original/live");
        let snapshot = rig.state.modules.deployment.snapshot().unwrap();
        let generation = snapshot.live.as_ref().unwrap().generation;
        assert_eq!(snapshot.version, 2);
        assert!(ledger(device).await.is_empty());
        rig.endpoint.no_reconnect().await;

        device.grant(true, true).await;
        device.action(Kind::Begin, 0).await;
        device.admitted().await;
        let (mut peer, _) = rig.endpoint.accept().await;
        assert!(peer.input("activityStart").await == json!({}));
        device.audio(1).await;
        device.action(Kind::End, 0).await;
        peer.expect_blob("audio", &pcm(1, 1600)).await;
        assert!(peer.input("activityEnd").await == json!({}));
        peer.audio(&pcm(222, 2400)).await;
        peer.barrier(1).await;
        device.action(Kind::Begin, 0).await;
        device.admitted().await;
        assert!(peer.input("activityStart").await == json!({}));
        peer.send(json!({"serverContent":{"interrupted":true,"turnComplete":true,"interactionStatus":"IDLE"}})).await;
        assert!(device.scene.wire.registrations.lock().unwrap().is_empty());
        device.audio(2).await;
        device.send(Event::CameraJpeg(jpeg(2))).await;
        peer.expect_blob("audio", &pcm(2, 1600)).await;
        peer.expect_blob("video", &jpeg(2)).await;
        tokio::time::sleep(Duration::from_millis(1010)).await;
        device.send(Event::ImageJpeg(jpeg(3))).await;
        device.send(Event::Text(MARKER.into())).await;
        device.action(Kind::End, 0).await;
        device.action(Kind::End, 0).await;
        peer.expect_blob("video", &jpeg(3)).await;
        assert!(peer.input("text").await == MARKER);
        assert!(peer.input("activityEnd").await == json!({}));
        peer.send(json!({"toolCall":{"functionCalls":[call("private-call-mark")]}}))
            .await;
        let receipt = peer.next().await;
        let result = &receipt["toolResponse"]["functionResponses"][0];
        assert!(result["id"] == "private-call-mark" && result["response"]["output"].is_object());
        let answer = pcm(311, 4800);
        peer.audio(&answer).await;
        peer.end().await;
        device.check_delivery(&answer).await;
        let response = device.response().await;
        let session = response.conversation_id.unwrap();
        let turn = response.key.request_id;
        let path = format!("/turns/{session}/{turn}");
        let effects = ledger(device).await;
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].1, "succeeded");
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        assert_eq!(device.scene.wire.pushes.load(Ordering::SeqCst), 1);
        // A submitted callback can precede history and its capture decision.
        // Wait for both before closing the session and measuring replay writes.
        eventually(|| async {
            f.db.query_one(Statement::from_sql_and_values(
                Postgres,
                "SELECT 1 FROM conversation_turn_accounting
                 WHERE turn_id=$1 AND session_id=$2 AND owner_id=$3
                 AND audit_complete AND history_committed AND capture_records=1
                 AND model_requests=2 AND native_audio_replies=1 AND submitted_frames=3200
                 AND presented_frames IS NULL AND independent_stt_calls=0 AND tts_calls=0
                 AND dispatched_count=1 AND succeeded_count=1",
                [turn.into(), session.into(), f.user.into()],
            ))
            .await
            .unwrap()
            .is_some()
        })
        .await;
        device.grant(false, false).await;
        peer.closed().await;

        let second = publisher.publish("replacement").await;
        assert_eq!(second["version"], 3);
        assert_eq!(second["plan"]["steps"]["live"], "replacement/live");
        assert_ne!(second["plan"]["digest"], first["plan"]["digest"]);
        assert_ne!(
            rig.state
                .modules
                .deployment
                .snapshot()
                .unwrap()
                .live
                .as_ref()
                .unwrap()
                .generation,
            generation
        );
        let before = watch_writes(&f).await;
        let mut original = None;
        for _ in 0..3 {
            assert_eq!(
                publisher.request(Method::GET, "/turns", None, 200).await,
                json!([])
            );
            publisher.request(Method::GET, &path, None, 403).await;
            let index = owner.request(Method::GET, "/turns", None, 200).await;
            verify_interruption(&owner, &index, turn).await;
            assert!(
                index
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v["turn_id"] == json!(turn)
                        && v["session_id"] == json!(session)
                        && v["version"] == 2)
            );
            let replay = owner.request(Method::GET, &path, None, 200).await;
            assert_eq!(replay["version"], 2);
            assert!(replay["generation"] == json!(generation));
            assert_eq!(replay["graph"]["digest"], first["plan"]["digest"]);
            assert_eq!(replay["graph"]["steps"], first["plan"]["steps"]);
            assert_eq!(replay["graph"]["edges"], first["graph"]["edges"]);
            assert_eq!(replay["model_requests"], 2);
            assert_eq!(replay["dispatched"], 1);
            assert_eq!(replay["completed"], 1);
            assert_eq!(replay["submitted_frames"], 3200);
            assert!(replay["presented_frames"].is_null());
            let events = replay["events"].as_array().unwrap();
            assert!(
                events
                    .iter()
                    .any(|e| e["phase"] == "committed" && e["path"] == "delivery")
            );
            for phase in ["declared", "requested", "dispatched", "completed"] {
                assert!(
                    events
                        .iter()
                        .any(|e| e["phase"] == phase && e["path"] == "scope"),
                    "missing {phase}"
                );
            }
            let models = events
                .iter()
                .filter(|e| e["phase"] == "model")
                .collect::<Vec<_>>();
            assert_eq!(models.len(), 2);
            assert_eq!(models[0]["reason"], "tool_proposal");
            assert_eq!(models[1]["reason"], "completed");
            assert!(
                models
                    .iter()
                    .all(|e| e["path"] == "original/live" && e["elapsed_ms"].is_number())
            );
            for edge in [
                "session.audio",
                "session.frame",
                "session.image",
                "session.text",
                "session.commit",
                "scope.scope",
            ] {
                assert!(
                    models[0]["edges"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|id| id == edge),
                    "missing {edge}"
                );
            }
            // A tool response continues the same WebSocket activity. It
            // cannot re-send any of the device inputs or commit it again.
            assert!(
                models[1]["edges"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|id| !id.as_str().unwrap().starts_with("session."))
            );
            assert!(events.iter().any(|e| e["phase"] == "submitted"
                && e["path"] == "delivery"
                && e["edges"] == json!(["live.audio"])));
            assert!(
                !events
                    .iter()
                    .any(|e| e["phase"] == "synthesis" || e["phase"] == "delivered")
            );
            if let Some(previous) = &original {
                assert!(&replay == previous, "replay changed between reads");
            }
            original = Some(replay);
        }
        // Reuse the same client and exact URL after session revocation.
        let revoked =
            f.db.execute(Statement::from_sql_and_values(
                Postgres,
                "UPDATE account_sessions SET revoked=true WHERE user_id=$1",
                [f.user.into()],
            ))
            .await
            .unwrap();
        assert_eq!(revoked.rows_affected(), 1);
        owner.request(Method::GET, "/turns", None, 401).await;
        owner.request(Method::GET, &path, None, 401).await;
        rig.endpoint.no_reconnect().await;
        assert_eq!(writes(&f).await, before);
        assert_eq!(ledger(device).await, effects);
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        assert_eq!(device.scene.wire.pushes.load(Ordering::SeqCst), 1);
        assert_eq!(device.scene.wire.registrations.lock().unwrap().len(), 1);
        assert_eq!(device.turn, 2);
        eprintln!(
            "P5-06 live=2->3 turns=2 ws=1 input_ports=5 tool=1 native=1 submitted=3200 presented=unknown replay=3 cross_owner=403 revoked=401 writes=0 new_connections=0 extra_pushes=0 extra_tools=0"
        );
    }
    with_live(1, 4096, true, exercise).await;
}
