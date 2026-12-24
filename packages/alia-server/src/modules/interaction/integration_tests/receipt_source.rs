//! Receipt-only turns must reuse the original, authorized voice source.
use super::*;
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

#[tokio::test]
async fn p1_03_receipt_reuses_authorized_message_even_without_effect() {
    with_linked_fixture(|fixture| async move {
        let owner = Uuid::from_u128(42);
        let user = owner.to_string();
        let db = fixture.conversation.db.as_ref().unwrap();
        let mut original = VoiceTurn::request(CancellationToken::new());
        original.source_privacy_epoch = Some(41);
        original.source_relationship_epoch = Some(0);
        let source = ensure_turn_context(&fixture.modules, &original, "test", &user, "fixture", Default::default())
            .await.unwrap();
        let message = source.source().source_event_id.unwrap();
        let mut current = input("fixture");
        current.user_id = user.clone();
        attach_output(&fixture.modules, fixture.output.clone(), &mut current);
        let mut output = current.output.take().unwrap().producer;
        let task = Uuid::new_v4();
        let producer = Arc::get_mut(&mut output).unwrap();
        producer.dialogue_task = Some((task, 1));
        producer.dialogue_db = Some(db.clone());
        producer.dialogue_lookup = Some(original.id);
        producer.dialogue_notice = Some("denied".into());
        db.execute(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            "INSERT INTO voice_todos(id,owner_id,channel,privacy,relationship,received,revision,notice,ordinal,attempt,lookup_attempt,receipt_claimed,admission_key,admission_rejections)
             VALUES($1,$2,'test',41,0,$3,1,'denied',0,$4,$5,true,'call','{\"call\":\"unauthorized\"}')",
            [task.into(),owner.into(),original.received_at.into(),current.request_id.into(),original.id.into()]
        )).await.unwrap();
        let mut deployment = injected(Arc::new(LlmService::test_text("fixture", |_| async { panic!("unexpected model") })))
            .snapshot().unwrap();
        let binding = deployment.conversation.clone();
        Arc::get_mut(&mut deployment).unwrap().memory_capture = Some(binding);
        let mut receipt = VoiceTurn::with_id(current.request_id, current.cancel);
        receipt.deployment = Some(deployment);
        receipt.received_at = original.received_at;
        receipt.source_privacy_epoch = Some(41);
        receipt.source_relationship_epoch = Some(0);
        assert!(receipt.capture().is_some());
        receipt.output = Some(output.clone());
        assert!(receipt.capture().is_none());
        let resolve = async |turn: &VoiceTurn| {
            ensure_turn_context(&fixture.modules, turn, "test", &user, "fixture", Default::default()).await
        };
        let mut wrong = receipt.clone();
        wrong.selected_session = Some(Uuid::new_v4());
        assert!(resolve(&wrong).await.is_err());
        assert!(output.receipt_source("other", Uuid::from_u128(100), original.received_at, 41, 0).await.is_err());
        let resumed = resolve(&receipt).await.unwrap();
        assert_eq!(resumed.source().source_event_id, Some(message));
        assert_eq!(resumed.source().conversation_id, source.source().conversation_id);
        assert_ne!(resumed.source().request_id, original.id);
        assert!(receipt.context.lock().await.user_appraised);
        assert!(receipt.context.lock().await.recall_digest.is_some());
        db.execute_unprepared("UPDATE relationship_authority SET relationship_epoch=1").await.unwrap();
        let mut revoked = receipt.clone();
        revoked.context = Default::default();
        let rejected = resolve(&revoked).await.err().expect("revoked input was accepted");
        let target = DeliveryTarget { user_id: user.clone(), voice: Some(output.scope()) };
        let notification = notify_interaction_error(
            &fixture.modules, fixture.output.as_ref(), &target, "test", &user,
            InteractionErrorStage::Llm, Some("fixture"), Some(&rejected),
            false, true, Some(&revoked),
        ).await;
        assert_eq!(notification.delivery, error_notice::InteractionErrorDelivery::Cancelled);
        assert!(fixture.output.texts.lock().unwrap().is_empty());
        assert!(fixture.output.audio.lock().unwrap().is_empty());
        let responses = db.query_one(Statement::from_string(DatabaseBackend::Postgres,
            "SELECT count(*) AS n FROM delivery_responses".to_string())).await.unwrap().unwrap();
        assert_eq!(responses.try_get::<i64>("", "n").unwrap(), 0);
        assert_eq!(fixture.conversation.persisted_history().await.len(), 1);
        println!("P1-03 receipt_without_effect=1 original_user_sources=1 duplicate_messages=0 wrong_session=denied wrong_channel=denied revoked=denied");
    }).await;
}
