use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{Duration, Utc};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::auth::{EMAIL_IDENTITY_PROVIDER, hash_password, lock_user_accounts, verify_password};
use crate::entity::{refresh_token, user, user_identity_link};
use crate::error::{AppError, Result};
use crate::state::AppState;

const ROLE_ADMIN: &str = "admin";
const STATUS_ACTIVE: &str = "active";

#[derive(Deserialize, ToSchema)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Deserialize, ToSchema)]
pub struct RegisterRequest {
    pub email: String,
    pub name: String,
    pub password: String,
}

#[derive(Deserialize, ToSchema)]
pub struct RefreshRequest {
    pub refresh_token: String,
}

#[derive(Serialize, ToSchema)]
pub struct AuthResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub user: UserInfo,
}

#[derive(Serialize, ToSchema)]
pub struct UserInfo {
    pub id: String,
    pub email: String,
    pub name: String,
    pub role: String,
    pub status: String,
}

#[derive(Serialize, ToSchema)]
pub struct TokenResponse {
    pub access_token: String,
    pub refresh_token: String,
}

fn normalize_email(email: &str) -> Result<String> {
    let email = email.trim().to_ascii_lowercase();
    if email.len() > 254 || !email.contains('@') {
        return Err(AppError::Validation("invalid email address".into()));
    }
    Ok(email)
}

fn validate_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 120 {
        return Err(AppError::Validation(
            "name must be between 1 and 120 characters".into(),
        ));
    }
    Ok(name.to_string())
}

fn validate_password(password: &str) -> Result<()> {
    if password.len() < 8 {
        return Err(AppError::Validation(
            "password must be at least 8 characters".into(),
        ));
    }
    Ok(())
}

fn user_info(user: &user::Model) -> UserInfo {
    UserInfo {
        id: user.id.to_string(),
        email: user.email.clone(),
        name: user.name.clone(),
        role: user.role.clone(),
        status: user.status.clone(),
    }
}

fn random_refresh_token() -> String {
    let bytes: [u8; 32] = rand::random();
    URL_SAFE_NO_PAD.encode(bytes)
}

fn hash_refresh_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn request_user_agent(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.chars().take(512).collect())
}

fn prepare_refresh_token(
    state: &AppState,
    user_id: Uuid,
    headers: &HeaderMap,
) -> (String, refresh_token::ActiveModel) {
    let refresh = random_refresh_token();
    let token_hash = hash_refresh_token(&refresh);
    let now = Utc::now();
    let expires_at = now + Duration::days(state.config.auth.refresh_expiry_days as i64);

    (
        refresh,
        refresh_token::ActiveModel {
            id: Set(Uuid::new_v4()),
            user_id: Set(user_id),
            token_hash: Set(token_hash),
            user_agent: Set(request_user_agent(headers)),
            ip_address: Set(None),
            issued_at: Set(now.into()),
            expires_at: Set(expires_at.into()),
            revoked_at: Set(None),
        },
    )
}

async fn issue_refresh_token(
    state: &AppState,
    user_id: Uuid,
    headers: &HeaderMap,
) -> Result<String> {
    let (refresh, active) = prepare_refresh_token(state, user_id, headers);
    active.insert(&state.db).await?;

    Ok(refresh)
}

async fn issue_auth_response(
    state: &AppState,
    user: &user::Model,
    headers: &HeaderMap,
) -> Result<AuthResponse> {
    let access_token = state
        .jwt_keys
        .encode(
            user.id,
            &user.email,
            &user.name,
            &user.role,
            state.config.auth.jwt_expiry_hours,
        )
        .map_err(AppError::Internal)?;
    let refresh_token = issue_refresh_token(state, user.id, headers).await?;

    Ok(AuthResponse {
        access_token,
        refresh_token,
        user: user_info(user),
    })
}

async fn find_active_user_by_email(state: &AppState, email: &str) -> Result<Option<user::Model>> {
    Ok(user::Entity::find()
        .filter(user::Column::Email.eq(email))
        .filter(user::Column::Status.eq(STATUS_ACTIVE))
        .one(&state.db)
        .await?)
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/login",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Login successful", body = AuthResponse),
        (status = 401, description = "Invalid credentials")
    )
)]
pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Result<Json<AuthResponse>> {
    let email = normalize_email(&req.email)?;
    let Some(user) = find_active_user_by_email(&state, &email).await? else {
        return Err(AppError::Auth("invalid email or password".into()));
    };

    let password_ok = verify_password(&req.password, &user.password_hash)
        .await
        .map_err(AppError::Internal)?;
    if !password_ok {
        return Err(AppError::Auth("invalid email or password".into()));
    }

    let now = Utc::now();
    let mut active: user::ActiveModel = user.clone().into();
    active.last_login_at = Set(Some(now.into()));
    active.updated_at = Set(now.into());
    let user = active.update(&state.db).await?;

    Ok(Json(issue_auth_response(&state, &user, &headers).await?))
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/register",
    tag = "auth",
    request_body = RegisterRequest,
    responses(
        (status = 200, description = "Registration successful", body = AuthResponse),
        (status = 400, description = "Validation error"),
        (status = 409, description = "Initial administrator already exists; registration is closed")
    )
)]
pub async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> Result<Json<AuthResponse>> {
    let email = normalize_email(&req.email)?;
    let name = validate_name(&req.name)?;
    validate_password(&req.password)?;

    // Registration is only the first-run owner bootstrap. This fast path
    // avoids hashing a password once setup has already completed; the locked
    // check below remains the authority for concurrent first requests.
    if user::Entity::find().count(&state.db).await? > 0 {
        return Err(AppError::RegistrationClosed);
    }

    let now = Utc::now();
    let user_id = Uuid::new_v4();
    let password_hash = hash_password(&req.password)
        .await
        .map_err(AppError::Internal)?;
    // Prepare all response token material before the bootstrap transaction.
    // If access-token encoding fails, no ownership rows have been written.
    let access_token = state
        .jwt_keys
        .encode(
            user_id,
            &email,
            &name,
            ROLE_ADMIN,
            state.config.auth.jwt_expiry_hours,
        )
        .map_err(AppError::Internal)?;
    let (refresh_token, refresh_active) = prepare_refresh_token(&state, user_id, &headers);

    let transaction = state.db.begin().await?;
    lock_user_accounts(&transaction).await?;
    if user::Entity::find().count(&transaction).await? > 0 {
        transaction.rollback().await?;
        return Err(AppError::RegistrationClosed);
    }

    let new_user = user::ActiveModel {
        id: Set(user_id),
        email: Set(email.clone()),
        name: Set(name),
        password_hash: Set(password_hash),
        role: Set(ROLE_ADMIN.to_string()),
        status: Set(STATUS_ACTIVE.to_string()),
        last_login_at: Set(Some(now.into())),
        created_at: Set(now.into()),
        updated_at: Set(now.into()),
    }
    .insert(&transaction)
    .await?;

    user_identity_link::ActiveModel {
        id: Set(Uuid::new_v4()),
        user_id: Set(user_id),
        provider: Set(EMAIL_IDENTITY_PROVIDER.to_string()),
        subject: Set(email),
        label: Set(Some("Primary email".to_string())),
        confidence_threshold: Set(None),
        metadata: Set(serde_json::json!({})),
        verified_at: Set(Some(now.into())),
        created_at: Set(now.into()),
        updated_at: Set(now.into()),
    }
    .insert(&transaction)
    .await?;

    // Refresh-token persistence participates in the same transaction as the
    // owner and identity link, so registration cannot close without returning
    // a usable token pair.
    refresh_active.insert(&transaction).await?;

    transaction.commit().await?;

    Ok(Json(AuthResponse {
        access_token,
        refresh_token,
        user: user_info(&new_user),
    }))
}

#[utoipa::path(
    post,
    path = "/api/v1/auth/refresh",
    tag = "auth",
    request_body = RefreshRequest,
    responses(
        (status = 200, description = "Token refreshed", body = TokenResponse),
        (status = 401, description = "Invalid refresh token")
    )
)]
pub async fn refresh(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RefreshRequest>,
) -> Result<Json<TokenResponse>> {
    let token_hash = hash_refresh_token(req.refresh_token.trim());
    let Some(stored) = refresh_token::Entity::find()
        .filter(refresh_token::Column::TokenHash.eq(token_hash))
        .one(&state.db)
        .await?
    else {
        return Err(AppError::Auth("invalid refresh token".into()));
    };

    let now = Utc::now();
    let now_db = now.into();
    if stored.revoked_at.is_some() || stored.expires_at <= now_db {
        return Err(AppError::Auth("invalid refresh token".into()));
    }

    let Some(user) = user::Entity::find_by_id(stored.user_id)
        .one(&state.db)
        .await?
    else {
        return Err(AppError::Auth("invalid refresh token".into()));
    };
    if user.status != STATUS_ACTIVE {
        return Err(AppError::Auth("user is not active".into()));
    }

    let mut revoke: refresh_token::ActiveModel = stored.into();
    revoke.revoked_at = Set(Some(now_db));
    revoke.update(&state.db).await?;

    let access_token = state
        .jwt_keys
        .encode(
            user.id,
            &user.email,
            &user.name,
            &user.role,
            state.config.auth.jwt_expiry_hours,
        )
        .map_err(AppError::Internal)?;
    let refresh_token = issue_refresh_token(&state, user.id, &headers).await?;

    Ok(Json(TokenResponse {
        access_token,
        refresh_token,
    }))
}

pub async fn logout(
    State(state): State<AppState>,
    Json(req): Json<RefreshRequest>,
) -> Result<Json<serde_json::Value>> {
    let token_hash = hash_refresh_token(req.refresh_token.trim());
    if let Some(stored) = refresh_token::Entity::find()
        .filter(refresh_token::Column::TokenHash.eq(token_hash))
        .one(&state.db)
        .await?
    {
        if stored.revoked_at.is_none() {
            let mut revoke: refresh_token::ActiveModel = stored.into();
            revoke.revoked_at = Set(Some(Utc::now().into()));
            revoke.update(&state.db).await?;
        }
    }

    Ok(Json(serde_json::json!({"success": true})))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/login", post(login))
        .route("/auth/register", post(register))
        .route("/auth/refresh", post(refresh))
        .route("/auth/logout", post(logout))
}
