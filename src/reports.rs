//! Monthly cash-basis report plus a billing-basis summary.
//!
//! Cash basis: non-voided payments by `received_on`, refunds by `settled_on` (forfeits
//! are not cash), expenses by `spent_on`. Billing basis: the month's
//! non-voided bills and how much of them has been paid so far.

use chrono::NaiveDate;
use sqlx::{Row, SqliteConnection};
use std::collections::BTreeMap;

use crate::error::{AppError, AppResult};
use crate::expenses::{self, Expense};
use crate::ledger::{self, Method};
use crate::money::Rupiah;
use crate::period::Period;
use crate::rooms;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaymentRow {
    pub received_on: NaiveDate,
    pub room_name: String,
    pub amount: Rupiah,
    pub method: Method,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefundRow {
    pub settled_on: NaiveDate,
    pub room_name: String,
    pub amount: Rupiah,
    pub note: String,
}

#[derive(Clone, Debug)]
pub struct MonthReport {
    pub period: Period,
    pub income_by_method: Vec<(Method, Rupiah)>,
    pub income_total: Rupiah,
    pub refunds_total: Rupiah,
    /// `income_total - refunds_total`.
    pub net_income: Rupiah,
    pub expense_by_category: Vec<(String, Rupiah)>,
    pub expense_total: Rupiah,
    /// `net_income - expense_total`.
    pub net: Rupiah,
    /// Sum of every room's saldo (prepaid money held).
    pub saldo_held: Rupiah,
    /// Billing basis: sum of non-voided bills with this period.
    pub billed_total: Rupiah,
    /// Billing basis: how much of those bills is paid.
    pub billed_paid: Rupiah,
    pub payments: Vec<PaymentRow>,
    pub refunds: Vec<RefundRow>,
    pub expenses: Vec<Expense>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CashTotals {
    pub income: Rupiah,
    pub expenses: Rupiah,
    pub refunds: Rupiah,
}

/// Cash movements by month, including each month without transactions.
pub async fn cash_flow(
    conn: &mut SqliteConnection,
    start: Period,
    end: Period,
) -> AppResult<Vec<(Period, CashTotals)>> {
    let rows: Vec<(String, Rupiah, Rupiah, Rupiah)> = sqlx::query_as(
        "SELECT substr(day, 1, 7) AS month, sum(income), sum(expenses), sum(refunds)
         FROM (
             SELECT received_on AS day, amount AS income, 0 AS expenses, 0 AS refunds
             FROM payments WHERE voided = 0 AND received_on >= ?1 AND received_on < ?2
             UNION ALL
             SELECT spent_on, 0, amount, 0 FROM expenses WHERE spent_on >= ?1 AND spent_on < ?2
             UNION ALL
             SELECT settled_on, 0, 0, amount FROM settlements
             WHERE kind = 'refund' AND settled_on >= ?1 AND settled_on < ?2
         ) GROUP BY month ORDER BY month",
    )
    .bind(format!("{start}-01"))
    .bind(format!("{}-01", end.next()))
    .fetch_all(conn)
    .await?;

    let mut totals_by_month: BTreeMap<_, _> = rows
        .into_iter()
        .map(|(month, income, expenses, refunds)| {
            (
                month,
                CashTotals {
                    income,
                    expenses,
                    refunds,
                },
            )
        })
        .collect();
    let periods =
        std::iter::successors(Some(start), |period| (*period < end).then(|| period.next()));
    Ok(periods
        .map(|period| {
            let totals = totals_by_month
                .remove(&period.to_string())
                .unwrap_or_default();
            (period, totals)
        })
        .collect())
}

fn date(s: &str) -> AppResult<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|e| AppError::Internal(anyhow::anyhow!("bad date {s:?}: {e}")))
}

pub async fn month_report(conn: &mut SqliteConnection, period: Period) -> AppResult<MonthReport> {
    let pattern = format!("{period}-%");

    let rows = sqlx::query(
        "SELECT p.received_on, r.name, p.amount, p.method, p.note
         FROM payments p JOIN rooms r ON r.id = p.room_id
         WHERE p.received_on LIKE ?1 AND p.voided = 0 ORDER BY p.received_on, p.id",
    )
    .bind(&pattern)
    .fetch_all(&mut *conn)
    .await?;
    let mut payments = Vec::new();
    for r in &rows {
        let m: String = r.try_get("method")?;
        payments.push(PaymentRow {
            received_on: date(&r.try_get::<String, _>("received_on")?)?,
            room_name: r.try_get("name")?,
            amount: r.try_get("amount")?,
            method: Method::parse(&m)
                .ok_or_else(|| AppError::Internal(anyhow::anyhow!("bad method {m:?}")))?,
            note: r.try_get("note")?,
        });
    }
    let income_by_method: Vec<(Method, Rupiah)> = [Method::Cash, Method::Transfer, Method::Qris]
        .into_iter()
        .map(|m| {
            (
                m,
                payments
                    .iter()
                    .filter(|p| p.method == m)
                    .map(|p| p.amount)
                    .sum(),
            )
        })
        .collect();
    let income_total: Rupiah = payments.iter().map(|p| p.amount).sum();

    let rows = sqlx::query(
        "SELECT s.settled_on, r.name, s.amount, s.note
         FROM settlements s JOIN rooms r ON r.id = s.room_id
         WHERE s.kind = 'refund' AND s.settled_on LIKE ?1 ORDER BY s.settled_on, s.id",
    )
    .bind(&pattern)
    .fetch_all(&mut *conn)
    .await?;
    let mut refunds = Vec::new();
    for r in &rows {
        refunds.push(RefundRow {
            settled_on: date(&r.try_get::<String, _>("settled_on")?)?,
            room_name: r.try_get("name")?,
            amount: r.try_get("amount")?,
            note: r.try_get("note")?,
        });
    }
    let refunds_total: Rupiah = refunds.iter().map(|r| r.amount).sum();

    let expense_list = expenses::list_month(conn, period).await?;
    let expense_total: Rupiah = expense_list.iter().map(|e| e.amount).sum();
    let expense_by_category = expenses::totals_by_category(&expense_list);

    let mut saldo_held = 0;
    for room in rooms::list_rooms(conn).await? {
        saldo_held += ledger::balance(conn, room.id).await?;
    }

    let bills = ledger::bills_for_period(conn, period).await?;
    let billed_total = bills.iter().map(|b| b.amount).sum();
    let billed_paid = bills.iter().map(|b| b.paid).sum();

    let net_income = income_total - refunds_total;
    Ok(MonthReport {
        period,
        income_by_method,
        income_total,
        refunds_total,
        net_income,
        expense_by_category,
        expense_total,
        net: net_income - expense_total,
        saldo_held,
        billed_total,
        billed_paid,
        payments,
        refunds,
        expenses: expense_list,
    })
}

fn csv_field(s: &str) -> String {
    // A leading = + - @ (or tab/CR) makes Excel/Sheets run the cell as a
    // formula; a leading quote keeps it plain text (CSV injection).
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{s}")
    } else {
        s.to_string()
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// RFC 4180 CSV of the month's cash movements, sorted by date then kind.
pub fn month_csv(r: &MonthReport) -> String {
    // (date, kind, room, category/method, amount, note)
    let mut rows: Vec<(NaiveDate, &str, String, String, Rupiah, String)> = Vec::new();
    for p in &r.payments {
        rows.push((
            p.received_on,
            "pemasukan",
            p.room_name.clone(),
            p.method.as_str().to_string(),
            p.amount,
            p.note.clone(),
        ));
    }
    for f in &r.refunds {
        rows.push((
            f.settled_on,
            "pengembalian",
            f.room_name.clone(),
            String::new(),
            f.amount,
            f.note.clone(),
        ));
    }
    for e in &r.expenses {
        rows.push((
            e.spent_on,
            "pengeluaran",
            String::new(),
            e.category.clone(),
            e.amount,
            e.note.clone(),
        ));
    }
    rows.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));

    let mut out = String::from("tanggal,jenis,kamar,kategori_metode,jumlah,keterangan\n");
    for (d, kind, room, cat, amount, note) in rows {
        out.push_str(&format!(
            "{},{},{},{},{},{}\n",
            d.format("%Y-%m-%d"),
            kind,
            csv_field(&room),
            csv_field(&cat),
            amount,
            csv_field(&note)
        ));
    }
    out
}
