mod common;

use chrono::NaiveDate;
use miykost::billing::ensure_bills;
use miykost::ledger;
use miykost::period::Period;
use miykost::rooms::{self, NewTenant};
use miykost::settings;
use sqlx::SqliteConnection;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn p(s: &str) -> Period {
    Period::parse(s).unwrap()
}

async fn add(conn: &mut SqliteConnection, room: i64, name: &str, check_in: NaiveDate) {
    rooms::check_in(
        conn,
        room,
        NewTenant {
            name: name.to_string(),
            phone: String::new(),
            emergency_contact: String::new(),
            check_in,
        },
        d(2027, 12, 31),
    )
    .await
    .unwrap();
}

async fn set_start(conn: &mut SqliteConnection, start: &str) {
    let mut s = settings::load(conn).await.unwrap();
    s.start_period = Some(p(start));
    settings::save(conn, &s).await.unwrap();
}

#[tokio::test]
async fn no_start_period_no_bills() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let a = rooms::create_room(&mut conn, "A", "").await.unwrap();
    add(&mut conn, a, "Budi", d(2026, 1, 5)).await;
    assert_eq!(ensure_bills(&mut conn, d(2026, 12, 14)).await.unwrap(), 0);
}

#[tokio::test]
async fn generates_for_occupied_rooms() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let a = rooms::create_room(&mut conn, "A", "").await.unwrap();
    let _b = rooms::create_room(&mut conn, "B", "").await.unwrap();
    add(&mut conn, a, "Budi", d(2026, 1, 5)).await;
    add(&mut conn, a, "Sari", d(2026, 1, 5)).await;
    set_start(&mut conn, "2026-12").await;

    assert_eq!(ensure_bills(&mut conn, d(2026, 12, 14)).await.unwrap(), 1);
    let bills = ledger::bills_for_period(&mut conn, p("2026-12"))
        .await
        .unwrap();
    assert_eq!(bills.len(), 1);
    assert_eq!(bills[0].room_id, a);
    assert_eq!(bills[0].amount, 800_000);
    assert_eq!(bills[0].occupants, 2);
    assert_eq!(bills[0].due_date, d(2026, 12, 10));
}

#[tokio::test]
async fn idempotent() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let a = rooms::create_room(&mut conn, "A", "").await.unwrap();
    add(&mut conn, a, "Budi", d(2026, 1, 5)).await;
    set_start(&mut conn, "2026-12").await;
    assert_eq!(ensure_bills(&mut conn, d(2026, 12, 14)).await.unwrap(), 1);
    assert_eq!(ensure_bills(&mut conn, d(2026, 12, 14)).await.unwrap(), 0);
}

#[tokio::test]
async fn catches_up_missed_months() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let a = rooms::create_room(&mut conn, "A", "").await.unwrap();
    add(&mut conn, a, "Budi", d(2026, 1, 5)).await;
    set_start(&mut conn, "2026-11").await;
    assert_eq!(ensure_bills(&mut conn, d(2027, 1, 3)).await.unwrap(), 3);
    let periods: Vec<Period> = ledger::room_bills(&mut conn, a)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.period)
        .collect();
    for per in ["2026-11", "2026-12", "2027-01"] {
        assert!(periods.contains(&p(per)), "missing {per}");
    }
}

#[tokio::test]
async fn mid_month_checkin_not_billed_by_generator() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let a = rooms::create_room(&mut conn, "A", "").await.unwrap();
    // Start month is November: the generator only looks at the 1st of later
    // months (the start month itself is counted on "today", see below).
    set_start(&mut conn, "2026-11").await;
    add(&mut conn, a, "Budi", d(2026, 12, 20)).await;

    assert_eq!(ensure_bills(&mut conn, d(2026, 12, 21)).await.unwrap(), 0);
    assert_eq!(ensure_bills(&mut conn, d(2027, 1, 1)).await.unwrap(), 1);
    let bills = ledger::room_bills(&mut conn, a).await.unwrap();
    assert_eq!(bills.len(), 1);
    assert_eq!(bills[0].period, p("2027-01"));
    assert_eq!(bills[0].amount, 750_000);
    assert_eq!(bills[0].occupants, 1);
}

#[tokio::test]
async fn voided_not_regenerated() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let a = rooms::create_room(&mut conn, "A", "").await.unwrap();
    add(&mut conn, a, "Budi", d(2026, 1, 5)).await;
    set_start(&mut conn, "2026-12").await;
    ensure_bills(&mut conn, d(2026, 12, 14)).await.unwrap();
    let bill = ledger::bills_for_period(&mut conn, p("2026-12"))
        .await
        .unwrap()
        .remove(0);
    ledger::void_bill(&mut conn, bill.id).await.unwrap();
    assert_eq!(ensure_bills(&mut conn, d(2026, 12, 14)).await.unwrap(), 0);
}

#[tokio::test]
async fn inactive_room_skipped() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let a = rooms::create_room(&mut conn, "A", "").await.unwrap();
    add(&mut conn, a, "Budi", d(2026, 1, 5)).await;
    // update_room refuses to deactivate an occupied room, so flip it directly.
    sqlx::query("UPDATE rooms SET active = 0 WHERE id = ?1")
        .bind(a)
        .execute(&mut *conn)
        .await
        .unwrap();
    set_start(&mut conn, "2026-12").await;
    assert_eq!(ensure_bills(&mut conn, d(2026, 12, 14)).await.unwrap(), 0);
}

#[tokio::test]
async fn start_month_bills_tenant_who_moved_in_mid_month() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let a = rooms::create_room(&mut conn, "A", "").await.unwrap();
    add(&mut conn, a, "Budi", d(2026, 12, 5)).await;
    set_start(&mut conn, "2026-12").await;
    assert_eq!(ensure_bills(&mut conn, d(2026, 12, 14)).await.unwrap(), 1);
    let bills = ledger::room_bills(&mut conn, a).await.unwrap();
    assert_eq!(bills.len(), 1);
    assert_eq!(bills[0].period, p("2026-12"));
    assert_eq!(bills[0].amount, 750_000);
}

#[tokio::test]
async fn past_start_month_counted_on_its_last_day() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let a = rooms::create_room(&mut conn, "A", "").await.unwrap();
    add(&mut conn, a, "Budi", d(2026, 11, 20)).await;
    set_start(&mut conn, "2026-11").await;
    assert_eq!(ensure_bills(&mut conn, d(2026, 12, 14)).await.unwrap(), 2);
}
