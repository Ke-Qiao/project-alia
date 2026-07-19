mod support;

use std::future::Future;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::sync::Arc;

use alia_server::api;
use alia_server::api::auth::{RegisterRequest, register};
use alia_server::config::ServerConfig;
use alia_server::entity::user;
use alia_server::event::EventBus;
use alia_server::module::ServerBuilder;
use alia_server::settings::registry::{REDACTED_SECRET_VALUE, SettingSchema};
use alia_server::state::AppState;
use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::Response;
use chrono::Utc;
use futures::FutureExt;
use sea_orm::{ActiveModelTrait, DatabaseConnection, Set};
use serde_json::{Value, json};
use support::postgres::with_isolated_postgres;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;

const SECRET_KEY: &str = "core.providers.llm.integration.api_key";
const ORIGINAL_SECRET: &str = "original-provider-secret";

#[tokio::test]
#[ignore = "requires PostgreSQL"]
async fn postgres_settings_api_is_admin_only_and_never_returns_secret_values() {
    with_isolated_postgres(|db| async move {
        with_settings_state(db, |state| async move {
            state
                .settings
                .register(
                    SECRET_KEY,
                    json!(ORIGINAL_SECRET),
                    SettingSchema {
                        label: "Integration API key".to_string(),
                        description: None,
                        value_type: "secret".to_string(),
                        default: Some(json!("default-must-not-leak")),
                        options: None,
                        requires_restart: false,
                        secret: true,
                    },
                )
                .await;

            let owner = register(
                State(state.clone()),
                HeaderMap::new(),
                Json(RegisterRequest {
                    email: "settings-owner@example.invalid".to_string(),
                    name: "Settings Owner".to_string(),
                    password: "correct horse battery staple".to_string(),
                }),
            )
            .await
            .expect("owner registration should succeed")
            .0;
            let member_token = insert_legacy_member(&state).await;
            let app = api::routes().with_state(state.clone());
            let settings_path = state.config.resolve_path("settings.toml");

            let member_get = app
                .clone()
                .oneshot(settings_request(Method::GET, &member_token, None))
                .await
                .expect("member settings request should complete");
            assert_forbidden(member_get).await;

            let member_patch = app
                .clone()
                .oneshot(settings_request(
                    Method::PATCH,
                    &member_token,
                    Some(setting_update(json!("member-overwrite"))),
                ))
                .await
                .expect("member settings update should complete");
            assert_forbidden(member_patch).await;
            assert_eq!(
                state.settings.get(SECRET_KEY).await,
                Some(json!(ORIGINAL_SECRET))
            );
            assert!(
                !settings_path.exists(),
                "a forbidden update must not persist settings"
            );

            let admin_get = app
                .clone()
                .oneshot(settings_request(Method::GET, &owner.access_token, None))
                .await
                .expect("admin settings request should complete");
            assert_eq!(admin_get.status(), StatusCode::OK);
            let admin_get = response_json(admin_get).await;
            assert_eq!(admin_get[SECRET_KEY]["value"], REDACTED_SECRET_VALUE);
            assert!(admin_get[SECRET_KEY]["schema"].get("default").is_none());
            let serialized = serde_json::to_string(&admin_get).expect("settings should serialize");
            assert!(!serialized.contains(ORIGINAL_SECRET));
            assert!(!serialized.contains("default-must-not-leak"));

            for placeholder in [
                json!(REDACTED_SECRET_VALUE),
                json!(""),
                serde_json::Value::Null,
            ] {
                let response = app
                    .clone()
                    .oneshot(settings_request(
                        Method::PATCH,
                        &owner.access_token,
                        Some(setting_update(placeholder)),
                    ))
                    .await
                    .expect("admin placeholder update should complete");
                assert_eq!(response.status(), StatusCode::OK);
                let response = response_json(response).await;
                assert_eq!(response["changed"], json!([]));
                assert_eq!(response["ignored_secret_values"], json!([SECRET_KEY]));
                assert_eq!(
                    state.settings.get(SECRET_KEY).await,
                    Some(json!(ORIGINAL_SECRET))
                );
                assert!(!settings_path.exists());
            }

            let replacement = app
                .oneshot(settings_request(
                    Method::PATCH,
                    &owner.access_token,
                    Some(setting_update(json!("replacement-provider-secret"))),
                ))
                .await
                .expect("admin secret replacement should complete");
            assert_eq!(replacement.status(), StatusCode::OK);
            let replacement = response_json(replacement).await;
            assert_eq!(replacement["changed"], json!([SECRET_KEY]));
            assert_eq!(replacement["ignored_secret_values"], json!([]));
            assert_eq!(
                state.settings.get(SECRET_KEY).await,
                Some(json!("replacement-provider-secret"))
            );
            assert!(settings_path.exists());
        })
        .await;
    })
    .await;
}

fn settings_request(method: Method, token: &str, body: Option<Value>) -> Request<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri("/api/v1/settings")
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let body = match body {
        Some(body) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    request.body(body).expect("settings request should build")
}

fn setting_update(value: Value) -> Value {
    let mut update = serde_json::Map::new();
    update.insert(SECRET_KEY.to_string(), value);
    Value::Object(update)
}

async fn assert_forbidden(response: Response) {
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = response_json(response).await;
    assert_eq!(body["error"]["code"], "AUTH_FORBIDDEN");
}

async fn response_json(response: Response) -> Value {
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should read");
    serde_json::from_slice(&body).expect("response should contain JSON")
}

async fn insert_legacy_member(state: &AppState) -> String {
    let id = Uuid::new_v4();
    let now = Utc::now();
    user::ActiveModel {
        id: Set(id),
        email: Set("settings-member@example.invalid".to_string()),
        name: Set("Settings Member".to_string()),
        password_hash: Set("unused-in-handler-test".to_string()),
        role: Set("user".to_string()),
        status: Set("active".to_string()),
        last_login_at: Set(None),
        created_at: Set(now.into()),
        updated_at: Set(now.into()),
    }
    .insert(&state.db)
    .await
    .expect("legacy member should insert");

    state
        .jwt_keys
        .encode(
            id,
            "settings-member@example.invalid",
            "Settings Member",
            "user",
            state.config.auth.jwt_expiry_hours,
        )
        .expect("member token should encode")
}

async fn with_settings_state<F, Fut>(db: DatabaseConnection, test: F)
where
    F: FnOnce(AppState) -> Fut,
    Fut: Future<Output = ()>,
{
    let config = Arc::new(test_server_config());
    let config_dir = config.config_dir.clone();
    let cancel_token = CancellationToken::new();
    let state = ServerBuilder::new(config, db, EventBus::new(32), cancel_token)
        .build()
        .await
        .expect("isolated settings test server should build");

    let outcome = AssertUnwindSafe(test(state.clone())).catch_unwind().await;
    state.cancel_token.cancel();
    state.channels.shutdown().await;
    state.modules.shutdown().await;
    if config_dir.exists() {
        let _ = std::fs::remove_dir_all(config_dir);
    }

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
    .expect("static settings test config should deserialize");
    config.config_dir =
        std::env::temp_dir().join(format!("alia-settings-test-{}", Uuid::new_v4().simple()));
    config
}
