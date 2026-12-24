//! A real Chromium context, genuine admin session and HTTP stack, and only
//! synthetic, loopback model endpoints. No credentials enter command arguments.
use super::*;
use alia_server::deployment::evidence::{Source, State, record};
use std::process::Stdio;
use tokio::io::AsyncWriteExt;

/// Add server-audited model options without registering or activating them.
pub(super) fn catalog(f: &mut Fixture, entries: &[(&str, &str, &str, &[&str])]) {
    use alia_server::config::{
        GeminiProviderSection, LlmProfileSection, LlmProviderProfileSection,
    };
    let config = &mut f.config.deployment;
    for &(provider, url, model, inputs) in entries {
        config.providers.insert(
            provider.to_owned(),
            LlmProviderProfileSection::Gemini(GeminiProviderSection {
                base_url: url.to_owned(),
                ..Default::default()
            }),
        );
        let mut audit = config.clone();
        let profile: LlmProfileSection = serde_json::from_value(json!({
            "provider":provider,"model":model,"combinations":["text","multimodal"]
        }))
        .unwrap();
        audit.profiles.insert("audited".into(), profile);
        for combination in std::iter::once("text").chain(inputs.iter().copied()) {
            config.evidence.push(
                record(
                    &audit,
                    "audited",
                    combination,
                    Source::TrustedAdapter,
                    State::Confirmed,
                    chrono::Utc::now().timestamp() + 3600,
                )
                .unwrap(),
            );
        }
    }
    persist(f);
}

fn persist(f: &mut Fixture) {
    let config = &f.config.deployment;
    let path = &f.config.config_path;
    let mut file: toml::Table = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    file.insert("deployment".into(), toml::Value::try_from(config).unwrap());
    std::fs::write(path, toml::to_string(&file).unwrap()).unwrap();
    f.config.deployment = ServerConfig::load(path).unwrap().deployment;
}

pub(super) async fn browser(api: &str, admin: &str, scenario: &str, mut options: Value) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../clients/web/checks/autoflow.mjs");
    let mut node = tokio::process::Command::new("node");
    node.env_clear();
    for key in [
        "PATH",
        "HOME",
        "TMPDIR",
        "PLAYWRIGHT_PACKAGE",
        "ALIA_P2_WEB",
    ] {
        if let Some(value) = std::env::var_os(key) {
            node.env(key, value);
        }
    }
    let mut child = node
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    options["files"] = Value::Array(
        samples().into_iter().zip(["sample.png","sample.mp4","sample.wav"])
            .map(|((mime,bytes),name)|json!({"name":name,"mimeType":mime,"buffer":STANDARD.encode(bytes)}))
            .collect()
    );
    let payload =
        serde_json::to_vec(&json!({"api":api,"token":admin,"scenario":scenario,"options":options}))
            .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&payload)
        .await
        .unwrap();
    let output = child.wait_with_output().await.unwrap();
    if !output.status.success() {
        let error: Value = serde_json::from_slice(&output.stderr).unwrap_or_default();
        panic!(
            "Chromium failed stage {} at line {} status {} error count {}",
            error["stage"], error["line"], error["status"], error["pageErrors"]
        );
    }
    serde_json::from_slice(&output.stdout).expect("expected browser counts")
}

#[tokio::test]
#[ignore = "requires clients/web/checks/autoflow.sh with a production Web build"]
async fn p0_07_known_service_and_p2_07_preserved_mixed_draft_in_chromium() {
    with_fixture(onboarding).await;
}

async fn onboarding(mut f: Fixture) {
    let (a, first, aj) = endpoint().await;
    let (b, second, bj) = endpoint().await;
    let (c, third, cj) = endpoint().await;
    let (tts, synthesis, tj) = endpoint().await;
    configure(&mut f, &a);
    f.config.deployment.profiles.clear();
    f.config.deployment.providers.clear();
    f.config.deployment.conversation.clear();
    catalog(
        &mut f,
        &[
            ("first", &a, "A", &["image"]),
            ("first", &a, "obsolete", &[]),
            ("first", &a, "not-supported", &[]),
            ("second", &b, "B", &["audio"]),
            ("third", &c, "C", &["audio", "image", "mixed"]),
        ],
    );
    for item in &mut f.config.deployment.evidence {
        match item.model.as_str() {
            "obsolete" => item.expires_at = 1,
            "not-supported" => item.state = State::Unsupported,
            _ => {}
        }
    }
    persist(&mut f);
    let runtime = f.builder().build().await.unwrap();
    let state = runtime.state().clone();
    let (_, admin) = delivery::account(&state, "admin").await;
    let api = format!("http://{}/api/v1", runtime.http_addr());
    let stop = state.cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let job = tokio::spawn(runtime.run());
    let report = browser(&api, &admin, "onboarding", json!({"tts":tts})).await;
    assert_eq!(report["firstActions"], 2);
    assert_eq!(report["rejected"], 1);
    assert_eq!(report["manualRetries"], 1);
    let saved = ServerConfig::load(&f.config.config_path)
        .unwrap()
        .deployment;
    assert_eq!(saved.version, 5);
    assert_eq!(saved.conversation, "first-A");
    assert_eq!(saved.chat_candidates(), ["first-A", "second-B", "third-C"]);
    assert_eq!(saved.tts, None);
    assert_eq!(saved.autoflow.synthesis.len(), 1);
    assert_eq!(
        saved.publication.unwrap().active.plan.bindings["native"].candidates,
        ["first-A", "second-B", "third-C"]
    );
    {
        let calls = first.0.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(
            calls
                .iter()
                .all(|(path, _)| path.ends_with("/models/A:generateContent"))
        );
        assert_eq!(
            calls[0].1["contents"][0]["parts"][0]["text"],
            "first synthetic turn"
        );
        assert_eq!(
            calls[1].1["contents"][0]["parts"][0]["text"],
            "daily synthetic turn"
        );
    }
    {
        let calls = second.0.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].0.ends_with("/models/B:generateContent"));
        assert_eq!(
            calls[0].1["contents"][0]["parts"][1]["inlineData"]["mimeType"],
            "audio/wav"
        );
    }
    {
        let calls = third.0.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].0.ends_with("/models/C:generateContent"));
        let parts = &calls[0].1["contents"][0]["parts"];
        assert_eq!(parts.as_array().unwrap().len(), 4);
        assert_eq!(parts[0]["text"], "begin");
        assert_eq!(parts[1]["inlineData"]["data"], PNG);
        assert_eq!(parts[2]["text"], "between");
        assert_eq!(
            parts[3]["inlineData"]["data"],
            STANDARD.encode(&samples()[2].1)
        );
    }
    assert!(synthesis.0.lock().unwrap().is_empty());
    eprintln!(
        "P0-07, P2-07 Chromium onboarding actions={} versions=1→5 daily=A→A audio=B mixed rejection outbound=0 retry=C×1 TTS=0",
        report["actions"]
    );
    stop.cancel();
    job.await.unwrap().unwrap();
    aj.abort();
    bj.abort();
    cj.abort();
    tj.abort();
}

#[tokio::test]
async fn p0_08_verification_requires_preview_and_destination_consent() {
    with_fixture(verify_authorization).await;
}

async fn verify_authorization(mut f: Fixture) {
    let (a, first, aj) = endpoint().await;
    configure(&mut f, &a);
    f.config.deployment.autoflow.enabled = vec!["chat".into()];
    persist(&mut f);
    let (b, calls, bj) = checking_endpoint().await;
    let runtime = f.builder().build().await.unwrap();
    let state = runtime.state().clone();
    let (_, admin) = delivery::account(&state, "admin").await;
    let (_, ordinary) = delivery::account(&state, "user").await;
    let api = format!("http://{}/api/v1/deployment", runtime.http_addr());
    let stop = state.cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let job = tokio::spawn(runtime.run());
    let http = client();
    let read = || http.get(&api).bearer_auth(&admin);
    let send = |operation: &str, body: &Value| {
        http.post(format!("{api}/{operation}"))
            .bearer_auth(&admin)
            .json(body)
    };
    let initial = response(read(), 200).await;
    let mut cfg = initial["deployment"].clone();
    cfg["providers"]["new"] = json!({"type":"gemini","base_url":b,"credential_env":""});
    cfg["profiles"]["extra"] =
        json!({"provider":"new","model":"extra","combinations":["text","multimodal"]});
    cfg["autoflow"]["policies"]["extra"] = json!({"inputs":["image"]});
    let mut change =
        json!({"deployment":cfg,"action":"enable","ids":["extra"],"expected_version":1});
    let preview = response(send("preview", &change), 200).await;
    assert_eq!(preview["can_apply"], false);
    assert_eq!(preview["offers"]["extra"]["max_calls"], 1);
    assert_eq!(preview["offers"]["extra"]["combination"], "text");
    assert_eq!(preview["offers"]["extra"]["destination"], b);
    change["digest"] = preview["digest"].clone();
    let mut request = json!({"change":change,"id":"extra","combination":"text","approval":""});
    response(send("verify", &request), 409).await;
    request["approval"] = preview["offers"]["extra"]["approval"].clone();
    response(
        http.post(format!("{api}/verify"))
            .bearer_auth(&ordinary)
            .json(&request),
        403,
    )
    .await;
    response(send("apply", &change), 400).await;
    assert_eq!(response(read(), 200).await["active_version"], 1);
    let (once, twice) = tokio::join!(
        response(send("verify", &request), 200),
        response(send("verify", &request), 200)
    );
    assert_eq!(once, twice);
    assert_eq!(once["can_apply"], true);
    // Unverified optional media stays limited. Do not probe implicitly or
    // count a declared capability as newly available.
    assert_eq!(once["offers"]["extra"]["combination"], "image");
    assert!(
        once["limited"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item.as_str().unwrap().contains("image"))
    );
    assert!(!once["added"].as_array().unwrap().contains(&json!("image")));
    assert_ne!(preview["digest"], once["digest"]);
    response(send("apply", &change), 409).await;
    change["digest"] = once["digest"].clone();
    response(send("apply", &change), 400).await;
    assert_eq!(response(read(), 200).await["active_version"], 1);
    change["approved_destinations"] = once["destinations"].clone();
    let saved = response(send("apply", &change), 200).await;
    assert_eq!(saved["active_version"], 2);
    let loaded = ServerConfig::load(&f.config.config_path)
        .unwrap()
        .deployment;
    assert_eq!(loaded.chat_candidates(), ["chat", "extra"]);
    assert_eq!(loaded.evidence.len(), 1);
    assert_eq!(loaded.evidence[0].source, Source::Synthetic);
    assert_eq!(loaded.evidence[0].combination, "text");
    let snapshot = state.modules.deployment.snapshot().unwrap();
    let demand = alia_server::deployment::TurnDemand {
        parts: vec![alia_server::deployment::PartKind::Image],
        ..Default::default()
    };
    assert!(
        snapshot
            .select_turn(&demand, tokio::time::Instant::now())
            .is_err()
    );
    {
        let observed = calls.0.lock().unwrap();
        assert_eq!(observed.len(), 1);
        assert!(observed[0].0.ends_with("/models/extra:generateContent"));
        assert_eq!(
            observed[0].1["contents"][0]["parts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            observed[0].1["contents"][0]["parts"][0]["text"],
            "Synthetic protocol check. Reply with exactly OK."
        );
    }
    assert!(first.0.lock().unwrap().is_empty());
    eprintln!(
        "P0-08 HTTP: unauthorized=403 invalid approval=409 concurrent=2 starts=1 stale digest=409 missing destination consent=400 reloaded proofs=1"
    );
    stop.cancel();
    job.await.unwrap().unwrap();
    aj.abort();
    bj.abort();
}

async fn checking_endpoint() -> (String, Probe, tokio::task::JoinHandle<()>) {
    async fn reply(
        axum::extract::State(calls): axum::extract::State<Probe>,
        uri: Uri,
        Json(input): Json<Value>,
    ) -> Json<Value> {
        let probe = input["contents"][0]["parts"][0]["text"]
            == "Synthetic protocol check. Reply with exactly OK.";
        calls.0.lock().unwrap().push((uri.path().to_owned(), input));
        tokio::time::sleep(Duration::from_millis(150)).await;
        let text = if probe { "OK" } else { "ack" };
        Json(
            json!({"candidates":[{"content":{"role":"model","parts":[{"text":text}]},"finishReason":"STOP"}]}),
        )
    }
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let calls = Probe::default();
    let app = Router::new()
        .fallback(post(reply))
        .with_state(calls.clone());
    (
        url,
        calls,
        tokio::spawn(async move {
            axum::serve(socket, app).await.unwrap();
        }),
    )
}

#[tokio::test]
#[ignore = "requires clients/web/checks/autoflow.sh with a production Web build"]
async fn p0_07_self_hosted_save_verify_prefer_disable_in_chromium() {
    with_fixture(preferences).await;
}

async fn preferences(mut f: Fixture) {
    let (a, first, aj) = endpoint().await;
    configure(&mut f, &a);
    f.config.deployment.autoflow.enabled = vec!["chat".into()];
    persist(&mut f);
    let (b, second, bj) = checking_endpoint().await;
    let runtime = f.builder().build().await.unwrap();
    let state = runtime.state().clone();
    let (_, admin) = delivery::account(&state, "admin").await;
    let api = format!("http://{}/api/v1", runtime.http_addr());
    let stop = state.cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let job = tokio::spawn(runtime.run());
    let report = browser(&api, &admin, "preferences", json!({"endpoint":b})).await;
    assert_eq!(report["messages"], 3);
    let saved = ServerConfig::load(&f.config.config_path)
        .unwrap()
        .deployment;
    assert_eq!(saved.version, 5);
    assert_eq!(saved.chat_candidates(), ["chat"]);
    assert_eq!(saved.autoflow.preferred, None);
    assert_eq!(saved.autoflow.disabled, ["custom-B"]);
    assert!(
        saved
            .evidence
            .iter()
            .any(|r| r.source == Source::Synthetic && r.model == "B" && r.combination == "text")
    );
    {
        let calls = first.0.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(
            calls
                .iter()
                .all(|(_, payload)| payload["model"] == "original")
        );
        assert!(calls[0].1.to_string().contains("saved only"));
        assert!(calls[1].1.to_string().contains("disabled again"));
    }
    {
        let calls = second.0.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0].1["contents"][0]["parts"][0]["text"],
            "Synthetic protocol check. Reply with exactly OK."
        );
        assert_eq!(calls[1].1["contents"][0]["parts"][0]["text"], "preferred");
    }
    eprintln!(
        "P0-07 self-hosted Chromium: save→verify→prefer→disable, chats=A,B,A, probes=1, published version=5"
    );
    stop.cancel();
    job.await.unwrap().unwrap();
    aj.abort();
    bj.abort();
}
