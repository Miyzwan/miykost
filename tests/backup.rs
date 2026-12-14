use miykost::db;
use sqlx::Row;
use std::path::{Path, PathBuf};

fn unique_path(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "miykost-test-{tag}-{}-{nanos}.db",
        std::process::id()
    ))
}

fn cleanup(p: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", p.display()));
    }
}

#[tokio::test]
async fn backup_produces_readable_copy() {
    let src = unique_path("src");
    let pool = db::connect(&format!("sqlite://{}?mode=rwc", src.display()))
        .await
        .expect("connect source");
    sqlx::query("INSERT INTO rooms (name) VALUES ('A1')")
        .execute(&pool)
        .await
        .unwrap();

    let dest = unique_path("copy");
    db::backup(&pool, &dest).await.expect("backup");

    let copy = db::connect(&format!("sqlite://{}?mode=rw", dest.display()))
        .await
        .expect("open copy");
    let n: i64 = sqlx::query("SELECT COUNT(*) FROM rooms")
        .fetch_one(&copy)
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 1);

    // Second backup to the same path must be refused.
    let err = db::backup(&pool, &dest).await.unwrap_err();
    assert!(err.to_string().contains("File tujuan sudah ada"));

    copy.close().await;
    pool.close().await;
    cleanup(&dest);
    cleanup(&src);
}
