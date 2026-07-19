use axum::extract::{FromRequestParts, Request};
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::Response;
use sea_orm::EntityTrait;
use uuid::Uuid;

use crate::entity::user;
use crate::error::AppError;
use crate::state::AppState;

/// Authenticated user extracted from JWT
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub role: String,
}

impl AuthUser {
    pub fn is_admin(&self) -> bool {
        self.role == "admin"
    }

    /// Require the current database-backed user to be an administrator.
    ///
    /// `AuthUser` is refreshed from the users table by the extractor, so this
    /// check does not trust a stale role embedded in the access token.
    #[allow(clippy::result_large_err)]
    pub fn require_admin(&self) -> Result<(), AppError> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(AppError::Forbidden)
        }
    }
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let auth_header = parts
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| AppError::Auth("Missing authorization header".into()))?;

        let token = auth_header
            .strip_prefix("Bearer ")
            .ok_or_else(|| AppError::Auth("Invalid authorization format".into()))?;

        let claims = state
            .jwt_keys
            .decode(token)
            .map_err(|_| AppError::Auth("Invalid or expired token".into()))?;

        let user = user::Entity::find_by_id(claims.sub)
            .one(&state.db)
            .await?
            .ok_or_else(|| AppError::Auth("Authenticated user no longer exists".into()))?;
        if user.status != "active" {
            return Err(AppError::Auth("Authenticated user is not active".into()));
        }

        Ok(AuthUser {
            id: user.id,
            email: user.email,
            name: user.name,
            role: user.role,
        })
    }
}

/// Auth middleware for protected routes
pub async fn require_auth(request: Request, next: Next) -> Response {
    // The actual auth check happens in FromRequestParts for AuthUser
    // This middleware can be used for additional logic like rate limiting
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(role: &str) -> AuthUser {
        AuthUser {
            id: Uuid::new_v4(),
            email: "user@example.invalid".to_string(),
            name: "Test User".to_string(),
            role: role.to_string(),
        }
    }

    #[test]
    fn require_admin_accepts_only_admin_role() {
        assert!(user("admin").require_admin().is_ok());
        assert!(matches!(
            user("user").require_admin(),
            Err(AppError::Forbidden)
        ));
    }
}
