//! Real upload reservations at the four aggregate limits. Bulk storage is
//! pre-filled by copying verified, compressible fixture objects inside PostgreSQL.
use super::media::count;
use super::*;
use sea_orm::{DatabaseBackend::Postgres, Statement};

const HELD: &str = "SELECT count(*) FROM media_reservations";
const FILES: &str = "SELECT count(*) FROM web_media";
const BYTES: &str = "SELECT COALESCE(sum(octet_length(bytes)),0) FROM web_media";
const MIB: usize = 1024 * 1024;

async fn copies(db: &DatabaseConnection, part: &Value, n: i32) {
    let id: Uuid = serde_json::from_value(part["media_id"].clone()).unwrap();
    let inserted = db
        .execute(Statement::from_sql_and_values(
            Postgres,
            "INSERT INTO web_media(media_id,owner_id,session_id,privacy_epoch,relationship_epoch,
                deployment,preview_only,allow_history,mime_type,metadata,digest,bytes)
             SELECT gen_random_uuid(),owner_id,session_id,privacy_epoch,relationship_epoch,
                deployment,preview_only,allow_history,mime_type,metadata,digest,bytes
             FROM active_web_media CROSS JOIN generate_series(1,$2::integer) WHERE media_id=$1",
            [id.into(), n.into()],
        ))
        .await
        .unwrap();
    assert_eq!(inserted.rows_affected(), n as u64);
}

async fn reclaim(db: &DatabaseConnection) {
    assert_eq!(count(db, HELD).await, 0);
    db.execute_unprepared("UPDATE web_media SET expires_at=clock_timestamp()-interval '1 second'")
        .await
        .unwrap();
    for _ in 0..2 {
        alia_server::media::reclaim_expired(db).await.unwrap();
        for metric in [HELD, FILES, BYTES] {
            assert_eq!(count(db, metric).await, 0);
        }
    }
}

fn silence(size: usize) -> Vec<u8> {
    let mut wav = samples()[2].1.clone();
    wav.resize(size, 0);
    wav[4..8].copy_from_slice(&((size - 8) as u32).to_le_bytes());
    wav[24..28].copy_from_slice(&48000_u32.to_le_bytes());
    wav[28..32].copy_from_slice(&96000_u32.to_le_bytes());
    wav[40..44].copy_from_slice(&((size - 44) as u32).to_le_bytes());
    wav
}

#[tokio::test]
async fn p2_04_upload_quota_exact_limits_one_over_and_double_cleanup() {
    with_fixture(check_quota).await;
}

async fn check_quota(mut f: Fixture) {
    let (url, probe, peer) = endpoint().await;
    configure_native(&mut f, &url);
    let runtime = f.builder().build().await.unwrap();
    let state = runtime.state().clone();
    let api = format!("http://{}/api/v1", runtime.http_addr());
    let stop = state.cancel_token.clone();
    let _guard = stop.clone().drop_guard();
    let job = tokio::spawn(runtime.run());
    let client = client();
    let db = &state.db;
    let mut threads = Vec::new();
    for _ in 0..11 {
        let (owner, token) = delivery::account(&state, "user").await;
        let id = state
            .modules
            .conversation
            .create_session("web", &owner.to_string())
            .await
            .unwrap();
        threads.push((token, format!("{api}/conversations/{id}/messages")));
    }

    // Each stream has a different owner, so only the global limit can block #9.
    let gate = Arc::new(Semaphore::new(0));
    let mut pending = Vec::new();
    let audio = samples()[2].1.clone();
    for (token, url) in &threads[..8] {
        let release = gate.clone();
        let bytes = audio.clone();
        let body = reqwest::Body::wrap_stream(async_stream::stream! {
            yield Ok::<_,std::io::Error>(bytes[..16].to_vec());
            release.acquire().await.unwrap().forget();
            yield Ok(bytes[16..].to_vec());
        });
        pending.push(tokio::spawn(
            upload_request(&client, token, url, "audio/wav", &[])
                .header("Content-Length", audio.len().to_string())
                .body(body)
                .send(),
        ));
    }
    tokio::time::timeout(Duration::from_secs(4), async {
        while count(db, HELD).await != 8 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("eight upload reservations must coexist");
    let (token, url) = &threads[8];
    let extra_byte = [PDF, b"\n"].concat();
    let pdf = |bytes: &[u8]| upload_request(&client, token, url, "application/pdf", bytes);
    response(pdf(&extra_byte), 429).await;
    assert_eq!(count(db, HELD).await, 8);
    assert_eq!(
        count(db, "SELECT sum(size) FROM media_reservations").await,
        8 * audio.len() as i64
    );
    assert_eq!(count(db, FILES).await, 0);
    gate.add_permits(8);
    for task in pending {
        assert_eq!(task.await.unwrap().unwrap().status(), 201);
    }
    assert_eq!(count(db, HELD).await, 0);
    assert_eq!(count(db, FILES).await, 8);

    // This valid, one-byte-longer PDF is also the overflow probe for both byte limits.
    let first = upload(&client, token, url, "application/pdf", &extra_byte).await;
    copies(db, &first, 62).await;
    let last = upload(&client, token, url, "application/pdf", PDF).await;
    response(pdf(PDF), 429).await;
    assert_eq!(count(db, FILES).await, 8 + 64);
    assert_eq!(
        count(
            db,
            "SELECT max(n) FROM (SELECT count(*) AS n FROM web_media GROUP BY owner_id) owners"
        )
        .await,
        64
    );
    assert_eq!(count(db, HELD).await, 0);
    response(
        client.post(url).bearer_auth(token).json(&json!({
            "request_id": Uuid::new_v4(), "parts": [last]
        })),
        200,
    )
    .await;
    assert_eq!(probe.0.lock().unwrap().len(), 1);
    reclaim(db).await;

    // Owners 1–10 each fill 24 MiB. Owner 11 can still store 8 MiB personally
    // when global storage reaches 256 MiB, isolating the two rejection paths.
    let whole = silence(2 * MIB);
    let partial = silence(2 * MIB - PDF.len());
    for (i, (token, url)) in threads.iter().enumerate() {
        let file = upload(&client, token, url, "audio/wav", &whole).await;
        let total = match i {
            0 => 24 * MIB,
            10 => 256 * MIB,
            _ => {
                copies(db, &file, 11).await;
                continue;
            }
        };
        copies(db, &file, if i == 0 { 10 } else { 6 }).await;
        upload(&client, token, url, "audio/wav", &partial).await;
        let before = (total - PDF.len()) as i64;
        assert_eq!(count(db, BYTES).await, before);
        response(
            upload_request(&client, token, url, "application/pdf", &extra_byte),
            429,
        )
        .await;
        assert_eq!(count(db, HELD).await, 0);
        assert_eq!(count(db, BYTES).await, before);
        upload(&client, token, url, "application/pdf", PDF).await;
        assert_eq!(count(db, BYTES).await, total as i64);
    }
    assert_eq!(count(db, FILES).await, 13 + 9 * 12 + 9);
    reclaim(db).await;
    assert_eq!(probe.0.lock().unwrap().len(), 1);
    stop.cancel();
    job.await.unwrap().unwrap();
    peer.abort();
}
