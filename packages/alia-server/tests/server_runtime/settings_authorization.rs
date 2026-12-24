//! Current account authority must survive waits before non-policy settings apply.
use super::*;
use sea_orm::{DatabaseBackend, Statement, TransactionTrait};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const TOOL_LIMIT: &str = "core.policies.tools.max_tools_per_turn";

struct PhaseGate {
    stop_at: AtomicUsize,
    calls: AtomicUsize,
    reached: Semaphore,
    release: Semaphore,
}

impl Default for PhaseGate {
    fn default() -> Self {
        Self {
            stop_at: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            reached: Semaphore::new(0),
            release: Semaphore::new(0),
        }
    }
}

impl PhaseGate {
    fn arm(&self, call: usize) {
        self.calls.store(0, Ordering::SeqCst);
        self.stop_at.store(call, Ordering::SeqCst);
    }

    async fn enter(&self) {
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if self.stop_at.load(Ordering::SeqCst) == call {
            self.reached.add_permits(1);
            self.release.acquire().await.unwrap().forget();
        }
    }
}

#[derive(Default)]
struct GatedSettings {
    apply: Arc<PhaseGate>,
}

#[async_trait]
impl ModuleLifecycle for GatedSettings {
    fn name(&self) -> &'static str {
        "settings-authorization-probe"
    }

    async fn apply_settings(
        &self,
        updates: &BTreeMap<String, Value>,
    ) -> anyhow::Result<Vec<String>> {
        if updates.contains_key(TOOL_LIMIT) {
            self.apply.enter().await;
            return Ok(vec![TOOL_LIMIT.into()]);
        }
        Ok(Vec::new())
    }
}

#[derive(Clone, Copy, Debug)]
enum AccountChange {
    Demote,
    Disable,
    Delete,
    LookupError,
    LookupTimeout,
    KeepAdmin,
    DemoteAfterAdmission,
}

async fn authorization_case(change: AccountChange) {
    with_fixture(|f| async move {
        let apply = Arc::new(PhaseGate::default());
        let runtime = f
            .builder()
            .with_extension(GatedSettings {
                apply: apply.clone(),
            })
            .build()
            .await
            .unwrap();
        let state = runtime.state().clone();
        let url = format!("http://{}/api/v1/settings", runtime.http_addr());
        let stop = state.cancel_token.clone();
        let mut serving = tokio::spawn(runtime.run());
        let mut request = None;
        let mut blocker = None;
        let mut policy_barrier = None;
        let mut renamed = false;
        let assertions = AssertUnwindSafe(async {
            let (actor, token) = delivery::account(&state, "admin").await;
            let client = skills::client();
            let desired_before = state.settings.get(TOOL_LIMIT).await;
            let live_before = state.interaction_policies.read().await.tools.max_tools_per_turn;
            let policy_before = state.modules.context.policy_store().current().await.unwrap();
            state.settings.save().await.unwrap();
            let path = f.dir.join("settings.toml");
            let file_before = std::fs::read(&path).unwrap();
            apply.arm(0);
            if matches!(change, AccountChange::DemoteAfterAdmission) {
                apply.arm(1);
            } else {
                // Hold the actual policy read between initial authentication and
                // the last account lookup. No model participates in settings.
                let transaction = state.db.begin().await.unwrap();
                transaction.execute_unprepared("SELECT version FROM context_policy FOR UPDATE").await.unwrap();
                policy_barrier = Some(transaction);
            }
            let body = json!({(TOOL_LIMIT): live_before + 1});
            let outgoing = client.patch(&url).bearer_auth(&token).json(&body);
            request = Some(tokio::spawn(async move {
                let response = outgoing.send().await.unwrap();
                let status = response.status();
                (status, response.json::<Value>().await.unwrap())
            }));
            if let Some(barrier) = &policy_barrier {
                let pid: i32 = barrier.query_one(Statement::from_string(
                    DatabaseBackend::Postgres, "SELECT pg_backend_pid() AS pid",
                )).await.unwrap().unwrap().try_get("", "pid").unwrap();
                tokio::time::timeout(Duration::from_secs(1), async {
                    loop {
                        let waiting: i64 = f.admin.query_one(Statement::from_sql_and_values(
                            DatabaseBackend::Postgres,
                            "SELECT count(*) AS n FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)) AND wait_event_type='Lock' AND query LIKE '%FROM context_policy WHERE singleton FOR UPDATE%'",
                            [pid.into()],
                        )).await.unwrap().unwrap().try_get("", "n").unwrap();
                        if waiting > 0 && state.settings.lock_updates().now_or_never().is_none() { break; }
                        tokio::task::yield_now().await;
                    }
                }).await.expect("authenticated PATCH must wait on the policy row while holding the settings gate");
            } else {
                signalled(&apply.reached).await;
            }
            assert!(!request.as_ref().unwrap().is_finished());
            assert!(state.settings.lock_updates().now_or_never().is_none());

            match change {
                AccountChange::Demote | AccountChange::DemoteAfterAdmission => {
                    let changed = state.db.execute(Statement::from_sql_and_values(
                        DatabaseBackend::Postgres,
                        "UPDATE users SET role='user' WHERE id=$1 AND role='admin'",
                        [actor.into()],
                    )).await.unwrap();
                    assert_eq!(changed.rows_affected(), 1);
                }
                AccountChange::Disable => {
                    let changed = state.db.execute(Statement::from_sql_and_values(
                        DatabaseBackend::Postgres,
                        "UPDATE users SET status='disabled' WHERE id=$1 AND status='active'",
                        [actor.into()],
                    )).await.unwrap();
                    assert_eq!(changed.rows_affected(), 1);
                }
                AccountChange::Delete => {
                    let changed = state.db.execute(Statement::from_sql_and_values(
                        DatabaseBackend::Postgres,
                        "DELETE FROM users WHERE id=$1",
                        [actor.into()],
                    )).await.unwrap();
                    assert_eq!(changed.rows_affected(), 1);
                }
                AccountChange::LookupError => {
                    // Entry authentication has already completed.
                    state.db.execute_unprepared("ALTER TABLE users RENAME TO settings_auth_users").await.unwrap();
                    renamed = true;
                }
                AccountChange::LookupTimeout => {
                    blocker = Some(state.db.begin().await.unwrap());
                    blocker.as_ref().unwrap().execute_unprepared("LOCK TABLE users IN ACCESS EXCLUSIVE MODE").await.unwrap();
                }
                AccountChange::KeepAdmin => {}
            }
            let released_at = Instant::now();
            if let Some(barrier) = policy_barrier.take() {
                barrier.rollback().await.unwrap();
            } else {
                apply.release.add_permits(1);
            }
            if let Some(barrier) = &blocker {
                let barrier_pid: i32 = barrier.query_one(Statement::from_string(
                    DatabaseBackend::Postgres, "SELECT pg_backend_pid() AS pid",
                )).await.unwrap().unwrap().try_get("", "pid").unwrap();
                tokio::time::timeout(Duration::from_secs(1), async {
                    loop {
                        let waiting: i64 = f.admin.query_one(Statement::from_sql_and_values(
                            DatabaseBackend::Postgres,
                            "SELECT count(*) AS n FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)) AND wait_event_type='Lock' AND query LIKE '%FROM \"users\"%'",
                            [barrier_pid.into()],
                        )).await.unwrap().unwrap().try_get("", "n").unwrap();
                        if waiting > 0 { break; }
                        tokio::task::yield_now().await;
                    }
                }).await.expect("fresh account lookup must wait on the users table lock");
            }
            let joined = tokio::time::timeout(Duration::from_secs(5), request.as_mut().unwrap()).await;
            if joined.is_ok() {
                // Cleanup must never poll a completed JoinHandle after an inner panic.
                request.take();
            }
            let (status, response) = joined.expect("PATCH must finish within its authorization deadline").unwrap();
            let elapsed = released_at.elapsed();
            if let Some(barrier) = blocker.take() {
                barrier.rollback().await.unwrap();
            }
            if renamed {
                state.db.execute_unprepared("ALTER TABLE settings_auth_users RENAME TO users").await.unwrap();
                renamed = false;
            }
            let policy_after = state.modules.context.policy_store().current().await.unwrap();
            assert_eq!(policy_after.version, policy_before.version, "a non-policy PATCH must not perform policy CAS");
            assert_eq!(policy_after.policy, policy_before.policy);
            let approved = matches!(change, AccountChange::KeepAdmin | AccountChange::DemoteAfterAdmission);
            let desired_after = state.settings.get(TOOL_LIMIT).await;
            let live_after = state.interaction_policies.read().await.tools.max_tools_per_turn;
            let file_changed = std::fs::read(&path).unwrap() != file_before;
            let apply_count = apply.calls.load(Ordering::SeqCst);
            eprintln!("[settings-auth-wait] change={change:?} status={} elapsed_ms={} desired_changed={} live_changed={} file_changed={file_changed} module_applies={apply_count}",
                status.as_u16(), elapsed.as_millis(), desired_after != desired_before, live_after != live_before);
            if approved {
                assert_eq!(status, reqwest::StatusCode::OK);
                assert_eq!(response["success"], true);
                assert_eq!(response["context_policy_version"], policy_before.version);
                assert_eq!(desired_after, Some(json!(live_before + 1)));
                assert_eq!(live_after, live_before + 1);
                assert!(file_changed);
                assert_eq!(apply_count, 1);
                if matches!(change, AccountChange::KeepAdmin) {
                    let retry = skills::response(client.patch(&url).bearer_auth(&token).json(&body), 200).await;
                    assert_eq!(retry["success"], true);
                    assert_eq!(retry["changed"], json!([]));
                    assert_eq!(retry["context_policy_version"], policy_before.version);
                    assert_eq!(apply.calls.load(Ordering::SeqCst), 2);
                    let policy_retried = state.modules.context.policy_store().current().await.unwrap();
                    assert_eq!(policy_retried.version, policy_before.version);
                    assert_eq!(policy_retried.policy, policy_before.policy);
                }
            } else {
                let unavailable = matches!(change, AccountChange::LookupError | AccountChange::LookupTimeout);
                assert_eq!(status, if unavailable { reqwest::StatusCode::SERVICE_UNAVAILABLE } else { reqwest::StatusCode::FORBIDDEN });
                assert_eq!(response["error"]["code"], if unavailable { "SERVICE_UNAVAILABLE" } else { "AUTH_FORBIDDEN" });
                assert_eq!(desired_after, desired_before);
                assert_eq!(live_after, live_before);
                assert!(!file_changed);
                assert_eq!(apply_count, 0);
                if matches!(change, AccountChange::LookupTimeout) {
                    assert!(elapsed >= Duration::from_millis(1900), "lookup returned before its 2 s deadline");
                }
                if unavailable {
                    let message = response["error"]["message"].as_str().unwrap();
                    assert!(!message.contains(&f.schema));
                    assert!(!message.contains("users"));
                    assert!(!message.contains(&actor.to_string()));
                }
            }
        }).catch_unwind().await;

        if let Some(barrier) = policy_barrier.take() { barrier.rollback().await.unwrap(); }
        apply.release.add_permits(1);
        if let Some(barrier) = blocker.take() {
            barrier.rollback().await.unwrap();
        }
        if renamed {
            state.db.execute_unprepared("ALTER TABLE settings_auth_users RENAME TO users").await.unwrap();
        }
        if let Some(mut request) = request.take() {
            if tokio::time::timeout(Duration::from_secs(5), &mut request).await.is_err() {
                request.abort();
                let _ = request.await;
            }
        }
        stop.cancel();
        let joined = tokio::time::timeout(Duration::from_secs(5), &mut serving).await;
        if joined.is_err() {
            serving.abort();
            let _ = serving.await;
        }
        joined.expect("authorization runtime must join").unwrap().unwrap();
        if let Err(error) = assertions {
            std::panic::resume_unwind(error);
        }
    }).await;
}

#[tokio::test]
async fn non_policy_patch_rechecks_admin_after_waiting_for_policy() {
    authorization_case(AccountChange::Demote).await;
}

#[tokio::test]
async fn disabling_during_policy_wait_prevents_non_policy_settings() {
    authorization_case(AccountChange::Disable).await;
}

#[tokio::test]
async fn deletion_during_policy_wait_prevents_non_policy_settings() {
    authorization_case(AccountChange::Delete).await;
}

#[tokio::test]
async fn fresh_account_lookup_error_is_unavailable_without_settings_changes() {
    authorization_case(AccountChange::LookupError).await;
}

#[tokio::test]
async fn fresh_account_lookup_timeout_is_bounded_without_settings_changes() {
    authorization_case(AccountChange::LookupTimeout).await;
}

#[tokio::test]
async fn active_admin_patch_and_same_value_retry_do_not_advance_policy() {
    authorization_case(AccountChange::KeepAdmin).await;
}

#[tokio::test]
async fn demotion_after_apply_admission_does_not_claim_cross_module_rollback() {
    authorization_case(AccountChange::DemoteAfterAdmission).await;
}
