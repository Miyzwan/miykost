mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use chrono::{Datelike, Duration};
use http_body_util::BodyExt;
use miykost::{
    billing, ledger,
    period::{Period, today_wib},
    rooms, settings,
};
use sqlx::SqlitePool;
use tower::ServiceExt;

async fn body(res: axum::response::Response) -> String {
    String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

async fn get(app: &axum::Router, cookie: &str, uri: &str) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::get(uri)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn post(app: &axum::Router, cookie: &str, uri: &str, form: &str) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::post(uri)
                .header(header::COOKIE, cookie)
                .header("hx-request", "true")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(form.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// Room with one payer, checked in long enough ago to be billed.
async fn room_with_tenant(pool: &SqlitePool, name: &str, tenant: &str, phone: &str) -> i64 {
    let mut conn = pool.acquire().await.unwrap();
    let id = rooms::create_room(&mut conn, name, "").await.unwrap();
    rooms::check_in(
        &mut conn,
        id,
        rooms::NewTenant {
            name: tenant.into(),
            phone: phone.into(),
            emergency_contact: String::new(),
            check_in: today_wib() - Duration::days(400),
        },
        today_wib(),
    )
    .await
    .unwrap();
    id
}

async fn set_start(pool: &SqlitePool, start: Period, due_day: u32) {
    let mut conn = pool.acquire().await.unwrap();
    let mut s = settings::load(&mut conn).await.unwrap();
    s.start_period = Some(start);
    s.due_day = due_day;
    settings::save(&mut conn, &s).await.unwrap();
}

#[tokio::test]
async fn redirects_to_setup_before_start() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let res = get(&app, &cookie, "/").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()[header::LOCATION], "/setup");
}

#[tokio::test]
async fn setup_saves_start_and_then_redirects_to_settings() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let res = post(&app, &cookie, "/setup", "start_period=bogus").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let period = Period::of(today_wib());
    let res = post(&app, &cookie, "/setup", &format!("start_period={period}")).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()[header::LOCATION], "/");
    let res = get(&app, &cookie, "/setup").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()[header::LOCATION], "/settings");
}

#[tokio::test]
async fn home_lists_late_first() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let today = today_wib();
    // Due day 1 of the month before "today" is impossible to guarantee, so
    // start last month: its bill is always past due.
    let start = Period::of(today.with_day(1).unwrap() - Duration::days(1));
    set_start(&pool, start, 10).await;
    let paid = room_with_tenant(&pool, "A-Lunas", "Andi", "081234567890").await;
    let late = room_with_tenant(&pool, "Z-Telat", "Budi", "081234567891").await;
    {
        let mut tx = pool.begin().await.unwrap();
        billing::ensure_bills(&mut tx, today).await.unwrap();
        ledger::pay_all(&mut tx, paid, today, ledger::Method::Cash)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let _ = late;
    let html = body(get(&app, &cookie, "/").await).await;
    let i_late = html.find("Z-Telat").expect("late room");
    let i_paid = html.find("A-Lunas").expect("paid room");
    assert!(i_late < i_paid, "late room must come first");
    assert!(html.contains("TELAT"));
    assert!(html.contains("https://wa.me/6281234567891?text="));
}

#[tokio::test]
async fn pay_all_twice_one_payment() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    set_start(&pool, Period::of(today_wib()), 10).await;
    let room = room_with_tenant(&pool, "01", "Andi", "081234567890").await;
    // Opening Beranda generates the month's bills.
    assert_eq!(get(&app, &cookie, "/").await.status(), StatusCode::OK);
    let uri = format!("/rooms/{room}/pay-all");
    let res = post(&app, &cookie, &uri, "method=qris").await;
    assert_eq!(res.status(), StatusCode::OK);
    let res = post(&app, &cookie, &uri, "method=qris").await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("badge-lunas"), "{html}");
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
    let m: String = sqlx::query_scalar("SELECT method FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(m, "qris");

    let res = post(&app, &cookie, "/rooms/9999/pay-all", "method=cash").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = post(&app, &cookie, &uri, "method=gopay").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn arrears_in_sisa() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let today = today_wib();
    let prev = Period::of(today.with_day(1).unwrap() - Duration::days(1));
    set_start(&pool, prev, 10).await;
    room_with_tenant(&pool, "01", "Andi", "081234567890").await;
    let html = body(get(&app, &cookie, "/").await).await;
    assert!(html.contains("Rp1.500.000"), "{html}");
}
