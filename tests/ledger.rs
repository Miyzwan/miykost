mod common;

use chrono::NaiveDate;
use miykost::error::AppError;
use miykost::ledger::{self, Bill, Method, PayState, SettleKind};
use miykost::money::Rupiah;
use miykost::period::Period;
use miykost::rooms;
use sqlx::SqliteConnection;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn p(s: &str) -> Period {
    Period::parse(s).unwrap()
}

async fn setup() -> (
    sqlx::pool::PoolConnection<sqlx::Sqlite>,
    sqlx::SqlitePool,
    i64,
) {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let room = rooms::create_room(&mut conn, "R", "").await.unwrap();
    (conn, pool, room)
}

async fn bill(conn: &mut SqliteConnection, room: i64, period: &str, amount: Rupiah) -> i64 {
    let per = p(period);
    ledger::create_bill(conn, room, per, amount, 1, per.day(10))
        .await
        .unwrap()
        .expect("new bill")
}

async fn pay(conn: &mut SqliteConnection, room: i64, amount: Rupiah) -> i64 {
    ledger::record_payment(conn, room, d(2026, 12, 1), amount, Method::Cash, "", None)
        .await
        .unwrap()
}

async fn find(conn: &mut SqliteConnection, room: i64, period: &str) -> Bill {
    ledger::room_bills(conn, room)
        .await
        .unwrap()
        .into_iter()
        .find(|b| b.period == p(period))
        .expect("bill exists")
}

/// Ledger invariants for every room: saldo never negative and every bill has
/// `0 <= paid <= amount` (voided bills hold no allocations).
async fn assert_invariants(conn: &mut SqliteConnection) {
    let room_ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM rooms")
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    for room in room_ids {
        let pay: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(amount), 0) FROM payments WHERE room_id = ?1 AND voided = 0",
        )
        .bind(room)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        let alloc: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(a.amount), 0) FROM allocations a
             JOIN bills b ON b.id = a.bill_id WHERE b.room_id = ?1",
        )
        .bind(room)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        let settled: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(amount), 0) FROM settlements WHERE room_id = ?1",
        )
        .bind(room)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert!(pay - alloc - settled >= 0, "negative saldo in room {room}");
        assert_eq!(
            ledger::balance(conn, room).await.unwrap(),
            pay - alloc - settled
        );
        for b in ledger::room_bills(conn, room).await.unwrap() {
            assert!(
                b.paid >= 0 && b.paid <= b.amount,
                "bill {} paid {} amount {}",
                b.id,
                b.paid,
                b.amount
            );
            if b.voided {
                assert_eq!(b.paid, 0, "voided bill {} still allocated", b.id);
            }
        }
    }
}

#[tokio::test]
async fn partial_then_full() {
    let (mut conn, _pool, room) = setup().await;
    bill(&mut conn, room, "2026-12", 750000).await;
    pay(&mut conn, room, 400000).await;
    let b = find(&mut conn, room, "2026-12").await;
    assert_eq!(b.paid, 400000);
    let st = ledger::status(b.amount, b.paid, b.due_date, d(2026, 12, 1));
    assert_eq!(st.state, PayState::Partial);
    assert_eq!(ledger::outstanding(&mut conn, room).await.unwrap(), 350000);
    assert_invariants(&mut conn).await;

    pay(&mut conn, room, 350000).await;
    let b = find(&mut conn, room, "2026-12").await;
    let st = ledger::status(b.amount, b.paid, b.due_date, d(2026, 12, 1));
    assert_eq!(st.state, PayState::Paid);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
    assert_eq!(ledger::outstanding(&mut conn, room).await.unwrap(), 0);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn oldest_first() {
    let (mut conn, _pool, room) = setup().await;
    bill(&mut conn, room, "2026-12", 750000).await;
    bill(&mut conn, room, "2026-11", 750000).await;
    pay(&mut conn, room, 1000000).await;
    assert_eq!(find(&mut conn, room, "2026-11").await.paid, 750000);
    assert_eq!(find(&mut conn, room, "2026-12").await.paid, 250000);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn prepay_becomes_saldo_then_applies() {
    let (mut conn, _pool, room) = setup().await;
    bill(&mut conn, room, "2026-12", 800000).await;
    pay(&mut conn, room, 2400000).await;
    assert_eq!(find(&mut conn, room, "2026-12").await.paid, 800000);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 1600000);
    assert_invariants(&mut conn).await;

    bill(&mut conn, room, "2027-01", 800000).await;
    assert_eq!(find(&mut conn, room, "2027-01").await.paid, 800000);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 800000);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn price_change_keeps_saldo_in_rupiah() {
    let (mut conn, _pool, room) = setup().await;
    bill(&mut conn, room, "2026-12", 800000).await;
    pay(&mut conn, room, 2400000).await;
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 1600000);

    bill(&mut conn, room, "2027-01", 900000).await;
    assert_eq!(find(&mut conn, room, "2027-01").await.paid, 900000);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 700000);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn pay_all_double_tap() {
    let (mut conn, _pool, room) = setup().await;
    bill(&mut conn, room, "2026-12", 750000).await;
    let first = ledger::pay_all(&mut conn, room, d(2026, 12, 5), Method::Qris)
        .await
        .unwrap();
    assert!(first.is_some());
    let second = ledger::pay_all(&mut conn, room, d(2026, 12, 5), Method::Qris)
        .await
        .unwrap();
    assert_eq!(second, None);
    let payments = ledger::room_payments(&mut conn, room).await.unwrap();
    assert_eq!(payments.len(), 1);
    assert_eq!(payments[0].amount, 750000);
    assert_eq!(payments[0].method, Method::Qris);
    assert_eq!(payments[0].received_on, d(2026, 12, 5));
    assert_eq!(find(&mut conn, room, "2026-12").await.paid, 750000);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn lower_amount_returns_excess() {
    let (mut conn, _pool, room) = setup().await;
    let dec = bill(&mut conn, room, "2026-12", 900000).await;
    pay(&mut conn, room, 900000).await;
    bill(&mut conn, room, "2027-01", 900000).await;
    assert_eq!(find(&mut conn, room, "2027-01").await.paid, 0);

    ledger::set_bill_amount(&mut conn, dec, 800000)
        .await
        .unwrap();
    let dec_b = find(&mut conn, room, "2026-12").await;
    assert_eq!(dec_b.amount, 800000);
    assert_eq!(dec_b.paid, 800000);
    assert_eq!(find(&mut conn, room, "2027-01").await.paid, 100000);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn lower_amount_trims_newest_allocation_first() {
    let (mut conn, _pool, room) = setup().await;
    let dec = bill(&mut conn, room, "2026-12", 900000).await;
    pay(&mut conn, room, 300000).await;
    pay(&mut conn, room, 600000).await;
    ledger::set_bill_amount(&mut conn, dec, 100000)
        .await
        .unwrap();
    let allocs: Vec<i64> =
        sqlx::query_scalar("SELECT amount FROM allocations WHERE bill_id = ?1 ORDER BY id")
            .bind(dec)
            .fetch_all(&mut *conn)
            .await
            .unwrap();
    assert_eq!(allocs, vec![100000]);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 800000);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn raise_amount_draws_from_saldo() {
    let (mut conn, _pool, room) = setup().await;
    let dec = bill(&mut conn, room, "2026-12", 750000).await;
    pay(&mut conn, room, 1000000).await;
    ledger::set_bill_amount(&mut conn, dec, 900000)
        .await
        .unwrap();
    assert_eq!(find(&mut conn, room, "2026-12").await.paid, 900000);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 100000);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn set_bill_amount_errors() {
    let (mut conn, _pool, room) = setup().await;
    let dec = bill(&mut conn, room, "2026-12", 750000).await;
    let err = ledger::set_bill_amount(&mut conn, dec, -1)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::BadRequest(m) if m == "Jumlah tidak valid"));
    let err = ledger::set_bill_amount(&mut conn, 9999, 1)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound));
    ledger::void_bill(&mut conn, dec).await.unwrap();
    let err = ledger::set_bill_amount(&mut conn, dec, 1)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::BadRequest(m) if m == "Tagihan sudah dibatalkan"));
    let err = ledger::void_bill(&mut conn, 9999).await.unwrap_err();
    assert!(matches!(err, AppError::NotFound));
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn void_paid_bill_returns_money() {
    let (mut conn, _pool, room) = setup().await;
    let dec = bill(&mut conn, room, "2026-12", 750000).await;
    pay(&mut conn, room, 750000).await;
    bill(&mut conn, room, "2027-01", 750000).await;
    assert_eq!(find(&mut conn, room, "2027-01").await.paid, 0);

    ledger::void_bill(&mut conn, dec).await.unwrap();
    let dec_b = find(&mut conn, room, "2026-12").await;
    assert!(dec_b.voided);
    assert_eq!(dec_b.paid, 0);
    assert_eq!(find(&mut conn, room, "2027-01").await.paid, 750000);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
    assert_eq!(ledger::outstanding(&mut conn, room).await.unwrap(), 0);
    assert_invariants(&mut conn).await;
}

#[test]
fn status_late() {
    let due = d(2026, 12, 10);
    let s = ledger::status(750000, 0, due, d(2026, 12, 11));
    assert_eq!(s.state, PayState::Unpaid);
    assert!(s.late);
    let s = ledger::status(750000, 0, due, d(2026, 12, 10));
    assert_eq!(s.state, PayState::Unpaid);
    assert!(!s.late);
    let s = ledger::status(750000, 750000, due, d(2026, 12, 31));
    assert_eq!(s.state, PayState::Paid);
    assert!(!s.late);
    let s = ledger::status(750000, 1, due, d(2026, 12, 31));
    assert_eq!(s.state, PayState::Partial);
    assert!(s.late);
}

#[tokio::test]
async fn settle_refund() {
    let (mut conn, _pool, room) = setup().await;
    pay(&mut conn, room, 500000).await;
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 500000);
    let amt = ledger::settle(&mut conn, room, d(2026, 12, 20), SettleKind::Refund, "")
        .await
        .unwrap();
    assert_eq!(amt, 500000);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
    let again = ledger::settle(&mut conn, room, d(2026, 12, 20), SettleKind::Forfeit, "")
        .await
        .unwrap();
    assert_eq!(again, 0);
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM settlements")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(n, 1);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn create_bill_idempotent() {
    let (mut conn, _pool, room) = setup().await;
    let per = p("2026-12");
    let first = ledger::create_bill(&mut conn, room, per, 750000, 1, per.day(10))
        .await
        .unwrap();
    assert!(first.is_some());
    let second = ledger::create_bill(&mut conn, room, per, 800000, 2, per.day(10))
        .await
        .unwrap();
    assert_eq!(second, None);
    ledger::void_bill(&mut conn, first.unwrap()).await.unwrap();
    let third = ledger::create_bill(&mut conn, room, per, 750000, 1, per.day(10))
        .await
        .unwrap();
    assert_eq!(third, None);
    let bills = ledger::room_bills(&mut conn, room).await.unwrap();
    assert_eq!(bills.len(), 1);
    assert_eq!(bills[0].amount, 750000);
    assert_eq!(bills[0].occupants, 1);
    assert_eq!(bills[0].due_date, d(2026, 12, 10));
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn zero_payment_rejected() {
    let (mut conn, _pool, room) = setup().await;
    for amt in [0, -5] {
        let err =
            ledger::record_payment(&mut conn, room, d(2026, 12, 1), amt, Method::Cash, "", None)
                .await
                .unwrap_err();
        assert!(matches!(err, AppError::BadRequest(m) if m == "Jumlah harus lebih dari 0"));
    }
    assert!(
        ledger::room_payments(&mut conn, room)
            .await
            .unwrap()
            .is_empty()
    );
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn listings() {
    let (mut conn, _pool, room) = setup().await;
    let other = rooms::create_room(&mut conn, "S", "").await.unwrap();
    bill(&mut conn, room, "2026-11", 750000).await;
    let dec = bill(&mut conn, room, "2026-12", 750000).await;
    bill(&mut conn, other, "2026-12", 800000).await;
    let r2_jan = bill(&mut conn, other, "2027-01", 800000).await;
    ledger::void_bill(&mut conn, r2_jan).await.unwrap();

    let periods: Vec<Period> = ledger::room_bills(&mut conn, room)
        .await
        .unwrap()
        .iter()
        .map(|b| b.period)
        .collect();
    assert_eq!(periods, vec![p("2026-12"), p("2026-11")]);

    let dec_bills = ledger::bills_for_period(&mut conn, p("2026-12"))
        .await
        .unwrap();
    assert_eq!(dec_bills.len(), 2);
    assert!(dec_bills.iter().any(|b| b.id == dec));
    assert!(
        ledger::bills_for_period(&mut conn, p("2027-01"))
            .await
            .unwrap()
            .is_empty()
    );

    ledger::record_payment(
        &mut conn,
        room,
        d(2026, 12, 3),
        100000,
        Method::Transfer,
        "a",
        None,
    )
    .await
    .unwrap();
    ledger::record_payment(
        &mut conn,
        room,
        d(2026, 12, 7),
        200000,
        Method::Cash,
        "b",
        None,
    )
    .await
    .unwrap();
    let pays = ledger::room_payments(&mut conn, room).await.unwrap();
    assert_eq!(pays.len(), 2);
    assert_eq!(pays[0].note, "b");
    assert_eq!(pays[1].method, Method::Transfer);
    assert!(pays.iter().all(|x| x.room_id == room));
    assert_invariants(&mut conn).await;
}

#[test]
fn method_strings() {
    for (m, s, l) in [
        (Method::Cash, "cash", "Tunai"),
        (Method::Transfer, "transfer", "Transfer"),
        (Method::Qris, "qris", "QRIS"),
    ] {
        assert_eq!(m.as_str(), s);
        assert_eq!(m.label(), l);
        assert_eq!(Method::parse(s), Some(m));
    }
    assert_eq!(Method::parse("bitcoin"), None);
}

#[test]
fn paid_through_months() {
    let dec = p("2026-12");
    assert_eq!(
        ledger::paid_through(1600000, dec, 800000),
        Some(p("2027-02"))
    );
    assert_eq!(
        ledger::paid_through(1599999, dec, 800000),
        Some(p("2027-01"))
    );
    assert_eq!(ledger::paid_through(799999, dec, 800000), None);
    assert_eq!(ledger::paid_through(0, dec, 800000), None);
    assert_eq!(ledger::paid_through(1000, dec, 0), None);
    assert_eq!(
        ledger::paid_through(9_000_000, p("2026-11"), 750000),
        Some(p("2027-11"))
    );
}

// ------------------------------------------------------------ void payment

#[tokio::test]
async fn void_payment_unpays_bill() {
    let (mut conn, _pool, room) = setup().await;
    bill(&mut conn, room, "2026-12", 750000).await;
    let pid = pay(&mut conn, room, 750000).await;
    ledger::void_payment(&mut conn, pid).await.unwrap();

    assert_eq!(find(&mut conn, room, "2026-12").await.paid, 0);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
    assert_eq!(ledger::outstanding(&mut conn, room).await.unwrap(), 750000);
    let pays = ledger::room_payments(&mut conn, room).await.unwrap();
    assert_eq!(pays.len(), 1, "voided payments stay listed");
    assert!(pays[0].voided);
    assert_invariants(&mut conn).await;

    // Voiding again is a no-op; unknown id is NotFound.
    ledger::void_payment(&mut conn, pid).await.unwrap();
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
    assert!(matches!(
        ledger::void_payment(&mut conn, 9999).await,
        Err(AppError::NotFound)
    ));
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn void_payment_trims_newest_bill_first() {
    let (mut conn, _pool, room) = setup().await;
    bill(&mut conn, room, "2026-11", 750000).await;
    bill(&mut conn, room, "2026-12", 750000).await;
    let first = pay(&mut conn, room, 1000000).await; // Nov 750k, Dec 250k
    pay(&mut conn, room, 500000).await; // Dec 750k
    ledger::void_payment(&mut conn, first).await.unwrap();
    // The 1.000.000 deficit is taken from December (newest) first.
    assert_eq!(find(&mut conn, room, "2026-12").await.paid, 0);
    assert_eq!(find(&mut conn, room, "2026-11").await.paid, 500000);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn void_prepayment_trims_later_bill() {
    let (mut conn, _pool, room) = setup().await;
    bill(&mut conn, room, "2026-11", 750000).await;
    pay(&mut conn, room, 750000).await; // pays November
    let prepay = pay(&mut conn, room, 750000).await; // saldo
    bill(&mut conn, room, "2026-12", 750000).await; // paid from saldo
    assert_eq!(find(&mut conn, room, "2026-12").await.paid, 750000);

    ledger::void_payment(&mut conn, prepay).await.unwrap();
    assert_eq!(find(&mut conn, room, "2026-12").await.paid, 0);
    assert_eq!(find(&mut conn, room, "2026-11").await.paid, 750000);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn void_payment_covered_by_saldo_keeps_bills() {
    let (mut conn, _pool, room) = setup().await;
    bill(&mut conn, room, "2026-12", 750000).await;
    pay(&mut conn, room, 1000000).await; // saldo 250k
    let extra = pay(&mut conn, room, 200000).await; // saldo 450k
    ledger::void_payment(&mut conn, extra).await.unwrap();
    assert_eq!(find(&mut conn, room, "2026-12").await.paid, 750000);
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 250000);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn payment_client_token_is_unique() {
    let (mut conn, _pool, room) = setup().await;
    let id = ledger::record_payment(
        &mut conn,
        room,
        d(2026, 12, 1),
        100000,
        Method::Cash,
        "",
        Some("tok1"),
    )
    .await
    .unwrap();
    let found = ledger::payment_by_token(&mut conn, "tok1").await.unwrap();
    assert_eq!(found.map(|p| p.id), Some(id));
    assert!(
        ledger::payment_by_token(&mut conn, "other")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        ledger::record_payment(
            &mut conn,
            room,
            d(2026, 12, 1),
            100000,
            Method::Cash,
            "",
            Some("tok1"),
        )
        .await
        .is_err()
    );
    assert_eq!(
        ledger::room_payments(&mut conn, room).await.unwrap().len(),
        1
    );
}

// ------------------------------------------------------- write-off / restore

#[tokio::test]
async fn write_off_sets_amount_to_paid() {
    let (mut conn, _pool, room) = setup().await;
    bill(&mut conn, room, "2026-11", 750000).await;
    bill(&mut conn, room, "2026-12", 750000).await;
    pay(&mut conn, room, 1000000).await; // Nov paid, Dec 250k
    ledger::write_off(&mut conn, room).await.unwrap();
    assert_eq!(ledger::outstanding(&mut conn, room).await.unwrap(), 0);
    let dec = find(&mut conn, room, "2026-12").await;
    assert_eq!((dec.amount, dec.paid), (250000, 250000));
    let nov = find(&mut conn, room, "2026-11").await;
    assert_eq!((nov.amount, nov.paid), (750000, 750000));
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);
    assert_invariants(&mut conn).await;
}

#[tokio::test]
async fn restore_bill_unvoids_with_new_amount() {
    let (mut conn, _pool, room) = setup().await;
    let id = bill(&mut conn, room, "2026-12", 750000).await;
    pay(&mut conn, room, 300000).await;
    ledger::void_bill(&mut conn, id).await.unwrap();
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 300000);

    ledger::restore_bill(&mut conn, id, 500000, d(2026, 12, 20))
        .await
        .unwrap();
    let b = find(&mut conn, room, "2026-12").await;
    assert!(!b.voided);
    assert_eq!(b.amount, 500000);
    assert_eq!(b.due_date, d(2026, 12, 20));
    assert_eq!(b.paid, 300000, "saldo is applied to the restored bill");
    assert_eq!(ledger::balance(&mut conn, room).await.unwrap(), 0);

    // Only voided bills can be restored.
    assert!(matches!(
        ledger::restore_bill(&mut conn, id, 500000, d(2026, 12, 20)).await,
        Err(AppError::BadRequest(_))
    ));
    assert_invariants(&mut conn).await;
}
