use super::*;
use alia_server::providers::{DynamicTool, ToolEntry, ToolResult};
use sea_orm::{DatabaseBackend, Statement};
use serde_json::Value;

#[path = "publication.rs"]
mod publication;

const PROBE: &str = "a_live_effect";

#[derive(Clone, Copy, PartialEq)]
enum Completion {
    Immediate,
    Delayed,
    Unknown,
}

struct Effect {
    calls: AtomicUsize,
    entered: Semaphore,
    release: Semaphore,
}

async fn register(state: &AppState, owner: Uuid, completion: Completion) -> Arc<Effect> {
    let effect = Arc::new(Effect {
        calls: AtomicUsize::new(0),
        entered: Semaphore::new(0),
        release: Semaphore::new(usize::from(completion == Completion::Immediate)),
    });
    let probe = effect.clone();
    let schema = json!({
        "type":"object",
        "properties":{"value":{"type":"integer"}},
        "required":["value"],
        "additionalProperties":false
    });
    let tool = DynamicTool::new(
        PROBE,
        "Count one synthetic effect",
        schema,
        move |context, args| {
            let effect = probe.clone();
            let user = context.user_id;
            Box::pin(async move {
                assert_eq!(user, owner);
                assert!(args == json!({"value":1}));
                effect.calls.fetch_add(1, Ordering::SeqCst);
                effect.entered.add_permits(1);
                bounded(effect.release.acquire()).await.unwrap().forget();
                anyhow::ensure!(
                    completion != Completion::Unknown,
                    "receipt lost after dispatch"
                );
                Ok(ToolResult {
                    call_id: String::new(),
                    success: true,
                    output: json!({"recorded":true}),
                    presentation: None,
                    display: None,
                })
            })
        },
    )
    .unwrap();
    let entry = ToolEntry::dynamic(tool, "builtin", "test-v1", false, None, json!({}))
        .unwrap()
        .for_user(owner);
    state
        .modules
        .tools
        .register_tool_executor("builtin", entry)
        .await
        .unwrap();
    effect
}

fn call(id: &str) -> Value {
    json!({"id":id,"name":PROBE,"args":{"value":1}})
}

async fn ledger(d: &DeviceLink) -> Vec<(Uuid, String)> {
    d.scene
        .f
        .db
        .query_all(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT effect_id,status FROM execution_effects WHERE user_id=$1 AND tool_name=$2",
            [d.scene.f.user.into(), PROBE.into()],
        ))
        .await
        .unwrap()
        .into_iter()
        .map(|row| {
            (
                row.try_get("", "effect_id").unwrap(),
                row.try_get("", "status").unwrap(),
            )
        })
        .collect()
}

async fn contexts(d: &DeviceLink) -> i64 {
    d.scene
        .f
        .db
        .query_one(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT COUNT(*) AS n FROM context_leases WHERE owner_id=$1",
            [d.scene.f.user.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "n")
        .unwrap()
}

#[tokio::test]
async fn p4_02_hold_then_stop_never_admits_a_waiting_tool() {
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        let probe = register(&rig.state, d.scene.f.user, Completion::Immediate).await;
        // Calibrate the identical signed route and executor first.
        let mut reference = first_turn(d, &rig.endpoint, 2).await;
        reference
            .send(json!({"toolCall":{"functionCalls":[call("reference")]}}))
            .await;
        let result = reference.next().await;
        let receipt = &result["toolResponse"]["functionResponses"][0];
        assert!(receipt["id"] == "reference" && receipt["response"].get("output").is_some());
        let answer = pcm(2500, 2400);
        reference.audio(&answer).await;
        reference.end().await;
        d.check_delivery(&answer).await;
        let before = ledger(d).await;
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].1, "succeeded");
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);

        let mut held = first_turn(d, &rig.endpoint, 3).await;
        reference.closed().await;
        d.action(Kind::Hold, 0).await;
        d.decision(OutputDecision::PauseRequested).await;
        // The socket accepted a complete, valid proposal during Hold.
        // The Host must neither execute nor reply before Stop retires it.
        held.send(json!({"toolCall":{"functionCalls":[call("held")]}}))
            .await;
        held.barrier(1).await;
        assert_eq!(ledger(d).await, before);
        d.action(Kind::Stop, 0).await;
        d.decision(OutputDecision::Cancelled).await;
        held.closed().await;
        rig.endpoint.no_reconnect().await;
        assert_eq!(ledger(d).await, before);
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 1);
        eprintln!(
            "P4-02 reference_effects=1 held_calls=1 held_effects=0 held_replies=0 retired_pushes=0"
        );
    }
    with_live(1, 4096, true, exercise).await;
}

#[tokio::test]
async fn p4_03_interleaved_call_deltas_close_the_whole_batch_without_effects() {
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        let probe = register(&rig.state, d.scene.f.user, Completion::Immediate).await;
        // These are unsupported call-level deltas inside one complete Live
        // message. Even the complete prefix must never reach the executor.
        let delta = |id: &str, more: bool| {
            json!({"id":id,"name":PROBE,"willContinue":more,
                "partialArgs":[{"jsonPath":"$.value","numberValue":1}]})
        };
        let interleaved = vec![
            call("prefix"),
            delta("left", true),
            delta("right", true),
            delta("left", false),
            delta("right", false),
        ];
        // Distinct IDs and otherwise valid arguments isolate rejection of
        // partial fields from duplicate-ID and missing-argument checks.
        let mut incomplete = delta("left", true);
        incomplete["args"] = json!({"value":1});
        let distinct = vec![call("prefix"), incomplete];
        for (marker, batch) in [(31, interleaved), (32, distinct)] {
            let mut peer = first_turn(d, &rig.endpoint, marker).await;
            peer.audio(&pcm(911, 2400)).await;
            peer.send(json!({"toolCall":{"functionCalls":batch}})).await;
            peer.closed().await;
            rig.endpoint.no_reconnect().await;
            assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
            assert!(ledger(d).await.is_empty());
            assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 0);
        }
        // Reuse the exact prefix on a newly admitted turn to calibrate the
        // signed device, executor and ledger after both rejected messages.
        let mut fresh = first_turn(d, &rig.endpoint, 33).await;
        fresh
            .send(json!({"toolCall":{"functionCalls":[call("prefix")]}}))
            .await;
        let result = fresh.next().await;
        let replies = result["toolResponse"]["functionResponses"]
            .as_array()
            .unwrap();
        assert_eq!(replies.len(), 1);
        assert!(replies[0]["id"] == "prefix" && replies[0]["response"].get("output").is_some());
        let answer = pcm(2300, 2400);
        fresh.audio(&answer).await;
        fresh.end().await;
        d.check_delivery(&answer).await;
        let effects = ledger(d).await;
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].1, "succeeded");
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        eprintln!(
            "P4-03 interleaved_deltas=4 rejected_batches=2 effects=0 ledger=0 fresh_effects=1"
        );
    }
    with_live(1, 4096, true, exercise).await;
}

#[tokio::test]
async fn p4_03_rejects_bad_batch_then_executes_once_on_new_turn_and_freezes() {
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        let probe = register(&rig.state, d.scene.f.user, Completion::Immediate).await;
        let mut peer = first_turn(d, &rig.endpoint, 1).await;
        peer.audio(&pcm(911, 2400)).await;
        // Split each argument object before its value. The second cut
        // already contains a complete valid first call but an open batch.
        let cuts = [
            r#"{"toolCall":{"functionCalls":[{"id":"prefix","name":"a_live_effect","args":{"value":"#,
            r#"1}},{"id":"bad","name":"a_live_effect","args":{"value":"#,
        ];
        for (index, part) in cuts.iter().enumerate() {
            peer.fragment(index as u8, part, false).await;
            assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
            assert!(ledger(d).await.is_empty());
        }
        peer.fragment(2, r#""invalid"}}]}}"#, true).await;
        let response = peer.next().await;
        let batch = response["toolResponse"]["functionResponses"]
            .as_array()
            .unwrap();
        assert_eq!(batch.len(), 2);
        for id in ["prefix", "bad"] {
            assert!(
                batch
                    .iter()
                    .any(|r| r["id"] == id && r["response"].get("error").is_some())
            );
        }
        assert!(ledger(d).await.is_empty());
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
        // A malformed proposal closes tool admission for this entire turn.
        peer.send(json!({"toolCall":{"functionCalls":[call("after_invalid")]}}))
            .await;
        peer.closed().await;
        assert_eq!(probe.calls.load(Ordering::SeqCst), 0);
        assert!(ledger(d).await.is_empty());
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 0);
        // A new device authorization creates a separate attempt, with its
        // own catalog and counters, on the same authenticated gRPC stream.
        let mut peer = first_turn(d, &rig.endpoint, 2).await;
        peer.audio(&pcm(1001, 2400)).await;
        peer.send(json!({"toolCall":{"functionCalls":[call("valid")]}}))
            .await;
        let response = peer.next().await;
        let result = &response["toolResponse"]["functionResponses"];
        assert_eq!(result.as_array().unwrap().len(), 1);
        assert!(result[0]["id"] == "valid" && result[0]["name"] == PROBE);
        assert!(result[0]["response"].get("output").is_some());
        let effects = ledger(d).await;
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].1, "succeeded");
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 0);
        let answer = pcm(2300, 2400);
        peer.audio(&answer).await;
        peer.end().await;
        d.check_delivery(&answer).await;
        let frozen = contexts(d).await;
        assert!(frozen > 0);
        peer.send(json!({"toolCall":{"functionCalls":[call("late")]}}))
            .await;
        peer.closed().await;
        assert_eq!(contexts(d).await, frozen);
        assert_eq!(ledger(d).await, effects);
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 1);
        eprintln!(
            "P4-03 partial_args=2 partial_effects=0 invalid_effects=0 valid_effects=1 replies=1 frozen_delta=0 late_effects=0"
        );
    }
    with_live(1, 4096, true, exercise).await;
}

async fn reconciled(d: &DeviceLink, effect: Uuid) -> bool {
    let row = d
        .scene
        .f
        .db
        .query_one(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT COALESCE(t.terminal='native_state_lost',false) AS reconciled
        FROM voice_todos t JOIN execution_effects e ON e.user_id=t.owner_id
          AND e.request_id=t.attempt AND e.invocation_key=t.admission_key
        WHERE t.owner_id=$1 AND t.live AND t.external_started AND e.effect_id=$2",
            [d.scene.f.user.into(), effect.into()],
        ))
        .await
        .unwrap()
        .expect("unresolved original admission");
    row.try_get("", "reconciled").unwrap()
}

#[tokio::test]
async fn p4_05_disconnected_effect_is_reconciled_by_original_identity_without_replay() {
    async fn exercise(mut rig: harness::Rig) {
        let d = &mut rig.devices[0];
        let probe = register(&rig.state, d.scene.f.user, Completion::Unknown).await;
        let mut peer = first_turn(d, &rig.endpoint, 10).await;
        peer.send(json!({"toolCall":{"functionCalls":[call("admitted")]}}))
            .await;
        signal(&probe.entered).await;
        let dispatched = ledger(d).await;
        assert_eq!(dispatched.len(), 1);
        assert_eq!(dispatched[0].1, "dispatched");
        drop(peer);
        probe.release.add_permits(1);
        let expected = vec![(dispatched[0].0, "unknown".to_owned())];
        eventually(|| async { ledger(d).await == expected }).await;
        rig.endpoint.no_reconnect().await;
        assert!(!reconciled(d, dispatched[0].0).await);
        let old = d.scene.scope.session_id;
        d.reopen().await;
        assert_ne!(d.scene.scope.session_id, old);
        assert!(reconciled(d, dispatched[0].0).await);
        rig.endpoint.no_reconnect().await;
        assert_eq!(ledger(d).await, expected);
        assert_eq!(d.scene.wire.pushes.load(Ordering::SeqCst), 0);
        let mut fresh = first_turn(d, &rig.endpoint, 20).await;
        let answer = pcm(2100, 2400);
        fresh.audio(&answer).await;
        fresh.end().await;
        d.check_delivery(&answer).await;
        assert_eq!(ledger(d).await, expected);
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        eprintln!("P4-05 sessions=2 dispatched=1 unknown=1 replays=0 pushes_before_new_input=0");
    }
    with_live(1, 4096, true, exercise).await;
}

#[tokio::test]
async fn p4_06_privacy_change_while_effect_is_dispatched_blocks_only_its_receipt() {
    async fn exercise(mut rig: harness::Rig) {
        let (a, b) = rig.devices.split_at_mut(1);
        let (a, b) = (&mut a[0], &mut b[0]);
        let probe = register(&rig.state, a.scene.f.user, Completion::Delayed).await;
        let mut owner = first_turn(a, &rig.endpoint, 19).await;
        let mut other = first_turn(b, &rig.endpoint, 4).await;
        owner
            .send(json!({"toolCall":{"functionCalls":[call("pending")]}}))
            .await;
        signal(&probe.entered).await;
        let dispatched = ledger(a).await;
        assert_eq!(dispatched.len(), 1);
        assert_eq!(dispatched[0].1, "dispatched");
        let revision = rig
            .state
            .db
            .execute(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "UPDATE memory_privacy_state SET privacy_epoch=privacy_epoch+1 WHERE user_id=$1",
                [a.scene.f.user.into()],
            ))
            .await
            .unwrap();
        assert_eq!(revision.rows_affected(), 1);
        probe.release.add_permits(1);
        owner.closed().await;
        let answer = pcm(2300, 2400);
        other.audio(&answer).await;
        other.end().await;
        b.check_delivery(&answer).await;
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);
        assert_eq!(a.scene.wire.pushes.load(Ordering::SeqCst), 0);
        assert_eq!(b.scene.wire.pushes.load(Ordering::SeqCst), 1);
        assert!(ledger(b).await.is_empty());
        let facts = ledger(a).await;
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].0, dispatched[0].0);
        rig.endpoint.no_reconnect().await;
        eprintln!("P4-06 dispatched=1 revoked_receipts=0 revoked_pushes=0 unaffected_pushes=1");
    }
    with_live(2, 4096, true, exercise).await;
}
