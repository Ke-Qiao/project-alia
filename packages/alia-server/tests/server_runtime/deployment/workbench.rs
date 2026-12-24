//! P5: only the model transport is a fixture. Graphs are saved, previewed,
//! switched, and executed through the authenticated production HTTP stack.
use super::*;
use sea_orm::{DatabaseBackend::Postgres, Statement};
use std::io::{Cursor, Write};

const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const ODT: &str = "application/vnd.oasis.opendocument.text";
const PRIVATE: &str = "PRIVATE-MARKER-5183";
fn document(mime: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let entries = if mime == DOCX {
        vec![
            (
                "[Content_Types].xml",
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
            ),
            (
                "word/document.xml",
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>PRIVATE-MARKER-5183</w:t></w:r></w:p></w:body></w:document>"#,
            ),
        ]
    } else {
        vec![
            ("mimetype", ODT),
            (
                "META-INF/manifest.xml",
                r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#,
            ),
            (
                "content.xml",
                r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.3"><office:body><office:text><text:p>PRIVATE-MARKER-5183</text:p></office:text></office:body></office:document-content>"#,
            ),
        ]
    };
    for (name, body) in entries {
        zip.start_file(
            name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn setup(f: &mut Fixture, url: &str) {
    configure_native(f, url);
    let path = &f.config.config_path;
    let mut data = std::fs::read_to_string(path).unwrap().replace(
        r#"["text", "multimodal"]"#,
        r#"["text", "multimodal","office_documents"]"#,
    );
    data.push_str(
        r#"
[deployment.profiles.second]
provider="local"
model="second"
kind="chat"
combinations=["text","multimodal","office_documents"]
"#,
    );
    std::fs::write(path, data).unwrap();
    f.config.deployment = ServerConfig::load(path).unwrap().deployment;
}

pub(super) async fn publish(api: &str, token: &str, state: &Value, graph: &Value) -> Value {
    let url = format!("{api}/graphs");
    let http = client();
    let saved = response(
        http.put(&url).bearer_auth(token).json(&json!({
            "expected_version":state["version"],"expected_revision":state["revision"],"graph":graph,
            "layout":{"positions":{},"zoom":1,"notes":{},"collapsed":[]}
        })),
        200,
    )
    .await;
    let mut guard =
        json!({"expected_version":saved["version"],"expected_revision":saved["revision"]});
    let preview = response(
        http.post(format!("{url}/preview"))
            .bearer_auth(token)
            .json(&guard),
        200,
    )
    .await;
    assert!(
        preview["preview_digest"].is_string(),
        "diagnostics: {}",
        preview["diagnostics"]
    );
    guard["preview_digest"] = preview["preview_digest"].clone();
    let published = response(
        http.post(format!("{url}/publish"))
            .bearer_auth(token)
            .json(&guard),
        200,
    )
    .await;
    assert_eq!(
        published["active"]["plan"]["digest"],
        preview["plan"]["digest"]
    );
    published
}

async fn replace(api: &str, token: &str, state: &Value, target: &str) -> Value {
    let mut graph = state["active"]["graph"].clone();
    if target == "composite" {
        graph["confirmed"] = json!(true);
    }
    let selected = if target == "native" {
        graph["groups"][0]["members"].clone()
    } else {
        json!([graph["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["kind"] == "native")
            .unwrap()["id"]])
    };
    let next=response(client().post(format!("{api}/graphs/replace")).bearer_auth(token)
        .json(&json!({"expected_version":state["version"],"graph":graph,"selected":selected,"target":target})),200).await;
    assert_eq!(
        next["mapping"].as_array().unwrap().len(),
        4,
        "{}",
        next["diagnostics"]
    );
    assert!(next["impacts"].as_array().unwrap().len() >= 10);
    let mut graph = next["graph"].clone();
    assert!(graph.is_object(), "{}", next["diagnostics"]);
    graph["confirmed"] = json!(target == "composite");
    publish(api, token, state, &graph).await
}

async fn counts(db: &DatabaseConnection) -> Value {
    db.query_one(Statement::from_string(Postgres,
        "SELECT jsonb_build_array((SELECT count(*) FROM conversation_events),(SELECT count(*) FROM chat_messages),
        (SELECT count(*) FROM execution_effects),(SELECT count(*) FROM execution_events),
        (SELECT count(*) FROM llm_cache),(SELECT count(*) FROM memory_items),
        (SELECT count(*) FROM delivery_responses),(SELECT count(*) FROM delivery_events),
        (SELECT count(*) FROM deliveries),(SELECT count(*) FROM context_leases)) AS counts"
    )).await.unwrap().unwrap().try_get("","counts").unwrap()
}

async fn exercise(
    api: &str,
    token: &str,
    probe: &Probe,
    mime: &str,
    data: &[u8],
    mode: &str,
    model: &str,
) -> String {
    let http = client();
    let thread = response(
        http.post(format!("{api}/conversations"))
            .bearer_auth(token)
            .json(&json!({})),
        201,
    )
    .await;
    let id = thread["id"].as_str().unwrap();
    let path = format!("{api}/conversations/{id}/messages");
    let part = upload(&http, token, &path, mime, data).await;
    let text = json!({"type":"text","text":PRIVATE});
    let body = json!({"request_id":Uuid::new_v4(),"parts":[text,part,text]});
    let start = probe.0.lock().unwrap().len();
    let answer = response(http.post(&path).bearer_auth(token).json(&body), 200).await;
    assert!(answer["parts"][0]["text"] == "ack");
    let calls = probe.0.lock().unwrap();
    let calls = &calls[start..];
    let composite = mode == "composite";
    assert_eq!(calls.len(), if composite { 2 } else { 1 });
    assert!(calls.iter().all(
        |(url, b)| url.ends_with(&format!("/models/{model}:generateContent"))
            && b.get("tools").is_none()
    ));
    let items = calls[0].1["contents"].as_array().unwrap();
    let first = &items.last().unwrap()["parts"];
    let file = &first[usize::from(!composite)]["inlineData"];
    assert_eq!(file["mimeType"], mime);
    assert!(
        file["data"] == STANDARD.encode(data),
        "original content changed"
    );
    if composite {
        assert_eq!(first.as_array().unwrap().len(), 1);
        assert!(!calls[1].1.to_string().contains("inlineData"));
        let merged: Value = serde_json::from_str(
            calls[1].1["contents"][0]["parts"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert!(
            merged[0]["text"] == PRIVATE
                && merged[2]["text"] == PRIVATE
                && merged[1]["text"] == "ack"
        );
        for i in 0..3 {
            assert_eq!(merged[i]["ordinal"], i);
        }
        assert_eq!(
            merged[1]["source"],
            match mime {
                "video/mp4" => "describe_video",
                "audio/wav" => "transcribe",
                _ => "describe_image",
            }
        );
    } else {
        assert_eq!(first.as_array().unwrap().len(), 3);
        assert!(first[0]["text"] == PRIVATE && first[2]["text"] == PRIVATE);
    }
    format!(
        "{api}/graphs/turns/{id}/{}",
        answer["turn_id"].as_str().unwrap()
    )
}

// Resolve the actual event port in the saved graph, independent of edge IDs.
fn admission_steps(replay: &Value, source: &Value) -> Vec<usize> {
    let wire = replay["graph"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|edge| edge["from"] == *source && edge["out"] == "admit")
        .unwrap();
    replay["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["phase"] == "model")
        .enumerate()
        .filter(|(_, event)| event["edges"].as_array().unwrap().contains(&wire["id"]))
        .map(|(index, _)| index + 1)
        .collect()
}

#[tokio::test]
async fn p5_04_06_swap_three_media_and_replay_without_side_effects() {
    with_fixture(|mut f|async move{
        let (url,probe,peer)=endpoint().await;
        setup(&mut f,&url);
        let runtime=f.builder().build().await.unwrap();
        let state=runtime.state().clone();
        let (_,admin)=delivery::account(&state,"admin").await;
        let (_,other)=delivery::account(&state,"admin").await;
        let api=format!("http://{}/api/v1",runtime.http_addr());
        let stop=state.cancel_token.clone();
        let _guard=stop.clone().drop_guard();
        let serving=tokio::spawn(runtime.run());
        let http=client();
        let initial=response(http.get(format!("{api}/graphs")).bearer_auth(&admin),200).await;
        let mut graph=initial["templates"]["composite"].clone();
        graph["confirmed"]=json!(true);
        let mut workspace=publish(&api,&admin,&initial,&graph).await;
        let original=workspace["plan"]["digest"].clone();
        assert_eq!(probe.0.lock().unwrap().len(),0);
        let mut files=samples();
        if let Some(speech)=std::env::var_os("ALIA_SYNTHETIC_SPEECH"){
            let pcm=std::process::Command::new("ffmpeg").args(["-nostdin","-v","error","-i"]).arg(speech)
                .args(["-ac","1","-ar","16000","-f","s16le","pipe:1"]).output().unwrap();
            assert!(pcm.status.success() && pcm.stdout.len()>3200 && pcm.stdout.iter().any(|&v| v!=0));
            let wav=&mut files[2].1;
            wav.truncate(44);
            let size=pcm.stdout.len() as u32;
            wav[4..8].copy_from_slice(&(size+36).to_le_bytes());
            wav[40..44].copy_from_slice(&size.to_le_bytes());
            wav.extend_from_slice(&pcm.stdout);
        }
        let mut paths=Vec::new();
        for (mime,data) in &files[..3]{
            let path=exercise(&api,&admin,&probe,mime,data,"composite","original").await;
            paths.push((path,workspace["version"].clone()));
            workspace=replace(&api,&admin,&workspace,"native").await;
            exercise(&api,&admin,&probe,mime,data,"native","original").await;
            workspace=replace(&api,&admin,&workspace,"composite").await;
            exercise(&api,&admin,&probe,mime,data,"composite","original").await;
        }
        let mut graph=workspace["templates"]["native"].clone();
        for node in graph["nodes"].as_array_mut().unwrap(){
            if node["kind"]=="native"{node["profile"]=json!("second");}
        }
        workspace=publish(&api,&admin,&workspace,&graph).await;
        assert_eq!(workspace["active"]["plan"]["profile"],"second");
        for (mime,data) in [("application/pdf",PDF.to_vec()),(DOCX,document(DOCX)),(ODT,document(ODT))]{
            exercise(&api,&admin,&probe,mime,&data,"native","second").await;
        }
        // Prove that a differently labelled ZIP or a truncated member never
        // reaches the verified endpoint, after its two positive controls.
        let thread=response(http.post(format!("{api}/conversations")).bearer_auth(&admin).json(&json!({})),201).await;
        let messages=format!("{api}/conversations/{}/messages",thread["id"].as_str().unwrap());
        for (mime,data) in [(DOCX,document(ODT)),(ODT,document(DOCX)),(DOCX,document(DOCX)[..100].to_vec())]{
            response(upload_request(&http,&admin,&messages,mime,&data),400).await;
        }
        let before=counts(&f.db).await;
        let calls=probe.0.lock().unwrap().len();
        assert_eq!(calls,18);
        for (i,(path,version)) in paths.iter().enumerate(){
            let get=|who:&str|http.get(path).bearer_auth(who);
            response(get(&other),403).await;
            let replay=response(get(&admin),200).await;
            assert_eq!(replay["version"],*version);
            if i==0{assert_eq!(replay["graph"]["digest"],original);}
            assert_eq!(replay["model_requests"],2);
            let steps=replay["events"].as_array().unwrap().iter().filter(|e|e["phase"]=="model").collect::<Vec<_>>();
            assert_eq!(steps.len(),2);
            assert_eq!(steps[0]["source_ordinal"],1);
            assert_eq!(steps[1]["path"],replay["graph"]["steps"]["summarize"]);
            assert!(!steps[1]["edges"].as_array().unwrap().is_empty());
            assert_eq!(admission_steps(&replay, &replay["graph"]["entry"]), [1]);
            let merge=replay["graph"]["steps"]["merge"].as_str().unwrap().rsplit('/').next().unwrap();
            assert_eq!(admission_steps(&replay, &json!(merge)), [2]);
            let full=replay.to_string();
            assert!(![PRIVATE,PNG,"inlineData","ack","credential"].iter().any(|item|full.contains(item)));
            for _ in 0..3{assert!(response(get(&admin),200).await==replay);}
        }
        assert_eq!(before,counts(&f.db).await);
        assert_eq!(calls,probe.0.lock().unwrap().len());
        eprintln!("P5-04/06 conversions=6 summaries=6 native=6 real_requests=18 replays=12 unauthorized=3 side_effect_delta=0");
        stop.cancel();serving.await.unwrap().unwrap();peer.abort();
    }).await;
}

async fn web_endpoint(
    State(probe): State<Probe>,
    uri: Uri,
    Json(input): Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !uri.path().ends_with(":streamGenerateContent") {
        return receive(State(probe), uri, Json(input))
            .await
            .into_response();
    }
    let wants_tool = input["contents"].as_array().is_some_and(|rows| {
        rows.len() == 1 && rows[0]["parts"][0]["text"] == "memory_search fruit"
    });
    let part = if wants_tool && input.get("tools").is_some() {
        json!({"functionCall":{"name":"memory_search","args":{"query":"fruit","max_results":1,"layers":["core"]}},
             "thoughtSignature":"c2ln"})
    } else {
        json!({"text":"ack"})
    };
    probe.0.lock().unwrap().push((uri.path().to_owned(), input));
    let frame =
        json!({"candidates":[{"content":{"role":"model","parts":[part]},"finishReason":"STOP"}]});
    (
        [("Content-Type", "text/event-stream")],
        format!("data: {frame}\n\n"),
    )
        .into_response()
}

async fn browser(api: &str, admin: &str) -> Value {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clients/web/checks/media.mjs");
    let mut node = tokio::process::Command::new("node");
    node.env_clear();
    for key in [
        "PATH",
        "HOME",
        "TMPDIR",
        "PLAYWRIGHT_PACKAGE",
        "ALIA_P2_WEB",
        "ALIA_SYNTHETIC_SPEECH",
        "ALIA_P5_EVIDENCE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            node.env(key, value);
        }
    }
    let mut node = node
        .arg(path)
        .env("ALIA_P2_API", api)
        .env("ALIA_P2_TOKEN", admin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let files=[(DOCX,"sample.docx"),(ODT,"sample.odt")].map(|(mime,name)|json!({"name":name,"mimeType":mime,"buffer":STANDARD.encode(document(mime))}));
    node.stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&files).unwrap())
        .await
        .unwrap();
    let output = node.wait_with_output().await.unwrap();
    if !output.status.success() {
        let state = serde_json::from_slice::<Value>(&output.stderr).unwrap_or_default();
        panic!(
            "browser failed at {} line {}, uploads {} posts {} blocked {} errors {} codes {}",
            state["stage"],
            state["line"],
            state["uploaded"],
            state["posts"],
            state["blocked"],
            state["pageErrors"],
            state["failures"]
        );
    }
    serde_json::from_slice(&output.stdout).expect("expected sanitized browser counts")
}

// ALIA_P5_EVIDENCE enables the additional real browser round. The regular
// workspace always exercises preview isolation and the authenticated tool loop.
#[tokio::test]
async fn p5_03_06_web_publication_and_read_only_continuation() {
    with_fixture(|mut f|async move{
        use sha2::{Digest,Sha256};
        let socket=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url=format!("http://{}",socket.local_addr().unwrap());
        let probe=Probe::default();
        let app=Router::new().fallback(post(web_endpoint)).with_state(probe.clone());
        let peer=tokio::spawn(async move{axum::serve(socket,app).await.unwrap();});
        setup(&mut f,&url);
        let path=&f.config.config_path;
        let raw=std::fs::read_to_string(path).unwrap().replace(r#""text", "multimodal""#,r#""text","text_tools", "multimodal""#);
        std::fs::write(path,raw).unwrap();
        f.config.deployment=ServerConfig::load(path).unwrap().deployment;
        f.config.policies.tools.max_tools_per_turn=16;
        f.config.policies.tools.max_tool_call_depth=1;
        let runtime=f.builder().build().await.unwrap();
        let state=runtime.state().clone();
        let (_,admin)=delivery::account(&state,"admin").await;
        let api=format!("http://{}/api/v1",runtime.http_addr());
        let stop=state.cancel_token.clone();
        let _guard=stop.clone().drop_guard();
        let serving=tokio::spawn(runtime.run());
        let http=client();
        let get=||http.get(format!("{api}/graphs")).bearer_auth(&admin);
        let initial=response(get(),200).await;
        let active=publish(&api,&admin,&initial,&initial["templates"]["native"]).await;
        assert!(probe.0.lock().unwrap().is_empty());
        let new=response(http.post(format!("{api}/conversations")).bearer_auth(&admin).json(&json!({})),201).await;
        let id=new["id"].as_str().unwrap();
        let msg=response(http.post(format!("{api}/conversations/{id}/messages")).bearer_auth(&admin)
            .json(&json!({"request_id":Uuid::new_v4(),"parts":[{"type":"text","text":"memory_search fruit"}]})),200).await;
        let path=format!("{api}/graphs/turns/{id}/{}",msg["turn_id"].as_str().unwrap());
        let replay=response(http.get(&path).bearer_auth(&admin),200).await;
        let phases=replay["events"].as_array().unwrap().iter().map(|e| e["phase"].as_str().unwrap()).collect::<Vec<_>>();
        eprintln!("tool path: {phases:?}");
        assert_eq!(replay["model_requests"],2);
        assert_eq!(admission_steps(&replay, &replay["graph"]["entry"]), [1]);
        assert!(["declared","requested","approved","dispatched","completed","read_completed"].iter().all(|p|phases.contains(p)));
        let before=counts(&f.db).await;
        for _ in 0..3 {assert!(response(http.get(&path).bearer_auth(&admin),200).await==replay);}
        assert_eq!(counts(&f.db).await,before);
        {
            let calls=probe.0.lock().unwrap();
            assert_eq!(calls.len(),2);
            assert!(calls[1].1.to_string().contains("functionResponse"));
        }
        // On the last available request the host must not advertise or
        // dispatch a tool whose receipt could no longer be consumed.
        let mut one=initial["templates"]["native"].clone();
        one["budget"]=json!(1);
        let limited=publish(&api,&admin,&active,&one).await;
        let thread=response(http.post(format!("{api}/conversations")).bearer_auth(&admin).json(&json!({})),201).await;
        let url=format!("{api}/conversations/{}/messages", thread["id"].as_str().unwrap());
        response(http.post(&url).bearer_auth(&admin).json(&json!({"request_id":Uuid::new_v4(),
            "parts":[{"type":"text","text":"memory_search fruit"}]})),200).await;
        {
            let calls=probe.0.lock().unwrap();
            assert_eq!(calls.len(),3);
            assert!(calls[2].1.get("tools").is_none());
        }
        if std::env::var_os("ALIA_P5_EVIDENCE").is_some(){
            let report=browser(&api,&admin).await;
            let last=response(get(),200).await;
            assert_eq!(report["version"],limited["version"].as_u64().unwrap()+1);
            assert_eq!(last["active"]["plan"]["mode"],"composite");
            let calls=probe.0.lock().unwrap();
            let wire=&calls[3..];
            assert_eq!(wire.len(),10);
            assert!(wire.iter().all(|(path,_)|path.contains("/models/original:")));
            assert!(wire[1..8].iter().all(|(path,_)|path.ends_with(":generateContent")));
            assert!(wire[0].1["contents"][0]["parts"][0]["text"]==PRIVATE);
            let mimes=["image/png","video/mp4","audio/wav","application/pdf","audio/wav",DOCX,ODT];
            for (i,mime) in mimes.iter().enumerate(){
                let parts=&wire[i+1].1["contents"][0]["parts"];
                assert!(parts[0]["text"]==PRIVATE && parts[2]["text"]==PRIVATE);
                let file=&parts[1]["inlineData"];
                assert_eq!(file["mimeType"],*mime);
                let bytes=STANDARD.decode(file["data"].as_str().unwrap()).unwrap();
                assert!(report["hashes"][i]==format!("{:x}",Sha256::digest(bytes)));
            }
            assert!(wire[8].1.to_string().contains("memory_search") && wire[9].1.to_string().contains("functionResponse"));
            eprintln!("P5 Chromium rounds=9 uploads=7 outbound=10 tool_continuations=1 old_graph_replay=ok");
        }
        stop.cancel();serving.await.unwrap().unwrap();peer.abort();
    }).await;
}

#[tokio::test]
#[ignore = "requires clients/web/checks/autoflow.sh with a production Web build"]
async fn p5_07_08_autoflow_pin_draft_journal_and_replay_in_chromium() {
    with_fixture(|mut f| async move {
        let (a, first, a_job) = endpoint().await;
        let (b, second, b_job) = endpoint().await;
        configure(&mut f, &a);
        f.config.deployment.profiles.clear();
        f.config.deployment.providers.clear();
        f.config.deployment.conversation.clear();
        autoflow_browser::catalog(
            &mut f,
            &[
                ("first", &a, "A", &["audio"]),
                ("second", &b, "B", &["image", "video_audio", "audio"]),
            ],
        );
        let runtime = f.builder().build().await.unwrap();
        let state = runtime.state().clone();
        let (_, admin) = delivery::account(&state, "admin").await;
        let api = format!("http://{}/api/v1", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let _guard = stop.clone().drop_guard();
        let serving = tokio::spawn(runtime.run());
        let report = autoflow_browser::browser(&api, &admin, "graphs", json!({})).await;
        assert_eq!(report["boundary"], 7);
        assert_eq!(report["oldReason"], "fixed");
        assert_eq!(report["references"], json!(["native/纯文字"]));
        let saved = ServerConfig::load(&f.config.config_path)
            .unwrap()
            .deployment;
        let published = saved.publication.unwrap();
        assert_eq!(published.active.version, 6);
        let bindings = &published.active.plan.bindings;
        assert!(bindings["transcribe"].fixed);
        assert!(!bindings["native"].fixed);
        assert_eq!(bindings["native"].candidates, ["first-A", "second-B"]);
        // A valid response is the positive control. The remaining accounting
        // is exact, so a preview probe, extra conversion or replay would fail.
        {
            let calls = first.0.lock().unwrap();
            assert_eq!(calls.len(), 4, "first, pinned, transcript and direct reply");
            assert!(
                calls
                    .iter()
                    .all(|(path, _)| path.ends_with("/models/A:generateContent"))
            );
            assert_eq!(
                calls[0].1["contents"][0]["parts"][0]["text"],
                "first graph turn"
            );
            assert_eq!(
                calls[1].1["contents"][0]["parts"][0]["text"],
                "fixed graph turn"
            );
            let transcript = &calls[2].1["contents"][0]["parts"];
            assert_eq!(transcript.as_array().unwrap().len(), 1);
            let reply = &calls[3].1["contents"][0]["parts"];
            assert_eq!(reply.as_array().unwrap().len(), 2);
            let raw = STANDARD.encode(&samples()[2].1);
            assert!(transcript[0]["inlineData"]["data"] == raw);
            assert!(reply[1]["inlineData"]["data"] == raw);
            assert_eq!(reply[0]["text"], "journal graph turn");
        }
        {
            let calls = second.0.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert!(calls[0].0.ends_with("/models/B:generateContent"));
            assert!(
                calls[0].1["contents"][0]["parts"][1]["inlineData"]["data"] == STANDARD.encode(MP4)
            );
        }
        eprintln!("P5-07/08 Chromium {report} A=text×2+transcribe×1+raw×1 B=video×1 extra=0");
        stop.cancel();
        serving.await.unwrap().unwrap();
        a_job.abort();
        b_job.abort();
    })
    .await;
}
