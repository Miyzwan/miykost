mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use miykost::{
    ledger::{self, Method},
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
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(form.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

fn location(res: &axum::response::Response) -> String {
    res.headers()["location"].to_str().unwrap().to_string()
}

/// Room with one tenant and one bill of `amount` for the current period.
async fn room_with_bill(pool: &SqlitePool, amount: i64) -> (i64, i64) {
    let mut conn = pool.acquire().await.unwrap();
    let mut s = settings::load(&mut conn).await.unwrap();
    s.start_period = Some(Period::of(today_wib()));
    settings::save(&mut conn, &s).await.unwrap();
    let room = rooms::create_room(&mut conn, "A1", "").await.unwrap();
    rooms::check_in(
        &mut conn,
        room,
        rooms::NewTenant {
            name: "Budi".into(),
            phone: "0812".into(),
            emergency_contact: String::new(),
            check_in: today_wib(),
        },
        today_wib(),
    )
    .await
    .unwrap();
    let bill = ledger::create_bill(
        &mut conn,
        room,
        Period::of(today_wib()),
        amount,
        1,
        today_wib(),
    )
    .await
    .unwrap()
    .unwrap();
    (room, bill)
}

async fn pay(pool: &SqlitePool, room: i64, amount: i64) {
    let mut tx = pool.begin().await.unwrap();
    ledger::record_payment(&mut tx, room, today_wib(), amount, Method::Cash, "", None)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn payment_form_defaults_to_outstanding() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let (room, _) = room_with_bill(&pool, 800000).await;
    let res = get(&app, &cookie, &format!("/rooms/{room}/payments/new")).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("value=\"800000\""), "{html}");
    assert!(html.contains(&today_wib().to_string()));
}

#[tokio::test]
async fn payment_overpay_shows_lunas_and_saldo() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let (room, _) = room_with_bill(&pool, 800000).await;
    let res = post(
        &app,
        &cookie,
        &format!("/rooms/{room}/payments/new"),
        &format!(
            "amount=Rp+2.400.000&date={}&method=transfer&note=",
            today_wib()
        ),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let loc = location(&res);
    assert!(loc.contains("/done?lunas="), "{loc}");
    let res = get(&app, &cookie, &loc).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("Lunas"), "{html}");
    assert!(html.contains("Rp1.600.000"), "{html}");
    assert!(html.contains(&Period::of(today_wib()).label()));
}

#[tokio::test]
async fn partial_payment_listed_as_sebagian() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let (room, _) = room_with_bill(&pool, 800000).await;
    let res = post(
        &app,
        &cookie,
        &format!("/rooms/{room}/payments/new"),
        "amount=300000&method=cash",
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let loc = location(&res);
    assert!(loc.contains("sebagian="), "{loc}");
    let html = body(get(&app, &cookie, &loc).await).await;
    assert!(html.contains("Sebagian"), "{html}");
    assert!(html.contains("Rp0"), "{html}");
}

#[tokio::test]
async fn invalid_amount_is_400() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let (room, _) = room_with_bill(&pool, 800000).await;
    for amt in ["abc", "0"] {
        let res = post(
            &app,
            &cookie,
            &format!("/rooms/{room}/payments/new"),
            &format!("amount={amt}&method=cash"),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(body(res).await.contains("Jumlah tidak valid"));
    }
}

#[tokio::test]
async fn future_date_and_bad_method_rejected() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let (room, _) = room_with_bill(&pool, 800000).await;
    let tomorrow = today_wib().succ_opt().unwrap();
    let res = post(
        &app,
        &cookie,
        &format!("/rooms/{room}/payments/new"),
        &format!("amount=1000&date={tomorrow}&method=cash"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(
        body(res)
            .await
            .contains("Tanggal tidak boleh setelah hari ini")
    );
    let res = post(
        &app,
        &cookie,
        &format!("/rooms/{room}/payments/new"),
        "amount=1000&method=bitcoin",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(
        ledger::room_payments(&mut conn, room).await.unwrap().len(),
        0
    );
}

#[tokio::test]
async fn unknown_room_and_bill_are_404() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    assert_eq!(
        get(&app, &cookie, "/rooms/99/payments/new").await.status(),
        404
    );
    assert_eq!(
        post(
            &app,
            &cookie,
            "/rooms/99/payments/new",
            "amount=1&method=cash"
        )
        .await
        .status(),
        404
    );
    assert_eq!(get(&app, &cookie, "/bills/99/edit").await.status(), 404);
    assert_eq!(
        post(&app, &cookie, "/bills/99/void", "").await.status(),
        404
    );
}

#[tokio::test]
async fn edit_bill_below_paid_raises_saldo() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let (room, bill) = room_with_bill(&pool, 800000).await;
    pay(&pool, room, 800000).await;

    let html = body(get(&app, &cookie, &format!("/bills/{bill}/edit")).await).await;
    assert!(html.contains("value=\"800000\""), "{html}");
    assert!(html.contains("Menaikkan nominal tagihan lama"));

    let res = post(
        &app,
        &cookie,
        &format!("/bills/{bill}"),
        "amount=500000&due_date=2030-01-15",
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), format!("/rooms/{room}"));
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 300000);
    let b = ledger::get_bill(&mut conn, bill).await.unwrap();
    assert_eq!(b.amount, 500000);
    assert_eq!(b.due_date.to_string(), "2030-01-15");
    drop(conn);
    let html = body(get(&app, &cookie, &format!("/rooms/{room}")).await).await;
    assert!(html.contains("Rp300.000"));
}

#[tokio::test]
async fn edit_bill_invalid_input_is_400() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let (_, bill) = room_with_bill(&pool, 800000).await;
    let res = post(
        &app,
        &cookie,
        &format!("/bills/{bill}"),
        "amount=abc&due_date=2030-01-15",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Jumlah tidak valid"));
    let res = post(
        &app,
        &cookie,
        &format!("/bills/{bill}"),
        "amount=0&due_date=nope",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    // zero amount is allowed
    let res = post(
        &app,
        &cookie,
        &format!("/bills/{bill}"),
        "amount=0&due_date=2030-01-15",
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn void_bill_removes_it_from_home() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let (room, bill) = room_with_bill(&pool, 800000).await;
    let html = body(get(&app, &cookie, "/").await).await;
    assert!(html.contains("A1"));
    assert!(html.contains("Rp800.000"), "{html}");

    let res = post(&app, &cookie, &format!("/bills/{bill}/void"), "").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), format!("/rooms/{room}"));
    let html = body(get(&app, &cookie, "/").await).await;
    assert!(!html.contains("Rp800.000"), "{html}");
    let html = body(get(&app, &cookie, &format!("/rooms/{room}")).await).await;
    assert!(html.contains("Batal"));
}

fn token_in(html: &str) -> String {
    let i = html
        .find("name=\"client_token\" value=\"")
        .expect("token field")
        + 27;
    html[i..i + 32].to_string()
}

#[tokio::test]
async fn void_payment_route_unpays_and_shows_dibatalkan() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let (room, bill) = room_with_bill(&pool, 800000).await;
    pay(&pool, room, 800000).await;
    let pid: i64 = sqlx::query_scalar("SELECT id FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();

    let html = body(get(&app, &cookie, &format!("/rooms/{room}")).await).await;
    assert!(
        html.contains(&format!("action=\"/payments/{pid}/void\"")),
        "{html}"
    );
    assert!(html.contains("Batalkan pembayaran ini?"));

    let res = post(&app, &cookie, &format!("/payments/{pid}/void"), "").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), format!("/rooms/{room}"));
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(ledger::get_bill(&mut conn, bill).await.unwrap().paid, 0);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
    drop(conn);

    let html = body(get(&app, &cookie, &format!("/rooms/{room}")).await).await;
    assert!(html.contains("Dibatalkan"), "{html}");
    assert!(!html.contains(&format!("action=\"/payments/{pid}/void\"")));

    assert_eq!(
        post(&app, &cookie, "/payments/9999/void", "")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn double_submit_with_same_token_records_one_payment() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let (room, _) = room_with_bill(&pool, 800000).await;
    let html = body(get(&app, &cookie, &format!("/rooms/{room}/payments/new")).await).await;
    let token = token_in(&html);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()), "{token}");
    assert!(
        html.contains("onsubmit="),
        "submit button is disabled on submit"
    );
    // A fresh form gets a fresh token.
    let html2 = body(get(&app, &cookie, &format!("/rooms/{room}/payments/new")).await).await;
    assert_ne!(token, token_in(&html2));

    let form = format!("amount=300000&method=cash&client_token={token}");
    let uri = format!("/rooms/{room}/payments/new");
    let first = post(&app, &cookie, &uri, &form).await;
    assert_eq!(first.status(), StatusCode::SEE_OTHER);
    let second = post(&app, &cookie, &uri, &form).await;
    assert_eq!(second.status(), StatusCode::SEE_OTHER);
    let pid: i64 = sqlx::query_scalar("SELECT id FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        location(&second),
        format!("/rooms/{room}/payments/{pid}/done")
    );
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM payments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
}
