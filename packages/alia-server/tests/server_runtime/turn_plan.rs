//! Exercise the production HTTP, context, encoder and event paths together.
use super::{
    deployment::{configure, endpoint},
    skills::{client, definition, response},
    *,
};
use serde_json::{Value, json};

#[tokio::test]
async fn p1_01_06_web_focus_skill_and_each_wire_request_matches_one_step() {
    with_fixture(|mut f| async move {
        let (url, probe, peer) = endpoint().await;
        configure(&mut f, &url);
        f.config.policies.conversation.focus_enabled = true;
        let runtime = f.builder().build().await.unwrap();
        let state = runtime.state().clone();
        let (_, token) = delivery::account(&state, "user").await;
        let base = format!("http://{}/api/v1", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let _guard = stop.clone().drop_guard();
        let serving = tokio::spawn(runtime.run());
        let http = client();
        let post = |url: &str, body: &Value| http.post(url).bearer_auth(&token).json(body);
        let thread = response(post(&format!("{base}/conversations"), &json!({})), 201).await;
        let path = format!("{base}/conversations/{}", thread["id"].as_str().unwrap());
        let write = |text: &str| post(&format!("{path}/messages"), &json!({
            "request_id": Uuid::new_v4(), "parts":[{"type":"text","text":text}]
        }));
        let first = response(write("synthetic-anchor-87"), 200).await;
        let assistant = first["id"].as_str().unwrap();
        let turn = first["turn_id"].as_str().unwrap();
        assert_ne!(first["request_id"], first["turn_id"]);
        for (question, visible) in [("follow up",true),("/reset",false),("continue",false),("/recall",true)] {
            response(write(question), 200).await;
            let calls = probe.0.lock().unwrap();
            let body = &calls.last().unwrap().1;
            assert_eq!(body["messages"].as_array().unwrap().iter().any(|m|m["role"]=="user" && m["content"]=="synthetic-anchor-87"),visible);
        }
        let name = "p1_catalog_skill";
        let keyword = "p1catalogprobe";
        response(post(&format!("{base}/skills"), &definition(name, keyword)),200).await;
        response(write(keyword),200).await;
        response(http.put(format!("{base}/skills/{name}")).bearer_auth(&token).json(&json!({"enabled":false})),200).await;
        response(write(keyword),200).await;
        {
            let calls = probe.0.lock().unwrap();
            assert_eq!(calls.len(), 7);
            assert!(calls.iter().all(|(path,body)| path=="/v1/chat/completions" && body.get("tools").is_none()));
            let injected = |i: usize| calls[i].1["messages"].as_array().unwrap().iter().any(|m|
                matches!(m["role"].as_str(),Some("system" | "developer")) && m["content"].to_string().contains("original prompt"));
            assert!(injected(5));
            assert!(!injected(6));
        }
        let events = response(http.get(format!("{path}/events")).bearer_auth(&token),200).await;
        let select = |kind: &str| events.as_array().unwrap().iter().filter(|e|e["event_type"]==kind).collect::<Vec<_>>();
        let starts = select("turn_started");
        let steps = select("model_step");
        assert_eq!(steps.len(), 7);
        assert_eq!(starts.len(), steps.len());
        assert_eq!(select("generation_finished").len(), steps.len());
        assert_eq!(select("skill_resolved").iter().filter(|e|e["summary"]==name).count(),1);
        assert_eq!(starts[0]["turn_id"],turn);
        assert!(starts[1]["payload"]["history_ids"].as_array().unwrap().contains(&json!(assistant)));
        assert_eq!(starts[2]["payload"]["history_ids"],json!([]));
        let mut ids = std::collections::HashSet::new();
        for step in steps {
            let payload = &step["payload"];
            assert!(ids.insert(step["turn_id"].as_str().unwrap()));
            assert_eq!(payload["work_id"],step["turn_id"]);
            assert_eq!(payload["model_step"],1);
            assert_eq!(payload["attempt"],1);
            assert_eq!(payload["terminal"],"completed");
            assert_eq!(payload["model_generation"],starts[0]["payload"]["model_generation"]);
            assert!(payload["request_bytes"].as_u64().unwrap()>0);
            assert!(payload["first_event_ms"].is_number());
            assert_eq!(payload.get("cost_usd"), Some(&Value::Null));
            assert_eq!(payload.get("input_tokens"), Some(&Value::Null));
            assert!(!payload.to_string().contains("synthetic-anchor-87"));
        }
        let rows=state.db.query_all(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT r.request_id FROM delivery_responses r JOIN chat_messages m ON m.id=r.assistant_message_id
             WHERE r.conversation_id=$1 AND r.status='committed' AND m.role='assistant'",
            [Uuid::parse_str(thread["id"].as_str().unwrap()).unwrap().into()])).await.unwrap();
        assert_eq!(rows.len(),ids.len());
        assert!(rows.iter().all(|row|ids.contains(row.try_get::<Uuid>("","request_id").unwrap().to_string().as_str())));
        stop.cancel();
        serving.await.unwrap().unwrap();
        peer.abort();
    }).await;
}

/// Positive provider-reported usage, an incomplete report and a replay of the
/// same intent. The HTTP response is evidence of a commit, never of playback.
#[tokio::test]
async fn p1_06_wire_cost_timing_and_missing_usage_preserve_the_original_turn() {
    use axum::{Json, Router, routing::post};
    use sea_orm::{DatabaseBackend, Statement};
    use std::sync::atomic::{AtomicUsize, Ordering};
    with_fixture(|mut f| async move {
        let calls=Arc::new(AtomicUsize::new(0));
        let counted=calls.clone();
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin=format!("http://{}",listener.local_addr().unwrap());
        let app=Router::new().route("/v1/chat/completions",post(move |Json(body):Json<Value>| {
            assert!(body.get("tools").is_none());
            let ordinal=counted.fetch_add(1, Ordering::SeqCst);
            async move {
                let mut wire=json!({"id":"fixture","model":"original","choices":[{"index":0,
                    "message":{"role":"assistant","content":"中文 and English."},"finish_reason":"stop"}]});
                if ordinal == 0 {
                    wire["usage"]=json!({"prompt_tokens":31,"prompt_tokens_details":{"cached_tokens":12},
                        "completion_tokens":9,"total_tokens":40,"cost":0.03125});
                } else {
                    wire["usage"]=json!({"prompt_tokens":17,"completion_tokens":5,"total_tokens":22});
                }
                Json(wire)
            }
        }));
        let peer=tokio::spawn(async move{axum::serve(listener,app).await.unwrap()});
        configure(&mut f,&origin);
        let runtime=f.builder().build().await.unwrap();
        let state=runtime.state().clone();
        let (owner,token)=delivery::account(&state,"user").await;
        let base=format!("http://{}/api/v1/conversations",runtime.http_addr());
        let stop=state.cancel_token.clone();
        let _guard=stop.clone().drop_guard();
        let server=tokio::spawn(runtime.run());
        let http=client();
        let post=|url:&str,body:&Value|http.post(url).bearer_auth(&token).json(body);
        let session=response(post(&base,&json!({})),201).await;
        let path=format!("{base}/{}/messages",session["id"].as_str().unwrap());
        for ordinal in 0..2 {
            let intent=Uuid::new_v4();
            let body=json!({"request_id":intent,"parts":[{"type":"text","text":"synthetic query"}]});
            let response1=response(post(&path,&body),200).await;
            let replay=response(post(&path,&body),200).await;
            assert_eq!(replay["id"],response1["id"]);
            assert_eq!(calls.load(Ordering::SeqCst),ordinal+1);
            let turn=Uuid::parse_str(response1["turn_id"].as_str().unwrap()).unwrap();
            let row=state.db.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                "SELECT to_jsonb(a) AS totals FROM conversation_turn_accounting a WHERE owner_id=$1 AND turn_id=$2",
                [owner.into(),turn.into()])).await.unwrap().unwrap();
            let a:Value=row.try_get("","totals").unwrap();
            let work:Value=state.db.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                "SELECT to_jsonb(w) AS totals FROM conversation_work_accounting w WHERE owner_id=$1 AND work_id=$2",
                [owner.into(),turn.into()])).await.unwrap().unwrap().try_get("","totals").unwrap();
            assert_eq!(work["attempts"],1);
            assert_eq!(work["source_events"],1);
            assert_eq!(work["commits"],1);
            assert_eq!(work["receipt_attempts"],0);
            assert_eq!(work["no_event_reentries"],0);
            assert_eq!(work["last_commit_ms"],a["history_ms"]);
            for field in ["model_requests","request_bytes","input_tokens","output_tokens","cost_usd","cached_input_tokens","uncached_input_tokens"] {
                assert_eq!(work.get(field),a.get(field),"{field}");
            }
            assert_eq!(a["work_id"],response1["turn_id"]);
            assert_eq!(a["assistant_message_id"],response1["id"]);
            assert_eq!(a["audit_complete"],true);
            assert_eq!(a["model_requests"],1);
            assert_eq!(a["proposed_count"],0);
            assert_eq!(a["effect_count"],0);
            assert_eq!(a["capture_steps"],0);
            assert_eq!(a["history_committed"],true);
            assert!(a["history_ms"].as_f64().unwrap()>=0.0);
            assert_eq!(a["delivery_count"],0);
            assert_eq!(a["presented_frames"],Value::Null);
            if ordinal==0 {
                assert_eq!(a["input_tokens"],31);
                assert_eq!(a["cached_input_tokens"],12);
                assert_eq!(a["uncached_input_tokens"],19);
                assert_eq!(a["output_tokens"],9);
                assert_eq!(a["cost_usd"],0.03125);
            } else {
                assert_eq!(a["input_tokens"],17);
                assert_eq!(a["output_tokens"],5);
                for field in ["cost_usd","cached_input_tokens","uncached_input_tokens"] {
                    assert_eq!(a.get(field),Some(&Value::Null),"{field}");
                }
            }
        }
        stop.cancel();
        server.await.unwrap().unwrap();
        peer.abort();
    }).await;
}
