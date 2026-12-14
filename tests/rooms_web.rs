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
async fn room_directory_filters_by_occupancy_and_any_current_resident() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let occupied = new_room(&pool, "Bilik Timur").await;
    new_room(&pool, "Bilik Barat").await;
    tenant(&pool, occupied, "Budi").await;
    tenant(&pool, occupied, "Sari Widya").await;

    let html = body(get(&app, &cookie, "/rooms?q=sari+widya").await).await;
    assert!(html.contains("Bilik Timur") && !html.contains("Bilik Barat"));
    let html = body(get(&app, &cookie, "/rooms?view=kosong").await).await;
    assert!(html.contains("Bilik Barat") && !html.contains("Bilik Timur"));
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
    assert!(html.contains("Sisa tagihan"));
    assert!(
        !html.contains("balance danger-text"),
        "fully paid room is not red"
    );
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

fn prev_period() -> Period {
    use chrono::{Datelike, Duration};
    Period::of(today_wib().with_day(1).unwrap() - Duration::days(1))
}

async fn bill_now(pool: &SqlitePool, room: i64, period: Period, amount: Rupiah) -> i64 {
    let mut tx = pool.begin().await.unwrap();
    let id = ledger::create_bill(&mut tx, room, period, amount, 1, period.day(10))
        .await
        .unwrap()
        .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn checkout_today(app: &axum::Router, cookie: &str, t: i64, extra: &str) -> StatusCode {
    let form = format!("date={}{extra}", today_wib());
    post(app, cookie, &format!("/tenants/{t}/checkout"), &form)
        .await
        .status()
}

// C2 ---------------------------------------------------------------------

#[tokio::test]
async fn check_in_when_month_already_billed_skips_first_bill() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let now = Period::of(today_wib());
    set_start(&pool, now).await;
    let room = new_room(&pool, "A1").await;
    let t = tenant(&pool, room, "Budi").await;
    bill_now(&pool, room, now, 750000).await;
    pay(&pool, room, 750000).await;
    assert_eq!(
        checkout_today(&app, &cookie, t, "").await,
        StatusCode::SEE_OTHER
    );

    let html = body(get(&app, &cookie, &format!("/rooms/{room}/tenants/new")).await).await;
    assert!(
        html.contains(&format!(
            "Tagihan {} untuk kamar ini sudah ada (Rp750.000). Ubah di halaman kamar bila perlu.",
            now.label()
        )),
        "{html}"
    );
    assert!(!html.contains("name=\"bill_amount\""), "{html}");

    let form = format!(
        "name=Sari&phone=&emergency_contact=&check_in={}",
        today_wib()
    );
    let res = post(&app, &cookie, &format!("/rooms/{room}/tenants/new"), &form).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(ledger::room_bills(&mut conn, room).await.unwrap().len(), 1);
    assert_eq!(
        rooms::current_occupants(&mut conn, room, today_wib())
            .await
            .unwrap()
            .len(),
        1
    );
}

// I1 ---------------------------------------------------------------------

#[tokio::test]
async fn last_checkout_with_debt_requires_choice_and_keep_blocks_check_in() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let now = Period::of(today_wib());
    set_start(&pool, now).await;
    let room = new_room(&pool, "A1").await;
    let t = tenant(&pool, room, "Budi").await;
    bill_now(&pool, room, now, 750000).await;

    let html = body(get(&app, &cookie, &format!("/tenants/{t}/checkout")).await).await;
    assert!(
        html.contains("Tetap ditagih") && html.contains("Hapuskan"),
        "{html}"
    );
    assert!(html.contains("Rp750.000"));

    let res = post(
        &app,
        &cookie,
        &format!("/tenants/{t}/checkout"),
        &format!("date={}", today_wib()),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(
        body(res)
            .await
            .contains("Pilih Tetap ditagih atau Hapuskan")
    );
    {
        let mut conn = pool.acquire().await.unwrap();
        assert!(
            rooms::get_tenant(&mut conn, t)
                .await
                .unwrap()
                .check_out
                .is_none()
        );
    }

    assert_eq!(
        checkout_today(&app, &cookie, t, "&debt=keep").await,
        StatusCode::SEE_OTHER
    );
    {
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(ledger::outstanding(&mut conn, room).await.unwrap(), 750000);
    }

    let html = body(get(&app, &cookie, &format!("/rooms/{room}/tenants/new")).await).await;
    assert!(
        html.contains("Selesaikan tunggakan atau saldo kamar ini dulu"),
        "{html}"
    );
    let form = format!(
        "name=Sari&phone=&emergency_contact=&check_in={}",
        today_wib()
    );
    let res = post(&app, &cookie, &format!("/rooms/{room}/tenants/new"), &form).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let html = body(res).await;
    assert!(html.contains("Selesaikan tunggakan atau saldo kamar ini dulu"));
    assert!(html.contains(&format!("href=\"/rooms/{room}\"")));
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        rooms::current_occupants(&mut conn, room, today_wib())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn writeoff_at_checkout_allows_next_check_in() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let now = Period::of(today_wib());
    set_start(&pool, now).await;
    let room = new_room(&pool, "A1").await;
    let t = tenant(&pool, room, "Budi").await;
    let bill = bill_now(&pool, room, now, 750000).await;
    pay(&pool, room, 300000).await;

    assert_eq!(
        checkout_today(&app, &cookie, t, "&debt=writeoff").await,
        StatusCode::SEE_OTHER
    );
    {
        let mut conn = pool.acquire().await.unwrap();
        let b = ledger::get_bill(&mut conn, bill).await.unwrap();
        assert_eq!((b.amount, b.paid), (300000, 300000));
        assert_eq!(ledger::outstanding(&mut conn, room).await.unwrap(), 0);
    }
    let form = format!(
        "name=Sari&phone=&emergency_contact=&check_in={}",
        today_wib()
    );
    let res = post(&app, &cookie, &format!("/rooms/{room}/tenants/new"), &form).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn backdated_last_checkout_voids_later_bill_and_refunds_freed_saldo() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let now = Period::of(today_wib());
    let prev = prev_period();
    set_start(&pool, prev).await;
    let room = new_room(&pool, "A1").await;
    let t = {
        let mut conn = pool.acquire().await.unwrap();
        match rooms::check_in(
            &mut conn,
            room,
            rooms::NewTenant {
                name: "Budi".into(),
                phone: String::new(),
                emergency_contact: String::new(),
                check_in: today_wib() - chrono::Duration::days(100),
            },
            today_wib(),
        )
        .await
        .unwrap()
        {
            rooms::CheckIn::FirstInRoom { tenant_id } => tenant_id,
            other => panic!("{other:?}"),
        }
    };
    bill_now(&pool, room, prev, 750000).await;
    let later = bill_now(&pool, room, now, 750000).await;
    pay(&pool, room, 1_600_000).await; // both paid, saldo 100.000

    let left = prev.last_day();
    let res = post(
        &app,
        &cookie,
        &format!("/tenants/{t}/checkout"),
        &format!("date={left}&settle=refund"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);

    let mut conn = pool.acquire().await.unwrap();
    assert!(ledger::get_bill(&mut conn, later).await.unwrap().voided);
    let (amount, kind, on): (i64, String, String) =
        sqlx::query_as("SELECT amount, kind, settled_on FROM settlements WHERE room_id = ?1")
            .bind(room)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(amount, 850000, "refund = 100.000 saldo + 750.000 freed");
    assert_eq!(kind, "refund");
    assert_eq!(
        on,
        today_wib().to_string(),
        "settled on the day money returns"
    );
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
}

#[tokio::test]
async fn empty_room_writeoff_and_settle_actions() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let now = Period::of(today_wib());
    set_start(&pool, now).await;

    // Empty room with debt.
    let debt = new_room(&pool, "A1").await;
    bill_now(&pool, debt, now, 750000).await;
    pay(&pool, debt, 200000).await;
    let html = body(get(&app, &cookie, &format!("/rooms/{debt}")).await).await;
    assert!(
        html.contains(&format!("action=\"/rooms/{debt}/writeoff\"")),
        "{html}"
    );
    assert!(html.contains("Hapuskan tunggakan"));
    let res = post(&app, &cookie, &format!("/rooms/{debt}/writeoff"), "").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    {
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(ledger::outstanding(&mut conn, debt).await.unwrap(), 0);
    }

    // Empty room with saldo.
    let saldo = new_room(&pool, "A2").await;
    pay(&pool, saldo, 500000).await;
    let html = body(get(&app, &cookie, &format!("/rooms/{saldo}")).await).await;
    assert!(
        html.contains("Kembalikan saldo") && html.contains("Hanguskan saldo"),
        "{html}"
    );
    let res = post(
        &app,
        &cookie,
        &format!("/rooms/{saldo}/settle"),
        "kind=bogus",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = post(
        &app,
        &cookie,
        &format!("/rooms/{saldo}/settle"),
        "kind=refund",
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    {
        let mut conn = pool.acquire().await.unwrap();
        let (amount, kind, on): (i64, String, String) =
            sqlx::query_as("SELECT amount, kind, settled_on FROM settlements WHERE room_id = ?1")
                .bind(saldo)
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        assert_eq!((amount, kind.as_str()), (500000, "refund"));
        assert_eq!(on, today_wib().to_string());
        assert_eq!(ledger::balance(&mut conn, saldo).await.unwrap(), 0);
    }

    // Occupied room: both actions refused.
    let busy = new_room(&pool, "A3").await;
    tenant(&pool, busy, "Budi").await;
    pay(&pool, busy, 100000).await;
    let res = post(
        &app,
        &cookie,
        &format!("/rooms/{busy}/settle"),
        "kind=refund",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = post(&app, &cookie, &format!("/rooms/{busy}/writeoff"), "").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        post(&app, &cookie, "/rooms/9999/writeoff", "")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

// I5 ---------------------------------------------------------------------

#[tokio::test]
async fn add_bill_creates_restores_and_validates() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let now = Period::of(today_wib());
    let prev = prev_period();
    set_start(&pool, prev).await;
    let room = new_room(&pool, "A1").await;
    tenant(&pool, room, "Budi").await;
    let voided = bill_now(&pool, room, now, 750000).await;
    {
        let mut tx = pool.begin().await.unwrap();
        ledger::void_bill(&mut tx, voided).await.unwrap();
        tx.commit().await.unwrap();
    }

    let html = body(get(&app, &cookie, &format!("/rooms/{room}")).await).await;
    assert!(
        html.contains(&format!("href=\"/rooms/{room}/bills/new\"")),
        "{html}"
    );
    let res = get(&app, &cookie, &format!("/rooms/{room}/bills/new")).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("type=\"month\""));
    assert!(html.contains(&format!("value=\"{now}\"")), "{html}");
    assert!(
        html.contains(&format!("value=\"{}\"", now.day(10))),
        "{html}"
    );

    let uri = format!("/rooms/{room}/bills/new");
    // Restores the voided bill with the new amount.
    let res = post(
        &app,
        &cookie,
        &uri,
        &format!("period={now}&amount=600.000&due_date="),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], format!("/rooms/{room}").as_str());
    {
        let mut conn = pool.acquire().await.unwrap();
        let b = ledger::get_bill(&mut conn, voided).await.unwrap();
        assert!(!b.voided);
        assert_eq!(b.amount, 600000);
        assert_eq!(b.due_date, now.day(10));
    }
    // Existing non-voided bill.
    let res = post(&app, &cookie, &uri, &format!("period={now}&amount=600000")).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Tagihan bulan itu sudah ada"));
    // New bill for an earlier month.
    let res = post(
        &app,
        &cookie,
        &uri,
        &format!("period={prev}&amount=500000&due_date={}", prev.day(20)),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    {
        let mut conn = pool.acquire().await.unwrap();
        let b = ledger::bill_for_period(&mut conn, room, prev)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((b.amount, b.due_date), (500000, prev.day(20)));
    }
    // Out of range months and bad amounts.
    for bad in [
        now.next().to_string(),
        prev_of(prev).to_string(),
        "nope".into(),
    ] {
        let res = post(&app, &cookie, &uri, &format!("period={bad}&amount=500000")).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
        assert!(body(res).await.contains("Bulan tidak valid"));
    }
    let res = post(&app, &cookie, &uri, &format!("period={now}&amount=0")).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Jumlah tidak valid"));
    assert_eq!(
        get(&app, &cookie, "/rooms/9999/bills/new").await.status(),
        StatusCode::NOT_FOUND
    );
}

fn prev_of(p: Period) -> Period {
    use chrono::Duration;
    Period::of(p.first_day() - Duration::days(1))
}

#[tokio::test]
async fn room_detail_shows_unpaid_amount_at_top() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let room = new_room(&pool, "B2").await;
    tenant(&pool, room, "Sari").await;
    let this = Period::of(today_wib());
    bill_now(&pool, room, this.prev(), 800000).await;
    bill_now(&pool, room, this, 800000).await;
    pay(&pool, room, 300000).await;

    let html = body(get(&app, &cookie, &format!("/rooms/{room}")).await).await;
    assert!(html.contains("Sisa tagihan"), "{html}");
    assert!(
        html.contains("balance danger-text\">Rp1.300.000<"),
        "{html}"
    );
}
