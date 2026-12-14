//! Bills, payments, allocation and saldo.
//!
//! A room's money is a pool: payments go in, allocations (to that room's
//! non-voided bills) and settlements come out. Whatever is left is the room's
//! saldo (prepaid balance). Allocations are only ever added by
//! [`reconcile_room`], which fills unpaid bills oldest period first; they are
//! only removed when a bill is lowered ([`set_bill_amount`]) or voided
//! ([`void_bill`]), after which the freed money is reconciled again, or when a
//! payment is voided ([`void_payment`]), which takes the missing money back
//! from the newest bills first. Voided payments do not count anywhere.

use chrono::NaiveDate;
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::error::{AppError, AppResult};
use crate::money::Rupiah;
use crate::period::Period;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bill {
    pub id: i64,
    pub room_id: i64,
    pub period: Period,
    pub amount: Rupiah,
    pub occupants: u32,
    pub due_date: NaiveDate,
    pub voided: bool,
    /// Sum of allocations to this bill.
    pub paid: Rupiah,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayState {
    Unpaid,
    Partial,
    Paid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BillStatus {
    pub state: PayState,
    pub late: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Cash,
    Transfer,
    Qris,
}

impl Method {
    pub fn as_str(&self) -> &'static str {
        match self {
            Method::Cash => "cash",
            Method::Transfer => "transfer",
            Method::Qris => "qris",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Method::Cash => "Tunai",
            Method::Transfer => "Transfer",
            Method::Qris => "QRIS",
        }
    }

    pub fn parse(s: &str) -> Option<Method> {
        match s {
            "cash" => Some(Method::Cash),
            "transfer" => Some(Method::Transfer),
            "qris" => Some(Method::Qris),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettleKind {
    Refund,
    Forfeit,
}

impl SettleKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SettleKind::Refund => "refund",
            SettleKind::Forfeit => "forfeit",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payment {
    pub id: i64,
    pub room_id: i64,
    pub received_on: NaiveDate,
    pub amount: Rupiah,
    pub method: Method,
    pub note: String,
    pub voided: bool,
}

macro_rules! bill_select {
    ($tail:literal) => {
        concat!(
            "SELECT b.id, b.room_id, b.period, b.amount, b.occupants, b.due_date, b.voided,
                    COALESCE((SELECT SUM(a.amount) FROM allocations a WHERE a.bill_id = b.id), 0) AS paid
             FROM bills b ",
            $tail
        )
    };
}

fn corrupt(what: &str, v: &str) -> AppError {
    AppError::Internal(anyhow::anyhow!("bad {what} {v:?} in db"))
}

fn parse_date(s: &str) -> AppResult<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| corrupt("date", s))
}

fn ymd(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn bill_from_row(row: &SqliteRow) -> AppResult<Bill> {
    let period: String = row.try_get("period")?;
    let occupants: i64 = row.try_get("occupants")?;
    Ok(Bill {
        id: row.try_get("id")?,
        room_id: row.try_get("room_id")?,
        period: Period::parse(&period).ok_or_else(|| corrupt("period", &period))?,
        amount: row.try_get("amount")?,
        occupants: u32::try_from(occupants)
            .map_err(|_| corrupt("occupants", &occupants.to_string()))?,
        due_date: parse_date(&row.try_get::<String, _>("due_date")?)?,
        voided: row.try_get::<i64, _>("voided")? != 0,
        paid: row.try_get("paid")?,
    })
}

fn payment_from_row(row: &SqliteRow) -> AppResult<Payment> {
    let method: String = row.try_get("method")?;
    Ok(Payment {
        id: row.try_get("id")?,
        room_id: row.try_get("room_id")?,
        received_on: parse_date(&row.try_get::<String, _>("received_on")?)?,
        amount: row.try_get("amount")?,
        method: Method::parse(&method).ok_or_else(|| corrupt("method", &method))?,
        note: row.try_get("note")?,
        voided: row.try_get::<i64, _>("voided")? != 0,
    })
}

/// `Paid` once `paid >= amount`; late means not fully paid after the due date.
pub fn status(amount: Rupiah, paid: Rupiah, due_date: NaiveDate, today: NaiveDate) -> BillStatus {
    let state = if paid >= amount {
        PayState::Paid
    } else if paid > 0 {
        PayState::Partial
    } else {
        PayState::Unpaid
    };
    BillStatus {
        state,
        late: state != PayState::Paid && today > due_date,
    }
}

/// Last period fully covered by `balance` after `last_bill_period`, counting
/// whole months at `monthly`. `None` if the saldo covers less than one month.
pub fn paid_through(balance: Rupiah, last_bill_period: Period, monthly: Rupiah) -> Option<Period> {
    if monthly <= 0 || balance < monthly {
        return None;
    }
    let index = (i64::from(last_bill_period.year) * 12 + i64::from(last_bill_period.month - 1))
        .checked_add(balance / monthly)?;
    Some(Period {
        year: i32::try_from(index.div_euclid(12)).ok()?,
        month: u32::try_from(index.rem_euclid(12)).ok()? + 1,
    })
}

pub async fn get_bill(conn: &mut SqliteConnection, bill_id: i64) -> AppResult<Bill> {
    let row = sqlx::query(bill_select!("WHERE b.id = ?1"))
        .bind(bill_id)
        .fetch_optional(conn)
        .await?
        .ok_or(AppError::NotFound)?;
    bill_from_row(&row)
}

/// Saldo: `Σpayments(non-voided) − Σallocations(non-voided bills) − Σsettlements`.
pub async fn balance(conn: &mut SqliteConnection, room_id: i64) -> AppResult<Rupiah> {
    let v: i64 = sqlx::query_scalar(
        "SELECT
           COALESCE((SELECT SUM(amount) FROM payments WHERE room_id = ?1 AND voided = 0), 0)
         - COALESCE((SELECT SUM(a.amount) FROM allocations a JOIN bills b ON b.id = a.bill_id
                     WHERE b.room_id = ?1 AND b.voided = 0), 0)
         - COALESCE((SELECT SUM(amount) FROM settlements WHERE room_id = ?1), 0)",
    )
    .bind(room_id)
    .fetch_one(conn)
    .await?;
    Ok(v)
}

/// Total still owed on the room's non-voided bills.
pub async fn outstanding(conn: &mut SqliteConnection, room_id: i64) -> AppResult<Rupiah> {
    let bills = open_bills(conn, room_id).await?;
    Ok(bills.iter().map(|b| b.amount - b.paid).sum())
}

/// Non-voided bills of the room with `paid < amount`, oldest period first.
async fn open_bills(conn: &mut SqliteConnection, room_id: i64) -> AppResult<Vec<Bill>> {
    let rows = sqlx::query(bill_select!(
        "WHERE b.room_id = ?1 AND b.voided = 0 AND paid < b.amount ORDER BY b.period ASC, b.id ASC"
    ))
    .bind(room_id)
    .fetch_all(conn)
    .await?;
    rows.iter().map(bill_from_row).collect()
}

/// Apply the room's saldo to its unpaid bills, oldest period first.
///
/// Multi-statement: callers must wrap this in a transaction.
pub async fn reconcile_room(conn: &mut SqliteConnection, room_id: i64) -> AppResult<()> {
    let mut pool = balance(conn, room_id).await?;
    if pool <= 0 {
        return Ok(());
    }
    for b in open_bills(conn, room_id).await? {
        let take = pool.min(b.amount - b.paid);
        if take <= 0 {
            continue;
        }
        sqlx::query("INSERT INTO allocations (bill_id, amount) VALUES (?1, ?2)")
            .bind(b.id)
            .bind(take)
            .execute(&mut *conn)
            .await?;
        pool -= take;
        if pool == 0 {
            break;
        }
    }
    Ok(())
}

/// Create the bill for `room_id`/`period` unless one (voided or not) exists.
/// Returns the new id, or `None` if it already existed.
///
/// Multi-statement: callers must wrap this in a transaction.
pub async fn create_bill(
    conn: &mut SqliteConnection,
    room_id: i64,
    period: Period,
    amount: Rupiah,
    occupants: u32,
    due_date: NaiveDate,
) -> AppResult<Option<i64>> {
    if amount < 0 {
        return Err(AppError::BadRequest("Jumlah tidak valid".into()));
    }
    let res = sqlx::query(
        "INSERT OR IGNORE INTO bills (room_id, period, amount, occupants, due_date)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(room_id)
    .bind(period.to_string())
    .bind(amount)
    .bind(i64::from(occupants))
    .bind(ymd(due_date))
    .execute(&mut *conn)
    .await?;
    if res.rows_affected() == 0 {
        return Ok(None);
    }
    let id = res.last_insert_rowid();
    reconcile_room(conn, room_id).await?;
    Ok(Some(id))
}

/// Record a payment into the room's pool and apply it. `client_token` is the
/// payment form's idempotency token; it is unique across payments, so a
/// second insert with the same token fails (callers check
/// [`payment_by_token`] first).
///
/// Multi-statement: callers must wrap this in a transaction.
pub async fn record_payment(
    conn: &mut SqliteConnection,
    room_id: i64,
    received_on: NaiveDate,
    amount: Rupiah,
    method: Method,
    note: &str,
    client_token: Option<&str>,
) -> AppResult<i64> {
    if amount <= 0 {
        return Err(AppError::BadRequest("Jumlah harus lebih dari 0".into()));
    }
    let res = sqlx::query(
        "INSERT INTO payments (room_id, received_on, amount, method, note, client_token)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )
    .bind(room_id)
    .bind(ymd(received_on))
    .bind(amount)
    .bind(method.as_str())
    .bind(note.trim())
    .bind(client_token)
    .execute(&mut *conn)
    .await?;
    let id = res.last_insert_rowid();
    reconcile_room(conn, room_id).await?;
    Ok(id)
}

/// Pay everything outstanding in one payment. Returns `None` (and records
/// nothing) when nothing is owed, so a repeated submit is harmless.
///
/// Multi-statement: callers must wrap this in a transaction.
pub async fn pay_all(
    conn: &mut SqliteConnection,
    room_id: i64,
    received_on: NaiveDate,
    method: Method,
) -> AppResult<Option<i64>> {
    let owed = outstanding(conn, room_id).await?;
    if owed <= 0 {
        return Ok(None);
    }
    record_payment(conn, room_id, received_on, owed, method, "", None)
        .await
        .map(Some)
}

/// Remove `excess` rupiah from `allocs` (`(id, amount)`), in the given order,
/// deleting or shrinking allocations. Returns what could not be removed.
async fn trim_allocations(
    conn: &mut SqliteConnection,
    allocs: &[(i64, Rupiah)],
    mut excess: Rupiah,
) -> AppResult<Rupiah> {
    for &(id, amt) in allocs {
        if excess <= 0 {
            break;
        }
        if amt <= excess {
            sqlx::query("DELETE FROM allocations WHERE id = ?1")
                .bind(id)
                .execute(&mut *conn)
                .await?;
            excess -= amt;
        } else {
            sqlx::query("UPDATE allocations SET amount = ?1 WHERE id = ?2")
                .bind(amt - excess)
                .bind(id)
                .execute(&mut *conn)
                .await?;
            excess = 0;
        }
    }
    Ok(excess.max(0))
}

/// Change a bill's amount. If it is now below what was paid, the bill's
/// allocations are trimmed (newest first) and the excess returns to saldo;
/// then the room is reconciled.
///
/// Multi-statement: callers must wrap this in a transaction.
pub async fn set_bill_amount(
    conn: &mut SqliteConnection,
    bill_id: i64,
    amount: Rupiah,
) -> AppResult<()> {
    if amount < 0 {
        return Err(AppError::BadRequest("Jumlah tidak valid".into()));
    }
    let bill = get_bill(conn, bill_id).await?;
    if bill.voided {
        return Err(AppError::BadRequest("Tagihan sudah dibatalkan".into()));
    }
    let excess = bill.paid - amount;
    if excess > 0 {
        let allocs: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT id, amount FROM allocations WHERE bill_id = ?1 ORDER BY id DESC",
        )
        .bind(bill_id)
        .fetch_all(&mut *conn)
        .await?;
        trim_allocations(conn, &allocs, excess).await?;
    }
    sqlx::query("UPDATE bills SET amount = ?1 WHERE id = ?2")
        .bind(amount)
        .bind(bill_id)
        .execute(&mut *conn)
        .await?;
    reconcile_room(conn, bill.room_id).await
}

/// Change a bill's due date.
pub async fn set_bill_due_date(
    conn: &mut SqliteConnection,
    bill_id: i64,
    due: NaiveDate,
) -> AppResult<()> {
    let bill = get_bill(conn, bill_id).await?;
    if bill.voided {
        return Err(AppError::BadRequest("Tagihan sudah dibatalkan".into()));
    }
    sqlx::query("UPDATE bills SET due_date = ?1 WHERE id = ?2")
        .bind(ymd(due))
        .bind(bill_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Void a bill: its allocations return to saldo, which is then reconciled.
///
/// Multi-statement: callers must wrap this in a transaction.
pub async fn void_bill(conn: &mut SqliteConnection, bill_id: i64) -> AppResult<()> {
    let bill = get_bill(conn, bill_id).await?;
    sqlx::query("UPDATE bills SET voided = 1 WHERE id = ?1")
        .bind(bill_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM allocations WHERE bill_id = ?1")
        .bind(bill_id)
        .execute(&mut *conn)
        .await?;
    reconcile_room(conn, bill.room_id).await
}

/// Settle the room's entire saldo (refund or forfeit). Returns the amount
/// settled; 0 (and nothing recorded) if there is no saldo.
///
/// Multi-statement: callers must wrap this in a transaction.
pub async fn settle(
    conn: &mut SqliteConnection,
    room_id: i64,
    date: NaiveDate,
    kind: SettleKind,
    note: &str,
) -> AppResult<Rupiah> {
    let amount = balance(conn, room_id).await?;
    if amount <= 0 {
        return Ok(0);
    }
    sqlx::query(
        "INSERT INTO settlements (room_id, settled_on, amount, kind, note)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(room_id)
    .bind(ymd(date))
    .bind(amount)
    .bind(kind.as_str())
    .bind(note.trim())
    .execute(conn)
    .await?;
    Ok(amount)
}

/// The payment with this id (voided or not).
pub async fn get_payment(conn: &mut SqliteConnection, payment_id: i64) -> AppResult<Payment> {
    let row = sqlx::query(
        "SELECT id, room_id, received_on, amount, method, note, voided FROM payments WHERE id = ?1",
    )
    .bind(payment_id)
    .fetch_optional(conn)
    .await?
    .ok_or(AppError::NotFound)?;
    payment_from_row(&row)
}

/// The payment recorded with this payment-form token, if any.
pub async fn payment_by_token(
    conn: &mut SqliteConnection,
    token: &str,
) -> AppResult<Option<Payment>> {
    let row = sqlx::query(
        "SELECT id, room_id, received_on, amount, method, note, voided FROM payments
         WHERE client_token = ?1",
    )
    .bind(token)
    .fetch_optional(conn)
    .await?;
    row.as_ref().map(payment_from_row).transpose()
}

/// Void a payment (it stays listed but no longer counts). If the room's saldo
/// would go negative, exactly the deficit is taken back from the allocations
/// of the room's non-voided bills, newest period first. No-op if already
/// voided.
///
/// Multi-statement: callers must wrap this in a transaction.
pub async fn void_payment(conn: &mut SqliteConnection, payment_id: i64) -> AppResult<()> {
    let p = get_payment(conn, payment_id).await?;
    if p.voided {
        return Ok(());
    }
    sqlx::query("UPDATE payments SET voided = 1 WHERE id = ?1")
        .bind(payment_id)
        .execute(&mut *conn)
        .await?;
    let deficit = -balance(conn, p.room_id).await?;
    if deficit > 0 {
        let allocs: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT a.id, a.amount FROM allocations a JOIN bills b ON b.id = a.bill_id
             WHERE b.room_id = ?1 AND b.voided = 0
             ORDER BY b.period DESC, b.id DESC, a.id DESC",
        )
        .bind(p.room_id)
        .fetch_all(&mut *conn)
        .await?;
        let left = trim_allocations(conn, &allocs, deficit).await?;
        if left > 0 {
            // Only possible if settlements exceed what remains: refuse rather
            // than leave a negative saldo.
            return Err(AppError::BadRequest(
                "Pembayaran ini tidak bisa dibatalkan karena saldonya sudah dikembalikan".into(),
            ));
        }
    }
    reconcile_room(conn, p.room_id).await
}

/// Write off the room's debt: every open bill's amount becomes what was
/// paid on it (the bill and its payments stay on record).
///
/// Multi-statement: callers must wrap this in a transaction.
pub async fn write_off(conn: &mut SqliteConnection, room_id: i64) -> AppResult<()> {
    for b in open_bills(conn, room_id).await? {
        set_bill_amount(conn, b.id, b.paid).await?;
    }
    Ok(())
}

/// Bring a voided bill back with a new amount and due date, then apply the
/// room's saldo to it.
///
/// Multi-statement: callers must wrap this in a transaction.
pub async fn restore_bill(
    conn: &mut SqliteConnection,
    bill_id: i64,
    amount: Rupiah,
    due: NaiveDate,
) -> AppResult<()> {
    if amount < 0 {
        return Err(AppError::BadRequest("Jumlah tidak valid".into()));
    }
    let bill = get_bill(conn, bill_id).await?;
    if !bill.voided {
        return Err(AppError::BadRequest("Tagihan bulan itu sudah ada".into()));
    }
    sqlx::query("UPDATE bills SET voided = 0, amount = ?1, due_date = ?2 WHERE id = ?3")
        .bind(amount)
        .bind(ymd(due))
        .bind(bill_id)
        .execute(&mut *conn)
        .await?;
    reconcile_room(conn, bill.room_id).await
}

/// Void every non-voided bill of the room for a period after `last`
/// (months after the last tenant left); their money returns to saldo.
///
/// Multi-statement: callers must wrap this in a transaction.
pub async fn void_bills_after(
    conn: &mut SqliteConnection,
    room_id: i64,
    last: Period,
) -> AppResult<()> {
    for b in room_bills(conn, room_id).await? {
        if !b.voided && b.period > last {
            void_bill(conn, b.id).await?;
        }
    }
    Ok(())
}

/// What `(outstanding, saldo)` the room would have after
/// [`void_bills_after`]`(last)` and reconciling, without changing anything.
pub async fn checkout_preview(
    conn: &mut SqliteConnection,
    room_id: i64,
    last: Period,
) -> AppResult<(Rupiah, Rupiah)> {
    let bills = room_bills(conn, room_id).await?;
    let live = bills.iter().filter(|b| !b.voided);
    let freed: Rupiah = live
        .clone()
        .filter(|b| b.period > last)
        .map(|b| b.paid)
        .sum();
    let owed: Rupiah = live
        .filter(|b| b.period <= last)
        .map(|b| (b.amount - b.paid).max(0))
        .sum();
    let pool = balance(conn, room_id).await? + freed;
    let applied = pool.clamp(0, owed);
    Ok((owed - applied, pool - applied))
}

/// The room's bill for `period`, voided or not.
pub async fn bill_for_period(
    conn: &mut SqliteConnection,
    room_id: i64,
    period: Period,
) -> AppResult<Option<Bill>> {
    let row = sqlx::query(bill_select!("WHERE b.room_id = ?1 AND b.period = ?2"))
        .bind(room_id)
        .bind(period.to_string())
        .fetch_optional(conn)
        .await?;
    row.as_ref().map(bill_from_row).transpose()
}

/// All bills of the room (voided included), newest period first.
pub async fn room_bills(conn: &mut SqliteConnection, room_id: i64) -> AppResult<Vec<Bill>> {
    let rows = sqlx::query(bill_select!(
        "WHERE b.room_id = ?1 ORDER BY b.period DESC, b.id DESC"
    ))
    .bind(room_id)
    .fetch_all(conn)
    .await?;
    rows.iter().map(bill_from_row).collect()
}

/// All payments of the room (voided included), newest first.
pub async fn room_payments(conn: &mut SqliteConnection, room_id: i64) -> AppResult<Vec<Payment>> {
    let rows = sqlx::query(
        "SELECT id, room_id, received_on, amount, method, note, voided FROM payments
         WHERE room_id = ?1 ORDER BY received_on DESC, id DESC",
    )
    .bind(room_id)
    .fetch_all(conn)
    .await?;
    rows.iter().map(payment_from_row).collect()
}

/// Non-voided bills for `period` across all rooms, by room id.
pub async fn bills_for_period(conn: &mut SqliteConnection, period: Period) -> AppResult<Vec<Bill>> {
    let rows = sqlx::query(bill_select!(
        "WHERE b.period = ?1 AND b.voided = 0 ORDER BY b.room_id, b.id"
    ))
    .bind(period.to_string())
    .fetch_all(conn)
    .await?;
    rows.iter().map(bill_from_row).collect()
}
