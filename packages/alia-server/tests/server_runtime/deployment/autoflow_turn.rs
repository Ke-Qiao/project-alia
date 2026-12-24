//! Authenticated HTTP ingress, one real Gemini encoder per distinct loopback
//! transport. The observer records complete request bodies before replying.
use super::*;
use alia_server::deployment::{PartKind, TurnDemand};
use axum::response::IntoResponse;

struct Peer {
    url: String,
    received: Probe,
    fault: Arc<AtomicUsize>,
    server: tokio::task::JoinHandle<()>,
}

impl Peer {
    async fn start() -> Self {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1beta", socket.local_addr().unwrap());
        let received = Probe::default();
        let log = received.clone();
        let fault = Arc::new(AtomicUsize::new(0));
        let status = fault.clone();
        let app = Router::new().fallback(post(move |uri: Uri, body: Json<Value>| {
            let log = log.clone();
            let code = status.load(Ordering::SeqCst) as u16;
            async move {
                let answer = receive(State(log), uri, body).await;
                if code == 0 {
                    answer.into_response()
                } else {
                    (
                        axum::http::StatusCode::from_u16(code).unwrap(),
                        Json(json!({"error":{"message":"fixture"}})),
                    )
                        .into_response()
                }
            }
        }));
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        Self {
            url,
            received,
            fault,
            server,
        }
    }

    fn calls(&self) -> usize {
        self.received.0.lock().unwrap().len()
    }
    fn last(&self) -> Value {
        self.received.0.lock().unwrap().last().unwrap().1.clone()
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        self.server.abort();
    }
}

struct Web {
    peers: Vec<Peer>,
    admin: String,
    owner: String,
    api: String,
    messages: String,
    client: reqwest::Client,
    stop: CancellationToken,
    job: tokio::task::JoinHandle<anyhow::Result<()>>,
    manager: Arc<alia_server::deployment::DeploymentManager>,
}

impl Web {
    async fn start(mut f: Fixture, media: &[&[&str]], enabled: usize) -> Self {
        let mut peers = Vec::new();
        for _ in media {
            peers.push(Peer::start().await);
        }
        configure_native(&mut f, &peers[0].url);
        let path = &f.config.config_path;
        let mut data = std::fs::read_to_string(path).unwrap();
        let mut ids = Vec::new();
        for (index, (peer, inputs)) in peers.iter().zip(media).enumerate() {
            let id = if index == 0 {
                String::from("chat")
            } else {
                format!("peer{index}")
            };
            if index > 0 {
                data.push_str(&format!(
                    r#"
[deployment.providers.{id}]
type="gemini"
base_url="{}"
credential_env=""
[deployment.profiles.{id}]
provider="{id}"
model="{id}"
kind="chat"
combinations=["text","multimodal"]
"#,
                    peer.url
                ));
            }
            data.push_str(&format!(
                "\n[deployment.autoflow.policies.{id}]\ninputs={}\n",
                serde_json::to_string(inputs).unwrap()
            ));
            ids.push(id);
        }
        data.push_str(&format!(
            "\n[deployment.autoflow]\nenabled={}\n",
            serde_json::to_string(&ids[..enabled]).unwrap()
        ));
        std::fs::write(path, data).unwrap();
        f.config.deployment = ServerConfig::load(path).unwrap().deployment;
        let runtime = f.builder().build().await.unwrap();
        let state = runtime.state().clone();
        let (_, admin) = delivery::account(&state, "admin").await;
        let (_, owner) = delivery::account(&state, "user").await;
        let api = format!("http://{}/api/v1", runtime.http_addr());
        let client = client();
        let job = tokio::spawn(runtime.run());
        let session = response(
            client
                .post(format!("{api}/conversations"))
                .bearer_auth(&owner)
                .json(&json!({})),
            201,
        )
        .await;
        let messages = format!(
            "{api}/conversations/{}/messages",
            session["id"].as_str().unwrap()
        );
        Self {
            peers,
            admin,
            owner,
            api,
            messages,
            client,
            stop: state.cancel_token.clone(),
            job,
            manager: state.modules.deployment.clone(),
        }
    }

    async fn send(&self, parts: Value, code: u16) -> Value {
        response(
            self.client
                .post(&self.messages)
                .bearer_auth(&self.owner)
                .json(&json!({"request_id":Uuid::new_v4(),"parts":parts})),
            code,
        )
        .await
    }
    async fn file(&self, index: usize) -> Value {
        let (mime, data) = &samples()[index];
        upload(&self.client, &self.owner, &self.messages, mime, data).await
    }
    async fn text(&self) {
        self.send(json!([{"type":"text","text":"synthetic question"}]), 200)
            .await;
    }
    async fn events(&self, kind: &str) -> Vec<Value> {
        self.events_for(&self.admin, kind).await
    }
    async fn events_for(&self, token: &str, kind: &str) -> Vec<Value> {
        response(
            self.client
                .get(self.messages.replace("/messages", "/events"))
                .bearer_auth(token),
            200,
        )
        .await
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event_type"] == kind)
        .map(|e| e["payload"].clone())
        .collect()
    }
    async fn change(&self, key: &str, value: Value) {
        let url = format!("{}/deployment", self.api);
        let old = response(self.client.get(&url).bearer_auth(&self.admin), 200).await;
        let mut cfg = old["deployment"].clone();
        let version = cfg["version"].as_u64().unwrap();
        cfg["version"] = (version + 1).into();
        cfg["autoflow"][key] = value;
        response(
            self.client
                .put(url)
                .bearer_auth(&self.admin)
                .json(&json!({"expected_version":version,"deployment":cfg})),
            200,
        )
        .await;
    }
    fn counts(&self) -> Vec<usize> {
        self.peers.iter().map(Peer::calls).collect()
    }
    async fn close(mut self) {
        self.stop.cancel();
        (&mut self.job).await.unwrap().unwrap();
    }
}
impl Drop for Web {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[tokio::test]
async fn p1_07_autoflow_cold_dispatch_and_modality_affinity() {
    for n in [1, 2, 8] {
        with_fixture(move |f| async move {
            let mut modes = vec![&["image"][..]; n];
            if n > 1 {
                modes[1] = &["video_audio"];
            }
            let w = Web::start(f, &modes, n).await;
            w.text().await;
            assert_eq!(w.counts().iter().sum::<usize>(), 1);
            assert_eq!(w.peers[0].calls(), 1);
            assert_eq!(w.events("model_step").await.len(), 1);
            assert!(w.peers[0].last().get("tools").is_none());
            let snap = w.manager.snapshot().unwrap();
            assert_eq!(
                snap.graph.as_ref().unwrap().bindings["native"]
                    .candidates
                    .len(),
                n
            );
            let reject = snap
                .select_turn(
                    &TurnDemand {
                        parts: vec![PartKind::Text],
                        max_cost_micros: Some(1),
                        ..Default::default()
                    },
                    tokio::time::Instant::now(),
                )
                .err()
                .unwrap();
            assert_eq!(reject.excluded.len(), n);
            assert!(reject.excluded.values().all(|why| why == "budget_unknown"));
            if n == 2 {
                let video = w.file(1).await;
                assert_eq!(w.counts(), [1, 0]);
                w.send(json!([video]), 200).await;
                w.text().await;
                assert_eq!(w.counts(), [2, 1]);
                w.change("preferred", json!("peer1")).await;
                w.text().await;
                assert_eq!(w.counts(), [2, 2]);
                let events = w.events("turn_started").await;
                let choices = events
                    .iter()
                    .map(|e| e["selection"]["selected"].as_str().unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(choices, ["chat", "peer1", "chat", "peer1"]);
                assert_eq!(events[1]["selection"]["excluded"]["chat"], "combination");
                assert_eq!(events[3]["selection"]["reason"], "preferred");
                assert_eq!(events[3]["selection"]["version"], 2);
                let calls = w.events("model_step").await;
                assert_eq!(calls.len(), 4);
                for (turn, call) in events.iter().zip(&calls) {
                    assert_eq!(turn["selection"]["generation"], call["model_generation"]);
                    assert_eq!(turn["selection"]["selected"], call["deployment_id"]);
                }
                let mut fixed = (*snap).clone();
                let mut graph = (**fixed.graph_definition.as_ref().unwrap()).clone();
                let node = graph.nodes.iter_mut().find(|n| n.kind == "native").unwrap();
                node.profile = Some("chat".into());
                node.auto = false;
                let mut cfg = w.manager.status().unwrap().deployment.unwrap();
                cfg.autoflow.preferred = None;
                fixed.graph = Some(Arc::new(alia_server::graph::compile(&graph, &cfg).unwrap()));
                let fixed = Arc::new(fixed);
                let denied = fixed
                    .select_turn(
                        &TurnDemand {
                            parts: vec![PartKind::VideoAudio],
                            ..Default::default()
                        },
                        tokio::time::Instant::now(),
                    )
                    .err()
                    .unwrap();
                assert_eq!(denied.excluded.len(), 1);
                assert_eq!(denied.excluded["chat"], "combination");
                assert_eq!(w.counts(), [2, 2]);
            }
            eprintln!("P1-07 models={n} cold_generation=1 routing=0 budget_unknown={n}");
            w.close().await;
        })
        .await;
    }
}

#[tokio::test]
async fn p1_08_autoflow_local_failure_once_then_no_replay_after_upload() {
    with_fixture(run_sample).await;

    async fn run_sample(f: Fixture) {
        let w = Web::start(f, &[&["audio"], &["audio"], &["audio"]], 3).await;
        w.text().await;
        let snap = w.manager.snapshot().unwrap();
        snap.models["chat"].stop().await.unwrap();
        w.text().await;
        assert_eq!(w.counts(), [1, 1, 0]);
        let selection = w.events("turn_started").await.pop().unwrap()["selection"].clone();
        assert_eq!(selection["retries"], 1);
        assert_eq!(selection["excluded"]["chat"], "zero_effect");
        snap.models["peer1"].stop().await.unwrap();
        let audio = w.file(2).await;
        w.send(json!([{"type":"text","text":"synthetic question"}]), 400)
            .await;
        assert_eq!(w.counts(), [1, 1, 0]);
        snap.models["chat"].start().await.unwrap();
        snap.models["peer1"].start().await.unwrap();
        w.peers[0].fault.store(504, Ordering::SeqCst);
        w.send(json!([audio]), 503).await;
        assert_eq!(w.counts(), [2, 1, 0]);
        assert!(
            w.peers[0]
                .last()
                .to_string()
                .contains(&STANDARD.encode(&samples()[2].1))
        );
        let now = tokio::time::Instant::now();
        let demand = TurnDemand {
            parts: vec![PartKind::Audio],
            session: "new".into(),
            ..Default::default()
        };
        let before = snap.select_turn(&demand, now).unwrap();
        assert_eq!(
            before.decision.as_ref().unwrap().excluded["chat"],
            "cooldown"
        );
        let after = snap
            .select_turn(&demand, now + Duration::from_secs(31))
            .unwrap();
        assert_eq!(after.decision.as_ref().unwrap().reason, "continuity");
        assert_eq!(after.conversation.profile, "peer1");
        assert_eq!(w.counts(), [2, 1, 0]);
        eprintln!(
            "P1-08 retries=1 requests=[2,1,0] after_upload=504 replay=0 cooldown=30s restored=continuity"
        );
        w.close().await;
    }
}

#[tokio::test]
async fn p2_07_autoflow_mixed_originals_require_one_authorized_destination() {
    with_fixture(run_sample).await;

    async fn run_sample(f: Fixture) {
        let w = Web::start(
            f,
            &[&["image"], &["audio"], &["audio", "image", "mixed"]],
            2,
        )
        .await;
        let image = w.file(0).await;
        let audio = w.file(2).await;
        w.send(json!([image]), 200).await;
        w.send(json!([audio]), 200).await;
        assert_eq!(w.counts(), [1, 1, 0]);
        let mixed = |image: Value, audio: Value| json!([{"type":"text","text":"opening detail"},image,{"type":"text","text":"middle"},audio]);
        let draft = mixed(image, audio);
        w.send(draft.clone(), 400).await;
        assert_eq!(w.counts(), [1, 1, 0]);
        let denied = w.events("selection_rejected").await;
        assert_eq!(
            denied[0]["selection"]["excluded"],
            json!({"chat":"combination","peer1":"combination"})
        );
        let history = response(w.client.get(&w.messages).bearer_auth(&w.owner), 200).await;
        assert_eq!(history.as_array().unwrap().len(), 4);
        w.change("enabled", json!(["chat", "peer1", "peer2"])).await;
        assert_eq!(w.counts(), [1, 1, 0]);
        w.send(draft, 400).await;
        let excluded = w.events("selection_rejected").await.pop().unwrap();
        assert_eq!(excluded["selection"]["excluded"]["peer2"], "destination");
        for kind in ["turn_started", "selection_rejected"] {
            let visible = w.events_for(&w.owner, kind).await;
            assert_eq!(visible.len(), 2);
            assert!(
                visible
                    .iter()
                    .all(|event| event["selection"].get("excluded").is_none())
            );
            assert!(
                visible
                    .iter()
                    .all(|event| !event.to_string().contains("peer2"))
            );
        }
        // A new manual submission stages new grants for the new destination.
        let fresh = mixed(w.file(0).await, w.file(2).await);
        w.send(fresh, 200).await;
        assert_eq!(w.counts(), [1, 1, 1]);
        let body = w.peers[2].last();
        let parts = &body["contents"].as_array().unwrap().last().unwrap()["parts"];
        assert_eq!(parts.as_array().unwrap().len(), 4);
        assert_eq!(parts[0]["text"], "opening detail");
        assert_eq!(parts[2]["text"], "middle");
        assert_eq!(
            parts[1]["inlineData"]["data"],
            STANDARD.encode(&samples()[0].1)
        );
        assert_eq!(
            parts[3]["inlineData"]["data"],
            STANDARD.encode(&samples()[2].1)
        );
        eprintln!(
            "P2-07 rejected_bytes=[0,0,0] resubmission=[0,0,1] ordered=text,image,text,audio original_bytes={}",
            samples()[0].1.len() + samples()[2].1.len()
        );
        w.close().await;
    }
}

#[tokio::test]
async fn p2_08_autoflow_soundtrack_and_history_revocation() {
    with_fixture(run_sample).await;

    async fn run_sample(f: Fixture) {
        let w = Web::start(f, &[&["video"], &["video_audio"]], 2).await;
        w.text().await;
        let file = response(
            upload_request(&w.client, &w.owner, &w.messages, "video/mp4", MP4)
                .query(&[("history", true)]),
            201,
        )
        .await;
        let part = json!({"type":"media","media_id":file["media_id"],"audio_track":0,"start_ms":250,"end_ms":750});
        w.send(json!([part]), 200).await;
        let original = w.peers[1].last();
        w.change("preferred", json!("chat")).await;
        w.text().await;
        assert_eq!(w.counts(), [1, 2]);
        let audio_picture = |body: &Value| {
            body["contents"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|c| c["parts"].as_array().unwrap())
                .find_map(|p| p["inlineData"]["data"].as_str().map(str::to_owned))
                .unwrap()
        };
        let clip = STANDARD.decode(audio_picture(&original)).unwrap();
        assert!(clip.windows(4).any(|v| v == b"soun") && clip.windows(4).any(|v| v == b"vide"));
        assert_eq!(audio_picture(&w.peers[1].last()), audio_picture(&original));
        let choice = w.events("turn_started").await.pop().unwrap()["selection"].clone();
        assert!(
            choice["requirements"]
                .as_array()
                .unwrap()
                .contains(&json!("history/video_audio"))
        );
        assert_eq!(choice["excluded"]["chat"], "combination");
        let media_url = format!(
            "{}/media/{}",
            w.messages.strip_suffix("/messages").unwrap(),
            file["media_id"].as_str().unwrap()
        );
        assert_eq!(
            w.client
                .delete(media_url)
                .bearer_auth(&w.owner)
                .send()
                .await
                .unwrap()
                .status(),
            204
        );
        w.send(json!([{"type":"text","text":"follow up"}]), 503)
            .await;
        assert_eq!(w.counts(), [1, 2]);
        let denied = w.events("selection_rejected").await.pop().unwrap();
        assert_eq!(denied["reason"], "historical_media");
        assert_eq!(denied["sent"], false);
        eprintln!(
            "P2-08 range=250..750ms audio_track=0 original_and_history=peer1 bytes={} revoked_requests=0",
            clip.len()
        );
        w.close().await;
    }
}

#[tokio::test]
async fn p1_07_autoflow_local_only_rejects_remote_policy_before_transport() {
    let mut config: ServerConfig =
        toml::from_str(include_str!("../../../../../config/server.example.toml")).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    for local in [true, false] {
        if !local {
            let alia_server::config::LlmProviderProfileSection::OpenAi(provider) =
                config.deployment.providers.get_mut("local").unwrap()
            else {
                unreachable!()
            };
            provider.base_url = "https://cloud.invalid/v1".into();
            provider.credential_env = "ALIA_MODEL_UNUSED_FIXTURE".into();
        }
        let seen = calls.clone();
        let model = test_text("policy", move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
            async { Ok("ok".into()) }
        });
        let manager = alia_server::deployment::DeploymentManager::new(
            &config,
            std::collections::HashMap::from([("chat".into(), Arc::new(model))]),
        )
        .unwrap();
        let result = manager.snapshot().unwrap().select_turn(
            &TurnDemand {
                local_only: true,
                parts: vec![PartKind::Text],
                ..Default::default()
            },
            tokio::time::Instant::now(),
        );
        if local {
            let model = result.unwrap();
            model
                .conversation
                .text(&[alia_server::providers::adapter::ChatMessage::new(
                    "user", "ok",
                )])
                .await
                .unwrap();
        } else {
            assert_eq!(result.err().unwrap().excluded["chat"], "local_only");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn p2_07_autoflow_explicit_converter_and_summary_keep_separate_grants() {
    with_fixture(run_sample).await;

    async fn run_sample(f: Fixture) {
        let w = Web::start(
            f,
            &[&["audio", "image", "video_audio"], &["image"], &["image"]],
            3,
        )
        .await;
        let state = response(
            w.client
                .get(format!("{}/graphs", w.api))
                .bearer_auth(&w.admin),
            200,
        )
        .await;
        let mut graph = state["templates"]["composite"].clone();
        graph["confirmed"] = json!(true);
        for node in graph["nodes"].as_array_mut().unwrap() {
            let id = match node["kind"].as_str().unwrap() {
                "summarize" => "peer1",
                "transcribe" | "describe_image" | "describe_video" => "chat",
                _ => continue,
            };
            node["profile"] = id.into();
        }
        let published = workbench::publish(&w.api, &w.admin, &state, &graph).await;
        let audio = w.file(2).await;
        w.send(json!([audio]), 200).await;
        assert_eq!(w.counts(), [1, 1, 0]);
        let original = STANDARD.encode(&samples()[2].1);
        assert!(w.peers[0].last().to_string().contains(&original));
        assert!(!w.peers[1].last().to_string().contains("inlineData"));
        let steps = w.events("model_step").await;
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0]["deployment_id"], "chat");
        assert_eq!(steps[1]["deployment_id"], "peer1");
        assert_ne!(steps[0]["node_generation"], steps[1]["node_generation"]);
        assert_eq!(steps[0]["model_generation"], steps[1]["node_generation"]);
        assert_eq!(steps[0]["work_id"], steps[1]["work_id"]);
        let owner = w.events_for(&w.owner, "turn_started").await.pop().unwrap();
        let converter = &owner["conversion_selections"][0];
        assert_eq!(converter["selected"], "chat");
        assert!(converter.get("excluded").is_none());
        let summary = graph["nodes"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|n| n["kind"] == "summarize")
            .unwrap();
        summary["profile"] = "peer2".into();
        workbench::publish(&w.api, &w.admin, &published, &graph).await;
        w.send(json!([audio]), 400).await;
        assert_eq!(w.counts(), [1, 1, 0]);
        let denied = w.events("selection_rejected").await.pop().unwrap();
        assert_eq!(denied["selection"]["excluded"]["peer2"], "destination");
        w.send(json!([w.file(2).await]), 200).await;
        assert_eq!(w.counts(), [2, 1, 1]);
        assert!(!w.peers[2].last().to_string().contains("inlineData"));
        eprintln!(
            "P2-07 composite original=A summary=B steps=2 changed_summary=C stale_calls=0 new_calls=[1,0,1]"
        );
        w.close().await;
    }
}
