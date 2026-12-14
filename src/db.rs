use anyhow::Context;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use std::path::Path;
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

/// Write a consistent snapshot of the database to `dest` (`VACUUM INTO`).
/// Refuses to overwrite an existing file.
pub async fn backup(pool: &SqlitePool, dest: &Path) -> anyhow::Result<()> {
    if dest.exists() {
        anyhow::bail!("File tujuan sudah ada: {}", dest.display());
    }
    let dest_str = dest
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Path tujuan bukan UTF-8"))?;
    sqlx::query("VACUUM INTO ?")
        .bind(dest_str)
        .execute(pool)
        .await
        .with_context(|| format!("Gagal membuat backup ke {}", dest.display()))?;
    Ok(())
}
