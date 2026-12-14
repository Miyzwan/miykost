use anyhow::Context;
use sqlx::Connection;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePoolOptions};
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

fn dest_str(dest: &Path) -> anyhow::Result<&str> {
    if dest.exists() {
        anyhow::bail!("File tujuan sudah ada: {}", dest.display());
    }
    dest.to_str()
        .ok_or_else(|| anyhow::anyhow!("Path tujuan bukan UTF-8"))
}

/// Write a consistent snapshot of the database to `dest` (`VACUUM INTO`).
/// Refuses to overwrite an existing file.
pub async fn backup(pool: &SqlitePool, dest: &Path) -> anyhow::Result<()> {
    let dest_str = dest_str(dest)?;
    sqlx::query("VACUUM INTO ?")
        .bind(dest_str)
        .execute(pool)
        .await
        .with_context(|| format!("Gagal membuat backup ke {}", dest.display()))?;
    Ok(())
}

/// Backup CLI: snapshot the existing database at `url` to `dest`. Never
/// creates the source (a wrong path must not yield an empty "backup") and
/// does not run migrations on it.
pub async fn backup_database(url: &str, dest: &Path) -> anyhow::Result<()> {
    let options = SqliteConnectOptions::from_str(url)
        .with_context(|| format!("invalid database url {url:?}"))?
        .create_if_missing(false);
    let source = options.get_filename();
    if url.contains(":memory:") || !source.exists() {
        anyhow::bail!("Database tidak ditemukan: {}", source.display());
    }
    let dest_str = dest_str(dest)?;
    let mut conn = SqliteConnection::connect_with(&options).await?;
    sqlx::query("VACUUM INTO ?")
        .bind(dest_str)
        .execute(&mut conn)
        .await
        .with_context(|| format!("Gagal membuat backup ke {}", dest.display()))?;
    conn.close().await?;
    Ok(())
}
