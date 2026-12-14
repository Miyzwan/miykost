#![allow(dead_code)]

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

use axum::{body::Body, http::Request};
use tower::ServiceExt;

/// Create user `owner`/`rahasia123`, log in, and return the `Cookie` header value.
pub async fn login(app: &Router, pool: &SqlitePool) -> String {
    let mut conn = pool.acquire().await.expect("acquire");
    miykost::auth::create_user(&mut conn, "owner", "rahasia123")
        .await
        .expect("create user");
    drop(conn);
    let res = app
        .clone()
        .oneshot(
            Request::post("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("username=owner&password=rahasia123"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), 303, "login must succeed");
    cookie_header(&res)
}

/// `name=value` part of the first `Set-Cookie` header.
pub fn cookie_header(res: &axum::response::Response) -> String {
    let sc = res
        .headers()
        .get("set-cookie")
        .expect("set-cookie")
        .to_str()
        .unwrap();
    sc.split(';').next().unwrap().to_string()
}
