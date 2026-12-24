//! Graph publication through the authenticated HTTP router, own schema and
//! real configuration directory. All model traffic ends at a loopback probe.
use super::skills::client;
use super::*;
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};

async fn response(req: RequestBuilder, expected: u16) -> Value {
    let res = req.send().await.unwrap();
    assert_eq!(
        res.status().as_u16(),
        expected,
        "unexpected graph HTTP response"
    );
    res.json().await.unwrap()
}

struct Editor {
    client: Client,
    root: String,
    token: String,
}

impl Editor {
    fn as_actor(&self, token: String) -> Self {
        Self {
            client: self.client.clone(),
            root: self.root.clone(),
            token,
        }
    }
    fn get(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}{path}", self.root))
            .bearer_auth(&self.token)
    }
    fn put(&self, path: &str, body: &Value) -> RequestBuilder {
        self.client
            .put(format!("{}{path}", self.root))
            .bearer_auth(&self.token)
            .json(body)
    }
    fn post(&self, path: &str, body: &Value) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.root))
            .bearer_auth(&self.token)
            .json(body)
    }
    async fn read(&self) -> Value {
        response(self.get("/graphs"), 200).await
    }
    async fn save(&self, current: &Value, graph: &Value, layout: &Value) -> Value {
        response(
            self.put("/graphs", &save_request(current, graph, layout)),
            200,
        )
        .await
    }
    async fn preview(&self, current: &Value, rollback: Option<u64>) -> Value {
        response(self.post("/graphs/preview", &basis(current, rollback)), 200).await
    }
    async fn publish(&self, preview: &Value, rollback: Option<u64>) -> Value {
        assert!(preview["preview_digest"].is_string());
        response(
            self.post("/graphs/publish", &publish_request(preview, rollback)),
            200,
        )
        .await
    }
    async fn chat(&self) {
        let conversation = response(self.post("/conversations", &json!({})), 201).await;
        let path = format!(
            "/conversations/{}/messages",
            conversation["id"].as_str().unwrap()
        );
        response(self.post(&path,&json!({"request_id":Uuid::new_v4(),"parts":[{"type":"text","text":"Count to three."}]})),200).await;
    }
}

fn basis(state: &Value, rollback: Option<u64>) -> Value {
    json!({"expected_version":state["version"],"expected_revision":state["revision"],"rollback_version":rollback})
}

fn save_request(current: &Value, graph: &Value, layout: &Value) -> Value {
    json!({"expected_version":current["version"],"expected_revision":current["revision"],"graph":graph,"layout":layout})
}

fn publish_request(preview: &Value, rollback: Option<u64>) -> Value {
    let mut body = basis(preview, rollback);
    body["preview_digest"] = preview["preview_digest"].clone();
    body
}

struct Running {
    editor: Editor,
    state: alia_server::state::AppState,
    job: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl Running {
    async fn start(f: &mut Fixture) -> Self {
        let disk = ServerConfig::load(&f.config.config_path).unwrap();
        f.config.deployment = disk.deployment;
        f.config.profiles = disk.profiles;
        let runtime = f.builder().build().await.unwrap();
        let state = runtime.state().clone();
        let (_, token) = delivery::account(&state, "admin").await;
        let editor = Editor {
            client: client(),
            token,
            root: format!("http://{}/api/v1", runtime.http_addr()),
        };
        Self {
            editor,
            state,
            job: tokio::spawn(runtime.run()),
        }
    }
    async fn stop(self) {
        self.state.cancel_token.cancel();
        self.job.await.unwrap().unwrap();
    }
}

fn configure(f: &mut Fixture, base: &str, other: &str, speech: bool) {
    deployment::configure(f, base);
    let path = &f.config.config_path;
    let file = std::fs::read_to_string(path).unwrap();
    let mut file = file
        .replace(
            "# tts = \"gpt_sovits\"",
            if speech { "tts = \"gpt_sovits\"" } else { "" },
        )
        .replace("http://localhost:9880/tts", &format!("{base}/tts"));
    file.push_str(&format!(
        r#"
[deployment.providers.native]
type="gemini"
base_url="{other}"
credential_env=""
[deployment.profiles.native]
provider="native"
model="native-second"
combinations=["text","multimodal","office_documents"]
[deployment.live]
provider="native"
model="live-test-01"
combination="manual_av_image_text_audio"
[profiles.voice.default]
"#
    ));
    std::fs::write(path, file).unwrap();
}

fn select_profile(graph: &mut Value, id: &str) {
    for node in graph["nodes"].as_array_mut().unwrap() {
        if node["auto"] == true || node["profile"].is_string() {
            node["profile"] = json!(id);
        }
    }
}

#[cfg(feature = "tts-sovits")]
#[tokio::test]
async fn p5_01_four_graphs_survive_draft_and_publication_restart() {
    with_fixture(|mut f| async move {
        let (url, probe, job) = deployment::endpoint().await;
        configure(&mut f, &url, &url, true);
        let mut server = Running::start(&mut f).await;
        for (idx, mode) in ["native", "composite", "spoken", "live"].iter().enumerate() {
            let before = server.editor.read().await;
            let mut graph = before["templates"][mode].clone();
            if *mode != "live" {
                select_profile(&mut graph, "native");
            }
            if *mode == "composite" {
                graph["confirmed"] = json!(true);
            }
            let mut layout = json!({"positions":{"scope":{"x":1.0,"y":-4.0}},"zoom":1.25,
                "notes":{"scope":"权限范围"},"collapsed":[]});
            let saved = server.editor.save(&before, &graph, &layout).await;
            assert_eq!(saved["plan"]["mode"], *mode);
            layout["positions"]["scope"]["x"] = json!(95.25);
            let moved = server.editor.save(&saved, &graph, &layout).await;
            assert_eq!(saved["plan"], moved["plan"]);
            assert_eq!(moved["active"], before["active"]);
            let reloaded = server.editor.read().await;
            assert_eq!(reloaded["graph"], graph);
            assert_eq!(reloaded["layout"], layout);
            server.stop().await;
            server = Running::start(&mut f).await;
            let reopened = server.editor.read().await;
            assert_eq!(reopened["plan"], moved["plan"]);
            assert_eq!(reopened["layout"], layout);
            assert_eq!(reopened["graph"], graph);
            let preview = server.editor.preview(&reopened, None).await;
            let published = server.editor.publish(&preview, None).await;
            let lane = if *mode == "live" { "live" } else { "active" };
            assert_eq!(published["version"], idx as u64 + 2);
            assert_eq!(published[lane]["plan"], preview["plan"]);
            assert_eq!(published[lane]["layout"], layout);
            assert_eq!(published[lane]["graph"], graph);
            server.stop().await;
            server = Running::start(&mut f).await;
            let recovered = server.editor.read().await;
            assert_eq!(recovered[lane], published[lane]);
            assert_eq!(recovered["graph"], graph);
            assert_eq!(recovered["history"], published["history"]);
            let snapshot = server.state.modules.deployment.snapshot().unwrap();
            assert_eq!(snapshot.version, idx as u64 + 2);
            let actual = if *mode == "live" {
                &snapshot.live_graph
            } else {
                &snapshot.graph
            };
            assert_eq!(
                serde_json::to_value(actual.as_deref().unwrap()).unwrap(),
                preview["plan"]
            );
        }
        assert!(probe.0.lock().unwrap().is_empty());
        server.stop().await;
        job.abort();
    })
    .await;
}

#[tokio::test]
async fn p5_02_invalid_drafts_have_diagnostics_and_cannot_publish_or_call() {
    with_fixture(|mut f| async move {
        let (url, probe, job) = deployment::endpoint().await;
        configure(&mut f, &url, &url, false);
        let server = Running::start(&mut f).await;
        let editor = &server.editor;
        editor.chat().await;
        assert_eq!(probe.0.lock().unwrap().len(), 1);
        let mut state = editor.read().await;
        let native = state["templates"]["native"].clone();
        let live = state["templates"]["live"].clone();
        let mut bad = vec![];
        let mut gap = native.clone();
        gap["edges"].as_array_mut().unwrap().remove(0);
        bad.push(("required_port", gap));
        let mut direction = native.clone();
        direction["edges"][0]["input"] = json!("text");
        bad.push(("input_port", direction));
        let mut cycle = native.clone();
        cycle["edges"][1]["from"] = json!("native");
        bad.push(("cycle", cycle));
        let mut recursive = native.clone();
        recursive["groups"] = json!([{"id":"recursive","members":["recursive"]}]);
        bad.push(("recursive_group", recursive));
        let mut duplicate = live;
        let mut edge = duplicate["edges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|edge| edge["out"] == "commit")
            .unwrap()
            .clone();
        edge["id"] = json!("again");
        duplicate["edges"].as_array_mut().unwrap().push(edge);
        bad.push(("multiple_committers", duplicate));
        let mut forged = native.clone();
        forged["nodes"][1]["kind"] = json!("grant_approval");
        bad.push(("forbidden_node", forged));
        let mut excessive = native.clone();
        excessive["budget"] = json!(9999);
        bad.push(("request_budget", excessive));
        let mut composite = state["templates"]["composite"].clone();
        bad.push(("conversion_confirmation", composite.clone()));
        composite["confirmed"] = json!(true);
        bad.push(("multimodal_required", composite));
        for (reason, graph) in bad {
            let saved = editor.save(&state, &graph, &state["layout"]).await;
            let preview = editor.preview(&saved, None).await;
            assert!(preview["preview_digest"].is_null() && preview["plan"].is_null());
            let diagnostic = preview["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["code"] == reason)
                .unwrap_or_else(|| panic!("missing diagnostic {reason}"));
            for name in ["port", "path", "expected", "actual", "fix"] {
                assert!(diagnostic[name].as_str().is_some_and(|s| !s.is_empty()));
            }
            let mut input = publish_request(&preview, None);
            input["preview_digest"] = json!("invented");
            response(editor.post("/graphs/publish", &input), 400).await;
            state = editor.read().await;
            assert_eq!(state["version"], 1);
            assert_eq!(state["graph"], graph);
            assert_eq!(
                ServerConfig::load(&f.config.config_path)
                    .unwrap()
                    .deployment
                    .version,
                1
            );
        }
        let mut unknown = save_request(&state, &native, &state["layout"]);
        unknown["graph"]["nodes"][0]["raw_data"] = json!("synthetic-private-marker");
        let error = response(editor.put("/graphs", &unknown), 400).await;
        assert!(!error.to_string().contains("synthetic-private-marker"));
        let mut oversized = save_request(&state, &native, &state["layout"]);
        oversized["layout"]["notes"]["scope"] = json!("x".repeat(256 * 1024));
        response(editor.put("/graphs", &oversized), 400).await;
        assert_eq!(editor.read().await["revision"], state["revision"]);
        assert_eq!(probe.0.lock().unwrap().len(), 1);
        server.stop().await;
        job.abort();
    })
    .await;
}

#[tokio::test]
async fn p5_05_two_editors_one_generation_restart_then_legal_and_revoked_rollback() {
    with_fixture(|mut f| async move {
        let (a, first, first_job) = deployment::endpoint().await;
        let (b, second, second_job) = deployment::endpoint().await;
        configure(&mut f, &a, &b, false);
        let server = Running::start(&mut f).await;
        let editor = &server.editor;
        let second_editor = editor.as_actor(delivery::account(&server.state, "admin").await.1);
        let initial = editor.read().await;
        assert_eq!(initial["version"], 1);
        editor.chat().await;
        let old = server.state.modules.deployment.snapshot().unwrap();
        let mut native = initial["templates"]["native"].clone();
        select_profile(&mut native, "native");
        let saved = editor.save(&initial, &native, &initial["layout"]).await;
        response(
            second_editor.put(
                "/graphs",
                &save_request(&initial, &native, &initial["layout"]),
            ),
            409,
        )
        .await;
        let stale = editor.preview(&saved, None).await;
        let mut layout = initial["layout"].clone();
        layout["zoom"] = json!(1.1);
        let saved = editor.save(&saved, &native, &layout).await;
        response(
            editor.post("/graphs/publish", &publish_request(&stale, None)),
            409,
        )
        .await;
        let left = editor.preview(&saved, None).await;
        let right = second_editor.preview(&saved, None).await;
        assert_eq!(left["plan"], right["plan"]);
        assert_ne!(left["preview_digest"], right["preview_digest"]);
        response(
            second_editor.post("/graphs/publish", &publish_request(&left, None)),
            409,
        )
        .await;
        let barrier = tokio::sync::Barrier::new(2);
        let race = async |who: &Editor, preview: &Value| {
            let request = who.post("/graphs/publish", &publish_request(preview, None));
            barrier.wait().await;
            request.send().await.unwrap().status().as_u16()
        };
        let (a, b) = tokio::join!(race(editor, &left), race(&second_editor, &right));
        assert!(matches!((a, b), (200, 409) | (409, 200)));
        let active = editor.read().await;
        assert_eq!(active["version"], 2);
        assert_eq!(active["history"][0], initial["active"]);
        assert_eq!(active["active"]["plan"], left["plan"]);
        assert_eq!(active["history"].as_array().unwrap().len(), 1);
        assert_eq!(first.0.lock().unwrap().len(), 1);
        assert!(second.0.lock().unwrap().is_empty());
        let new = server.state.modules.deployment.snapshot().unwrap();
        assert_eq!((old.version, new.version), (1, 2));
        assert_eq!(old.conversation.profile, "chat");
        assert_eq!(new.conversation.profile, "native");
        editor.chat().await;
        assert_eq!(second.0.lock().unwrap().len(), 1);
        assert!(
            second.0.lock().unwrap()[0]
                .0
                .ends_with("/models/native-second:generateContent")
        );
        old.conversation
            .text(&[alia_server::providers::adapter::ChatMessage::new(
                "user", "resume",
            )])
            .await
            .unwrap();
        assert_eq!(first.0.lock().unwrap().len(), 2);
        let previous_preview = editor.preview(&active, Some(1)).await;
        let previous_token = editor.token.clone();
        server.stop().await;
        let server = Running::start(&mut f).await;
        let editor = &server.editor.as_actor(previous_token);
        let recovered = editor.read().await;
        assert_eq!(recovered["active"], active["active"]);
        assert_eq!(recovered["version"], 2);
        assert_eq!(recovered["history"], active["history"]);
        response(
            editor.post(
                "/graphs/publish",
                &publish_request(&previous_preview, Some(1)),
            ),
            409,
        )
        .await;
        response(
            editor.post("/graphs/preview", &basis(&recovered, Some(999))),
            400,
        )
        .await;
        let rollback = editor.preview(&recovered, Some(1)).await;
        assert_eq!(rollback["plan"], initial["active"]["plan"]);
        let rolled = editor.publish(&rollback, Some(1)).await;
        assert_eq!(rolled["version"], 3);
        assert_eq!(rolled["active"]["plan"], initial["active"]["plan"]);
        assert_eq!(rolled["history"][0], active["active"]);
        editor.chat().await;
        assert_eq!(first.0.lock().unwrap().len(), 3);
        let before = editor.preview(&rolled, Some(2)).await;
        assert!(before["preview_digest"].is_string());
        let current = response(editor.get("/deployment"), 200).await;
        assert!(current["deployment"].get("publication").is_none());
        let mut binding = current["deployment"].clone();
        binding["version"] = json!(4);
        let mut injection = binding.clone();
        let disk = ServerConfig::load(&f.config.config_path).unwrap();
        injection["publication"] = serde_json::to_value(&disk.deployment.publication).unwrap();
        response(
            editor.put(
                "/deployment",
                &json!({"expected_version":3,"deployment":injection}),
            ),
            400,
        )
        .await;
        let mut mismatch = binding.clone();
        mismatch["conversation"] = json!("native");
        response(
            editor.put(
                "/deployment",
                &json!({"expected_version":3,"deployment":mismatch}),
            ),
            400,
        )
        .await;
        binding["profiles"]
            .as_object_mut()
            .unwrap()
            .remove("native");
        let published = response(
            editor.put(
                "/deployment",
                &json!({"expected_version":3,"deployment":binding}),
            ),
            200,
        )
        .await;
        assert_eq!(published["active_version"], 4);
        response(
            editor.post("/graphs/publish", &publish_request(&before, Some(2))),
            409,
        )
        .await;
        let after = editor.read().await;
        assert_eq!(after["version"], 4);
        let revoked = editor.preview(&after, Some(2)).await;
        assert!(revoked["preview_digest"].is_null());
        assert_eq!(revoked["diagnostics"][0]["code"], "chat_profile");
        let mut forged = publish_request(&revoked, Some(2));
        forged["preview_digest"] = before["preview_digest"].clone();
        response(editor.post("/graphs/publish", &forged), 400).await;
        assert_eq!(editor.read().await["version"], 4);
        assert_eq!(
            ServerConfig::load(&f.config.config_path)
                .unwrap()
                .deployment
                .version,
            4
        );
        assert_eq!(first.0.lock().unwrap().len(), 3);
        assert_eq!(second.0.lock().unwrap().len(), 1);
        server.stop().await;
        first_job.abort();
        second_job.abort();
    })
    .await;
}

#[tokio::test]
async fn p5_05_graph_access_checks_current_admin_and_session_before_each_operation() {
    with_fixture(|mut f| async move {
        let (url, _, job) = deployment::endpoint().await;
        configure(&mut f, &url, &url, false);
        let server = Running::start(&mut f).await;
        let editor = &server.editor;
        let user = editor.as_actor(delivery::account(&server.state, "user").await.1);
        let current = editor.read().await;
        let save = save_request(&current, &current["graph"], &current["layout"]);
        for key in [
            "core.deployment.publication",
            "deployment.conversation",
            "core.settings.graph",
        ] {
            response(
                editor
                    .client
                    .patch(format!("{}/settings", editor.root))
                    .bearer_auth(&editor.token)
                    .json(&json!({(key):"unreviewed"})),
                400,
            )
            .await;
        }
        let preview = editor.preview(&current, None).await;
        let publish = publish_request(&preview, None);
        let replace = json!({
            "expected_version":1,"graph":current["graph"],
            "selected":["native"],"target":"composite"
        });
        for req in [
            user.get("/graphs"),
            user.put("/graphs", &save),
            user.post("/graphs/preview", &basis(&current, None)),
            user.post("/graphs/replace", &replace),
            user.post("/graphs/publish", &publish),
        ] {
            response(req, 403).await;
        }
        let id = server.state.jwt_keys.decode(&editor.token).unwrap().sub;
        server
            .state
            .db
            .execute(sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Postgres,
                "UPDATE users SET role='user' WHERE id=$1",
                [id.into()],
            ))
            .await
            .unwrap();
        response(editor.post("/graphs/publish", &publish), 403).await;
        let fresh = editor.as_actor(delivery::account(&server.state, "admin").await.1);
        let valid = fresh.preview(&current, None).await;
        let session = server.state.jwt_keys.decode(&fresh.token).unwrap().sid;
        server
            .state
            .db
            .execute(sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Postgres,
                "UPDATE account_sessions SET revoked=true WHERE id=$1",
                [session.into()],
            ))
            .await
            .unwrap();
        response(
            fresh.post("/graphs/publish", &publish_request(&valid, None)),
            401,
        )
        .await;
        assert_eq!(
            server.state.modules.deployment.snapshot().unwrap().version,
            1
        );
        assert_eq!(
            ServerConfig::load(&f.config.config_path)
                .unwrap()
                .deployment
                .version,
            1
        );
        server.stop().await;
        job.abort();
    })
    .await;
}

#[tokio::test]
async fn p5_05_rollback_rechecks_the_current_default_before_reusing_conversion_confirmation() {
    with_fixture(|mut f| async move {
        let (a, first, first_job) = deployment::endpoint().await;
        let (b, second, second_job) = deployment::endpoint().await;
        configure(&mut f, &a, &b, false);
        // Both profiles must remain valid conversion targets throughout.
        let path = &f.config.config_path;
        let mut file = std::fs::read_to_string(path)
            .unwrap()
            .parse::<toml_edit::DocumentMut>()
            .unwrap();
        let local = &mut file["deployment"]["providers"]["local"];
        local["type"] = toml_edit::value("gemini");
        local.as_table_mut().unwrap().remove("api_family");
        file["deployment"]["profiles"]["chat"]["combinations"]
            .as_array_mut()
            .unwrap()
            .push("multimodal");
        std::fs::write(path, file.to_string()).unwrap();

        let server = Running::start(&mut f).await;
        let editor = &server.editor;
        let start = editor.read().await;
        let mut composite = start["templates"]["composite"].clone();
        for node in composite["nodes"].as_array_mut().unwrap() {
            node["profile"] = Value::Null;
        }
        composite["confirmed"] = json!(true);
        let saved = editor.save(&start, &composite, &start["layout"]).await;
        let confirmed = editor.preview(&saved, None).await;
        let v2 = editor.publish(&confirmed, None).await;
        assert_eq!(v2["active"]["plan"]["profile"], "chat");
        let mut native = v2["templates"]["native"].clone();
        select_profile(&mut native, "native");
        let saved = editor.save(&v2, &native, &v2["layout"]).await;
        let v3 = editor
            .publish(&editor.preview(&saved, None).await, None)
            .await;
        assert_eq!(v3["active"]["plan"]["profile"], "native");

        let rejected = editor.preview(&v3, Some(2)).await;
        assert_eq!(rejected["graph"]["confirmed"], false);
        assert_eq!(
            rejected["diagnostics"][0]["code"],
            "conversion_confirmation"
        );
        assert_eq!(rejected["diagnostics"][0]["port"], "confirmed");
        assert!(rejected["plan"].is_null());
        assert!(rejected["preview_digest"].is_null());
        let mut forged = publish_request(&rejected, Some(2));
        forged["preview_digest"] = confirmed["preview_digest"].clone();
        response(editor.post("/graphs/publish", &forged), 400).await;
        let after = editor.read().await;
        assert_eq!(after["version"], 3);
        assert_eq!(after["active"], v3["active"]);
        assert!(first.0.lock().unwrap().is_empty());
        assert!(second.0.lock().unwrap().is_empty());

        // Restore A, then roll back the very same unbound graph. Its original
        // confirmation must still work and both media requests must go to A.
        let original = editor.preview(&after, Some(1)).await;
        let restored = editor.publish(&original, Some(1)).await;
        let allowed = editor.preview(&restored, Some(2)).await;
        assert_eq!(allowed["graph"]["confirmed"], true);
        assert_eq!(allowed["plan"], confirmed["plan"]);
        let active = editor.publish(&allowed, Some(2)).await;
        assert_eq!(active["active"]["plan"], confirmed["plan"]);
        let thread = response(editor.post("/conversations", &json!({})), 201).await;
        let id = thread["id"].as_str().unwrap();
        let media = response(
            editor
                .client
                .post(format!("{}/conversations/{id}/media", editor.root))
                .bearer_auth(&editor.token)
                .header("content-type", "video/mp4")
                .body(include_bytes!("../fixtures/av-probe.mp4").as_slice()),
            201,
        )
        .await;
        let request = json!({"request_id":Uuid::new_v4(),"parts":[
            {"type":"text","text":"describe"},{"type":"media","media_id":media["media_id"]}
        ]});
        response(
            editor.post(&format!("/conversations/{id}/messages"), &request),
            200,
        )
        .await;
        assert_eq!(first.0.lock().unwrap().len(), 2);
        assert!(second.0.lock().unwrap().is_empty());
        server.stop().await;
        first_job.abort();
        second_job.abort();
    })
    .await;
}

#[tokio::test]
async fn p5_05_conversion_confirmation_expires_when_destination_changes() {
    with_fixture(|mut f| async move {
        let (url, probe, job) = deployment::endpoint().await;
        configure(&mut f, &url, &url, false);
        let server = Running::start(&mut f).await;
        let editor = &server.editor;
        let start = editor.read().await;
        let mut graph = start["templates"]["composite"].clone();
        select_profile(&mut graph, "native");
        graph["confirmed"] = json!(true);
        let saved = editor.save(&start, &graph, &start["layout"]).await;
        let confirmed = editor.preview(&saved, None).await;
        let deployed = editor.publish(&confirmed, None).await;
        let mut candidate = response(editor.get("/deployment"), 200).await["deployment"].clone();
        candidate["version"] = json!(3);
        candidate["profiles"]["native"]["model"] = json!("different-destination");
        response(
            editor.put(
                "/deployment",
                &json!({"expected_version":2,"deployment":candidate}),
            ),
            400,
        )
        .await;
        let draft = editor
            .save(
                &deployed,
                &deployed["templates"]["native"],
                &deployed["layout"],
            )
            .await;
        let preview = editor.preview(&draft, None).await;
        let clear = editor.publish(&preview, None).await;
        assert_eq!(clear["version"], 3);
        let pending = editor.save(&clear, &graph, &clear["layout"]).await;
        assert!(editor.preview(&pending, None).await["preview_digest"].is_string());
        candidate["version"] = json!(4);
        response(
            editor.put(
                "/deployment",
                &json!({"expected_version":3,"deployment":candidate}),
            ),
            200,
        )
        .await;
        let current = editor.read().await;
        assert_eq!(current["version"], 4);
        assert_eq!(current["graph"]["confirmed"], false);
        for target in [None, Some(2)] {
            let rejected = editor.preview(&current, target).await;
            assert!(rejected["preview_digest"].is_null());
            assert_eq!(
                rejected["diagnostics"][0]["code"],
                "conversion_confirmation"
            );
        }
        let reconfirmed = editor.save(&current, &graph, &current["layout"]).await;
        let preview = editor.preview(&reconfirmed, None).await;
        assert!(preview["preview_digest"].is_string());
        assert_ne!(preview["plan"]["digest"], confirmed["plan"]["digest"]);
        assert!(probe.0.lock().unwrap().is_empty());
        server.stop().await;
        job.abort();
    })
    .await;
}

#[path = "graphs/publication_review.rs"]
mod publication_review;
