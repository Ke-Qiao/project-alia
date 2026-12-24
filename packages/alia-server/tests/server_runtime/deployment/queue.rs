//! Hold all four interaction workers at the real Gemini HTTP boundary. Observe
//! the bounded Web queue before changing the two waiting uploads' grants.
use super::*;
use sea_orm::{DatabaseBackend::Postgres, Statement};

#[tokio::test]
async fn p2_03_queued_expiry_and_revocation_prevent_generation_and_retry() {
    with_fixture(check_queue).await;
}

async fn check_queue(mut f: Fixture) {
    const WORKERS: usize = 4;
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    configure_native(&mut f, &format!("http://{}", socket.local_addr().unwrap()));
    let probe = Probe::default();
    let entered = Arc::new(Semaphore::new(0));
    let release = Arc::new(Semaphore::new(0));
    let app = Router::new().fallback(post({
        let (probe, entered, release) = (probe.clone(), entered.clone(), release.clone());
        move |uri: Uri, body: Json<Value>| async move {
            let result = receive(State(probe.clone()), uri, body).await;
            entered.add_permits(1);
            signalled(&release).await;
            result
        }
    }));
    let peer = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let runtime = f.builder().build().await.unwrap();
    let state = runtime.state().clone();
    let base = format!("http://{}/api/v1/conversations", runtime.http_addr());
    let stop = state.cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let server = tokio::spawn(runtime.run());
    let client = client();
    let png = STANDARD.decode(PNG).unwrap();
    let thread = async |token: &str| {
        let chat = response(client.post(&base).bearer_auth(token).json(&json!({})), 201).await;
        format!("{base}/{}/messages", chat["id"].as_str().unwrap())
    };
    let request = async |token: &str, url: &str| {
        let part = upload(&client, token, url, "image/png", &png).await;
        json!({"request_id": Uuid::new_v4(), "parts": [part]})
    };
    let (_, owner) = delivery::account(&state, "user").await;
    let url = thread(&owner).await;
    let expires = request(&owner, &url).await;
    let revoked = request(&owner, &url).await;
    let send = |body: &Value| client.post(&url).bearer_auth(&owner).json(body);

    let mut active = Vec::new();
    for _ in 0..WORKERS {
        let (_, token) = delivery::account(&state, "user").await;
        let messages = thread(&token).await;
        let body = request(&token, &messages).await;
        active.push(tokio::spawn(
            client.post(messages).bearer_auth(token).json(&body).send(),
        ));
    }
    for _ in 0..WORKERS {
        signalled(&entered).await;
    }
    {
        let calls = probe.0.lock().unwrap();
        assert_eq!(calls.len(), WORKERS);
        for (path, body) in calls.iter() {
            assert!(path.ends_with("/models/original:generateContent"));
            let data = &body["contents"][0]["parts"][0]["inlineData"];
            assert_eq!(data["mimeType"], "image/png");
            assert!(data["data"] == PNG);
        }
    }
    let capacity = state.web_input.max_capacity();
    assert_eq!(state.web_input.capacity(), capacity);
    let waiting = [
        tokio::spawn(send(&expires).send()),
        tokio::spawn(send(&revoked).send()),
    ];
    tokio::time::timeout(Duration::from_secs(4), async {
        while state.web_input.capacity() != capacity - waiting.len() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("both media turns must be queued");

    let expired_id: Uuid = serde_json::from_value(expires["parts"][0]["media_id"].clone()).unwrap();
    let changed = state.db.execute(Statement::from_sql_and_values(Postgres,
            "UPDATE web_media SET expires_at=clock_timestamp()-interval '1 second' WHERE media_id=$1",
            [expired_id.into()])).await.unwrap();
    assert_eq!(changed.rows_affected(), 1);
    let preview = |body: &Value| {
        format!(
            "{}/media/{}",
            url.strip_suffix("/messages").unwrap(),
            body["parts"][0]["media_id"].as_str().unwrap()
        )
    };
    assert_eq!(
        client
            .delete(preview(&revoked))
            .bearer_auth(&owner)
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(state.web_input.capacity(), capacity - waiting.len());
    release.add_permits(WORKERS + waiting.len());
    for sent in active {
        assert_eq!(sent.await.unwrap().unwrap().status(), 200);
    }
    for sent in waiting {
        assert_eq!(sent.await.unwrap().unwrap().status(), 503);
    }
    for body in [&expires, &revoked] {
        response(client.get(preview(body)).bearer_auth(&owner), 403).await;
        response(send(body), 403).await;
    }
    let history = response(client.get(&url).bearer_auth(&owner), 200).await;
    assert!(
        history.as_array().unwrap().is_empty(),
        "denied turns left a source"
    );
    assert_eq!(probe.0.lock().unwrap().len(), WORKERS);
    stop.cancel();
    server.await.unwrap().unwrap();
    peer.abort();
}
