use anyhow::Context;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use std::str::FromStr;

/// Create the pool (foreign keys on, WAL) and run migrations.
pub async fn connect(url: &str) -> anyhow::Result<SqlitePool> {
    let options = SqliteConnectOptions::from_str(url)
        .with_context(|| format!("invalid database url {url:?}"))?
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal);

    let mut pool_options = SqlitePoolOptions::new();
    if url.contains(":memory:") {
        // Each in-memory connection is its own database; keep exactly one.
        pool_options = pool_options.max_connections(1);
    }
    let pool = pool_options.connect_with(options).await?;
    sqlx::migrate!().run(&pool).await?;
    Ok(pool)
}
