//! Kill only a child copy of this test binary, after the real actor has
//! parked its dependencies. The parent owns the disposable schema throughout.
use super::*;
use crate::deployment::DeploymentManager;
use crate::modules::execution::{
    repository::ExecutionRepository,
    types::{
        Approval, ApprovalKind, ClaimRequest, Completion, EffectKey, EffectStatus, ExecutionError,
        NewEffect,
    },
};
use crate::providers::llm::LlmService;
use sea_orm::{DatabaseBackend, Statement};
use std::{io::Write, process::Stdio};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::time::timeout;

const CHILD_SCHEMA: &str = "ALIA_TEST_VOICE_CHILD_SCHEMA";
const OWNER: Uuid = Uuid::from_u128(7);
const LIMIT: Duration = Duration::from_secs(5);

async fn connect(db: &DatabaseConnection) -> Harness {
    let stop = CancellationToken::new();
    let delivery = DeliveryService::new(DeliveryRepository::new(db.clone()), &stop);
    delivery.start().await.unwrap();
    let channel = Arc::new(AuthChannel {
        conversational: true,
        deployment: Some(Arc::new(DeploymentManager::injected(Arc::new(
            LlmService::test_text("restart", |_| async { panic!("no model replay allowed") }),
        )))),
        ..Default::default()
    });
    Harness::with_channel(channel, stop, delivery, AUTH_RECHECK, None, false).await
}

async fn idle(h: &mut Harness, waiting: usize) {
    let check = timeout(LIMIT, h.receipt_checks.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(check, (waiting, 0));
    timeout(LIMIT, async {
        while h.delivery.active_voice_outputs() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("parked output retained its supervisor slot");
    assert!(matches!(
        h.input.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
}

async fn park(h: &mut Harness, key: &str, waiting: usize) -> Uuid {
    h.speech().await;
    h.call().await.answer_text(TurnState::Complete, "查询车票");
    assert!(evidence_payload(&h.event().await).response_enqueued);
    let input = timeout(LIMIT, h.input.recv()).await.unwrap().unwrap();
    let producer = &input.output.as_ref().unwrap().producer;
    assert_eq!(h.delivery.active_voice_outputs(), 1);
    let generation = input.deployment.as_ref().unwrap().conversation.generation;
    let usage = serde_json::json!([
        {"request_bytes": 128, "cost_usd": 0.125, "proposed_tools": 1},
        {"request_bytes": 8, "cost_usd": null, "proposed_tools": 0}
    ]);
    assert!(
        producer
            .record_turn_usage(Uuid::new_v4(), usage.clone())
            .await
            .is_err()
    );
    producer.record_turn_usage(generation, usage).await.unwrap();
    producer.claim_tool_admission(key).await.unwrap();
    let repository = ExecutionRepository::new(h.delivery.dialogue_db().clone());
    let effect = repository
        .propose(NewEffect {
            key: EffectKey {
                user_id: OWNER,
                request_id: input.request_id,
                invocation_key: key.into(),
            },
            context_id: None,
            model_call_id: "fixture-call".into(),
            source_received_at: input.source_received_at,
            source_event_id: None,
            source_privacy_epoch: Some(input.source_privacy_epoch),
            source: "integration_test".into(),
            conversation_id: None,
            channel_id: Some(input.channel_id.clone()),
            tool_name: "test.ticket".into(),
            arguments: serde_json::json!({}),
            tool_digest: "a".repeat(64),
            policy_digest: "b".repeat(64),
            requires_confirmation: false,
            required_role: None,
        })
        .await
        .unwrap();
    repository
        .approve(
            OWNER,
            effect.effect_id,
            Approval {
                actor_id: OWNER,
                kind: ApprovalKind::Automatic,
                expected_intent_digest: effect.intent_digest,
            },
        )
        .await
        .unwrap();
    let claim = repository
        .claim(ClaimRequest {
            effect_id: effect.effect_id,
            worker_id: Uuid::new_v4(),
            expected_tool_digest: effect.tool_digest,
            expected_policy_digest: effect.policy_digest,
            execution_timeout: Duration::from_secs(60),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.effect.status, EffectStatus::Dispatched);
    drop(input);
    idle(h, waiting).await;
    claim.claim_id
}

async fn install_tool(db: &DatabaseConnection) {
    db.execute_unprepared(
        "INSERT INTO tools(name,description,parameters,source,require_confirmation,enabled)
        VALUES('test.ticket','fixture','{}','integration_test',false,true)",
    )
    .await
    .unwrap();
}

async fn child(schema: String) {
    let id = Uuid::parse_str(schema.strip_prefix("voice_actor_").unwrap()).unwrap();
    assert_eq!(schema, format!("voice_actor_{}", id.simple()));
    let db =
        TestDatabase::connect_schema(std::env::var("ALIA_TEST_DATABASE_URL").unwrap(), &schema)
            .await;
    install_tool(&db).await;
    let mut h = connect(&db).await;
    park(&mut h, "expired", 1).await;
    park(&mut h, "unknown", 2).await;
    park(&mut h, "current", 3).await;
    // One admitted but unstarted turn can no longer use its exact generation
    // after a process restart, even when the replacement model has the same name.
    let mut queued = VoiceTask::new("fixture".into(), std::time::SystemTime::now());
    queued.deployment = h.channel.deployment.as_ref().map(|d| d.snapshot().unwrap());
    journal::save(&db, OWNER, "device", 7, 11, false, std::iter::once(&queued))
        .await
        .unwrap();
    println!("\nPARKED {schema}");
    std::io::stdout().flush().unwrap();
    tokio::time::sleep(Duration::from_secs(15)).await;
    panic!("parent never stopped parked child");
}

async fn stop_before_playback(h: &mut Harness) {
    h.speech().await;
    h.call().await.answer_text(TurnState::Wait, "不用说了");
    let event = h.event().await;
    assert_eq!(
        evidence_payload(&event).output_decision(),
        voice::OutputDecision::Cancelled
    );
    assert!(matches!(
        h.input.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    assert_eq!(h.delivery.active_voice_outputs(), 0);
}

async fn check_withdrawal(db: &DatabaseConnection) {
    install_tool(db).await;
    let mut h = connect(db).await;
    let repository = ExecutionRepository::new(db.clone());
    let finish = async |id| {
        let result = repository
            .complete(
                id,
                Completion::Succeeded {
                    receipt: serde_json::json!({}),
                },
            )
            .await
            .unwrap();
        assert_eq!(result.status, EffectStatus::Succeeded);
    };
    // A stop while parked revokes presentation without losing the late fact.
    let stopped = park(&mut h, "stopped", 1).await;
    stop_before_playback(&mut h).await;
    finish(stopped).await;
    // The result arrives while disconnected. The initial ledger read after
    // LISTEN claims it, then speech cancels before any playback is admitted.
    let queued = park(&mut h, "queued", 1).await;
    let delivery = h.delivery.clone();
    h.finish().await;
    delivery.shutdown().await.unwrap();
    finish(queued).await;
    let mut h = connect(db).await;
    assert_eq!(
        timeout(LIMIT, h.receipt_checks.recv()).await.unwrap(),
        Some((0, 1))
    );
    stop_before_playback(&mut h).await;
    let cancelled = row(
        db,
        "SELECT count(*) AS n FROM voice_todos
        WHERE terminal='cancelled' AND attempt_count=1",
    )
    .await;
    assert_eq!(cancelled.try_get::<i64>("", "n").unwrap(), 2);
    // Leave the fake transport connected at its original epochs. The ledger
    // must reject disclosure when the database authority changed independently.
    let revoked = park(&mut h, "revoked", 1).await;
    db.execute_unprepared("UPDATE relationship_authority SET relationship_epoch=12")
        .await
        .unwrap();
    finish(revoked).await;
    idle(&mut h, 0).await;
    let facts = row(
        db,
        "SELECT count(*) AS n FROM execution_events WHERE event_type='succeeded'",
    )
    .await;
    assert_eq!(facts.try_get::<i64>("", "n").unwrap(), 3);
    let delivery = h.delivery.clone();
    h.finish().await;
    delivery.shutdown().await.unwrap();
    let recovered = journal::recover(db, OWNER, "device", 7, 12, None)
        .await
        .unwrap();
    assert!(recovered.pending.is_empty() && recovered.watching.is_empty());
    println!(
        "P1-03 stop_parked=1 stop_after_claim=1 relationship_revoked=1 recorded=3 extra_outputs=0"
    );
}

#[tokio::test]
async fn p1_03_stop_and_revoke_across_receipt_claim() {
    let database = TestDatabase::new().await;
    let result = AssertUnwindSafe(check_withdrawal(&database.db))
        .catch_unwind()
        .await;
    database.cleanup().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

async fn crash_parked_child(schema: &str) {
    let module = module_path!().split_once("::").unwrap().1;
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("{module}::p1_03_abnormal_exit_and_receipt_recovery"),
            "--nocapture",
        ])
        .env_clear()
        .env(
            "ALIA_TEST_DATABASE_URL",
            std::env::var_os("ALIA_TEST_DATABASE_URL").unwrap(),
        )
        .env(CHILD_SCHEMA, schema)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = format!("PARKED {schema}");
    timeout(Duration::from_secs(30), async {
        loop {
            let line = lines
                .next_line()
                .await
                .unwrap()
                .expect("child exited before parking");
            if line == ready {
                break;
            }
        }
    })
    .await
    .expect("child did not park its dependencies");
    child.kill().await.unwrap();
    let status = child.wait().await.unwrap();
    assert!(!status.success());
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }
}

async fn row(db: &DatabaseConnection, query: &str) -> sea_orm::QueryResult {
    db.query_one(Statement::from_string(DatabaseBackend::Postgres, query))
        .await
        .unwrap()
        .unwrap()
}

async fn recover(db: &DatabaseConnection) {
    let claims = db.query_all(Statement::from_string(DatabaseBackend::Postgres,
        "SELECT t.id,t.model_generation,t.received,t.deadline_at,e.claim_id,e.invocation_key
         FROM voice_todos t JOIN execution_effects e ON e.request_id=t.lookup_attempt AND e.user_id=t.owner_id
         WHERE t.attempt_count=1 AND t.attempt IS NULL AND NOT t.receipt_claimed AND t.terminal IS NULL
         AND t.admission_key=e.invocation_key AND e.status='dispatched'"))
        .await.unwrap().into_iter().map(|r| (r.try_get::<String>("","invocation_key").unwrap(),r))
        .collect::<HashMap<_,_>>();
    assert_eq!(claims.len(), 3);
    let claim = |key: &str| claims[key].try_get::<Uuid>("", "claim_id").unwrap();
    let original = &claims["current"];
    let id: Uuid = original.try_get("", "id").unwrap();
    let generation: Uuid = original.try_get("", "model_generation").unwrap();
    let deadline: chrono::DateTime<chrono::Utc> = original.try_get("", "deadline_at").unwrap();
    // Expire just one dependency at its own clock boundary while offline.
    let mut stale = std::collections::HashSet::from([claims["expired"].try_get("", "id").unwrap()]);
    let mut pending = Default::default();
    journal::queue_final_receipts(
        db,
        &mut stale,
        &mut pending,
        claims["expired"].try_get("", "deadline_at").unwrap(),
    )
    .await
    .unwrap();
    assert!(stale.is_empty() && pending.is_empty());
    let mut h = connect(db).await;
    idle(&mut h, 2).await;
    let replacement = h.channel.deployment.as_ref().unwrap().snapshot().unwrap();
    assert_ne!(replacement.conversation.generation, generation);
    let lost = row(db, "SELECT count(*) AS n FROM voice_todos WHERE terminal='native_state_lost' AND attempt_count=0").await;
    assert_eq!(lost.try_get::<i64>("", "n").unwrap(), 1);
    h.silence().await;
    h.capture_barrier(271).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5)).await;
    tokio::time::resume();
    h.capture_barrier(272).await;
    assert!(matches!(
        h.receipt_checks.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    assert!(matches!(
        h.input.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    assert_eq!(h.delivery.active_voice_outputs(), 0);
    let repository = ExecutionRepository::new(db.clone());
    let gate = tokio::sync::Barrier::new(5);
    let send = async |id, outcome| {
        gate.wait().await;
        repository.complete(id, outcome).await
    };
    let success = || Completion::Succeeded {
        receipt: serde_json::json!({}),
    };
    let (one, duplicate, expired, unrelated, unknown) = tokio::join!(
        send(claim("current"), success()),
        send(claim("current"), success()),
        send(claim("expired"), success()),
        send(Uuid::new_v4(), success()),
        send(
            claim("unknown"),
            Completion::Unknown {
                reason: "ack lost".into()
            }
        ),
    );
    assert_eq!(one.unwrap().effect_id, duplicate.unwrap().effect_id);
    assert_eq!(expired.unwrap().status, EffectStatus::Succeeded);
    assert!(matches!(unrelated, Err(ExecutionError::NotFound)));
    assert_eq!(unknown.unwrap().status, EffectStatus::Unknown);
    assert_eq!(
        timeout(LIMIT, h.receipt_checks.recv()).await.unwrap(),
        Some((1, 1))
    );
    let resumed = timeout(LIMIT, h.input.recv()).await.unwrap().unwrap();
    let producer = &resumed.output.as_ref().unwrap().producer;
    assert_eq!(producer.dialogue_task, Some((id, 1)));
    assert_eq!(producer.dialogue_attempt, 2);
    assert_eq!(
        resumed.source_received_at,
        original
            .try_get::<chrono::DateTime<chrono::Utc>>("", "received")
            .unwrap()
    );
    assert_eq!(
        (
            producer.prior_steps,
            producer.prior_tool_calls,
            producer.prior_bytes,
            producer.prior_cost_usd
        ),
        (2, 1, 136, 0.125)
    );
    assert!(
        producer
            .dialogue_notice
            .as_deref()
            .unwrap()
            .contains("成功")
    );
    assert!(producer.claim_tool_admission("retry").await.is_err());
    assert!(
        producer
            .record_turn_usage(replacement.conversation.generation, serde_json::json!([{}]))
            .await
            .is_err()
    );
    assert_eq!(h.delivery.active_voice_outputs(), 1);
    let claimed = row(
        db,
        "SELECT model_generation,deadline_at,
         attempt_usage->lookup_attempt::text->>'generation' AS billed_generation,
         (SELECT count(*) FROM jsonb_array_elements(attempt_usage->lookup_attempt::text->'steps') step
            WHERE step->'cost_usd'='null'::jsonb) AS unknown_costs
         FROM voice_todos WHERE receipt_claimed AND attempt_count=2",
    )
    .await;
    assert_eq!(
        claimed.try_get::<Uuid>("", "model_generation").unwrap(),
        generation
    );
    assert_eq!(
        claimed.try_get::<String>("", "billed_generation").unwrap(),
        generation.to_string()
    );
    assert_eq!(claimed.try_get::<i64>("", "unknown_costs").unwrap(), 1);
    assert_eq!(
        claimed
            .try_get::<chrono::DateTime<chrono::Utc>>("", "deadline_at")
            .unwrap(),
        deadline
    );
    drop(resumed);
    timeout(LIMIT, async {
        while h.delivery.active_voice_outputs() != 0
            || row(
                db,
                "SELECT count(*) AS n FROM voice_todos WHERE receipt_claimed",
            )
            .await
            .try_get::<i64>("", "n")
            .unwrap()
                != 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("receipt did not retire");
    h.capture_barrier(273).await;
    assert!(matches!(
        h.input.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    let totals = row(db, "SELECT
        (SELECT count(*) FROM execution_events WHERE event_type='dispatched') AS dispatched,
        (SELECT count(*) FROM execution_events WHERE event_type='succeeded') AS confirmed,
        (SELECT count(*) FROM execution_outbox) AS retries,
        (SELECT count(*) FROM voice_todos WHERE terminal='expired' AND attempt_count=1) AS expired,
        (SELECT count(*) FROM voice_todos WHERE terminal IS NULL AND attempt_count=1 AND admission_key='unknown' AND NOT receipt_claimed) AS unresolved").await;
    for (name, expected) in [
        ("dispatched", 3),
        ("confirmed", 2),
        ("retries", 0),
        ("expired", 1),
        ("unresolved", 1),
    ] {
        assert_eq!(totals.try_get::<i64>("", name).unwrap(), expected, "{name}");
    }
    let delivery = h.delivery.clone();
    h.finish().await;
    delivery.shutdown().await.unwrap();
    let recovered = journal::recover(db, OWNER, "device", 7, 11, Some(replacement))
        .await
        .unwrap();
    assert!(recovered.pending.is_empty());
    assert_eq!(
        recovered.watching,
        std::collections::HashSet::from([claims["unknown"].try_get("", "id").unwrap()])
    );
    println!(
        "P1-03 process_abnormal_exit=1 parked=3 callbacks=5 receipt_claims=1 idle_5s_checks=0 output_slots=1,0,1,0 attempts=2 prior_steps=2 prior_calls=1 bytes=136 known_usd=0.125 unknown_costs=1 dispatches=3 requeues=0 native_state_lost=1"
    );
}

#[tokio::test]
async fn p1_03_abnormal_exit_and_receipt_recovery() {
    if let Ok(schema) = std::env::var(CHILD_SCHEMA) {
        return child(schema).await;
    }
    let database = TestDatabase::new().await;
    let result = AssertUnwindSafe(async {
        crash_parked_child(&database.schema).await;
        recover(&database.db).await;
    })
    .catch_unwind()
    .await;
    database.cleanup().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}
