//! Real browser-facing API with disposable PostgreSQL and the production Gemini encoder.
use super::*;
use sea_orm::{DatabaseBackend::Postgres, Statement};

#[path = "media/office.rs"]
mod office;

async fn thread(base: &str, token: &str) -> String {
    let row = response(
        client()
            .post(format!("{base}/conversations"))
            .bearer_auth(token)
            .json(&json!({})),
        201,
    )
    .await;
    format!(
        "{base}/conversations/{}/messages",
        row["id"].as_str().unwrap()
    )
}

pub(super) async fn count(db: &DatabaseConnection, sql: &str) -> i64 {
    db.query_one(Statement::from_string(
        Postgres,
        format!("SELECT ({sql})::bigint AS n"),
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "n")
    .unwrap()
}

fn request(parts: Value) -> Value {
    json!({"request_id":Uuid::new_v4(),"parts":parts})
}
fn text(value: &str) -> Value {
    json!({"type":"text","text":value})
}

// Hold only the first model call after receiving the actual protocol payload.
async fn pause_first_call(
    f: &mut Fixture,
) -> (
    Probe,
    Arc<Semaphore>,
    Arc<Semaphore>,
    tokio::task::JoinHandle<()>,
) {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    configure_native(f, &format!("http://{}", socket.local_addr().unwrap()));
    let probe = Probe::default();
    let entered = Arc::new(Semaphore::new(0));
    let release = Arc::new(Semaphore::new(0));
    let app = Router::new().fallback(post({
        let (probe, entered, release) = (probe.clone(), entered.clone(), release.clone());
        move |uri: Uri, body: Json<Value>| async move {
            let result = receive(State(probe.clone()), uri, body).await;
            if probe.0.lock().unwrap().len() == 1 {
                entered.add_permits(1);
                signalled(&release).await;
            }
            result
        }
    }));
    let listener = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    (probe, entered, release, listener)
}

#[tokio::test]
async fn p2_01_02_interleaved_files_disconnect_and_concurrent_keys() {
    with_fixture(|mut f| async move {
        let (probe, entered, release, listener) = pause_first_call(&mut f).await;
        let runtime = f.builder().build().await.unwrap();
        let state = runtime.state().clone();
        let (_, token) = delivery::account(&state, "user").await;
        let api = format!("http://{}/api/v1", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let _guard = stop.clone().drop_guard();
        let serve = tokio::spawn(runtime.run());
        let url = thread(&api, &token).await;
        let client = client();
        let send = |body: &Value| client.post(&url).bearer_auth(&token).json(body);
        let mut first = native_request(&client, &token, &url).await;
        let parts = first["parts"].as_array_mut().unwrap();
        parts.insert(2, text(" \t "));
        parts.push(parts[1].clone());
        parts.push(text("  last\n"));
        let pending = tokio::spawn(send(&first).send());
        signalled(&entered).await;
        pending.abort();
        response(send(&first), 409).await;
        let mut changed = first.clone();
        changed["parts"].as_array_mut().unwrap().swap(1, 3);
        response(send(&changed), 409).await;
        let second = request(json!([text("follow up")]));
        let second_answer = response(send(&second), 200).await;
        release.add_permits(1);
        let answer = tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                let retry = send(&first).send().await.unwrap();
                if retry.status() == 200 {
                    break retry.json::<Value>().await.unwrap();
                }
                assert_eq!(retry.status(), 409);
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(response(send(&first), 200).await["id"], answer["id"]);
        let history = response(client.get(&url).bearer_auth(&token), 200).await;
        assert_eq!(history.as_array().unwrap().len(), 4);
        assert_eq!(history[0]["id"], answer["source_event_id"]);
        assert_eq!(history[1]["id"], second_answer["source_event_id"]);
        assert_eq!(history[2], second_answer);
        assert_eq!(history[3], answer);
        let events = response(
            client
                .get(url.replace("/messages", "/events"))
                .bearer_auth(&token),
            200,
        )
        .await;
        let starts = events
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["event_type"] == "turn_started")
            .collect::<Vec<_>>();
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[0]["payload"]["history_ids"], json!([]));
        assert_eq!(
            starts[1]["payload"]["history_ids"],
            json!([answer["source_event_id"]])
        );
        assert_eq!(
            count(
                &state.db,
                "SELECT count(*) FROM message_media WHERE ordinal IN (1,3,4,5,7)"
            )
            .await,
            5
        );
        {
            let calls = probe.0.lock().unwrap();
            assert_eq!(calls.len(), 2);
            let wire = calls[0].1["contents"].as_array().unwrap().last().unwrap()["parts"]
                .as_array()
                .unwrap();
            assert_eq!(wire.len(), 9);
            assert_eq!(history[0]["parts"].as_array().unwrap().len(), 9);
            for (pos, n) in [(1, 0), (3, 1), (4, 2), (5, 3), (7, 0)] {
                let (mime, bytes) = &samples()[n];
                assert_eq!(wire[pos]["inlineData"]["mimeType"], *mime);
                assert!(wire[pos]["inlineData"]["data"] == STANDARD.encode(bytes));
                assert_eq!(
                    history[0]["parts"][pos]["media_id"],
                    first["parts"][pos]["media_id"]
                );
            }
            for pos in [0, 2, 6, 8] {
                assert_eq!(wire[pos]["text"], first["parts"][pos]["text"]);
                assert_eq!(history[0]["parts"][pos], first["parts"][pos]);
            }
            assert!(!calls[1].1.to_string().contains("inlineData"));
        }
        if std::env::var_os("ALIA_P2_WEB").is_some() {
            browser_round(&api, &token, &probe).await;
        }
        stop.cancel();
        serve.await.unwrap().unwrap();
        listener.abort();
    })
    .await;
}

#[tokio::test]
async fn p2_03_inflight_media_keeps_its_deployment_but_rechecks_revocation() {
    for revoke in [false, true] {
        with_fixture(move |f| check_inflight(f, revoke)).await;
    }
}

async fn check_inflight(mut f: Fixture, revoke: bool) {
    let (probe, entered, release, peer) = pause_first_call(&mut f).await;
    let runtime = f.builder().build().await.unwrap();
    let state = runtime.state().clone();
    let (_, user) = delivery::account(&state, "user").await;
    let (_, admin) = delivery::account(&state, "admin").await;
    let api = format!("http://{}/api/v1", runtime.http_addr());
    let stop = state.cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let serving = tokio::spawn(runtime.run());
    let http = client();
    let messages = thread(&api, &user).await;
    let deployment = format!("{api}/deployment");
    let active = response(http.get(&deployment).bearer_auth(&admin), 200).await;
    assert_eq!(active["active_version"], 1);
    let mut next = active["deployment"].clone();
    next["version"] = json!(2);
    next["profiles"]["chat"]["model"] = json!("replacement");
    let png = STANDARD.decode(PNG).unwrap();
    let part = upload(&http, &user, &messages, "image/png", &png).await;
    let body = request(json!([part]));
    let submit = |body: &Value| http.post(&messages).bearer_auth(&user).json(body);
    let first = tokio::spawn(submit(&body).send());
    signalled(&entered).await;
    {
        let calls = probe.0.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].0.ends_with("/models/original:generateContent"));
        assert!(calls[0].1["contents"][0]["parts"][0]["inlineData"]["data"] == PNG);
    }
    let updated = response(
        http.put(&deployment)
            .bearer_auth(&admin)
            .json(&json!({"expected_version":1,"deployment":next})),
        200,
    )
    .await;
    assert_eq!(updated["active_version"], 2);
    if revoke {
        let key = part["media_id"].as_str().unwrap();
        let url = format!(
            "{}/media/{key}",
            messages.strip_suffix("/messages").unwrap()
        );
        assert_eq!(
            http.delete(url)
                .bearer_auth(&user)
                .send()
                .await
                .unwrap()
                .status(),
            204
        );
    }
    release.add_permits(1);
    let reply = first.await.unwrap().unwrap();
    let first_http = reply.status().as_u16();
    let committed = count(
        &state.db,
        "SELECT count(*) FROM delivery_responses WHERE status='committed'",
    )
    .await;
    let assistants = count(
        &state.db,
        "SELECT count(*) FROM chat_messages WHERE role='assistant'",
    )
    .await;
    assert_eq!(first_http, if revoke { 503 } else { 200 });
    assert_eq!(committed, i64::from(!revoke));
    assert_eq!(assistants, committed);
    if !revoke {
        let answer: Value = reply.json().await.unwrap();
        let history = response(http.get(&messages).bearer_auth(&user), 200).await;
        assert!(answer["id"].is_string() && history[1]["id"] == answer["id"]);
        assert_eq!(history[0]["parts"][0]["available"], false);
    }

    // Both a retry and a different key are new HTTP admissions. Neither
    // can reuse a grant for the old target, even without a revocation.
    for old in [body, request(json!([part]))] {
        assert_eq!(submit(&old).send().await.unwrap().status(), 403);
    }
    assert_eq!(probe.0.lock().unwrap().len(), 1);
    let fresh = upload(&http, &user, &messages, "image/png", &png).await;
    assert_eq!(
        submit(&request(json!([fresh])))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    {
        let calls = probe.0.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls[1].0.ends_with("/models/replacement:generateContent"));
    }
    eprintln!(
        "P2-03 revoked={revoke} first_http={first_http} committed={committed} old_retry=403 old_new_key=403 fresh_http=200 model_calls=2"
    );
    stop.cancel();
    serving.await.unwrap().unwrap();
    peer.abort();
}

#[tokio::test]
async fn p2_03_06_authority_history_clip_and_revocation() {
    with_fixture(check_history).await;
}

async fn check_history(mut f: Fixture) {
    let (url, probe, peer) = endpoint().await;
    configure_native(&mut f, &url);
    f.config.policies.cache.enabled = true;
    let runtime = f.builder().build().await.unwrap();
    let state = runtime.state().clone();
    let (_, owner) = delivery::account(&state, "user").await;
    let (_, other) = delivery::account(&state, "admin").await;
    let api = format!("http://{}/api/v1", runtime.http_addr());
    let stop = state.cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let job = tokio::spawn(runtime.run());
    let url = thread(&api, &owner).await;
    let other_thread = thread(&api, &owner).await;
    let client = client();
    let post =
        |url: &str, token: &str, body: &Value| client.post(url).bearer_auth(token).json(body);
    let upload =
        |mode: &str| upload_request(&client, &owner, &url, "video/mp4", MP4).query(&[(mode, true)]);
    let file = response(upload("history"), 201).await;
    let preview = response(upload("preview_only"), 201).await;
    let clip = json!({"type":"media","media_id":file["media_id"],"start_ms":250,"end_ms":750,"audio_track":0});
    let body = request(json!([text("opening detail"), clip, text("end")]));
    let path = |file: &Value| {
        format!(
            "{}/media/{}",
            url.strip_suffix("/messages").unwrap(),
            file["media_id"].as_str().unwrap()
        )
    };
    let preview_url = path(&preview);
    // Install a byte-projection counter only inside this disposable schema.
    state
        .db
        .execute_unprepared(
            "CREATE SEQUENCE read_count;
            CREATE FUNCTION count_bytes(file bytea) RETURNS bytea LANGUAGE plpgsql STABLE AS $$
              BEGIN PERFORM nextval('read_count'); RETURN file; END $$;
            ALTER VIEW active_web_media RENAME TO admitted_media;
            CREATE VIEW active_web_media AS SELECT media_id,owner_id,session_id,privacy_epoch,
                relationship_epoch,deployment,preview_only,allow_history,mime_type,metadata,digest,
                count_bytes(bytes) AS bytes,expires_at FROM admitted_media",
        )
        .await
        .unwrap();
    let reads = "SELECT last_value FROM read_count";
    let original = client
        .get(&preview_url)
        .bearer_auth(&owner)
        .send()
        .await
        .unwrap();
    assert_eq!(original.status(), 200);
    assert!(original.bytes().await.unwrap() == MP4);
    assert_eq!(count(&state.db, reads).await, 1);
    let preview_body = request(json!([{"type":"media","media_id":preview["media_id"]}]));
    response(post(&url, &owner, &preview_body), 403).await;
    response(post(&other_thread, &owner, &body), 403).await;
    response(post(&url, &other, &body), 403).await;
    response(client.get(path(&file)).bearer_auth(&other), 403).await;
    response(upload_request(&client, &other, &url, "video/mp4", MP4), 403).await;
    for bad in [
        json!({"type":"media","media_id":file["media_id"],"url":"https://example.invalid"}),
        json!({"type":"media","media_id":file["media_id"],"path":"/tmp/example"}),
        json!({"type":"image","mime_type":"image/png","data":PNG}),
        json!({"type":"unknown"}),
    ] {
        assert_eq!(
            post(&url, &owner, &request(json!([bad])))
                .send()
                .await
                .unwrap()
                .status(),
            422
        );
    }
    assert_eq!(probe.0.lock().unwrap().len(), 0);
    assert_eq!(
        count(&state.db, "SELECT count(*) FROM chat_messages").await,
        0
    );
    assert_eq!(count(&state.db, reads).await, 1);
    let first = response(post(&url, &owner, &body), 200).await;
    let ask = || request(json!([text("follow up")]));
    let followup = ask();
    response(post(&url, &owner, &followup), 200).await;
    {
        let calls = probe.0.lock().unwrap();
        assert_eq!(calls.len(), 2);
        for (_, call) in calls.iter() {
            let parts = &call["contents"][0]["parts"];
            assert_eq!(parts[0]["text"], "opening detail");
            assert_eq!(parts[2]["text"], "end");
            assert!(parts[1].get("videoMetadata").is_none());
            let encoded = parts[1]["inlineData"]["data"].as_str().unwrap();
            assert!(encoded != STANDARD.encode(MP4));
            let selected = STANDARD.decode(encoded).unwrap();
            assert!(
                selected.windows(4).any(|v| v == b"vide")
                    && selected.windows(4).any(|v| v == b"soun")
            );
            assert!(selected.windows(4).any(|v| v == b"alac"));
        }
    }
    let read = || client.get(&url).bearer_auth(&owner);
    let history = response(read(), 200).await;
    assert_eq!(history[0]["id"], first["source_event_id"]);
    assert_eq!(history[0]["parts"][1]["derived"], true);
    assert_eq!(history[0]["parts"][1]["start_ms"], 250);
    assert_eq!(history[0]["parts"][1]["end_ms"], 750);
    let events = response(
        client
            .get(url.replace("/messages", "/events"))
            .bearer_auth(&owner),
        200,
    )
    .await;
    assert!(!events.as_array().unwrap().iter().any(|e| matches!(
        e["event_type"].as_str(),
        Some("cache_hit" | "cache_write_scheduled" | "semantic_cache_candidates")
    )));
    let allowed = count(&state.db, reads).await;
    assert!(allowed > 1);
    for _ in 0..2 {
        assert_eq!(
            client
                .delete(path(&file))
                .bearer_auth(&owner)
                .send()
                .await
                .unwrap()
                .status(),
            204
        );
    }
    assert_eq!(
        response(read(), 200).await[0]["parts"][1]["available"],
        false
    );
    response(client.get(path(&file)).bearer_auth(&owner), 403).await;
    response(post(&url, &owner, &body), 403).await;
    response(post(&url, &owner, &followup), 403).await;
    response(post(&url, &owner, &ask()), 503).await;
    assert_eq!(count(&state.db, reads).await, allowed);
    assert_eq!(probe.0.lock().unwrap().len(), 2);
    stop.cancel();
    job.await.unwrap().unwrap();
    peer.abort();
}

async fn wait_for_count(db: &DatabaseConnection, sql: &str, n: i64) {
    tokio::time::timeout(Duration::from_secs(4), async {
        while count(db, sql).await != n {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("reservation state did not converge");
}

#[tokio::test]
async fn p2_04_stream_interruption_revoke_restart_and_capacity() {
    with_fixture(check_uploads).await;
}

async fn check_uploads(mut f: Fixture) {
    let (url, probe, peer) = endpoint().await;
    configure_native(&mut f, &url);
    let runtime = f.builder().build().await.unwrap();
    let state = runtime.state().clone();
    let (owner, token) = delivery::account(&state, "user").await;
    let api = format!("http://{}/api/v1", runtime.http_addr());
    let stop = state.cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let job = tokio::spawn(runtime.run());
    let url = thread(&api, &token).await;
    let client = client();
    const RAW: usize = 2359296;
    const HELD: &str = "SELECT count(*) FROM media_reservations";
    const PUBLISHED: &str = "SELECT count(*) FROM web_media";
    let png = STANDARD.decode(PNG).unwrap();
    let post = |mime: &str, data: &[u8]| upload_request(&client, &token, &url, mime, data);
    let stream = |release: Arc<Semaphore>| {
        let bytes = png.clone();
        let size = bytes.len();
        let body = reqwest::Body::wrap_stream(async_stream::stream! {
            yield Ok::<_,std::io::Error>(bytes[..16].to_vec());
            release.acquire().await.unwrap().forget();
            yield Ok(bytes[16..].to_vec());
        });
        tokio::spawn(
            post("image/png", &[])
                .header("Content-Length", size.to_string())
                .body(body)
                .send(),
        )
    };
    let release = Arc::new(Semaphore::new(0));
    let pending = stream(release.clone());
    let cancel = stream(release.clone());
    wait_for_count(&state.db, HELD, 2).await;
    response(post("image/png", &png), 429).await;
    cancel.abort();
    let _ = cancel.await;
    wait_for_count(&state.db, HELD, 1).await;
    state
        .db
        .execute(Statement::from_sql_and_values(
            Postgres,
            "UPDATE memory_privacy_state SET privacy_epoch=privacy_epoch+1 WHERE user_id=$1",
            [owner.into()],
        ))
        .await
        .unwrap();
    release.add_permits(2);
    assert_eq!(pending.await.unwrap().unwrap().status(), 403);
    wait_for_count(&state.db, HELD, 0).await;
    assert_eq!(count(&state.db, PUBLISHED).await, 0);

    // No partial-content protocol exists. Refuse even a well-formed prefix.
    response(
        post("image/png", &png).header("Content-Range", "bytes 0-67/68"),
        400,
    )
    .await;
    response(post("video/mp4", &png), 400).await;
    response(post("image/png", &png[..png.len() - 1]), 400).await;
    for mime in [
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "application/vnd.oasis.opendocument.spreadsheet",
    ] {
        response(post(mime, &workbook()), 400).await;
    }
    assert_eq!(
        post("audio/wav", &vec![0; RAW + 1])
            .send()
            .await
            .unwrap()
            .status(),
        413
    );
    assert_eq!(count(&state.db, HELD).await, 0);
    // A database failure between validation and publication cannot leak a reservation.
    state
        .db
        .execute_unprepared("ALTER TABLE web_media ADD CONSTRAINT deny_media CHECK(false)")
        .await
        .unwrap();
    response(post("image/png", &png), 500).await;
    state
        .db
        .execute_unprepared("ALTER TABLE web_media DROP CONSTRAINT deny_media")
        .await
        .unwrap();
    assert_eq!(count(&state.db, HELD).await, 0);
    assert_eq!(count(&state.db, PUBLISHED).await, 0);
    let mut wav = samples()[2].1.clone();
    wav.resize(RAW, 0);
    wav[4..8].copy_from_slice(&((RAW - 8) as u32).to_le_bytes());
    wav[24..28].copy_from_slice(&48000_u32.to_le_bytes());
    wav[28..32].copy_from_slice(&96000_u32.to_le_bytes());
    wav[40..44].copy_from_slice(&((RAW - 44) as u32).to_le_bytes());
    let file = upload(&client, &token, &url, "audio/wav", &wav).await;
    let other = upload(&client, &token, &url, "image/png", &png).await;
    let send = |parts: Value| client.post(&url).bearer_auth(&token).json(&request(parts));
    response(send(json!([file, other])), 400).await;
    // The raw sum fits exactly but two separate Base64 values require one
    // extra four-byte block. Reject the whole turn before admitting a source.
    let len = RAW - png.len();
    let mut shorter = wav[..len].to_vec();
    shorter[4..8].copy_from_slice(&((len - 8) as u32).to_le_bytes());
    shorter[40..44].copy_from_slice(&((len - 44) as u32).to_le_bytes());
    assert_eq!(
        (len.div_ceil(3) + png.len().div_ceil(3)) * 4,
        3 * 1024 * 1024 + 4
    );
    let padded = upload(&client, &token, &url, "audio/wav", &shorter).await;
    response(send(json!([padded, other])), 400).await;
    assert_eq!(probe.0.lock().unwrap().len(), 0);
    assert_eq!(
        count(&state.db, "SELECT count(*) FROM chat_messages").await,
        0
    );
    response(send(json!([file])), 200).await;
    {
        let calls = probe.0.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let data = &calls[0].1["contents"][0]["parts"][0]["inlineData"]["data"];
        assert_eq!(data.as_str().unwrap().len(), 3 * 1024 * 1024);
        assert!(*data == STANDARD.encode(&wav));
    }
    state
        .db
        .execute_unprepared("UPDATE web_media SET expires_at=clock_timestamp()-interval '1 second'")
        .await
        .unwrap();
    response(send(json!([file])), 403).await;
    assert_eq!(probe.0.lock().unwrap().len(), 1);
    stop.cancel();
    job.await.unwrap().unwrap();
    state.db.execute_unprepared("INSERT INTO media_reservations(id,owner_id,session_id,size,expires_at)
            SELECT gen_random_uuid(),owner_id,session_id,100,clock_timestamp()-interval '5 seconds' FROM web_media LIMIT 1").await.unwrap();
    let restarted = f.builder().build().await.unwrap();
    let stop = restarted.state().cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let serve = tokio::spawn(restarted.run());
    wait_for_count(&state.db, HELD, 0).await;
    wait_for_count(&state.db, PUBLISHED, 0).await;
    alia_server::media::reclaim_expired(&state.db)
        .await
        .unwrap();
    assert_eq!(
        count(&state.db, HELD).await + count(&state.db, PUBLISHED).await,
        0
    );
    assert_eq!(probe.0.lock().unwrap().len(), 1);
    stop.cancel();
    serve.await.unwrap().unwrap();
    peer.abort();
}

// A projected value of 42 loses the relationship to another sheet. The native
// endpoint has no audited workbook protocol, so this entire package must fail.
fn workbook() -> Vec<u8> {
    use std::io::{Cursor, Write};
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, xml) in [
        (
            "[Content_Types].xml",
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="One" sheetId="1" r:id="rId1"/><sheet name="Two" sheetId="2" r:id="rId2"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/></Relationships>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><f>Two!A1*2</f><v>42</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "xl/worksheets/sheet2.xml",
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>21</v></c></row></sheetData></worksheet>"#,
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

// The normal workspace test sends the same request over HTTP. With the local
// Web build running, also exercise the composer, lost response, retry and reload.
async fn browser_round(api: &str, token: &str, probe: &Probe) {
    use sha2::{Digest, Sha256};
    let script =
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
    ] {
        if let Some(value) = std::env::var_os(key) {
            node.env(key, value);
        }
    }
    let output = node
        .arg(script)
        .env("ALIA_P2_API", api)
        .env("ALIA_P2_TOKEN", token)
        .env("ALIA_P2_COMPARE", "1")
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    if !output.status.success() {
        let state = serde_json::from_slice::<Value>(&output.stderr).unwrap_or(Value::Null);
        panic!(
            "browser check failed at {:?}, line {:?}, uploads {}, posts {}, blocked {}, page errors {}",
            state["stage"].as_str(),
            state["line"].as_str(),
            state["uploaded"],
            state["posts"],
            state["blocked"],
            state["pageErrors"]
        );
    }
    let expected: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(expected.len(), 6);
    let calls = probe.0.lock().unwrap();
    assert_eq!(calls.len(), 3);
    let wire = calls[2].1["contents"].as_array().unwrap().last().unwrap()["parts"]
        .as_array()
        .unwrap();
    assert_eq!(wire.len(), 8);
    assert!(wire[0]["text"] == "  One\n" && wire[2]["text"] == "\nTwo  ");
    for (index, (position, mime)) in [
        (1, "image/png"),
        (3, "video/mp4"),
        (4, "audio/wav"),
        (5, "application/pdf"),
        (6, "audio/wav"),
        (7, "image/png"),
    ]
    .iter()
    .enumerate()
    {
        let part = &wire[*position]["inlineData"];
        assert_eq!(part["mimeType"], *mime);
        let bytes = STANDARD.decode(part["data"].as_str().unwrap()).unwrap();
        assert_eq!(expected[index]["size"], bytes.len());
        assert!(expected[index]["sha256"] == format!("{:x}", Sha256::digest(&bytes)));
    }
    eprintln!(
        "P2-01 Chromium: 8 ordered parts, 6 exact files, 2 submissions, 1 generation, 1 preview, 1 revocation"
    );
}

#[cfg(feature = "stt-whisper")]
#[tokio::test]
async fn p3_02_explicit_transcription_then_direct_wav_and_retry_do_not_call_stt_again() {
    with_fixture(|mut f| async move {
        let (url, model, listener) = endpoint().await;
        configure_native(&mut f, &url);
        let (_, mut wav) = samples()[2].clone();
        for (i, frame) in wav[44..].chunks_exact_mut(2).enumerate() {
            frame.copy_from_slice(
                &(if (49..=73).contains(&i) {
                    0i16
                } else {
                    i as i16 * 17 - 512
                })
                .to_le_bytes(),
            );
        }
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        f.config.deployment.stt = Some("whisper_cpp".into());
        f.config.deployment.whisper_cpp.endpoint =
            format!("http://{}", socket.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let expected = wav.clone();
        let stt = Router::new().route(
            "/inference",
            post(move |body: axum::body::Bytes| {
                counter.fetch_add(1, Ordering::SeqCst);
                assert!(
                    body.windows(expected.len()).any(|bytes| bytes == expected),
                    "incorrect WAV at STT boundary"
                );
                async { Json(json!({"text":"standalone"})) }
            }),
        );
        let whisper = tokio::spawn(async move { axum::serve(socket, stt).await.unwrap() });
        let runtime = f.builder().build().await.unwrap();
        let (_, token) = delivery::account(runtime.state(), "user").await;
        let base = format!("http://{}/api/v1", runtime.http_addr());
        let stop = runtime.state().cancel_token.clone();
        let _guard = stop.clone().drop_guard();
        let server = tokio::spawn(runtime.run());
        let client = client();

        // Positive control goes through the real authenticated endpoint and the
        // production Whisper multipart encoder before any zero-call assertion.
        let result = response(
            client
                .post(format!("{base}/voice/transcribe"))
                .bearer_auth(&token)
                .body(wav[44..].to_vec()),
            200,
        )
        .await;
        assert_eq!(result["provider"], "whisper");
        assert_eq!(result["text"], "standalone");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(model.0.lock().unwrap().is_empty());

        let messages = thread(&base, &token).await;
        let part = upload(&client, &token, &messages, "audio/wav", &wav).await;
        let body = request(json!([part]));
        let send = || client.post(&messages).bearer_auth(&token).json(&body);
        let answer = response(send(), 200).await;
        assert_eq!(response(send(), 200).await["id"], answer["id"]);
        assert_eq!(answer["parts"], json!([{"type":"text","text":"ack"}]));
        stop.cancel();
        server.await.unwrap().unwrap();
        listener.abort();
        whisper.abort();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let requests = model.0.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let request = &requests[0].1;
        assert_eq!(
            request["generationConfig"]["responseModalities"],
            json!(["TEXT"])
        );
        let parts = request["contents"].as_array().unwrap().last().unwrap()["parts"]
            .as_array()
            .unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0]["inlineData"]["mimeType"], "audio/wav");
        assert!(parts[0]["inlineData"]["data"] == STANDARD.encode(wav));
        assert!(!request.to_string().contains("standalone"));
    })
    .await;
}
