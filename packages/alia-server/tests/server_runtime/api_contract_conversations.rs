//! Conversation contracts through an owned HTTP listener and disposable PostgreSQL schema.
use super::*;
use alia_server::openapi::ApiDoc;
use sea_orm::{DatabaseBackend, Statement};
use serde_json::{Value, json};
use utoipa::OpenApi;

async fn json_response(
    request: reqwest::RequestBuilder,
    expected: u16,
    component: &str,
    array: bool,
) -> Value {
    let response = request.send().await.unwrap();
    let url = response.url().to_string();
    let status = response.status();
    assert!(
        response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("application/json")
    );
    let text = response.text().await.unwrap();
    assert_eq!(status.as_u16(), expected, "{url}: {text}");
    let body: Value = serde_json::from_str(&text).unwrap();
    let document = serde_json::to_value(ApiDoc::openapi()).unwrap();
    let reference = json!({"$ref": format!("#/components/schemas/{component}")});
    let mut schema = if array {
        json!({"type":"array", "items":reference})
    } else {
        reference
    };
    schema["components"] = document["components"].clone();
    let validator = jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .offline()
        .build(&schema)
        .unwrap();
    let errors: Vec<_> = validator
        .iter_errors(&body)
        .map(|error| error.to_string())
        .collect();
    assert!(errors.is_empty(), "{url}: {errors:?}");
    eprintln!(
        "[conversation-http] {url} status={status} component={component} bytes={} items={:?}",
        text.len(),
        body.as_array().map(Vec::len)
    );
    body
}

async fn bad_request(request: reqwest::RequestBuilder) {
    let response = request.send().await.unwrap();
    let url = response.url().to_string();
    assert_eq!(response.status(), 400, "{url}");
    assert!(
        response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    let body = response.text().await.unwrap();
    assert!(!body.is_empty());
    eprintln!("[conversation-http] {url} status=400 text={body}");
}

async fn session(db: &DatabaseConnection, owner: Option<Uuid>) -> Uuid {
    let id = Uuid::new_v4();
    db.execute(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO chat_sessions(id,channel_id,creator_id) VALUES($1,'http-contract',$2)",
        [id.into(), owner.map(|id| id.to_string()).into()],
    ))
    .await
    .unwrap();
    id
}

async fn event(
    db: &DatabaseConnection,
    session: Uuid,
    turn: Uuid,
    sequence: i32,
    kind: &str,
    payload: Value,
) {
    db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
        "INSERT INTO conversation_events(id,session_id,turn_id,sequence,event_type,actor,payload,created_at) VALUES($1,$2,$3,$4,$5,'fixture',$6,'2026-01-01T00:00:00Z')",
        [Uuid::new_v4().into(), session.into(), turn.into(), sequence.into(), kind.into(), payload.into()],
    )).await.unwrap();
}

#[tokio::test]
async fn conversations_http_authority_rejections_and_owned_delete() {
    with_fixture(|f| async move {
        let runtime = f.builder().build().await.unwrap();
        let state = runtime.state().clone();
        let (owner, token) = delivery::account(&state, "user").await;
        let (other, other_token) = delivery::account(&state, "user").await;
        let (_, admin) = delivery::account(&state, "admin").await;
        let own = session(&state.db, Some(owner)).await;
        let foreign = session(&state.db, Some(other)).await;
        let anonymous = session(&state.db, None).await;
        let missing = Uuid::new_v4();
        for id in [own, foreign] {
            state.db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                "INSERT INTO chat_messages(id,session_id,role,content) VALUES($1,$2,'assistant','fixture-only message')",
                [Uuid::new_v4().into(), id.into()],
            )).await.unwrap();
            event(&state.db, id, Uuid::new_v4(), 0, "tts_provider_adjustments", json!(null)).await;
        }
        let base = format!("http://{}/api/v1/conversations", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let serving = tokio::spawn(runtime.run());
        let result = AssertUnwindSafe(async {
            let client = skills::client();
            let own_list = json_response(client.get(&base).bearer_auth(&token), 200, "Conversation", true).await;
            assert_eq!(own_list.as_array().unwrap().len(), 1);
            assert_eq!(own_list[0]["id"], own.to_string());
            assert_eq!(own_list[0]["title"], "New Chat");
            assert_eq!(own_list[0]["creator_id"], owner.to_string());
            let all = json_response(client.get(&base).bearer_auth(&admin), 200, "Conversation", true).await;
            assert_eq!(all.as_array().unwrap().len(), 3);
            assert!(all.as_array().unwrap().iter().any(|row| row["id"] == anonymous.to_string() && row["creator_id"].is_null()));

            for (method, suffix, component, array) in [
                (reqwest::Method::GET, "", "Conversation", false),
                (reqwest::Method::GET, "/messages", "Message", true),
                (reqwest::Method::GET, "/events", "AgentEvent", true),
                (reqwest::Method::GET, "/expression-traces", "ExpressionTrace", true),
                (reqwest::Method::DELETE, "", "DeleteConversationResult", false),
            ] {
                for id in [foreign, anonymous, missing] {
                    let expected = if id == missing { 404 } else { 403 };
                    let body = json_response(client.request(method.clone(), format!("{base}/{id}{suffix}")).bearer_auth(&token), expected, "ErrorResponse", false).await;
                    assert_eq!(body["error"]["code"], if expected == 404 { "NOT_FOUND" } else { "AUTH_FORBIDDEN" });
                    assert!(body["error"].get("reason").is_none());
                }
                bad_request(client.request(method.clone(), format!("{base}/not-a-uuid{suffix}")).bearer_auth(&token)).await;
                let denied = json_response(client.request(method.clone(), format!("{base}/{own}{suffix}")), 401, "ErrorResponse", false).await;
                assert_eq!(denied["error"]["reason"], "token_missing");
                if method == reqwest::Method::GET {
                    json_response(client.get(format!("{base}/{foreign}{suffix}")).bearer_auth(&admin), 200, component, array).await;
                    json_response(client.get(format!("{base}/{own}{suffix}")).bearer_auth(&token), 200, component, array).await;
                }
            }
            for path in [base.clone(), format!("{base}/{own}/messages"), format!("{base}/{own}/events"), format!("{base}/{own}/expression-traces")] {
                for query in ["limit=-1", "limit=18446744073709551616", "limit=one"] {
                    bad_request(client.get(format!("{path}?{query}")).bearer_auth(&token)).await;
                }
            }
            bad_request(client.get(format!("{base}/{own}/expression-traces?turn_id=bad")).bearer_auth(&token)).await;

            let deleted = json_response(client.delete(format!("{base}/{own}")).bearer_auth(&token), 200, "DeleteConversationResult", false).await;
            assert_eq!(deleted, json!({"success":true}));
            json_response(client.delete(format!("{base}/{own}")).bearer_auth(&token), 404, "ErrorResponse", false).await;
            for table in ["chat_sessions", "chat_messages", "conversation_events"] {
                let column = if table == "chat_sessions" { "id" } else { "session_id" };
                let row = state.db.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                    format!("SELECT count(*) FILTER (WHERE {column}=$1) AS own, count(*) FILTER (WHERE {column}=$2) AS other FROM {table}"),
                    [own.into(), foreign.into()],
                )).await.unwrap().unwrap();
                assert_eq!(row.try_get::<i64>("", "own").unwrap(), 0, "{table}");
                assert_eq!(row.try_get::<i64>("", "other").unwrap(), 1, "{table}");
            }
            json_response(client.get(format!("{base}/{foreign}")).bearer_auth(&other_token), 200, "Conversation", false).await;
            json_response(client.delete(format!("{base}/{anonymous}")).bearer_auth(&admin), 200, "DeleteConversationResult", false).await;
        }).catch_unwind().await;
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(5), serving).await.unwrap().unwrap().unwrap();
        if let Err(error) = result { std::panic::resume_unwind(error); }
    }).await;
}

#[tokio::test]
async fn conversations_http_preserves_json_and_filters_trace_sources() {
    with_fixture(|f| async move {
        let runtime = f.builder().build().await.unwrap();
        let state = runtime.state().clone();
        let (owner, token) = delivery::account(&state, "user").await;
        let own = session(&state.db, Some(owner)).await;
        let foreign = session(&state.db, Some(owner)).await;
        let early_turn = Uuid::from_u128(1);
        let late_turn = Uuid::from_u128(2);
        let payloads = [json!(null), json!([1, "二", false, null]), json!("scalar"), json!(42), json!(true)];
        for (sequence, payload) in payloads.iter().enumerate().rev() {
            event(&state.db, own, late_turn, sequence as i32, "tts_provider_adjustments", json!({"request":payload})).await;
        }
        let request = json!(["arbitrary request", null]);
        let adjustments = json!([false, 7, {"path":"speech.style"}]);
        event(&state.db, own, early_turn, 8, "tts_provider_adjustments", json!({"request":request,"adjustments":adjustments})).await;
        event(&state.db, own, early_turn, 9, "tts_provider_adjustments", json!(null)).await;
        event(&state.db, own, early_turn, -1, "affect_state", json!({"private":"not a trace"})).await;
        event(&state.db, foreign, late_turn, -2, "tts_provider_adjustments", json!("other-session")).await;
        for (index, content) in ["最早\nmessage", "", "latest"].into_iter().enumerate().rev() {
            state.db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                "INSERT INTO chat_messages(id,session_id,user_id,role,content,created_at) VALUES($1,$2,$3,'user',$4,'2026-01-01T00:00:00Z'::timestamptz + $5 * interval '1 second')",
                [Uuid::new_v4().into(), own.into(), owner.to_string().into(), content.into(), (index as i32).into()],
            )).await.unwrap();
        }
        let base = format!("http://{}/api/v1/conversations/{own}", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let serving = tokio::spawn(runtime.run());
        let result = AssertUnwindSafe(async {
            let client = skills::client();
            let messages = json_response(client.get(format!("{base}/messages")).bearer_auth(&token), 200, "Message", true).await;
            assert_eq!(messages.as_array().unwrap().iter().map(|row| row["parts"][0]["text"].as_str().unwrap()).collect::<Vec<_>>(), ["最早\nmessage", "", "latest"]);
            let events = json_response(client.get(format!("{base}/events")).bearer_auth(&token), 200, "AgentEvent", true).await;
            let rows = events.as_array().unwrap();
            assert_eq!(rows.len(), 8);
            assert_eq!(rows.iter().map(|row| row["sequence"].as_i64().unwrap()).collect::<Vec<_>>(), [-1, 0, 1, 2, 3, 4, 8, 9]);
            for (row, payload) in rows[1..6].iter().zip(&payloads) {
                assert_eq!(&row["payload"]["request"], payload);
                assert!(row["summary"].is_null());
            }
            let traces = json_response(client.get(format!("{base}/expression-traces")).bearer_auth(&token), 200, "ExpressionTrace", true).await;
            assert_eq!(traces.as_array().unwrap().len(), 2);
            assert_eq!(traces[0]["turn_id"], early_turn.to_string());
            assert_eq!(traces[0]["session_id"], own.to_string());
            assert_eq!(traces[0]["tts_requests"], json!([request]));
            assert_eq!(traces[0]["tts_provider_adjustments"], adjustments);
            assert_eq!(traces[0]["source_events"].as_array().unwrap().len(), 2);
            assert!(traces[0]["source_events"][0].get("summary").is_none());
            assert_eq!(traces[1]["tts_requests"], json!(payloads));
            let filtered = json_response(client.get(format!("{base}/expression-traces?turn_id={late_turn}")).bearer_auth(&token), 200, "ExpressionTrace", true).await;
            assert_eq!(filtered, json!([traces[1]]));
            let missing = json_response(client.get(format!("{base}/expression-traces?turn_id={}", Uuid::new_v4())).bearer_auth(&token), 200, "ExpressionTrace", true).await;
            assert_eq!(missing, json!([]));
            let limited = json_response(client.get(format!("{base}/expression-traces?limit=1")).bearer_auth(&token), 200, "ExpressionTrace", true).await;
            assert_eq!(limited.as_array().unwrap().len(), 1);
            assert_eq!(limited[0]["turn_id"], late_turn.to_string());
            assert_eq!(limited[0]["tts_requests"], json!([null]));
            assert_eq!(limited[0]["source_events"].as_array().unwrap().len(), 1);
        }).catch_unwind().await;
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(5), serving).await.unwrap().unwrap().unwrap();
        if let Err(error) = result { std::panic::resume_unwind(error); }
    }).await;
}

#[tokio::test]
async fn conversations_http_zero_default_and_clamped_limits() {
    with_fixture(|f| async move {
        let runtime = f.builder().build().await.unwrap();
        let state = runtime.state().clone();
        let (owner, token) = delivery::account(&state, "user").await;
        let own = session(&state.db, Some(owner)).await;
        state.db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            "INSERT INTO chat_sessions(id,channel_id,creator_id,name,updated_at) SELECT md5('session-' || n::text)::uuid,'http-contract',$1,n::text,'2026-01-01T00:00:00Z'::timestamptz + n * interval '1 second' FROM generate_series(1,501) n",
            [owner.to_string().into()],
        )).await.unwrap();
        state.db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            "INSERT INTO chat_messages(id,session_id,role,content,created_at) SELECT md5('message-' || n::text)::uuid,$1,'assistant',n::text,'2026-01-01T00:00:00Z'::timestamptz + n * interval '1 second' FROM generate_series(1,5001) n",
            [own.into()],
        )).await.unwrap();
        state.db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            "INSERT INTO conversation_events(id,session_id,turn_id,sequence,event_type,actor,payload,created_at) SELECT md5('event-' || n::text)::uuid,$1,$2,n,'tts_provider_adjustments','fixture',jsonb_build_object('request',n),'2026-01-01T00:00:00Z'::timestamptz + n * interval '1 second' FROM generate_series(1,5001) n",
            [own.into(), Uuid::new_v4().into()],
        )).await.unwrap();
        let base = format!("http://{}/api/v1/conversations", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let serving = tokio::spawn(runtime.run());
        let result = AssertUnwindSafe(async {
            let client = skills::client();
            for (resource, component) in [("messages", "Message"), ("events", "AgentEvent")] {
                let endpoint = format!("{base}/{own}/{resource}");
                let get_page = |query: &str| client.get(format!("{endpoint}?{query}")).bearer_auth(&token);
                let tail = json_response(get_page("tail=true&limit=2"), 200, component, true).await;
                let cursor = tail[0]["id"].as_str().unwrap();
                let older = json_response(get_page(&format!("before={cursor}&limit=2")), 200, component, true).await;
                if resource == "messages" {
                    assert_eq!(tail[1]["parts"][0]["text"], "5001");
                    assert_eq!(older[1]["parts"][0]["text"], "4999");
                    assert!(tail[1].get("request_id").is_none());
                } else {
                    assert_eq!(tail[1]["sequence"], 5001);
                    assert_eq!(older[1]["sequence"], 4999);
                }
                assert_ne!(older[1]["id"], tail[0]["id"]);
                let unknown = json_response(get_page(&format!("before={}&limit=2", Uuid::new_v4())), 200, component, true).await;
                assert_eq!(unknown, json!([]));
            }
            for (path, component, default, cap) in [
                (base.clone(), "Conversation", 100, 500),
                (format!("{base}/{own}/messages"), "Message", 1000, 5000),
                (format!("{base}/{own}/events"), "AgentEvent", 1000, 5000),
                (format!("{base}/{own}/expression-traces"), "ExpressionTrace", 1000, 5000),
            ] {
                for (query, expected) in [("?limit=0", 0), ("", default), ("?limit=18446744073709551615", cap)] {
                    let body = json_response(client.get(format!("{path}{query}")).bearer_auth(&token), 200, component, true).await;
                    let rows = body.as_array().unwrap();
                    if component == "ExpressionTrace" && expected > 0 {
                        assert_eq!(rows.len(), 1);
                        assert_eq!(rows[0]["source_events"].as_array().unwrap().len(), expected);
                        assert_eq!(rows[0]["tts_requests"][0], 1);
                        assert_eq!(rows[0]["tts_requests"][expected - 1], expected);
                    } else {
                        assert_eq!(rows.len(), expected, "{path}{query}");
                    }
                    if expected > 0 && component == "Message" {
                        assert_eq!(rows[0]["parts"][0]["text"], "1");
                        assert_eq!(rows[expected - 1]["parts"][0]["text"], expected.to_string());
                    }
                    if expected > 0 && component == "Conversation" {
                        assert_eq!(rows[0]["id"], own.to_string());
                        assert_eq!(rows[1]["title"], "501");
                    }
                }
            }
        }).catch_unwind().await;
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(5), serving).await.unwrap().unwrap().unwrap();
        if let Err(error) = result { std::panic::resume_unwind(error); }
    }).await;
}

#[tokio::test]
async fn web_chat_persists_selected_thread_and_deduplicates_owner_requests() {
    with_fixture(|mut f| async move {
        f.config.policies.cache.enabled = false;
        let calls = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Semaphore::new(0));
        let release = Arc::new(Semaphore::new(0));
        let model = || {
            let (calls, entered, release) = (calls.clone(), entered.clone(), release.clone());
            test_text("web-chat-fixture", move |messages| {
                let (calls, entered, release) = (calls.clone(), entered.clone(), release.clone());
                async move {
                    anyhow::ensure!(
                        messages
                            .iter()
                            .any(|m| m.role == "user" && m.content.contains("各写一句")),
                        "model must see the HTTP user's content"
                    );
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        entered.add_permits(1);
                        release.acquire().await?.forget();
                    }
                    Ok("这是从测试模型生成的答复。".into())
                }
            })
        };
        let runtime = f.builder().with_llm(model()).build().await.unwrap();
        let state = runtime.state().clone();
        let (owner, token) = delivery::account(&state, "user").await;
        let (_, other) = delivery::account(&state, "user").await;
        let (_, admin) = delivery::account(&state, "admin").await;
        let base = format!("http://{}/api/v1/conversations", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let serving = tokio::spawn(runtime.run());
        let result = AssertUnwindSafe(async {
            let client = skills::client();
            let create = |title| {
                client
                    .post(&base)
                    .bearer_auth(&token)
                    .json(&json!({"title":title}))
            };
            json_response(
                client.post(&base).json(&json!({})),
                401,
                "ErrorResponse",
                false,
            )
            .await;
            json_response(create("  "), 400, "ErrorResponse", false).await;
            let selected = json_response(create("第一段"), 201, "Conversation", false).await;
            let latest = json_response(create("第二段"), 201, "Conversation", false).await;
            assert_eq!(selected["channel_id"], "web");
            assert_eq!(selected["creator_id"], owner.to_string());
            let url = format!("{base}/{}/messages", selected["id"].as_str().unwrap());
            let latest_url = format!("{base}/{}/messages", latest["id"].as_str().unwrap());
            let post = |bearer: &str, request: Uuid, content: &str| {
                client
                    .post(&url)
                    .bearer_auth(bearer)
                    .json(&json!({"request_id":request,"parts":[{"type":"text","text":content}]}))
            };
            let id = Uuid::new_v4();
            let question = "请为这两种花各写一句。";
            let malformed = json!({"content": "old"});
            let reject = |bearer: &str, body: &Value| client.post(&url).bearer_auth(bearer).json(body);
            // Permission precedes shape and part validation, including for administrators.
            json_response(reject(&other, &malformed), 403, "ErrorResponse", false).await;
            json_response(reject(&admin, &malformed), 403, "ErrorResponse", false).await;
            let non_web = session(&state.db, Some(owner)).await;
            json_response(client.post(format!("{base}/{non_web}/messages")).bearer_auth(&token)
                .json(&malformed), 400, "ErrorResponse", false).await;
            for invalid in [
                malformed,
                json!({"request_id":id,"content":question,"parts":[{"type":"text","text":question}]}),
                json!({"request_id":id}),
                json!({"parts":[{"type":"text","text":question}]}),
            ] {
                assert_eq!(reject(&token, &invalid).send().await.unwrap().status(), 422);
            }
            json_response(reject(&token, &json!({"request_id":id,"parts":[]})), 400, "ErrorResponse", false).await;
            json_response(post(&token, Uuid::nil(), question), 400, "ErrorResponse", false).await;
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            json_response(post(&other, id, question), 403, "ErrorResponse", false).await;
            json_response(post(&admin, id, question), 403, "ErrorResponse", false).await;
            json_response(post(&token, id, " "), 400, "ErrorResponse", false).await;
            let first = tokio::spawn(json_response(
                post(&token, id, question),
                200,
                "Message",
                false,
            ));
            tokio::time::timeout(Duration::from_secs(12), entered.acquire())
                .await
                .expect("generation reached the configured model")
                .unwrap()
                .forget();
            json_response(post(&token, id, question), 409, "ErrorResponse", false).await;
            let during = json_response(client.get(&url).bearer_auth(&token), 200, "Message", true).await;
            assert_eq!(during.as_array().unwrap().len(), 1);
            assert_eq!(during[0]["role"], "user");
            release.add_permits(1);
            let answer = first.await.unwrap();
            assert_eq!(answer["role"], "assistant");
            assert_eq!(answer["request_id"], id.to_string());
            assert_ne!(answer["source_event_id"], id.to_string());
            assert_eq!(answer["turn_id"], answer["source_event_id"]);
            assert_eq!(answer["parts"], json!([{"type":"text","text":"这是从测试模型生成的答复。"}]));
            assert_eq!(
                json_response(post(&token, id, question), 200, "Message", false).await,
                answer
            );
            json_response(post(&token, id, "换一条内容"), 409, "ErrorResponse", false).await;
            let history =
                json_response(client.get(&url).bearer_auth(&token), 200, "Message", true).await;
            assert_eq!(history.as_array().unwrap().len(), 2);
            assert_eq!(history[0]["parts"], json!([{"type":"text","text":question}]));
            assert_eq!(history[0]["request_id"], id.to_string());
            assert_eq!(history[0]["id"], answer["source_event_id"]);
            assert_eq!(history[1], answer);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            let untouched = json_response(
                client.get(&latest_url).bearer_auth(&token),
                200,
                "Message",
                true,
            )
            .await;
            assert_eq!(untouched, json!([]));
            let second = json_response(client.post(&latest_url).bearer_auth(&token).json(
                &json!({"request_id":id,"parts":[{"type":"text","text":question}]})), 200, "Message", false).await;
            assert_ne!(second["turn_id"], answer["turn_id"]);
            assert_ne!(second["id"], answer["id"]);
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            state.db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                "DELETE FROM chat_messages WHERE id=$1 AND role='assistant'",
                [Uuid::parse_str(answer["id"].as_str().unwrap()).unwrap().into()])).await.unwrap();
            json_response(post(&token, id, question), 409, "ErrorResponse", false).await;
            assert_eq!(calls.load(Ordering::SeqCst), 2, "removed reply was regenerated");
        })
        .catch_unwind()
        .await;
        release.add_permits(1);
        stop.cancel();
        serving.await.unwrap().unwrap();
        if let Err(error) = result {
            std::panic::resume_unwind(error);
        }
    })
    .await;
}

#[tokio::test]
async fn p1_web_overlap_silence_and_part_boundaries() {
    with_fixture(|mut f| async move {
        f.config.policies.cache.enabled = false;
        f.config.policies.tools.max_tools_per_turn = 0;
        let entered = Arc::new(Semaphore::new(0));
        let release = Arc::new(Semaphore::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::new(Mutex::new(Vec::new()));
        let model = {
            let observed = observed.clone();
            let (entered, release, calls) = (entered.clone(), release.clone(), calls.clone());
            test_text("web-overlap-fixture", move |messages| {
                observed.lock().unwrap().push(messages.iter().map(|m| (
                    m.role.clone(), m.content.contains("fixture-one\nline"), m.content.contains("fixture-two"), m.content.contains("fixture-first-answer")
                )).collect::<Vec<_>>());
                let (entered, release, calls) = (entered.clone(), release.clone(), calls.clone());
                async move {
                    match calls.fetch_add(1, Ordering::SeqCst) {
                        0 => {
                            entered.add_permits(1);
                            release.acquire().await?.forget();
                            Ok("fixture-first-answer".into())
                        }
                        1 => {
                            Ok("fixture-second-answer".into())
                        }
                        2 => Ok(" ".into()),
                        _ => anyhow::bail!("retry reached the model"),
                    }
                }
            })
        };
        let runtime = f.builder().with_llm(model).build().await.unwrap();
        let state = runtime.state().clone();
        let (_, token) = delivery::account(&state, "user").await;
        let base = format!("http://{}/api/v1/conversations", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let _guard = stop.clone().drop_guard();
        let serving = tokio::spawn(runtime.run());
        let client = skills::client();
        let selected = skills::response(client.post(&base).bearer_auth(&token).json(&json!({})), 201).await;
        let url = format!("{base}/{}/messages", selected["id"].as_str().unwrap());
        let send = |body: &Value| client.post(&url).bearer_auth(&token).json(body);
        let first_id = Uuid::new_v4();
        let first = json!({"request_id":first_id,"parts":[{"type":"text","text":"fixture-one\nline"}]});
        let pending = tokio::spawn(skills::response(send(&first), 200));
        signalled(&entered).await;
        let split = json!({"request_id":first_id,"parts":[{"type":"text","text":"fixture-one"},{"type":"text","text":"line"}]});
        skills::response(send(&split), 409).await;
        let second = json!({"request_id":Uuid::new_v4(),"parts":[{"type":"text","text":"fixture-two"}]});
        let result = send(&second).send().await.unwrap();
        release.add_permits(1);
        assert_eq!(result.status(), 200, "model roles and source visibility {:?}", observed.lock().unwrap());
        let first_answer = pending.await.unwrap();
        {
            let roles = observed.lock().unwrap();
            assert_eq!(roles.len(), 2);
            let second_input = &roles[1];
            assert!(second_input.iter().any(|(role, first, _, _)| role=="user" && *first), "admitted user history missing {second_input:?}");
            assert!(second_input.iter().any(|(role, _, second, _)| role=="user" && *second), "current user input missing");
            assert!(second_input.iter().all(|(role, _, _, leaked)| role!="assistant" && !leaked), "uncommitted assistant answer reached next generation");
        }
        let events = skills::response(client.get(url.replace("/messages","/events")).bearer_auth(&token),200).await;
        let second_start = events.as_array().unwrap().iter().filter(|e|e["event_type"]=="turn_started").nth(1).unwrap();
        assert_eq!(second_start["payload"]["history_ids"], json!([first_answer["source_event_id"]]));
        skills::response(send(&split), 409).await;
        let silent = json!({"request_id":Uuid::new_v4(),"parts":[{"type":"text","text":"fixture-silent"}]});
        for _ in 0..2 {
            let response = send(&silent).send().await.unwrap();
            assert_eq!(response.status(), 204);
            assert!(response.bytes().await.unwrap().is_empty());
        }
        let rows = skills::response(client.get(&url).bearer_auth(&token),200).await;
        assert_eq!(rows.as_array().unwrap().len(),5);
        assert_eq!(rows[0]["parts"],first["parts"]);
        assert_eq!(rows[1]["parts"],second["parts"]);
        assert_eq!(rows[4]["role"], "user");
        assert_eq!(rows[4]["request_id"],silent["request_id"]);
        // Replay checks the current persona even when there is no assistant row.
        assert_eq!(skills::response(send(&first), 200).await, first_answer);
        skills::response(client.patch(base.replace("/conversations","/personas/me")).bearer_auth(&token)
            .json(&json!({"behavior_guidelines":"Synthetic scope override"})),200).await;
        for stale in [&first,&second,&silent] {
            skills::response(send(stale),409).await;
        }
        assert_eq!(calls.load(Ordering::SeqCst),3);
        stop.cancel();
        serving.await.unwrap().unwrap();
    }).await;
}
