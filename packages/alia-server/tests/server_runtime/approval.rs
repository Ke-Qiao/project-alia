//! Native tool call through the production Web owner, ledger, worker and delivery.
use super::{
    skills::{client, response},
    *,
};
use axum::{Json, Router, http::Uri, routing::post};
use sea_orm::{DatabaseBackend::Postgres, Statement, sqlx::postgres::PgListener};
use serde_json::{Value, json};

const TARGET: &str = "schedule_task";

fn arguments() -> Value {
    // The isolated scheduler writes one real row, never due in this fixture.
    json!({"name":"p1-fixture","schedule_type":"once","run_at":"2099-01-01T00:00:00Z",
        "action":{"type":"notification","message":"fixture"}})
}

fn proposal(ordinal: usize) -> Value {
    match ordinal {
        1 => {
            json!({"functionCall":{"id":"discover-1","name":"search_tools","args":{"query":TARGET}},
            "thoughtSignature":"ZGlzY292ZXI="})
        }
        2 => json!({"functionCall":{"id":"action-2","name":TARGET,"args":arguments()},
            "thoughtSignature":"YWN0aW9u"}),
        _ => json!({"text":"Confirmed."}),
    }
}

async fn wire(f: &mut Fixture) -> (deployment::Probe, tokio::task::JoinHandle<()>) {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1beta", socket.local_addr().unwrap());
    let path = f.dir.join("server.toml");
    let sample = include_str!("../../../../config/server.example.toml")
        .replace("type = \"openai\"", "type = \"gemini\"")
        .replace("api_family = \"chat_completions\"", "")
        .replace("http://127.0.0.1:1234/v1", &base)
        .replace("qwen2.5-7b-instruct", "gemini-3-flash-preview");
    std::fs::write(&path, sample).unwrap();
    f.config.config_path = path.clone();
    f.config.deployment = ServerConfig::load(&path).unwrap().deployment;
    f.config.policies.cache.enabled = false;
    f.config.policies.tools.max_tools_per_turn = 2;
    f.config.policies.tools.max_tool_call_depth = 2;
    let probe = deployment::Probe::default();
    let capture = probe.clone();
    let app = Router::new().fallback(post(move |uri: Uri, Json(body): Json<Value>| {
        let capture = capture.clone();
        async move {
            let part = {
                let mut calls = capture.0.lock().unwrap();
                calls.push((uri.path().to_owned(),body));
                proposal(calls.len())
            };
            let frame = json!({"candidates":[{"content":{"role":"model","parts":[part]},"finishReason":"STOP"}]});
            ([("Content-Type","text/event-stream")], format!("data: {frame}\n\n"))
        }
    }));
    (
        probe,
        tokio::spawn(async move { axum::serve(socket, app).await.unwrap() }),
    )
}

async fn proposal_barrier(f: &Fixture) -> PgListener {
    // Notification after COMMIT is only a barrier. The proposed intent
    // and digest are obtained from the authenticated HTTP read below.
    let channel = format!("probe_{}", Uuid::new_v4().simple());
    let mut listener = PgListener::connect_with(f.admin.get_postgres_connection_pool())
        .await
        .unwrap();
    listener.listen(&channel).await.unwrap();
    f.db.execute_unprepared(&format!(
        "CREATE FUNCTION signal_proposal() RETURNS TRIGGER LANGUAGE plpgsql AS $$
            BEGIN PERFORM pg_notify('{channel}', ''); RETURN NEW; END $$;
         CREATE TRIGGER proposal_seen AFTER INSERT ON execution_effects
            FOR EACH ROW EXECUTE FUNCTION signal_proposal()"
    ))
    .await
    .unwrap();
    listener
}

fn check_wire(probe: &deployment::Probe, receipt: Option<&Value>) {
    let calls = probe.0.lock().unwrap().clone();
    assert_eq!(calls.len(), if receipt.is_some() { 3 } else { 2 });
    assert!(calls.iter().all(|(path,_)| path.ends_with("/models/gemini-3-flash-preview:streamGenerateContent")));
    let declared = |index: usize| {
        calls[index].1["tools"][0]["functionDeclarations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>()
    };
    assert!(declared(0).contains(&"search_tools"));
    assert!(!declared(0).contains(&TARGET));
    assert!(declared(1).contains(&TARGET));
    for (index, (_, body)) in calls.iter().enumerate().skip(1) {
        let history = body["contents"].as_array().unwrap();
        let suffix = &history[history.len() - index * 2..];
        for (round, pair) in suffix.chunks_exact(2).enumerate() {
            let original = proposal(round + 1);
            let part = &pair[0]["parts"][0];
            assert_eq!(part["thoughtSignature"], original["thoughtSignature"]);
            assert!(
                part["functionCall"] == original["functionCall"],
                "native call changed"
            );
            let returned = &pair[1]["parts"][0]["functionResponse"];
            assert_eq!(returned["id"], original["functionCall"]["id"]);
            assert_eq!(returned["name"], original["functionCall"]["name"]);
            let result = &returned["response"]["result"];
            if round == 0 {
                assert_eq!(result["kind"], "catalog");
                assert_eq!(result["executed"], false);
                assert_eq!(result["matches"], json!([TARGET]));
            } else {
                let expected = receipt.unwrap();
                assert_eq!(result["status"], "succeeded");
                assert_eq!(result["effect_id"], expected["effect_id"]);
                assert_eq!(result["intent_digest"], expected["intent_digest"]);
                assert!(
                    result["completion"] == expected["completion"],
                    "receipt mismatch"
                );
            }
        }
    }
    if receipt.is_some() {
        assert_eq!(
            calls[2].1["toolConfig"]["functionCallingConfig"]["mode"],
            "NONE"
        );
    }
}

#[tokio::test]
async fn p1_02_authenticated_approval_resumes_the_original_signed_turn_once() {
    with_fixture(|f| scenario(f, false)).await;
}

#[tokio::test]
async fn p1_02_withdrawal_during_approval_stops_dispatch_and_continuation() {
    with_fixture(|f| scenario(f, true)).await;
}

async fn scenario(mut f: Fixture, revoke: bool) {
    let (probe, peer) = wire(&mut f).await;
    let runtime = f.builder().build().await.unwrap();
    let state = runtime.state().clone();
    let (owner, token) = delivery::account(&state, "user").await;
    let (_, stranger) = delivery::account(&state, "user").await;
    let (_, admin) = delivery::account(&state, "admin").await;
    let base = format!("http://{}/api/v1", runtime.http_addr());
    let stop = state.cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let serving = tokio::spawn(runtime.run());
    let result = AssertUnwindSafe(async {
    let mut barrier = proposal_barrier(&f).await;
    let http = client();
    let post = |path: &str, body: &Value| http.post(path).bearer_auth(&token).json(body);
    let read = |path: &str| http.get(path).bearer_auth(&token);
    let conversation = response(post(&format!("{base}/conversations"), &json!({})), 201).await;
    let session = conversation["id"].as_str().unwrap();
    let messages = format!("{base}/conversations/{session}/messages");
    let intent =
        json!({"request_id":Uuid::new_v4(),"parts":[{"type":"text","text":"请在 2099 年元旦安排一条提醒。"}]});
    let send = post(&messages, &intent).timeout(Duration::from_secs(15));
    let mut request = tokio::spawn(send.send());
    tokio::select! {
        res = &mut request => panic!("no durable proposal before HTTP {:?}", res.unwrap().unwrap().status()),
        res = barrier.recv() => {res.unwrap();}
    }
    drop(barrier);
    check_wire(&probe, None);
    let effects = format!("{base}/effects");
    let proposed = response(read(&effects), 200).await;
    assert_eq!(proposed.as_array().unwrap().len(), 1);
    let row = &proposed[0];
    assert_eq!(row["status"], "proposed");
    assert_eq!(row["requires_confirmation"], true);
    assert_eq!(row["tool_name"], TARGET);
    assert_eq!(row["model_call_id"], "action-2");
    assert_eq!(row["conversation_id"], session);
    assert_eq!(row["key"]["invocation_key"], "tool:1");
    assert!(row["arguments"] == arguments());
    assert!(row["intent_digest"].as_str().is_some_and(|v| v.len() == 64));
    let effect_url = format!("{effects}/{}", row["effect_id"].as_str().unwrap());
    let confirm = format!("{effect_url}/confirm");
    let approval = json!({"intent_digest":row["intent_digest"]});
    assert_eq!(
        http.post(&confirm)
            .json(&approval)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    response(
        http.post(&confirm).bearer_auth(&stranger).json(&approval),
        404,
    )
    .await;
    response(
        post(&confirm, &json!({"intent_digest":"0".repeat(64)})),
        409,
    )
    .await;
    assert_eq!(response(read(&effect_url), 200).await["status"], "proposed");
    assert!(!request.is_finished());
    if revoke {
        f.db.execute_unprepared("UPDATE tools SET enabled=false WHERE name='schedule_task'")
            .await
            .unwrap();
        response(post(&confirm, &approval), 403).await;
        response(post(&format!("{effect_url}/cancel"), &json!({})), 200).await;
        assert_eq!(request.await.unwrap().unwrap().status(), 503);
        let fact = response(read(&effect_url), 200).await;
        assert!(fact["claim_id"].is_null() && fact["approved_at"].is_null());
        assert_eq!(fact["status"], "cancelled");
        check_wire(&probe, None);
    } else {
        // Publication while the proposal is parked cannot switch the
        // model used for the final tool response.
        let url = format!("{base}/deployment");
        let current = response(http.get(&url).bearer_auth(&admin), 200).await;
        let mut replacement = current["deployment"].clone();
        replacement["version"] = json!(2);
        replacement["profiles"]["chat"]["model"] = json!("replacement");
        let changed = response(
            http.put(&url)
                .bearer_auth(&admin)
                .json(&json!({"expected_version":1,"deployment":replacement})),
            200,
        )
        .await;
        assert_ne!(current["generation"], changed["generation"]);
        let (a, b) = tokio::join!(
            response(post(&confirm, &approval), 200),
            response(post(&confirm, &approval), 200)
        );
        for confirmed in [a, b] {
            assert_eq!(confirmed["effect_id"], row["effect_id"]);
            assert_eq!(confirmed["approval_kind"], "explicit");
            assert_eq!(confirmed["approved_by"], json!(owner));
        }
        let reply = request.await.unwrap().unwrap();
        assert_eq!(reply.status(), 200);
        let answer = reply.json::<Value>().await.unwrap();
        assert_eq!(answer["turn_id"], row["key"]["request_id"]);
        assert_eq!(answer["request_id"], intent["request_id"]);
        assert!(answer["parts"] == json!([{"type":"text","text":"Confirmed."}]));
        let retry = response(post(&messages, &intent), 200).await;
        assert_eq!(retry["id"], answer["id"]);
        let fact = response(read(&effect_url), 200).await;
        assert_eq!(fact["status"], "succeeded");
        assert_eq!(fact["completion"]["receipt"]["call_id"], "action-2");
        assert_eq!(fact["completion"]["receipt"]["output"]["scheduled"], true);
        assert_eq!(fact["intent_digest"], row["intent_digest"]);
        check_wire(&probe, Some(&fact));
        let steps = response(read(&format!("{base}/conversations/{session}/events")), 200).await;
        let events = |kind: &str| {
            steps
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["event_type"] == kind)
                .map(|e| &e["payload"])
                .collect::<Vec<_>>()
        };
        let model = events("model_step");
        assert_eq!(model.len(), 3);
        for (index, step) in model.iter().enumerate() {
            assert_eq!(step["model_generation"], current["generation"]);
            assert_eq!(step["model_step"], index + 1);
            assert_eq!(
                step["terminal"],
                if index == 2 {
                    "completed"
                } else {
                    "tool_proposal"
                }
            );
        }
        let declarations = events("tool_declarations");
        let initial = declarations[0]["allowed"].as_array().unwrap();
        assert!(initial.contains(&json!("search_tools")));
        assert!(!initial.contains(&json!(TARGET)));
        assert!(
            declarations[1]["allowed"]
                .as_array()
                .unwrap()
                .contains(&json!(TARGET))
        );
        assert_eq!(declarations[2]["allowed"], json!([]));
        assert_eq!(events("tool_result").len(), 1);
        assert_eq!(events("tool_result")[0]["effect_id"], row["effect_id"]);
        let turn = Uuid::parse_str(answer["turn_id"].as_str().unwrap()).unwrap();
        let accounting = f.db.query_all(Statement::from_sql_and_values(Postgres,
            "SELECT to_jsonb(a) AS ledger FROM conversation_turn_accounting a WHERE owner_id=$1 AND turn_id=$2",
            [owner.into(),turn.into()])).await.unwrap();
        assert_eq!(accounting.len(), 1);
        let ledger: Value = accounting[0].try_get("", "ledger").unwrap();
        assert_eq!(ledger["model_requests"], 3);
        assert_eq!(ledger["observed_steps"], 3);
        assert_eq!(ledger["admitted_count"], 2);
        for key in [
            "discovery_count",
            "effect_count",
            "approved_count",
            "dispatched_count",
            "succeeded_count",
        ] {
            assert_eq!(ledger[key], 1, "{key}");
        }
        assert_eq!(ledger["assistant_message_id"], answer["id"]);
        assert_eq!(ledger["history_committed"], true);
        assert_eq!(ledger["response_status"], "committed");
        let transitions =
            f.db.query_all(Statement::from_string(
                Postgres,
                "SELECT event_type FROM execution_events ORDER BY created_at,event_id",
            ))
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.try_get::<String>("", "event_type").unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            transitions,
            ["proposed", "approved", "dispatched", "succeeded"]
        );
    }
    let rows =
        f.db.query_all(Statement::from_string(
            Postgres,
            "SELECT id FROM scheduled_tasks",
        ))
        .await
        .unwrap();
    assert_eq!(rows.len(), usize::from(!revoke));
    }).catch_unwind().await;
    stop.cancel();
    serving.await.unwrap().unwrap();
    peer.abort();
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}
