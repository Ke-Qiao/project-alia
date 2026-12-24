use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use tokio::task::{Id, JoinSet};
use tokio_util::sync::CancellationToken;

pub(super) const MAX_CONCURRENT_REQUESTS: usize = 4;
pub(super) const CHANNEL_QUEUE_CAPACITY: usize = 8;

// The four active permits are also shared with resumed requests. Keeping
// the parked tasks in the JoinSet preserves their cancellation and ownership.
const MAX_SUPERVISED: usize = MAX_CONCURRENT_REQUESTS + CHANNEL_QUEUE_CAPACITY;

struct RunSlot {
    active: Arc<Semaphore>,
    changed: Arc<Notify>,
    permit: Mutex<Option<OwnedSemaphorePermit>>,
}

tokio::task_local! {
    static SLOT: Arc<RunSlot>;
}

/// Only park after persisting the dependency. The waiter includes its own
/// deadline/cancellation and returns only after reacquiring an execution slot.
/// Direct callers outside the interaction runtime have no permit to release.
pub(super) async fn wait_for_dependency<T>(work: impl Future<Output = T>) -> T {
    let Ok(slot) = SLOT.try_with(Arc::clone) else {
        return work.await;
    };
    let released = slot.permit.lock().unwrap().take();
    if released.is_none() {
        return work.await;
    }
    drop(released);
    slot.changed.notify_one();
    let result = work.await;
    let resumed = slot
        .active
        .clone()
        .acquire_owned()
        .await
        .expect("live supervisor");
    *slot.permit.lock().unwrap() = Some(resumed);
    result
}

pub(super) struct InteractionTasks {
    tasks: JoinSet<()>,
    tokens: HashMap<Id, CancellationToken>,
    active: Arc<Semaphore>,
    pub(super) changed: Arc<Notify>,
}

impl Default for InteractionTasks {
    fn default() -> Self {
        Self {
            tasks: JoinSet::new(),
            tokens: HashMap::new(),
            active: Arc::new(Semaphore::new(MAX_CONCURRENT_REQUESTS)),
            changed: Arc::new(Notify::new()),
        }
    }
}

impl InteractionTasks {
    pub(super) fn has_capacity(&self) -> bool {
        self.tasks.len() < MAX_SUPERVISED && self.active.available_permits() > 0
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    pub(super) fn spawn(
        &mut self,
        token: CancellationToken,
        work: impl Future<Output = ()> + Send + 'static,
    ) {
        assert!(
            self.tasks.len() < MAX_SUPERVISED,
            "pipeline admission exceeded task limit"
        );
        let active = self.active.clone();
        let changed = self.changed.clone();
        // A resumed task can win the last permit after select admits an
        // input. Reserve synchronously where possible, otherwise queue fairly.
        let ready = active.clone().try_acquire_owned().ok();
        let check = token.clone();
        let handle = self.tasks.spawn(async move {
            let permit = match ready {
                Some(permit) => permit,
                None => tokio::select! {
                    biased;
                    _ = check.cancelled() => return,
                    permit = active.clone().acquire_owned() => permit.expect("live supervisor"),
                },
            };
            if !check.is_cancelled() {
                let slot = Arc::new(RunSlot {
                    active,
                    changed,
                    permit: Mutex::new(Some(permit)),
                });
                SLOT.scope(slot, work).await;
            }
        });
        self.tokens.insert(handle.id(), token);
    }

    pub(super) async fn join_next(&mut self) {
        match self.tasks.join_next_with_id().await {
            Some(Ok((id, ()))) => {
                self.tokens.remove(&id);
            }
            Some(Err(error)) => {
                self.tokens.remove(&error.id());
                tracing::error!(error = %error, "pipeline request task failed");
            }
            None => {}
        }
    }

    pub(super) async fn shutdown(mut self) {
        for token in self.tokens.values() {
            token.cancel();
        }
        while !self.tasks.is_empty() {
            self.join_next().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn admission_is_bounded_until_completed_tasks_are_joined() {
        let mut tasks = InteractionTasks::default();
        for _ in 0..MAX_CONCURRENT_REQUESTS {
            let token = CancellationToken::new();
            let worker_token = token.clone();
            tasks.spawn(token, async move {
                worker_token.cancelled().await;
            });
        }
        assert!(!tasks.has_capacity());
        tasks.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn p1_03_parked_requests_release_active_slots_and_rejoin_once() {
        let mut tasks = InteractionTasks::default();
        let (waiting, mut parked) = tokio::sync::mpsc::unbounded_channel();
        let (ready, mut resumed) = tokio::sync::mpsc::unbounded_channel();
        let mut wakeups = Vec::new();
        for id in 0..CHANNEL_QUEUE_CAPACITY {
            let (send, receive) = oneshot::channel();
            wakeups.push(send);
            let waiting = waiting.clone();
            let ready = ready.clone();
            tasks.spawn(CancellationToken::new(), async move {
                wait_for_dependency(async {
                    waiting.send(id).unwrap();
                    receive.await.unwrap()
                })
                .await;
                ready.send(id).unwrap();
            });
            assert_eq!(parked.recv().await, Some(id));
            assert_eq!(tasks.active.available_permits(), MAX_CONCURRENT_REQUESTS);
        }
        let busy = CancellationToken::new();
        for _ in 0..MAX_CONCURRENT_REQUESTS {
            tasks.spawn(busy.clone(), busy.clone().cancelled_owned());
        }
        assert_eq!(tasks.tasks.len(), MAX_SUPERVISED);
        assert_eq!(tasks.active.available_permits(), 0);
        assert!(!tasks.has_capacity());
        for wake in wakeups {
            wake.send(()).unwrap();
        }
        tokio::task::yield_now().await;
        assert!(resumed.try_recv().is_err());
        busy.cancel();
        while !tasks.is_empty() {
            tasks.join_next().await;
        }
        let mut observed = Vec::new();
        while let Ok(id) = resumed.try_recv() {
            observed.push(id);
        }
        observed.sort_unstable();
        assert_eq!(observed, (0..CHANNEL_QUEUE_CAPACITY).collect::<Vec<_>>());
        assert_eq!(tasks.active.available_permits(), MAX_CONCURRENT_REQUESTS);
        assert!(tasks.tokens.is_empty());
    }

    #[tokio::test]
    async fn cancelled_admission_never_polls_request() {
        let mut tasks = InteractionTasks::default();
        let token = CancellationToken::new();
        let polled = Arc::new(AtomicBool::new(false));
        let marker = polled.clone();
        token.cancel();
        tasks.spawn(token, async move {
            marker.store(true, Ordering::SeqCst);
        });
        tasks.join_next().await;
        assert!(!polled.load(Ordering::SeqCst));
        assert!(tasks.is_empty());
    }

    #[tokio::test]
    async fn shutdown_waits_for_dispatched_effect_fact_after_cancellation() {
        let mut tasks = InteractionTasks::default();
        let token = CancellationToken::new();
        let worker_token = token.clone();
        let (started_tx, started_rx) = oneshot::channel();
        let (complete_tx, complete_rx) = oneshot::channel();
        let recorded = Arc::new(AtomicBool::new(false));
        let marker = recorded.clone();
        tasks.spawn(token.clone(), async move {
            started_tx.send(()).unwrap();
            // Models a dispatched tool; its completion/trace must survive a
            // cancelled response and must remain supervised until finished.
            complete_rx.await.unwrap();
            assert!(worker_token.is_cancelled());
            marker.store(true, Ordering::SeqCst);
        });
        started_rx.await.unwrap();
        let mut shutdown = Box::pin(tasks.shutdown());
        tokio::select! {
            biased;
            _ = &mut shutdown => panic!("shutdown lost in-flight effect"),
            _ = token.cancelled() => {}
        }
        assert!(!recorded.load(Ordering::SeqCst));
        complete_tx.send(()).unwrap();
        shutdown.await;
        assert!(recorded.load(Ordering::SeqCst));
    }
}
