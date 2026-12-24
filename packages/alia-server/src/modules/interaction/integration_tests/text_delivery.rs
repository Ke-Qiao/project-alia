use super::*;
use crate::modules::delivery::types::{
    DeliveryMedium, DeliveryStatus, ResponseRecord, ResponseStatus,
};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

async fn respond(f: &Fixture) -> chrono::DateTime<chrono::Utc> {
    let received = chrono::DateTime::from_timestamp_micros(chrono::Utc::now().timestamp_micros())
        .unwrap()
        - chrono::Duration::seconds(30);
    process_event(
        ChannelEvent::TextMessage {
            channel_id: "test".into(),
            user_id: Uuid::from_u128(42).to_string(),
            text: "Say a reply".into(),
            source_received_at: received,
            source_privacy_epoch: 41,
            source_relationship_epoch: 0,
        },
        Some(f.modules.deployment.snapshot().unwrap()),
        &f.modules,
        &f.channels,
        &f.sensors,
        &EventBus::new(32),
        CancellationToken::new(),
        false,
        &f.policy.conversation,
        &f.policy.tools,
        &f.policy.cache,
        &f.policy.cache_policy,
        &f.policy.memory,
    )
    .await
    .unwrap();
    received
}
async fn configure(f: &mut Fixture, stream: bool, broken: bool, large: bool) {
    let model = Arc::new(if stream {
        LlmService::test_stream("text-model-test", move |_| async move {
            let mut chunks = if large {
                vec![Ok("你".repeat(4000))]
            } else {
                vec![Ok("流式".into()), Ok("回答。".into())]
            };
            if broken {
                chunks.push(Err(anyhow::anyhow!("injected model stream disconnected")));
            }
            Ok(Box::pin(futures::stream::iter(chunks)) as TextStream)
        })
    } else {
        LlmService::test_text("text-model-test", |_| async {
            Ok("完整回答。".into())
        })
    });
    let modules = Arc::get_mut(&mut f.modules).unwrap();
    modules.deployment = injected(model);
    f.output = Arc::new(OutputChannel {
        owner: Some(Uuid::from_u128(42)),
        streaming: stream,
        ..Default::default()
    });
    f.channels = Arc::new(ChannelRegistry::new());
    f.channels.register(f.output.clone()).await.unwrap();
}
async fn response(f: &Fixture) -> ResponseRecord {
    let db = f.conversation.db.as_ref().unwrap();
    let id: Uuid = db
        .query_one(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT response_id FROM delivery_responses".to_owned(),
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "response_id")
        .unwrap();
    f.modules
        .delivery
        .get_response(Uuid::from_u128(42), id)
        .await
        .unwrap()
}

#[tokio::test]
async fn buffered_and_streamed_text_each_commit_one_response_and_source_epoch() {
    for streaming in [false, true] {
        with_linked_fixture(move |mut f| async move {
            configure(&mut f, streaming, false, false).await;
            let received = respond(&f).await;
            let r = response(&f).await;
            assert_eq!(r.status, ResponseStatus::Committed);
            assert_eq!(r.source_privacy_epoch, Some(41));
            assert!(r.source_event_id.is_some());
            assert_eq!(r.source_received_at, received);
            {
                let events = f.conversation.events.lock().unwrap();
                let mut steps = events.iter().filter(|e| e.event_type == "model_step");
                let step = steps.next().unwrap();
                assert!(steps.next().is_none());
                assert_eq!(step.turn_id, r.key.request_id);
                assert_eq!(
                    step.payload["mode"],
                    if streaming { "text_stream" } else { "text" }
                );
                assert_eq!(step.payload["terminal"], "completed");
                assert_eq!(step.payload["declared_tools"], 0);
                let committed = events
                    .iter()
                    .find(|e| e.event_type == "memory_capture")
                    .unwrap();
                assert_eq!(committed.turn_id, r.key.request_id);
                assert_eq!(committed.payload["response_id"], r.response_id.to_string());
            }
            let deliveries = f
                .modules
                .delivery
                .list_deliveries(Uuid::from_u128(42), r.response_id)
                .await
                .unwrap();
            assert_eq!(deliveries.len(), 1);
            let d = &deliveries[0];
            assert_eq!(d.media_kind, DeliveryMedium::Text);
            assert_eq!(
                d.status,
                DeliveryStatus::Unknown,
                "memory-only fixture must not invent native write evidence"
            );
            assert!(d.identity.is_none());
            assert!(d.text.as_ref().unwrap().end_offered);
            let text = d.text.as_ref().unwrap();
            assert!(text.identity.is_some());
            assert!(text.progress.as_ref().unwrap().end_accepted);
            assert!(text.progress.as_ref().unwrap().written_utf8_bytes.is_none());
            let chunks = f
                .modules
                .delivery
                .text_chunks(Uuid::from_u128(42), d.delivery_id, None, 256)
                .await
                .unwrap();
            let full = chunks
                .iter()
                .map(|chunk| chunk.text.as_str())
                .collect::<String>();
            assert_eq!(r.final_content, Some(serde_json::json!({"text":full})));
            assert_eq!(
                f.conversation
                    .persisted_history()
                    .await
                    .iter()
                    .filter(|message| message.role == "assistant")
                    .count(),
                1
            );
            if !streaming {
                assert_eq!(
                    *f.output.texts.lock().unwrap(),
                    vec!["完整回答。".to_string()]
                );
            }
        })
        .await;
    }
}

#[tokio::test]
async fn failed_model_step_audit_keeps_committed_text_and_unknown_delivery() {
    use crate::modules::interaction::conversation::ConversationService;

    with_linked_fixture(|mut f| async move {
        configure(&mut f, false, false, false).await;
        let db = f.conversation.db.as_ref().unwrap();
        Arc::get_mut(&mut f.modules).unwrap().conversation =
            Arc::new(ConversationService::with_database(db.clone()));
        // The sequence survives a rolled-back INSERT and proves the audit write was attempted.
        db.execute_unprepared(
            "CREATE SEQUENCE rejected_steps;
             CREATE FUNCTION reject_step() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
                 PERFORM nextval('rejected_steps');
                 RAISE EXCEPTION 'injected audit failure';
             END $$;
             CREATE TRIGGER reject_step BEFORE INSERT ON conversation_events
             FOR EACH ROW WHEN (NEW.event_type = 'model_step') EXECUTE FUNCTION reject_step();",
        )
        .await
        .unwrap();

        respond(&f).await;
        let r = response(&f).await;
        assert_eq!(r.status, ResponseStatus::Committed);
        assert_eq!(*f.output.texts.lock().unwrap(), ["完整回答。"]);
        let history = f.conversation.persisted_history().await;
        assert_eq!(history.iter().filter(|m| m.role == "assistant").count(), 1);

        let audit = db
            .query_one(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT (SELECT is_called AND last_value = 1 FROM rejected_steps) AS failed_once,
                        count(*) FILTER (WHERE event_type = 'memory_capture') AS captures,
                        jsonb_agg(payload) FILTER (WHERE event_type = 'model_step') AS steps
                   FROM conversation_events WHERE turn_id = $1",
                [r.key.request_id.into()],
            ))
            .await
            .unwrap()
            .unwrap();
        let totals = db.query_one(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT audit_complete,expected_steps,observed_steps,model_requests,cost_usd,history_committed,
                    written_utf8_bytes,delivery_count FROM conversation_turn_accounting WHERE turn_id=$1",
            [r.key.request_id.into()],
        )).await.unwrap().unwrap();
        assert!(!totals.try_get::<bool>("","audit_complete").unwrap());
        assert_eq!(totals.try_get::<i64>("","expected_steps").unwrap(),1);
        assert_eq!(totals.try_get::<i64>("","observed_steps").unwrap(),0);
        assert_eq!(totals.try_get::<Option<i64>>("","model_requests").unwrap(),None);
        assert_eq!(totals.try_get::<Option<f64>>("","cost_usd").unwrap(),None);
        assert!(totals.try_get::<bool>("","history_committed").unwrap());
        assert_eq!(totals.try_get::<i64>("","delivery_count").unwrap(),1);
        assert_eq!(totals.try_get::<Option<i64>>("","written_utf8_bytes").unwrap(),None);
        assert!(audit.try_get::<bool>("", "failed_once").unwrap());
        assert_eq!(audit.try_get::<i64>("", "captures").unwrap(), 1);
        assert!(
            audit
                .try_get::<Option<serde_json::Value>>("", "steps")
                .unwrap()
                .is_none()
        );

        let deliveries = f
            .modules
            .delivery
            .list_deliveries(Uuid::from_u128(42), r.response_id)
            .await
            .unwrap();
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].status, DeliveryStatus::Unknown);
        let progress = deliveries[0]
            .text
            .as_ref()
            .unwrap()
            .progress
            .as_ref()
            .unwrap();
        assert!(progress.end_accepted);
        assert!(progress.written_utf8_bytes.is_none());
    })
    .await;
}

#[tokio::test]
async fn broken_model_stream_keeps_partial_chunks_without_success_end_or_assistant_history() {
    with_linked_fixture(|mut f| async move {
        configure(&mut f, true, true, false).await;
        respond(&f).await;
        let r = response(&f).await;
        assert_eq!(r.status, ResponseStatus::Interrupted);
        assert!(r.final_content.is_none());
        let deliveries = f
            .modules
            .delivery
            .list_deliveries(Uuid::from_u128(42), r.response_id)
            .await
            .unwrap();
        let d = deliveries
            .iter()
            .find(|record| record.output_key == "text:response")
            .unwrap();
        assert_ne!(d.status, DeliveryStatus::Submitted);
        assert!(!d.text.as_ref().unwrap().end_offered);
        let chunks = f
            .modules
            .delivery
            .text_chunks(Uuid::from_u128(42), d.delivery_id, None, 256)
            .await
            .unwrap();
        assert_eq!(
            chunks
                .iter()
                .map(|chunk| chunk.text.as_str())
                .collect::<String>(),
            "流式回答。"
        );
        assert!(
            !f.conversation
                .persisted_history()
                .await
                .iter()
                .any(|message| message.role == "assistant")
        );
    })
    .await;
}

#[tokio::test]
async fn a_large_provider_chunk_splits_only_at_utf8_boundaries_under_one_delivery() {
    with_linked_fixture(|mut f| async move {
        configure(&mut f, true, false, true).await;
        respond(&f).await;
        let r = response(&f).await;
        assert_eq!(r.status, ResponseStatus::Committed);
        let d = f
            .modules
            .delivery
            .list_deliveries(Uuid::from_u128(42), r.response_id)
            .await
            .unwrap()
            .pop()
            .unwrap();
        let chunks = f
            .modules
            .delivery
            .text_chunks(Uuid::from_u128(42), d.delivery_id, None, 256)
            .await
            .unwrap();
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].utf8_offset, 0);
        assert_eq!(chunks[1].utf8_offset, chunks[0].text.len() as u64);
        assert_eq!(chunks[1].sequence, 1);
        assert!(
            chunks
                .iter()
                .all(|chunk| chunk.text.len() <= alia_core::text_delivery::MAX_TEXT_CHUNK_BYTES)
        );
        assert_eq!(
            chunks
                .iter()
                .map(|chunk| chunk.text.as_str())
                .collect::<String>(),
            "你".repeat(4000)
        );
    })
    .await;
}

#[tokio::test]
async fn p1_06_audio_completion_and_interrupted_prefix_are_distinct_from_generation() {
    use crate::modules::interaction::conversation::ConversationService;
    for complete in [true, false] {
        with_linked_fixture(move |mut f| async move {
            let owner = Uuid::from_u128(42);
            let db = f.conversation.db.as_ref().unwrap().clone();
            let modules = Arc::get_mut(&mut f.modules).unwrap();
            modules.conversation = Arc::new(ConversationService::with_database(db.clone()));
            modules.tts = Arc::new(super::runner_voice::Speech::default());
            modules.deployment = injected(Arc::new(LlmService::test_text("voice-test", |_| async {
                Ok("合成回环 test.".into())
            })));
            f.policy.tools.max_tools_per_turn = 0;
            f.policy.conversation.streaming_enabled = false;
            let output = Arc::new(OutputChannel { owner:Some(owner), playback_fixture:Some(complete), ..Default::default() });
            let channels = ChannelRegistry::new();
            channels.register(output.clone()).await.unwrap();
            let mut request = input("synthetic audio");
            request.user_id = owner.to_string();
            let id = request.request_id;
            attach_output(&f.modules,output.clone(),&mut request);
            voice::process_recognized_voice(request,&f.modules,&channels,&EventBus::new(8),
                &VoiceTurnRegistry::default(),false,&f.policy).await.unwrap();
            let row = db.query_one(Statement::from_sql_and_values(DatabaseBackend::Postgres,
                "SELECT to_jsonb(a) AS totals FROM conversation_turn_accounting a WHERE owner_id=$1 AND turn_id=$2",
                [owner.into(),id.into()])).await.unwrap().unwrap();
            let a:serde_json::Value = row.try_get("", "totals").unwrap();
            assert_eq!(a["model_requests"],1);
            assert_eq!(a["audit_complete"],true);
            assert_eq!(a["delivery_count"],1);
            assert_eq!(a["submitted_frames"],200);
            assert_eq!(a["presented_frames"],if complete {200} else {100});
            assert_eq!(a["playback_completions"],u64::from(complete));
            assert_eq!(a["history_committed"],complete);
            assert_eq!(a["capture_records"],u64::from(complete));
            assert_eq!(a["disposition"],if complete {"committed"} else {"interrupted"});
            assert!(a["first_output_ms"].as_f64().unwrap()>=19_000.0);
            assert_eq!(a["history_ms"].is_number(),complete);
            assert_eq!(f.conversation.persisted_history().await.iter().filter(|m|m.role=="assistant").count(),usize::from(complete));
            assert!(output.texts.lock().unwrap().is_empty());
        }).await;
    }
}
