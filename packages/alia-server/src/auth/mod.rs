pub mod identity;
pub mod jwt;
pub mod middleware;
pub mod password;
pub mod user_identity;

use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseTransaction, DbErr, Statement};

pub use identity::{ServerKeypair, ensure_server_keypair, load_server_keypair};
pub use jwt::JwtKeys;
pub use middleware::AuthUser;
pub use password::{hash_password, verify_password};
pub use user_identity::{
    EMAIL_IDENTITY_PROVIDER, IdentityAssertion, ResolvedIdentity, VOICEPRINT_IDENTITY_PROVIDER,
    resolve_identity_assertion,
};

/// Serialize changes that can affect the single-user ownership invariant.
///
/// A row lock cannot protect first registration because `users` is empty at
/// that point. PostgreSQL's table lock covers that gap and is released when
/// the surrounding transaction finishes.
pub(crate) async fn lock_user_accounts(transaction: &DatabaseTransaction) -> Result<(), DbErr> {
    transaction
        .execute(Statement::from_string(
            DatabaseBackend::Postgres,
            "LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE".to_string(),
        ))
        .await?;
    Ok(())
}
