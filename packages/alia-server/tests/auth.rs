mod support;

use std::future::Future;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::sync::Arc;

use alia_server::api::auth::{AuthResponse, RegisterRequest, register};
use alia_server::api::users::{UpdateUserRequest, delete_user, update_user};
use alia_server::auth::{AuthUser, EMAIL_IDENTITY_PROVIDER};
use alia_server::config::ServerConfig;
use alia_server::entity::{refresh_token, user, user_identity_link};
use alia_server::error::AppError;
use alia_server::event::EventBus;
use alia_server::module::ServerBuilder;
use alia_server::state::AppState;
use axum::Json;
use axum::body::to_bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use chrono::Utc;
use futures::FutureExt;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseBackend, DatabaseConnection,
    EntityTrait, PaginatorTrait, QueryFilter, Set, Statement,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use support::postgres::with_isolated_postgres;
use tokio::sync::Barrier;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_auth_first_registration_is_the_only_active_admin() {
    with_isolated_postgres(|db| async move {
        with_auth_state(db, |state| async move {
            let barrier = Arc::new(Barrier::new(3));
            let first = spawn_registration(
                state.clone(),
                barrier.clone(),
                "first-owner@example.invalid",
                "First Owner",
            );
            let second = spawn_registration(
                state.clone(),
                barrier.clone(),
                "second-owner@example.invalid",
                "Second Owner",
            );

            barrier.wait().await;
            let (first, second) = tokio::join!(first, second);
            let outcomes = [
                first.expect("first registration task should not panic"),
                second.expect("second registration task should not panic"),
            ];

            let mut owner = None;
            let mut rejected = 0;
            for outcome in outcomes {
                match outcome {
                    Ok(Json(response)) => {
                        assert!(
                            owner.replace(response).is_none(),
                            "only one registration may win"
                        );
                    }
                    Err(error) => {
                        rejected += 1;
                        assert_error(error, StatusCode::CONFLICT, "AUTH_REGISTRATION_CLOSED").await;
                    }
                }
            }

            let owner = owner.expect("one concurrent registration should succeed");
            assert_eq!(rejected, 1, "one concurrent registration must be rejected");
            assert_eq!(owner.user.role, "admin");
            assert_eq!(owner.user.status, "active");

            let users = user::Entity::find()
                .all(&state.db)
                .await
                .expect("users should query");
            assert_eq!(users.len(), 1);
            assert_eq!(users[0].role, "admin");
            assert_eq!(users[0].status, "active");
            assert_auth_artifacts_match_owner(&state, &owner).await;

            let sequential_error = register(
                State(state.clone()),
                HeaderMap::new(),
                Json(RegisterRequest {
                    email: "later-user@example.invalid".to_string(),
                    name: "Later User".to_string(),
                    password: "correct horse battery staple".to_string(),
                }),
            )
            .await
            .err()
            .expect("registration must remain closed after setup");
            assert_error(
                sequential_error,
                StatusCode::CONFLICT,
                "AUTH_REGISTRATION_CLOSED",
            )
            .await;

            assert_final_admin_cannot_be_demoted_or_disabled(&state, &owner).await;
            assert_queued_admin_mutations_preserve_an_active_admin(&state, &owner).await;
        })
        .await;
    })
    .await;
}

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_auth_registration_rolls_back_when_refresh_token_write_fails() {
    with_isolated_postgres(|db| async move {
        db.execute(Statement::from_string(
            DatabaseBackend::Postgres,
            "DROP TABLE refresh_tokens".to_string(),
        ))
        .await
        .expect("refresh token table should be removable for the failure-path test");

        with_auth_state(db, |state| async move {
            let error = register(
                State(state.clone()),
                HeaderMap::new(),
                Json(RegisterRequest {
                    email: "atomic-owner@example.invalid".to_string(),
                    name: "Atomic Owner".to_string(),
                    password: "correct horse battery staple".to_string(),
                }),
            )
            .await
            .err()
            .expect("registration must fail when its refresh token cannot be stored");
            assert_error(
                error,
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_DB_ERROR",
            )
            .await;

            assert_eq!(
                user::Entity::find()
                    .count(&state.db)
                    .await
                    .expect("rolled-back users should count"),
                0,
                "the owner must not survive a failed token write"
            );
            assert_eq!(
                user_identity_link::Entity::find()
                    .count(&state.db)
                    .await
                    .expect("rolled-back identity links should count"),
                0,
                "the owner identity must roll back with the registration"
            );
        })
        .await;
    })
    .await;
}

fn spawn_registration(
    state: AppState,
    barrier: Arc<Barrier>,
    email: &'static str,
    name: &'static str,
) -> tokio::task::JoinHandle<Result<Json<AuthResponse>, AppError>> {
    tokio::spawn(async move {
        barrier.wait().await;
        register(
            State(state),
            HeaderMap::new(),
            Json(RegisterRequest {
                email: email.to_string(),
                name: name.to_string(),
                password: "correct horse battery staple".to_string(),
            }),
        )
        .await
    })
}

async fn assert_final_admin_cannot_be_demoted_or_disabled(state: &AppState, owner: &AuthResponse) {
    let owner_id = Uuid::parse_str(&owner.user.id).expect("owner id should be a UUID");
    let auth = AuthUser {
        id: owner_id,
        email: owner.user.email.clone(),
        name: owner.user.name.clone(),
        role: owner.user.role.clone(),
    };

    let Json(renamed) = update_user(
        State(state.clone()),
        auth.clone(),
        Path(owner_id),
        Json(UpdateUserRequest {
            name: Some("Renamed Owner".to_string()),
            role: None,
            status: None,
        }),
    )
    .await
    .expect("safe owner profile updates should remain available");
    assert_eq!(renamed.name, "Renamed Owner");

    for update in [
        UpdateUserRequest {
            name: None,
            role: Some("user".to_string()),
            status: None,
        },
        UpdateUserRequest {
            name: None,
            role: None,
            status: Some("disabled".to_string()),
        },
    ] {
        let error = update_user(
            State(state.clone()),
            auth.clone(),
            Path(owner_id),
            Json(update),
        )
        .await
        .err()
        .expect("the final active administrator must be preserved");
        assert_error(error, StatusCode::BAD_REQUEST, "VALIDATION_ERROR").await;
    }

    let persisted = user::Entity::find_by_id(owner_id)
        .one(&state.db)
        .await
        .expect("owner should query")
        .expect("owner should still exist");
    assert_eq!(persisted.role, "admin");
    assert_eq!(persisted.status, "active");
}

async fn assert_auth_artifacts_match_owner(state: &AppState, owner: &AuthResponse) {
    let owner_id = Uuid::parse_str(&owner.user.id).expect("owner id should be a UUID");
    let claims = state
        .jwt_keys
        .decode(&owner.access_token)
        .expect("owner access token should decode");
    assert_eq!(claims.sub, owner_id);
    assert_eq!(claims.email, owner.user.email);
    assert_eq!(claims.name, owner.user.name);
    assert_eq!(claims.role, owner.user.role);

    let identity = user_identity_link::Entity::find()
        .one(&state.db)
        .await
        .expect("identity link should query")
        .expect("owner identity link should exist");
    assert_eq!(identity.user_id, owner_id);
    assert_eq!(identity.provider, EMAIL_IDENTITY_PROVIDER);
    assert_eq!(identity.subject, owner.user.email);

    let refresh = refresh_token::Entity::find()
        .one(&state.db)
        .await
        .expect("refresh token should query")
        .expect("owner refresh token should exist");
    assert_eq!(refresh.user_id, owner_id);
    let expected_hash = Sha256::digest(owner.refresh_token.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(refresh.token_hash, expected_hash);
}

async fn assert_queued_admin_mutations_preserve_an_active_admin(
    state: &AppState,
    owner: &AuthResponse,
) {
    let owner_id = Uuid::parse_str(&owner.user.id).expect("owner id should be a UUID");
    let owner_model = user::Entity::find_by_id(owner_id)
        .one(&state.db)
        .await
        .expect("owner should query")
        .expect("owner should exist");
    let second_id = Uuid::new_v4();
    let now = Utc::now();
    user::ActiveModel {
        id: Set(second_id),
        email: Set("legacy-admin@example.invalid".to_string()),
        name: Set("Legacy Admin".to_string()),
        password_hash: Set(owner_model.password_hash),
        role: Set("admin".to_string()),
        status: Set("active".to_string()),
        last_login_at: Set(None),
        created_at: Set(now.into()),
        updated_at: Set(now.into()),
    }
    .insert(&state.db)
    .await
    .expect("legacy second administrator should be inserted");

    let owner_auth = AuthUser {
        id: owner_id,
        email: owner.user.email.clone(),
        name: owner.user.name.clone(),
        role: owner.user.role.clone(),
    };
    let barrier = Arc::new(Barrier::new(3));
    let demote = tokio::spawn({
        let state = state.clone();
        let auth = owner_auth.clone();
        let barrier = barrier.clone();
        async move {
            barrier.wait().await;
            update_user(
                State(state),
                auth,
                Path(owner_id),
                Json(UpdateUserRequest {
                    name: None,
                    role: Some("user".to_string()),
                    status: None,
                }),
            )
            .await
        }
    });
    let delete_other = tokio::spawn({
        let state = state.clone();
        let auth = owner_auth;
        let barrier = barrier.clone();
        async move {
            barrier.wait().await;
            delete_user(State(state), auth, Path(second_id)).await
        }
    });

    barrier.wait().await;
    let demote = demote.await.expect("demotion task should not panic");
    let delete_other = delete_other.await.expect("deletion task should not panic");
    assert_ne!(
        demote.is_ok(),
        delete_other.is_ok(),
        "exactly one serialized ownership-removing mutation may succeed"
    );

    let active_admins = user::Entity::find()
        .filter(user::Column::Role.eq("admin"))
        .filter(user::Column::Status.eq("active"))
        .count(&state.db)
        .await
        .expect("active administrators should count");
    assert_eq!(
        active_admins, 1,
        "concurrent admin mutations must preserve one active administrator"
    );
}

async fn assert_error(error: AppError, expected_status: StatusCode, expected_code: &str) {
    let response = error.into_response();
    assert_eq!(response.status(), expected_status);
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("error response body should read");
    let body: Value = serde_json::from_slice(&body).expect("error response should be JSON");
    assert_eq!(body["error"]["code"], expected_code);
}

async fn with_auth_state<F, Fut>(db: DatabaseConnection, test: F)
where
    F: FnOnce(AppState) -> Fut,
    Fut: Future<Output = ()>,
{
    let config = Arc::new(test_server_config());
    let cancel_token = CancellationToken::new();
    let state = ServerBuilder::new(config, db, EventBus::new(32), cancel_token)
        .build()
        .await
        .expect("isolated auth test server should build");

    let outcome = AssertUnwindSafe(test(state.clone())).catch_unwind().await;
    state.cancel_token.cancel();
    state.channels.shutdown().await;
    state.modules.shutdown().await;

    if let Err(payload) = outcome {
        resume_unwind(payload);
    }
}

fn test_server_config() -> ServerConfig {
    let mut config: ServerConfig = toml::from_str(
        r#"
[server]
host = "127.0.0.1"
port = 0
log_level = "error"

[database]
url = "postgres://test.invalid/isolated"
max_connections = 1
min_connections = 0

[auth]
jwt_secret = "test-secret"
server_keypair_path = "server.key"
jwt_expiry_hours = 1
refresh_expiry_days = 1
argon2_memory_kib = 8
argon2_iterations = 1
argon2_parallelism = 1

[modules]
stt = "noop"
tts = "noop"

[llm.roles]
minor = "noop"
major = "noop"
default = "noop"
embedding = "noop"
"#,
    )
    .expect("static auth test config should deserialize");
    config.config_dir =
        std::env::temp_dir().join(format!("alia-auth-test-{}", Uuid::new_v4().simple()));
    config
}
