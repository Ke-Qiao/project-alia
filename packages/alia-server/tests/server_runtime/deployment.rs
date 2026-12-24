//! Authenticated Web ingress through the normal interaction supervisor and real HTTP encoders.
//! av-probe.mp4 is one second of 16x16 blue frames and synthetic 440 Hz AAC audio.
use super::skills::{client, response};
use super::*;
use axum::{Json, Router, extract::State, http::Uri, routing::post};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

#[derive(Clone, Default)]
pub(super) struct Probe(pub(super) Arc<Mutex<Vec<(String, Value)>>>);

async fn receive(State(probe): State<Probe>, uri: Uri, Json(input): Json<Value>) -> Json<Value> {
    let path = uri.path().to_owned();
    let gemini = path.ends_with(":generateContent");
    probe.0.lock().unwrap().push((path, input));
    if gemini {
        Json(
            json!({"candidates":[{"content":{"role":"model","parts":[{"text":"ack"}]},"finishReason":"STOP"}]}),
        )
    } else {
        Json(
            json!({"id":"fixture","model":"original","choices":[{"index":0,"message":{"role":"assistant","content":"ack"},"finish_reason":"stop"}]}),
        )
    }
}

pub(super) async fn endpoint() -> (String, Probe, tokio::task::JoinHandle<()>) {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let probe = Probe::default();
    let app = Router::new()
        .fallback(post(receive))
        .layer(axum::extract::DefaultBodyLimit::max(4 * 1024 * 1024))
        .with_state(probe.clone());
    (
        base,
        probe,
        tokio::spawn(async move {
            axum::serve(socket, app).await.unwrap();
        }),
    )
}

pub(super) fn configure(f: &mut Fixture, url: &str) {
    let path = f.dir.join("server.toml");
    let sample = include_str!("../../../../config/server.example.toml")
        .replace("http://127.0.0.1:1234/v1", &format!("{url}/v1"))
        .replace("qwen2.5-7b-instruct", "original")
        .replace("[\"text\", \"text_stream\", \"text_tools\"]", "[\"text\"]");
    std::fs::write(&path, sample).unwrap();
    f.config.config_path = path.clone();
    f.config.deployment = ServerConfig::load(&path).unwrap().deployment;
    f.config.policies.cache.enabled = false;
    f.config.policies.tools.max_tools_per_turn = 0;
}

#[path = "deployment/autoflow_browser.rs"]
mod autoflow_browser;
#[path = "deployment/autoflow_turn.rs"]
mod autoflow_turn;
#[path = "deployment/media.rs"]
mod media;
#[path = "deployment/queue.rs"]
mod queue;
#[path = "deployment/quota.rs"]
mod quota;
#[path = "deployment/workbench.rs"]
mod workbench;

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const OTHER_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAACXBIWXMAAAABAAAAAQBPJcTWAAAAEElEQVR4nGP8wwACLGCSAQANBAECv1AVswAAAABJRU5ErkJggg==";
const MP4: &[u8] = include_bytes!("../fixtures/av-probe.mp4");
const PDF: &[u8] = include_bytes!("../fixtures/native-probe.pdf");

fn samples() -> [(&'static str, Vec<u8>); 4] {
    let mut wav=b"RIFF\x24\x01\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\x00\x7d\0\0\x02\0\x10\0data\0\x01\0\0".to_vec();
    wav.extend([0u8; 256]);
    [
        ("image/png", STANDARD.decode(PNG).unwrap()),
        ("video/mp4", MP4.to_vec()),
        ("audio/wav", wav),
        ("application/pdf", PDF.to_vec()),
    ]
}
fn upload_request(
    client: &reqwest::Client,
    token: &str,
    messages: &str,
    mime: &str,
    bytes: &[u8],
) -> reqwest::RequestBuilder {
    client
        .post(format!(
            "{}/media",
            messages.strip_suffix("/messages").unwrap()
        ))
        .bearer_auth(token)
        .header("Content-Type", mime)
        .body(bytes.to_vec())
}
async fn upload(
    client: &reqwest::Client,
    token: &str,
    messages: &str,
    mime: &str,
    bytes: &[u8],
) -> Value {
    let metadata = response(upload_request(client, token, messages, mime, bytes), 201).await;
    assert_eq!(metadata["size"], bytes.len());
    assert_eq!(metadata["mime_type"], mime);
    json!({"type":"media","media_id":metadata["media_id"]})
}
async fn native_request(client: &reqwest::Client, token: &str, messages: &str) -> Value {
    let mut parts = vec![json!({"type":"text","text":"first"})];
    for (mime, bytes) in samples() {
        parts.push(upload(client, token, messages, mime, &bytes).await);
    }
    parts.push(json!({"type":"text","text":"last"}));
    json!({"request_id":Uuid::new_v4(),"parts":parts})
}

fn check_media(probe: &Probe, model: &str, count: usize) {
    let requests = probe.0.lock().unwrap();
    assert_eq!(requests.len(), count);
    let (path, request) = requests.last().unwrap();
    assert!(
        path.ends_with(&format!("/models/{model}:generateContent")),
        "incorrect model or protocol"
    );
    let sent = request["contents"].as_array().unwrap().last().unwrap()["parts"]
        .as_array()
        .unwrap();
    assert_eq!(sent.len(), 6);
    assert_eq!(sent[0]["text"], "first");
    assert_eq!(sent[5]["text"], "last");
    for (i, mime) in [
        (1, "image/png"),
        (2, "video/mp4"),
        (3, "audio/wav"),
        (4, "application/pdf"),
    ] {
        assert_eq!(sent[i]["inlineData"]["mimeType"], mime);
        assert!(
            sent[i]["inlineData"]["data"] == STANDARD.encode(&samples()[i - 1].1),
            "media {i} modified"
        );
    }
    assert!(sent[2].get("videoMetadata").is_none());
}

#[tokio::test]
async fn p0_01_02_03_web_native_publication_and_restart() {
    with_fixture(|mut f| async move {
        let (a, first, a_job) = endpoint().await;
        let (b, second, b_job) = endpoint().await;
        configure(&mut f, &a);
        let runtime = f.builder().build().await.unwrap();
        let state = runtime.state().clone();
        let (_, owner) = delivery::account(&state, "user").await;
        let (_, other) = delivery::account(&state, "user").await;
        let (_, admin) = delivery::account(&state, "admin").await;
        let client = client();
        let base = format!("http://{}/api/v1", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let _guard = stop.clone().drop_guard();
        let job = tokio::spawn(runtime.run());
        let thread = response(
            client
                .post(format!("{base}/conversations"))
                .bearer_auth(&owner)
                .json(&json!({})),
            201,
        )
        .await;
        let messages = format!(
            "{base}/conversations/{}/messages",
            thread["id"].as_str().unwrap()
        );
        let url = format!("{base}/deployment");
        let send = |token: &str, body: &Value| client.post(&messages).bearer_auth(token).json(body);
        let mut chat = json!({"request_id":Uuid::new_v4(), "parts":[{"type":"text","text":"How are the trees today?"}]});
        response(send(&owner, &chat), 200).await;
        {
            let calls = first.0.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].0, "/v1/chat/completions");
            assert_eq!(calls[0].1["model"], "original");
            assert!(calls[0].1.get("tools").is_none());
        }
        let request = native_request(&client,&owner,&messages).await;
        response(send(&owner, &request), 400).await;
        response(client.get(&url).bearer_auth(&owner), 403).await;
        let initial = response(client.get(&url).bearer_auth(&admin), 200).await;
        assert_eq!(initial["active_version"], 1);
        let mut candidate = initial["deployment"].clone();
        candidate["version"] = json!(2);
        candidate["providers"]["local"] = json!({"type":"gemini","base_url":b,"credential_env":""});
        candidate["profiles"]["chat"]["model"] = json!("new");
        candidate["profiles"]["chat"]["combinations"] = json!(["text", "multimodal"]);
        let publish = |token: &str, version: u64, deployment: &Value| {
            client
                .put(&url)
                .bearer_auth(token)
                .json(&json!({"expected_version":version,"deployment":deployment}))
        };
        response(publish(&owner, 1, &candidate), 403).await;
        let mut invalid = candidate.clone();
        invalid["maintenance"] = json!("missing");
        response(publish(&admin, 1, &invalid), 400).await;
        let status = response(client.get(&url).bearer_auth(&admin), 200).await;
        assert_eq!(initial["generation"], status["generation"]);
        assert!(
            status["last_failure"]
                .as_str()
                .unwrap()
                .contains("maintenance")
        );
        assert_eq!(first.0.lock().unwrap().len(), 1);
        assert_eq!(second.0.lock().unwrap().len(), 0);
        let old = state.modules.deployment.snapshot().unwrap();
        let published = response(publish(&admin, 1, &candidate), 200).await;
        assert_eq!(published["committed_version"], 2);
        assert_eq!(published["active_version"], 2);
        assert_ne!(initial["generation"], published["generation"]);
        assert_eq!(
            response(publish(&admin, 1, &candidate), 200).await["generation"],
            published["generation"]
        );
        let mut stale = candidate.clone();
        stale["profiles"]["chat"]["model"] = json!("stale");
        response(publish(&admin, 1, &stale), 409).await;
        response(send(&other, &request), 403).await;
        response(send(&owner,&request),403).await;
        let request=native_request(&client,&owner,&messages).await;
        let mut clip = include_bytes!("../fixtures/av-probe.mp4").to_vec();
        let audio = clip.windows(4).position(|bytes| bytes == b"soun").unwrap();
        clip[audio..audio + 4].copy_from_slice(b"null");
        response(upload_request(&client,&owner,&messages,"video/mp4",&clip),400).await;
        let unclear = json!({"request_id":Uuid::new_v4(), "parts":[{"type":"text","text":"Turn it on."},request["parts"][1]]});
        let question = response(send(&owner, &unclear), 200).await;
        assert_eq!(question["parts"], json!([{"type":"text","text":"Which item do you mean?"}]));
        assert_eq!(second.0.lock().unwrap().len(), 0);
        let reply = response(send(&owner, &request), 200).await;
        assert_eq!(
            response(send(&owner, &request), 200).await["id"],
            reply["id"]
        );
        let mut modified = request.clone();
        modified["parts"][2]["end_ms"] = json!(900);
        response(send(&owner, &modified), 409).await;
        check_media(&second, "new", 1);
        // Exercise each native part independently. The first turn's bytes must
        // never bleed into history or a subsequent plain text request.
        for (index, mime) in [
            (1, "image/png"),
            (2, "video/mp4"),
            (3, "audio/wav"),
            (4, "application/pdf"),
        ] {
            let part = &request["parts"][index];
            let single = json!({"request_id":Uuid::new_v4(), "parts":[{"type":"text","text":"Describe this file."},part]});
            response(send(&owner, &single), 200).await;
            let calls = second.0.lock().unwrap();
            assert_eq!(calls.len(), index + 1);
            let (path, body) = calls.last().unwrap();
            assert!(path.ends_with("/models/new:generateContent"));
            let contents = body["contents"].as_array().unwrap();
            let parts = contents.last().unwrap()["parts"].as_array().unwrap();
            assert_eq!(parts.len(), 2);
            assert_eq!(parts[0]["text"], single["parts"][0]["text"]);
            assert_eq!(parts[1]["inlineData"]["mimeType"], mime);
            assert!(parts[1]["inlineData"]["data"] == STANDARD.encode(&samples()[index-1].1));
            assert!(contents[..contents.len() - 1].iter().all(|item| {
                item["parts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|p| p.get("inlineData").is_none())
            }));
        }
        chat["request_id"] = json!(Uuid::new_v4());
        response(send(&owner, &chat), 200).await;
        {
            let calls = second.0.lock().unwrap();
            assert_eq!(calls.len(), 6);
            assert!(!calls.last().unwrap().1.to_string().contains("inlineData"));
        }
        assert_eq!(
            old.conversation
                .text(&[alia_server::providers::adapter::ChatMessage::new(
                    "user", "resumed"
                )])
                .await
                .unwrap(),
            "ack"
        );
        assert_eq!(first.0.lock().unwrap().len(), 2);
        drop(old);
        let mut replacement = candidate.clone();
        replacement["version"] = json!(3);
        replacement["profiles"]["chat"]["model"] = json!("updated");
        response(publish(&admin, 2, &replacement), 200).await;
        response(send(&owner,&request),403).await;
        let old_id = request["parts"][1]["media_id"].as_str().unwrap();
        let path = format!("{}/media/{old_id}", messages.strip_suffix("/messages").unwrap());
        response(client.get(path).bearer_auth(&owner),403).await;
        let history = response(client.get(&messages).bearer_auth(&owner),200).await;
        let previous = history.as_array().unwrap().iter()
            .find(|m| m["id"] == reply["source_event_id"]).unwrap();
        assert_eq!(previous["parts"][1]["available"],false);
        let again=native_request(&client,&owner,&messages).await;
        response(send(&owner, &again), 200).await;
        check_media(&second, "updated", 7);
        for path in ["/voice/chat", "/voice/chat/web"] {
            assert_eq!(
                client
                    .post(format!("{base}{path}"))
                    .bearer_auth(&owner)
                    .json(&chat)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                404
            );
        }
        stop.cancel();
        job.await.unwrap().unwrap();
        f.config.deployment = ServerConfig::load(&f.config.config_path)
            .unwrap()
            .deployment;
        let restarted = f.builder().build().await.unwrap();
        let base = format!("http://{}/api/v1", restarted.http_addr());
        let (_, token) = delivery::account(restarted.state(), "user").await;
        let stop = restarted.state().cancel_token.clone();
        let _guard = stop.clone().drop_guard();
        let job = tokio::spawn(restarted.run());
        let thread = response(
            client
                .post(format!("{base}/conversations"))
                .bearer_auth(&token)
                .json(&json!({})),
            201,
        )
        .await;
        let url = format!(
            "{base}/conversations/{}/messages",
            thread["id"].as_str().unwrap()
        );
        let again=native_request(&client,&token,&url).await;
        response(client.post(url).bearer_auth(&token).json(&again), 200).await;
        check_media(&second, "updated", 8);
        assert_eq!(first.0.lock().unwrap().len(), 2);
        stop.cancel();
        job.await.unwrap().unwrap();
        a_job.abort();
        b_job.abort();
    })
    .await;
}

fn configure_native(f: &mut Fixture, url: &str) {
    configure(f, url);
    let config = &f.config.config_path;
    let gemini = std::fs::read_to_string(config)
        .unwrap()
        .replace("type = \"openai\"", "type = \"gemini\"")
        .replace("api_family = \"chat_completions\"", "")
        .replace(
            "combinations = [\"text\"]",
            "combinations = [\"text\", \"multimodal\"]",
        );
    std::fs::write(config, gemini).unwrap();
    f.config.deployment = ServerConfig::load(config).unwrap().deployment;
}

#[tokio::test]
async fn p1_web_media_only_preserves_order_without_replaying_bytes_or_unknown_ranges() {
    with_fixture(|mut f| async move {
        let (url, probe, listener) = endpoint().await;
        configure_native(&mut f, &url);
        let runtime = f.builder().build().await.unwrap();
        let state = runtime.state().clone();
        let (_, token) = delivery::account(&state, "user").await;
        let base = format!("http://{}/api/v1/conversations", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let _guard = stop.clone().drop_guard();
        let server = tokio::spawn(runtime.run());
        let client = client();
        let thread = response(client.post(&base).bearer_auth(&token).json(&json!({})), 201).await;
        let messages = format!("{base}/{}/messages", thread["id"].as_str().unwrap());
        let send = |request: &Value| client.post(&messages).bearer_auth(&token).json(request);
        let mut request = native_request(&client, &token, &messages).await;
        request["parts"] = Value::Array(request["parts"].as_array().unwrap()[1..5].to_vec());
        let answer = response(send(&request), 200).await;
        assert_eq!(response(send(&request), 200).await["id"], answer["id"]);
        {
            let requests = probe.0.lock().unwrap();
            assert_eq!(requests.len(), 1);
            let parts = requests[0].1["contents"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["parts"]
                .as_array()
                .unwrap();
            assert_eq!(
                parts.len(),
                4,
                "a media-only turn must not inject a text part"
            );
            for (index, part) in parts.iter().enumerate() {
                assert!(
                    part["inlineData"]["data"] == STANDARD.encode(&samples()[index].1),
                    "changed native bytes at {index}"
                );
            }
            assert!(parts[1].get("videoMetadata").is_none());
        }
        let history = response(client.get(&messages).bearer_auth(&token), 200).await;
        let shown = history[0]["parts"].as_array().unwrap();
        assert_eq!(shown.len(), 4);
        for (i, part) in shown.iter().enumerate() {
            assert_eq!(part["type"], ["image", "video", "audio", "document"][i]);
            assert_eq!(part["media_id"], request["parts"][i]["media_id"]);
            assert_eq!(part["available"], true);
            assert_eq!(part["derived"], false);
            assert!(part.get("data").is_none());
            assert!(
                !history
                    .to_string()
                    .contains(&STANDARD.encode(&samples()[i].1))
            );
        }
        assert_eq!(history[1], answer);

        let mut reordered = request.clone();
        reordered["parts"].as_array_mut().unwrap().swap(0, 1);
        response(send(&reordered), 409).await;
        // UUIDs name immutable objects. Even a new upload of identical bytes
        // has a distinct grant and cannot replace one on a completed request.
        for (index, (mime, bytes)) in samples().iter().enumerate() {
            let mut changed = request.clone();
            changed["parts"][index] = upload(&client, &token, &messages, mime, bytes).await;
            response(send(&changed), 409).await;
        }
        for (index, field, value) in [
            (1, "audio_track", json!(1)),
            (1, "end_ms", json!(1001)),
            (3, "sheet", json!("Sheet2")),
        ] {
            let mut changed = request.clone();
            changed["parts"][index][field] = value;
            response(send(&changed), 409).await;
            changed["request_id"] = json!(Uuid::new_v4());
            response(send(&changed), 400).await;
        }
        // A different selector conflicts before selection. With a fresh ID,
        // exceeding the 8 ms or one-page original must fail closed.
        for (index, key, end) in [(2, "end_ms", 9), (3, "end_page", 2)] {
            let mut invalid = request.clone();
            invalid["parts"][index][key] = json!(end);
            response(send(&invalid), 409).await;
            invalid["request_id"] = json!(Uuid::new_v4());
            response(send(&invalid), 400).await;
            invalid["parts"][index]["unknown_selector"] = json!(1);
            assert_eq!(send(&invalid).send().await.unwrap().status(), 422);
        }
        assert_eq!(probe.0.lock().unwrap().len(), 1);
        stop.cancel();
        server.await.unwrap().unwrap();
        listener.abort();
    })
    .await;
}

// Two distinct text pages and document-wide metadata. This fixture has a real
// cross-reference table so a parser need not guess at damaged page boundaries.
fn page_probe() -> Vec<u8> {
    use std::fmt::Write;
    let mut pdf = "%PDF-1.4\n".to_owned();
    let mut offsets = vec![];
    let stream = |marker: &str| {
        let ops = format!("BT /F1 14 Tf 30 50 Td ({marker}) Tj ET\n");
        format!("<< /Length {} >>\nstream\n{ops}endstream", ops.len())
    };
    for object in [
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [0 0 250 100] /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 7 0 R >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        stream("PAGEONE"),
        stream("PAGETWO"),
        "<< /Title (PRIVATEINDEX) >>".into(),
    ] {
        offsets.push(pdf.len());
        writeln!(pdf,"{} 0 obj\n{object}\nendobj", offsets.len()).unwrap();
    }
    let xref = pdf.len();
    pdf.push_str("xref\n0 9\n0000000000 65535 f \n");
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").unwrap();
    }
    writeln!(
        pdf,
        "trailer\n<< /Size 9 /Root 1 0 R /Info 8 0 R >>\nstartxref\n{xref}\n%%EOF"
    )
    .unwrap();
    pdf.into_bytes()
}

// Independent inspection of the native PDF already captured on the HTTP wire.
// Text extraction is never used to construct any model input.
fn check_page(bytes: &[u8], marker: &str) {
    use std::{
        io::Write,
        path::Path,
        process::{Command, Stdio},
    };
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(!bytes.windows(12).any(|s| s == b"PRIVATEINDEX"));
    let reader = ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"]
        .into_iter()
        .map(|p| Path::new(p).join("pdftotext"))
        .find(|p| p.is_file())
        .unwrap();
    let mut child = Command::new(reader)
        .args(["-", "-"])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(std::str::from_utf8(&out.stdout).unwrap().trim() == marker);
}

#[tokio::test]
async fn p1_05_same_text_distinct_media_reaches_native_http_and_bypasses_active_cache() {
    with_fixture(check_native_variants).await;
}

async fn check_native_variants(mut f: Fixture) {
    use alia_server::modules::interaction::cache::{CACHE_METADATA_SCHEMA, CacheCas, CacheReview};
    let (url, probe, listener) = endpoint().await;
    configure_native(&mut f, &url);
    f.config.policies.cache.enabled = true;
    f.config.policies.cache.exact_match_enabled = true;
    f.config.policies.cache.semantic_match_enabled = false;
    let runtime = f.builder().build().await.unwrap();
    let state = runtime.state().clone();
    let (owner, token) = delivery::account(&state, "user").await;
    let base = format!("http://{}/api/v1/conversations", runtime.http_addr());
    let stop = state.cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let server = tokio::spawn(runtime.run());
    let client = client();
    let thread = async || {
        let chat = response(client.post(&base).bearer_auth(&token).json(&json!({})), 201).await;
        format!("{base}/{}", chat["id"].as_str().unwrap())
    };
    let send = |chat: &str, request: &Value| {
        client
            .post(format!("{chat}/messages"))
            .bearer_auth(&token)
            .json(request)
    };
    let read = |chat: &str, route: &str| client.get(format!("{chat}/{route}")).bearer_auth(&token);
    let text = json!({"type":"text","text":"Explain binary search."});
    let plain = || json!({"request_id":Uuid::new_v4(),"parts":[text]});
    // A fresh text-only thread must actually hit an approved entry. Using
    // fresh media threads avoids a false pass from active history alone.
    response(send(&thread().await, &plain()), 200).await;
    let cache = &state.modules.cache;
    let pending = cache.load_pending(owner, None, 5).await.unwrap();
    assert_eq!(pending.len(), 1);
    let approved = cache.apply_review(&pending[0],CacheReview::Approve {
            response_text:pending[0].response_text.clone(),
            metadata:json!({"schema":CACHE_METADATA_SCHEMA,"policy":"private_exact",
                "safe_direct_return":true,"memory_independent":true,"tool_free":true,"dynamic_free":true}),
        }).await.unwrap();
    assert!(matches!(approved, CacheCas::Applied(Some(_))));
    let control = thread().await;
    response(send(&control, &plain()), 200).await;
    let events = response(read(&control, "events"), 200).await;
    assert_eq!(
        events
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["event_type"] == "cache_hit")
            .count(),
        1
    );
    assert_eq!(probe.0.lock().unwrap().len(), 1);

    let hits = "SELECT COALESCE(sum(hit_count),0) FROM llm_cache";
    assert_eq!(media::count(&state.db, hits).await, 1);
    let mut av = MP4.to_vec();
    av[2609] ^= 2;
    let mut wav = samples()[2].1.clone();
    for (i, byte) in wav[44..].iter_mut().enumerate() {
        *byte = i as u8;
    }
    let pdf = page_probe();
    let cases = [
        (
            "image/png",
            [
                STANDARD.decode(PNG).unwrap(),
                STANDARD.decode(OTHER_PNG).unwrap(),
            ],
        ),
        ("video/mp4", [MP4.to_vec(), av]),
        ("audio/wav", [wav.clone(), wav.clone()]),
        ("application/pdf", [pdf.clone(), pdf.clone()]),
    ];
    let select = |mut part: Value, kind: usize, n: usize| {
        if kind == 2 {
            part["start_ms"] = json!(n * 4);
            part["end_ms"] = json!(n * 4 + 4);
        }
        if kind == 3 {
            part["start_page"] = json!(n + 1);
            part["end_page"] = json!(n + 1);
        }
        part
    };
    let mut calls = 1;
    for (kind, (mime, pair)) in cases.iter().enumerate() {
        for (variant, original) in pair.iter().enumerate() {
            let chat = thread().await;
            let url = format!("{chat}/messages");
            let reference = upload(&client, &token, &url, mime, original).await;
            let part = select(reference.clone(), kind, variant);
            let mut request = json!({"request_id":Uuid::new_v4(),"parts":[text,part]});
            let reply = response(send(&chat, &request), 200).await;
            assert_eq!(
                response(send(&chat, &request), 200).await["id"],
                reply["id"]
            );
            if kind >= 2 {
                request["parts"][1] = select(reference, kind, 1 - variant);
                response(send(&chat, &request), 409).await;
            }
            let mut different = pair[1 - variant].clone();
            if kind == 2 {
                different[44 + 128 * (1 - variant)] ^= 1;
            }
            if kind == 3 {
                different.extend_from_slice(b"\n");
            }
            request["parts"][1] = select(
                upload(&client, &token, &url, mime, &different).await,
                kind,
                variant,
            );
            response(send(&chat, &request), 409).await;
            calls += 1;
            {
                let sent = probe.0.lock().unwrap();
                assert_eq!(sent.len(), calls);
                let body = &sent.last().unwrap().1;
                let parts = body["contents"].as_array().unwrap().last().unwrap()["parts"]
                    .as_array()
                    .unwrap();
                assert_eq!(parts.len(), 2);
                assert!(parts[0]["text"] == text["text"]);
                let media = &parts[1]["inlineData"];
                assert_eq!(
                    media["mimeType"],
                    ["image/png", "video/mp4", "audio/wav", "application/pdf"][kind]
                );
                let bytes = STANDARD.decode(media["data"].as_str().unwrap()).unwrap();
                match kind {
                    0 | 1 => assert!(bytes == *original),
                    2 => {
                        let pos = 44 + 128 * variant;
                        assert!(bytes.starts_with(b"RIFF"));
                        assert!(bytes[8..36] == wav[8..36]);
                        assert!(bytes[36..44] == *b"data\x80\0\0\0");
                        assert!(bytes[44..] == wav[pos..pos + 128]);
                    }
                    _ => check_page(&bytes, ["PAGEONE", "PAGETWO"][variant]),
                }
                if kind >= 2 {
                    assert!(!body.to_string().contains(&STANDARD.encode(original)));
                }
            }
            let history = response(read(&chat, "messages"), 200).await;
            assert_eq!(history.as_array().unwrap().len(), 2);
            let shown = &history[0]["parts"][1];
            assert_eq!(history[0]["parts"][0], text);
            assert_eq!(shown["media_id"], part["media_id"]);
            assert_eq!(shown["mime_type"], *mime);
            assert_eq!(shown["derived"], kind >= 2);
            assert_eq!(shown["available"], true);
            for key in ["start_ms", "end_ms", "start_page", "end_page"] {
                assert_eq!(shown[key], part[key]);
            }
            assert!(!history.to_string().contains(&STANDARD.encode(original)));
            let events = response(read(&chat, "events"), 200).await;
            let events = events.as_array().unwrap();
            assert!(
                events
                    .iter()
                    .any(|e| e["event_type"] == "cache_write_skipped")
            );
            assert!(!events.iter().any(|e| matches!(
                e["event_type"].as_str(),
                Some("cache_hit" | "semantic_cache_candidates" | "cache_write_scheduled")
            )));
        }
    }
    assert!(cache.load_pending(owner, None, 5).await.unwrap().is_empty());
    assert_eq!(media::count(&state.db, hits).await, 1);
    let rejected = thread().await;
    let url = format!("{rejected}/messages");
    for (mime, bytes) in [
        ("audio/mpeg", &b"ID3"[..]),
        ("audio/wav", &b"RIFF0000WAVE"[..]),
        ("application/pdf", &b"%PDF-bad"[..]),
    ] {
        response(upload_request(&client, &token, &url, mime, bytes), 400).await;
    }
    let audio = upload(&client, &token, &url, "audio/wav", &wav).await;
    let document = upload(&client, &token, &url, "application/pdf", &pdf).await;
    for (reference, params) in [
        (&audio, json!({"start_ms":0,"end_ms":9})),
        (&audio, json!({"start_ms":5,"end_ms":5})),
        (&document, json!({"start_page":0})),
        (&document, json!({"start_page":3})),
        (&document, json!({"start_page":1,"end_page":3})),
    ] {
        let mut invalid = reference.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(params.as_object().unwrap().clone());
        let request = json!({"request_id":Uuid::new_v4(),"parts":[text,invalid]});
        response(send(&rejected, &request), 400).await;
    }
    assert_eq!(probe.0.lock().unwrap().len(), 9);
    assert!(
        response(read(&rejected, "messages"), 200)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    stop.cancel();
    server.await.unwrap().unwrap();
    listener.abort();
}
