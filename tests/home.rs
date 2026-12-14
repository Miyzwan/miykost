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
    assert!(!html.contains("class=\"dashboard-room-grid\""));
    let bills = body(get(&app, &cookie, "/bills").await).await;
    assert!(bills.contains("https://wa.me/6281234567891?text="));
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
    assert_eq!(res.headers()["hx-refresh"], "true");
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
    // Invalid method: the row comes back with an inline error (200 so htmx swaps it).
    let res = post(&app, &cookie, &uri, "method=gopay").await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("Metode pembayaran tidak valid"), "{html}");
    assert!(html.contains(&format!("id=\"room-{room}\"")), "{html}");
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

fn months_back(p: Period, n: usize) -> Period {
    (0..n).fold(p, |p, _| p.prev())
}

#[tokio::test]
async fn setup_start_month_is_bounded_and_previews_bill_count() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let now = Period::of(today_wib());
    room_with_tenant(&pool, "01", "Andi", "081234567890").await;
    room_with_tenant(&pool, "02", "Budi", "081234567891").await;

    let html = body(get(&app, &cookie, "/setup").await).await;
    assert!(html.contains("Akan dibuat 2 tagihan"), "{html}");

    let expected = format!(
        "Bulan mulai harus antara {} dan {}",
        months_back(now, 2).label(),
        now.label()
    );
    for bad in [
        "0001-01".to_string(),
        now.next().to_string(),
        months_back(now, 3).to_string(),
    ] {
        let res = post(&app, &cookie, "/setup", &format!("start_period={bad}")).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
        let html = body(res).await;
        assert!(html.contains(&expected), "{bad}: {html}");
        assert!(html.contains("name=\"start_period\""), "re-rendered form");
    }
    // Malformed input also re-renders the form.
    let res = post(&app, &cookie, "/setup", "start_period=bogus").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Bulan mulai tidak valid"));
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bills")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0);

    let res = post(
        &app,
        &cookie,
        "/setup",
        &format!("start_period={}", months_back(now, 2)),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bills")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 6, "3 months x 2 rooms");
}

#[tokio::test]
async fn home_labels_and_room_links() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    set_start(&pool, Period::of(today_wib()), 10).await;
    let room = room_with_tenant(&pool, "01", "Andi", "081234567890").await;
    let html = body(get(&app, &cookie, "/").await).await;
    assert!(html.contains("Selisih kas"), "{html}");
    assert!(html.contains(&format!("href=\"/rooms/{room}\"")), "{html}");
}

#[tokio::test]
async fn tagihan_default_lists_old_debt_and_status_and_period_filters_work() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let today = today_wib();
    let current = Period::of(today);
    let older = current.prev();
    set_start(&pool, current, 10).await;
    let overdue = room_with_tenant(&pool, "Arsip-01", "Nisa Lama", "081234567890").await;
    let paid = room_with_tenant(&pool, "Lunas-02", "Rahmat", "081234567891").await;
    {
        let mut tx = pool.begin().await.unwrap();
        ledger::create_bill(&mut tx, overdue, older, 700_000, 1, older.day(10))
            .await
            .unwrap();
        ledger::record_payment(
            &mut tx,
            overdue,
            today,
            200_000,
            ledger::Method::Cash,
            "",
            None,
        )
        .await
        .unwrap();
        ledger::create_bill(&mut tx, paid, current, 750_000, 1, current.day(10))
            .await
            .unwrap();
        ledger::record_payment(
            &mut tx,
            paid,
            today,
            750_000,
            ledger::Method::Cash,
            "",
            None,
        )
        .await
        .unwrap();
        let voided = ledger::create_bill(&mut tx, paid, older, 123_456, 1, older.day(10))
            .await
            .unwrap()
            .expect("new old bill");
        ledger::void_bill(&mut tx, voided).await.unwrap();
        tx.commit().await.unwrap();
    }
    let res = get(&app, &cookie, "/bills").await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("Rp500.000") && html.contains("Nisa Lama"));
    assert!(html.contains(&format!("/rooms/{overdue}/payments/new")));
    assert!(html.contains("https://wa.me/6281234567890?text="));
    assert!(!html.contains("Rp123.456") && !html.contains("Rahmat"));

    let res = get(
        &app,
        &cookie,
        &format!("/bills?period={older}&status=partial&q=NISA"),
    )
    .await;
    let html = body(res).await;
    assert!(html.contains("Nisa Lama") && html.contains("Rp200.000"));
    let html = body(
        get(
            &app,
            &cookie,
            &format!("/bills?period={current}&status=paid"),
        )
        .await,
    )
    .await;
    assert!(html.contains("Rahmat") && !html.contains("Nisa Lama"));
}

#[tokio::test]
async fn home_filters_rooms_and_keeps_chart_period() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    set_start(&pool, Period::of(today_wib()), 10).await;
    let occupied = room_with_tenant(&pool, "01", "Andi", "081234567890").await;
    let vacant = {
        let mut conn = pool.acquire().await.unwrap();
        rooms::check_in(
            &mut conn,
            occupied,
            rooms::NewTenant {
                name: "Nadia Putri".into(),
                phone: String::new(),
                emergency_contact: String::new(),
                check_in: today_wib(),
            },
            today_wib(),
        )
        .await
        .unwrap();
        rooms::create_room(&mut conn, "02", "").await.unwrap()
    };

    let html = body(get(&app, &cookie, "/?q=NADIA+PUTRI&months=3").await).await;
    assert!(html.contains("Hasil pencarian"));
    assert_eq!(html.matches("class=\"cash-month-label\"").count(), 3);
    assert!(html.contains(&format!("id=\"room-{occupied}\"")));
    assert!(!html.contains(&format!("id=\"room-{vacant}\"")));

    let html = body(get(&app, &cookie, "/?view=kosong").await).await;
    assert!(html.contains(&format!("id=\"room-{vacant}\"")));
    assert!(!html.contains(&format!("id=\"room-{occupied}\"")));
}

/// A write committed by another connection while GET / waits must not make
/// bill generation fail (deferred transactions hit SQLITE_BUSY_SNAPSHOT).
#[tokio::test]
async fn home_bill_generation_waits_for_other_writer() {
    use miykost::{AppState, auth::LoginLimiter, build_app, db};
    let path = std::env::temp_dir().join(format!(
        "miykost-test-busy-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let pool = db::connect(&format!("sqlite://{}?mode=rwc", path.display()))
        .await
        .unwrap();
    let app = build_app(AppState {
        pool: pool.clone(),
        cookie_secure: false,
        login_limiter: std::sync::Arc::new(LoginLimiter::default()),
    });
    let cookie = common::login(&app, &pool).await;
    set_start(&pool, Period::of(today_wib()), 10).await;
    room_with_tenant(&pool, "01", "Andi", "081234567890").await;

    // Another writer holds the write lock and commits a change mid-request.
    let mut other = pool.acquire().await.unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *other)
        .await
        .unwrap();
    sqlx::query("INSERT INTO rooms (name) VALUES ('02')")
        .execute(&mut *other)
        .await
        .unwrap();
    let req = {
        let app = app.clone();
        let cookie = cookie.clone();
        tokio::spawn(async move { get(&app, &cookie, "/").await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    sqlx::query("COMMIT").execute(&mut *other).await.unwrap();
    drop(other);

    let res = req.await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bills")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
    pool.close().await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}
