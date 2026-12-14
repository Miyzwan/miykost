mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use miykost::{
    ledger::{self, Method},
    money::Rupiah,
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

async fn set_start(pool: &SqlitePool, start: Period) {
    let mut conn = pool.acquire().await.unwrap();
    let mut s = settings::load(&mut conn).await.unwrap();
    s.start_period = Some(start);
    settings::save(&mut conn, &s).await.unwrap();
}

async fn new_room(pool: &SqlitePool, name: &str) -> i64 {
    let mut conn = pool.acquire().await.unwrap();
    rooms::create_room(&mut conn, name, "").await.unwrap()
}

async fn tenant(pool: &SqlitePool, room: i64, name: &str) -> i64 {
    let mut conn = pool.acquire().await.unwrap();
    match rooms::check_in(
        &mut conn,
        room,
        rooms::NewTenant {
            name: name.into(),
            phone: "0812".into(),
            emergency_contact: String::new(),
            check_in: today_wib(),
        },
        today_wib(),
    )
    .await
    .unwrap()
    {
        rooms::CheckIn::FirstInRoom { tenant_id } | rooms::CheckIn::Joined { tenant_id } => {
            tenant_id
        }
    }
}

async fn pay(pool: &SqlitePool, room: i64, amount: Rupiah) {
    let mut tx = pool.begin().await.unwrap();
    ledger::record_payment(&mut tx, room, today_wib(), amount, Method::Cash, "", None)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn create_room_then_list_shows_it() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let res = post(&app, &cookie, "/rooms", "name=Kamar+7&note=dekat+tangga").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let res = get(&app, &cookie, "/rooms").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(body(res).await.contains("Kamar 7"));
}

#[tokio::test]
async fn duplicate_room_name_is_400_and_keeps_input() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    new_room(&pool, "A1").await;
    let res = post(&app, &cookie, "/rooms", "name=A1&note=catatan+saya").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let html = body(res).await;
    assert!(html.contains("Nama kamar sudah dipakai"));
    assert!(html.contains("catatan saya"));
}

#[tokio::test]
async fn check_in_empty_room_with_first_bill() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    set_start(&pool, Period::of(today_wib())).await;
    let room = new_room(&pool, "A1").await;

    let form = format!(
        "name=Budi&phone=0812&emergency_contact=&check_in={}&bill_amount=400000&due_date=2026-12-20",
        today_wib()
    );
    let res = post(&app, &cookie, &format!("/rooms/{room}/tenants/new"), &form).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);

    let mut conn = pool.acquire().await.unwrap();
    let bills = ledger::room_bills(&mut conn, room).await.unwrap();
    assert_eq!(bills.len(), 1);
    assert_eq!(bills[0].amount, 400000);
    assert_eq!(bills[0].period, Period::of(today_wib()));
    assert_eq!(bills[0].due_date.to_string(), "2026-12-20");
    assert_eq!(bills[0].occupants, 1);
}

#[tokio::test]
async fn invalid_first_bill_amount_rolls_back_check_in() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    set_start(&pool, Period::of(today_wib())).await;
    let room = new_room(&pool, "A1").await;
    let form = format!(
        "name=Budi&phone=&emergency_contact=&check_in={}&bill_amount=0&due_date={}",
        today_wib(),
        today_wib()
    );
    let res = post(&app, &cookie, &format!("/rooms/{room}/tenants/new"), &form).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Jumlah tidak valid"));
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        rooms::current_occupants(&mut conn, room, today_wib())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn check_in_to_occupied_room_creates_no_bill() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    set_start(&pool, Period::of(today_wib())).await;
    let room = new_room(&pool, "A1").await;
    tenant(&pool, room, "Budi").await;
    let form = format!(
        "name=Sari&phone=&emergency_contact=&check_in={}&bill_amount=400000&due_date=2026-12-20",
        today_wib()
    );
    let res = post(&app, &cookie, &format!("/rooms/{room}/tenants/new"), &form).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        ledger::room_bills(&mut conn, room)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        rooms::current_occupants(&mut conn, room, today_wib())
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn checkout_last_tenant_refund_settles_saldo() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let room = new_room(&pool, "A1").await;
    let t = tenant(&pool, room, "Budi").await;
    pay(&pool, room, 500000).await;

    let res = get(&app, &cookie, &format!("/tenants/{t}/checkout")).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("Kembalikan") && html.contains("Hangus"));
    assert!(html.contains("Rp500.000"));

    let form = format!("date={}&settle=refund", today_wib());
    let res = post(&app, &cookie, &format!("/tenants/{t}/checkout"), &form).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);

    let mut conn = pool.acquire().await.unwrap();
    let (amount, kind): (i64, String) =
        sqlx::query_as("SELECT amount, kind FROM settlements WHERE room_id = ?1")
            .bind(room)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!((amount, kind.as_str()), (500000, "refund"));
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
}

#[tokio::test]
async fn checkout_without_choice_when_saldo_is_400_and_rolls_back() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let room = new_room(&pool, "A1").await;
    let t = tenant(&pool, room, "Budi").await;
    pay(&pool, room, 500000).await;

    let form = format!("date={}", today_wib());
    let res = post(&app, &cookie, &format!("/tenants/{t}/checkout"), &form).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Pilih Kembalikan atau Hangus"));

    let mut conn = pool.acquire().await.unwrap();
    assert!(
        rooms::get_tenant(&mut conn, t)
            .await
            .unwrap()
            .check_out
            .is_none()
    );
}

#[tokio::test]
async fn checkout_payer_requires_new_payer_and_transfers() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let room = new_room(&pool, "A1").await;
    let a = tenant(&pool, room, "Budi").await;
    let b = tenant(&pool, room, "Sari").await;

    let path = format!("/tenants/{a}/checkout");
    let html = body(get(&app, &cookie, &path).await).await;
    assert!(html.contains("name=\"new_payer\""));

    let res = post(&app, &cookie, &path, &format!("date={}", today_wib())).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = post(
        &app,
        &cookie,
        &path,
        &format!("date={}&new_payer={b}", today_wib()),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let mut conn = pool.acquire().await.unwrap();
    assert!(rooms::get_tenant(&mut conn, b).await.unwrap().is_payer);
}

#[tokio::test]
async fn room_detail_shows_paid_through_and_unknown_is_404() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let room = new_room(&pool, "A1").await;
    tenant(&pool, room, "Budi").await;
    {
        let mut tx = pool.begin().await.unwrap();
        ledger::create_bill(
            &mut tx,
            room,
            Period::of(today_wib()),
            750000,
            1,
            today_wib(),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    pay(&pool, room, 750000 * 3).await; // 1 month paid + 2 months saldo

    let res = get(&app, &cookie, &format!("/rooms/{room}")).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    let expected = {
        let p = Period::of(today_wib());
        let mut q = p;
        q = q.next().next();
        q.label()
    };
    assert!(html.contains(&format!("Sudah dibayar sampai {expected}")));
    assert!(html.contains("Catat pembayaran"));
    assert!(html.contains("Budi"));

    let res = get(&app, &cookie, "/rooms/9999").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn set_payer_and_past_tenants() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let room = new_room(&pool, "A1").await;
    let a = tenant(&pool, room, "Budi").await;
    let b = tenant(&pool, room, "Sari").await;
    let res = post(
        &app,
        &cookie,
        &format!("/rooms/{room}/payer"),
        &format!("tenant_id={b}"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let res = post(
        &app,
        &cookie,
        &format!("/tenants/{a}/checkout"),
        &format!("date={}", today_wib()),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let html = body(get(&app, &cookie, "/tenants/past").await).await;
    assert!(html.contains("Budi") && !html.contains("Sari"));
}

#[tokio::test]
async fn edit_tenant_updates_fields() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let room = new_room(&pool, "A1").await;
    let a = tenant(&pool, room, "Budi").await;
    let res = post(
        &app,
        &cookie,
        &format!("/tenants/{a}/edit"),
        "name=Budi+S&phone=0899&emergency_contact=Ibu",
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let mut conn = pool.acquire().await.unwrap();
    let t = rooms::get_tenant(&mut conn, a).await.unwrap();
    assert_eq!((t.name.as_str(), t.phone.as_str()), ("Budi S", "0899"));
}

#[tokio::test]
async fn first_checkin_without_bill_amount_rejected() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    set_start(&pool, Period::of(today_wib())).await;
    let room = new_room(&pool, "A1").await;
    let form = format!(
        "name=Budi&phone=&emergency_contact=&check_in={}",
        today_wib()
    );
    let res = post(&app, &cookie, &format!("/rooms/{room}/tenants/new"), &form).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let html = body(res).await;
    assert!(html.contains("Jumlah tidak valid"));
    assert!(html.contains("name=\"bill_amount\""));
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        rooms::current_occupants(&mut conn, room, today_wib())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        ledger::room_bills(&mut conn, room)
            .await
            .unwrap()
            .is_empty()
    );
}
