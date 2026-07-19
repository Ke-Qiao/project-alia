use std::future::Future;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::path::Path;

use alia_server::migrations::run_sql_migrations;
use anyhow::Context;
use futures::FutureExt;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement,
};
use uuid::Uuid;

/// Run a PostgreSQL integration test in a unique schema and always remove it.
///
/// Tests using this helper must be marked `#[ignore = "requires PostgreSQL"]`.
/// The dedicated test command is intentionally required to provide
/// `ALIA_TEST_DATABASE_URL`; a missing database must fail instead of appearing
/// as a successful skipped test.
pub async fn with_isolated_postgres<F, Fut>(test: F)
where
    F: FnOnce(DatabaseConnection) -> Fut,
    Fut: Future<Output = ()>,
{
    let isolated = IsolatedPostgres::provision()
        .await
        .expect("ALIA_TEST_DATABASE_URL must point to a writable PostgreSQL test database");
    let outcome = AssertUnwindSafe(test(isolated.db.clone()))
        .catch_unwind()
        .await;
    let cleanup = isolated.cleanup().await;

    match outcome {
        Ok(()) => cleanup.expect("isolated PostgreSQL schema should be removed"),
        Err(payload) => {
            if let Err(error) = cleanup {
                eprintln!("failed to clean isolated PostgreSQL schema after panic: {error:#}");
            }
            resume_unwind(payload);
        }
    }
}

struct IsolatedPostgres {
    admin: DatabaseConnection,
    db: DatabaseConnection,
    schema: String,
}

impl IsolatedPostgres {
    async fn provision() -> anyhow::Result<Self> {
        let database_url =
            std::env::var("ALIA_TEST_DATABASE_URL").context("ALIA_TEST_DATABASE_URL is not set")?;
        let admin = Database::connect(&database_url)
            .await
            .context("failed to connect to the PostgreSQL test database")?;

        // Extensions are database-scoped. Keep them in public while every test
        // gets its own disposable application schema.
        for extension in ["pgcrypto", "vector"] {
            admin
                .execute(Statement::from_string(
                    DatabaseBackend::Postgres,
                    format!("CREATE EXTENSION IF NOT EXISTS {extension}"),
                ))
                .await
                .with_context(|| {
                    format!(
                        "failed to ensure PostgreSQL extension '{extension}'; use the pgvector test image"
                    )
                })?;
        }

        let schema = format!("alia_test_{}", Uuid::new_v4().simple());
        admin
            .execute(Statement::from_string(
                DatabaseBackend::Postgres,
                format!("CREATE SCHEMA {schema}"),
            ))
            .await
            .context("failed to create isolated PostgreSQL schema")?;

        let isolated_url = append_search_path(&database_url, &schema);
        let mut options = ConnectOptions::new(isolated_url);
        options.max_connections(4).min_connections(1);
        let db = match Database::connect(options).await {
            Ok(db) => db,
            Err(error) => {
                let _ = drop_schema(&admin, &schema).await;
                return Err(error)
                    .context("failed to connect with isolated PostgreSQL search_path");
            }
        };

        let isolated = Self { admin, db, schema };
        if let Err(error) = isolated.verify_search_path().await {
            let cleanup = isolated.cleanup().await;
            return match cleanup {
                Ok(()) => Err(error),
                Err(cleanup_error) => Err(error.context(format!(
                    "isolated schema cleanup also failed: {cleanup_error:#}"
                ))),
            };
        }

        let migrations_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        if let Err(error) = run_sql_migrations(&isolated.db, &migrations_dir).await {
            let cleanup = isolated.cleanup().await;
            return match cleanup {
                Ok(()) => Err(error),
                Err(cleanup_error) => Err(error.context(format!(
                    "isolated schema cleanup also failed: {cleanup_error:#}"
                ))),
            };
        }

        Ok(isolated)
    }

    async fn verify_search_path(&self) -> anyhow::Result<()> {
        let row = self
            .db
            .query_one(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT current_schema() AS schema".to_string(),
            ))
            .await
            .context("failed to inspect isolated PostgreSQL search_path")?
            .context("current_schema() returned no row")?;
        let current_schema: String = row.try_get("", "schema")?;
        anyhow::ensure!(
            current_schema == self.schema,
            "isolated PostgreSQL search_path resolved to '{current_schema}', expected '{}'",
            self.schema
        );
        Ok(())
    }

    async fn cleanup(self) -> anyhow::Result<()> {
        let db_close = self.db.close().await;
        let schema_drop = drop_schema(&self.admin, &self.schema).await;
        let admin_close = self.admin.close().await;

        db_close.context("failed to close isolated PostgreSQL pool")?;
        schema_drop?;
        admin_close.context("failed to close PostgreSQL admin pool")?;
        Ok(())
    }
}

fn append_search_path(database_url: &str, schema: &str) -> String {
    let separator = if database_url.contains('?') { '&' } else { '?' };
    format!("{database_url}{separator}options[search_path]={schema},public")
}

async fn drop_schema(db: &DatabaseConnection, schema: &str) -> anyhow::Result<()> {
    db.execute(Statement::from_string(
        DatabaseBackend::Postgres,
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
    ))
    .await
    .context("failed to remove isolated PostgreSQL schema")?;
    Ok(())
}
