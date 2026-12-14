use axum::Router;
use miykost::{AppState, auth::LoginLimiter, build_app, db};
use sqlx::SqlitePool;
use std::sync::Arc;

pub async fn test_app() -> (Router, SqlitePool) {
    let pool = db::connect("sqlite::memory:").await.expect("connect");
    let state = AppState {
        pool: pool.clone(),
        cookie_secure: false,
        login_limiter: Arc::new(LoginLimiter::default()),
    };
    (build_app(state), pool)
}
