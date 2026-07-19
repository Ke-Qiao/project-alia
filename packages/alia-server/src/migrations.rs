use std::path::Path;

use anyhow::Context;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};

/// Apply every unapplied SQL migration in filename order.
///
/// The caller supplies the migration directory so the server binary and
/// integration tests execute the exact same migration path without depending
/// on their current working directory.
pub async fn run_sql_migrations(
    db: &DatabaseConnection,
    migrations_dir: &Path,
) -> anyhow::Result<()> {
    db.execute(Statement::from_string(
        DatabaseBackend::Postgres,
        r#"
        CREATE TABLE IF NOT EXISTS schema_migrations (
            version TEXT PRIMARY KEY,
            applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )
        "#,
    ))
    .await
    .context("failed to ensure schema_migrations table")?;

    let mut files = std::fs::read_dir(migrations_dir)
        .with_context(|| {
            format!(
                "failed to read migrations directory {}",
                migrations_dir.display()
            )
        })?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("sql"))
        .collect::<Vec<_>>();
    files.sort();

    for path in files {
        let version = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| anyhow::anyhow!("invalid migration filename: {}", path.display()))?
            .to_string();

        let check_sql = format!(
            "SELECT 1 FROM schema_migrations WHERE version = '{}' LIMIT 1",
            version.replace('\'', "''")
        );
        if db
            .query_one(Statement::from_string(DatabaseBackend::Postgres, check_sql))
            .await?
            .is_some()
        {
            continue;
        }

        let sql = std::fs::read_to_string(&path)
            .with_context(|| format!("failed reading migration {}", path.display()))?;

        let statements = split_sql_statements(&sql);
        if statements.is_empty() {
            tracing::warn!(migration = %version, "migration file has no executable SQL statements");
        }

        for (idx, stmt) in statements.iter().enumerate() {
            if let Err(error) = db
                .execute(Statement::from_string(
                    DatabaseBackend::Postgres,
                    stmt.clone(),
                ))
                .await
            {
                let error_text = error.to_string();
                let statement_lower = stmt.to_ascii_lowercase();
                if statement_lower.contains("create extension")
                    && statement_lower.contains("vector")
                    && error_text.contains("extension \"vector\" is not available")
                {
                    anyhow::bail!(
                        "pgvector extension is required but not installed on this PostgreSQL instance. \
Install pgvector first (e.g. package 'postgresql-<version>-pgvector' or enable via your managed DB), \
then run the server again."
                    );
                }

                return Err(anyhow::Error::new(error).context(format!(
                    "failed applying migration {} (statement #{})",
                    path.display(),
                    idx + 1
                )));
            }
        }

        let record_sql = format!(
            "INSERT INTO schema_migrations (version) VALUES ('{}')",
            version.replace('\'', "''")
        );
        db.execute(Statement::from_string(
            DatabaseBackend::Postgres,
            record_sql,
        ))
        .await
        .with_context(|| format!("failed recording migration {version}"))?;

        tracing::info!(migration = %version, "applied SQL migration");
    }

    Ok(())
}

fn split_sql_statements(sql: &str) -> Vec<String> {
    let mut statements = Vec::new();
    let mut current = String::new();

    for line in sql.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("--") {
            continue;
        }

        current.push_str(line);
        current.push('\n');

        if line.trim_end().ends_with(';') {
            let statement = current.trim();
            if !statement.is_empty() {
                statements.push(statement.to_string());
            }
            current.clear();
        }
    }

    let tail = current.trim();
    if !tail.is_empty() {
        statements.push(tail.to_string());
    }

    statements
}
