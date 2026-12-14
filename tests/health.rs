mod common;

use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use tower::ServiceExt;

#[tokio::test]
async fn healthz_ok() {
    let (app, _pool) = common::test_app().await;
    let res = app
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"ok");
}

#[tokio::test]
async fn migrations_seed_defaults() {
    let (_app, pool) = common::test_app().await;
    let row: (i64, i64, i64, i64) =
        sqlx::query_as("SELECT price_1, price_2, price_3, due_day FROM settings")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, (750000, 800000, 900000, 10));
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM expense_categories")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 7);
}
