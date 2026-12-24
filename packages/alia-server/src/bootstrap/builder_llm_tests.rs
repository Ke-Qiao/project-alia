use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

struct ObservedLlm {
    initialized: Arc<AtomicUsize>,
    stopped: Arc<AtomicUsize>,
    fail_init: bool,
    response: &'static str,
}

#[async_trait::async_trait]
impl ModuleLifecycle for ObservedLlm {
    fn name(&self) -> &'static str {
        "shared-profile-test"
    }
    async fn init(&mut self) -> anyhow::Result<()> {
        self.initialized.fetch_add(1, Ordering::SeqCst);
        anyhow::ensure!(!self.fail_init, "profile init failed");
        Ok(())
    }
    async fn stop(&self) -> anyhow::Result<()> {
        self.stopped.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl ObservedLlm {
    fn into_service(self) -> LlmService {
        let response = self.response;
        LlmService::test_text("shared-profile-test", move |_| async move {
            Ok(response.to_owned())
        })
        .with_lifecycle(Box::new(self))
    }
}

fn configuration() -> ServerConfig {
    toml::from_str(include_str!("../../../../config/server.example.toml")).unwrap()
}

#[tokio::test]
async fn reused_profile_has_one_initialization_and_one_cleanup_owner() {
    let cancel = CancellationToken::new();
    let cleanup = RuntimeCleanup::new(cancel.clone(), Duration::from_secs(1));
    let initialized = Arc::new(AtomicUsize::new(0));
    let stopped = Arc::new(AtomicUsize::new(0));
    let module = Box::new(
        ObservedLlm {
            initialized: initialized.clone(),
            stopped: stopped.clone(),
            fail_init: false,
            response: "shared",
        }
        .into_service(),
    );
    let mut config = configuration();
    config.deployment.memory_capture = Some(config.deployment.conversation.clone());
    let overrides = initialize_overrides(&config.deployment, Some(module), None, &cleanup, &cancel)
        .await
        .unwrap();
    let manager = crate::deployment::DeploymentManager::new(&config, overrides).unwrap();
    let snapshot = manager.snapshot().unwrap();
    let second = snapshot.memory_capture.as_ref().unwrap();
    assert!(Arc::ptr_eq(&snapshot.conversation, second));
    assert_eq!(second.text(&[]).await.unwrap(), "shared");
    assert_eq!(initialized.load(Ordering::SeqCst), 1);
    cleanup
        .start()
        .wait_until(cleanup.deadline())
        .await
        .unwrap();
    assert_eq!(stopped.load(Ordering::SeqCst), 1);
    assert!(second.text(&[]).await.is_err());
}

#[tokio::test]
async fn partial_init_rolls_back_both_instances_and_conflicting_injections_are_rejected() {
    for conflict in [false, true] {
        let cancel = CancellationToken::new();
        let cleanup = RuntimeCleanup::new(cancel.clone(), Duration::from_secs(1));
        let initialized = Arc::new(AtomicUsize::new(0));
        let stopped = Arc::new(AtomicUsize::new(0));
        let module = |fail_init| {
            Box::new(
                ObservedLlm {
                    initialized: initialized.clone(),
                    stopped: stopped.clone(),
                    fail_init,
                    response: "test",
                }
                .into_service(),
            )
        };
        let mut deployment = configuration().deployment;
        deployment.memory_capture = Some(if conflict {
            deployment.conversation.clone()
        } else {
            "capture".into()
        });
        let result = initialize_overrides(
            &deployment,
            Some(module(false)),
            Some(module(!conflict)),
            &cleanup,
            &cancel,
        )
        .await;
        assert!(result.is_err());
        let expected = if conflict { 1 } else { 2 };
        assert_eq!(initialized.load(Ordering::SeqCst), expected);
        cleanup
            .start()
            .wait_until(cleanup.deadline())
            .await
            .unwrap();
        assert_eq!(stopped.load(Ordering::SeqCst), expected);
    }
}
