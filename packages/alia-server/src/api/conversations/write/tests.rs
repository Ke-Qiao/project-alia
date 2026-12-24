use super::*;
use crate::{
    deployment::DeploymentManager,
    media::{Access, InputPart},
    modules::{interaction::plan, memory::source::SourceEpochs},
    providers::llm::LlmService,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[tokio::test(start_paused = true)]
async fn p1_06_web_queue_expires_at_ingress_deadline_without_a_model_request() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let client = LlmService::test_text("queued", move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        async { Ok("late".into()) }
    });
    let deployment = DeploymentManager::injected(Arc::new(client))
        .snapshot()
        .unwrap();
    let db = sea_orm::DatabaseConnection::Disconnected;
    let owner = Uuid::new_v4();
    let session = Uuid::new_v4();
    let (queue, mut worker) = mpsc::channel(1);
    let start = Instant::now();
    let request = web_turn(|expires| async move {
        let received_at = chrono::Utc::now();
        // Admission consumes part of the same window. Keep the only input
        // queued until after the HTTP waiter has returned.
        tokio::time::sleep(Duration::from_secs(17)).await;
        let text = String::from("queued");
        let input = vec![InputPart::Text { text: text.clone() }];
        let (access, digest) =
            Access::authorize(&db, owner, session, &deployment.conversation, &input).await?;
        let history = access.describe(input)?;
        let parts = access.resolve(&history, false).await?;
        enqueue(&queue, |reply| WebInput {
            db,
            owner,
            session,
            request_id: Uuid::new_v4(),
            digest,
            text,
            deployment,
            access,
            history,
            parts,
            received_at,
            expires,
            epochs: SourceEpochs {
                privacy_epoch: 0,
                relationship_epoch: 0,
            },
            reply,
        })
        .await?;
        Ok(StatusCode::NO_CONTENT.into_response())
    });
    let response = tokio::time::timeout(TURN_DEADLINE + Duration::from_secs(1), request)
        .await
        .expect("HTTP kept waiting for worker capacity")
        .into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    // Tokio's timer wheel rounds wakeups to the next millisecond.
    assert!((TURN_DEADLINE..=TURN_DEADLINE + Duration::from_millis(1)).contains(&start.elapsed()));
    let input = worker.try_recv().unwrap();
    assert_eq!(input.expires, start + TURN_DEADLINE);
    assert!(input.reply.is_closed());
    let token = CancellationToken::new();
    plan::supervise(input.expires, token.clone(), async {
        input.deployment.conversation.text(&[]).await.unwrap();
    })
    .await;
    assert!(token.is_cancelled());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
