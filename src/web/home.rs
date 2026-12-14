use super::{AppState, render};
use crate::error::{AppError, AppResult};
use crate::ledger::{self, Method, PayState};
use crate::money::{Rupiah, format_rupiah};
use crate::period::{Period, today_wib};
use crate::settings::Settings;
use crate::{billing, rooms, settings, wa};
use askama::Template;
use axum::{
    Form,
    extract::{Path, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use chrono::{Datelike, NaiveDate};
use serde::Deserialize;
use sqlx::SqliteConnection;

pub struct RoomRow {
    room_id: i64,
    name: String,
    payer: String,
    amount: String,
    outstanding: Rupiah,
    outstanding_text: String,
    badge: &'static str,
    badge_class: &'static str,
    wa_link: Option<String>,
    /// 0 late, 1 unpaid/partial, 2 paid, 3 vacant.
    group: u8,
}

#[derive(Template)]
#[template(path = "_room_row.html")]
struct RoomRowTemplate {
    row: RoomRow,
}

#[derive(Template)]
#[template(path = "home.html")]
struct HomeTemplate {
    period_label: String,
    billed: String,
    received: String,
    outstanding: String,
    expenses: String,
    net: String,
    count_paid: usize,
    count_unpaid: usize,
    count_late: usize,
    rows: Vec<RoomRow>,
}

/// `10 Desember 2026`.
fn long_date(d: NaiveDate) -> String {
    format!("{} {}", d.day(), Period::of(d).label())
}

async fn build_row(
    conn: &mut SqliteConnection,
    room: &rooms::Room,
    today: NaiveDate,
    settings: &Settings,
) -> AppResult<RoomRow> {
    let this = Period::of(today);
    let bills = ledger::room_bills(conn, room.id).await?;
    let amount = bills
        .iter()
        .find(|b| !b.voided && b.period == this)
        .map(|b| format_rupiah(b.amount))
        .unwrap_or_else(|| "-".to_string());
    // Oldest unpaid first.
    let mut unpaid: Vec<_> = bills
        .iter()
        .filter(|b| !b.voided && b.paid < b.amount)
        .collect();
    unpaid.sort_by_key(|b| (b.period, b.id));
    let outstanding: Rupiah = unpaid.iter().map(|b| b.amount - b.paid).sum();
    let late = unpaid
        .iter()
        .any(|b| ledger::status(b.amount, b.paid, b.due_date, today).late);
    let payer = rooms::payer(conn, room.id, today).await?;
    let occupied = !rooms::current_occupants(conn, room.id, today)
        .await?
        .is_empty();

    let (badge, badge_class, group) = if late {
        ("TELAT", "badge-telat", 0)
    } else if outstanding > 0 {
        let partial = unpaid.first().is_some_and(|b| {
            ledger::status(b.amount, b.paid, b.due_date, today).state == PayState::Partial
        });
        if partial {
            ("Sebagian", "badge-sebagian", 1)
        } else {
            ("Belum", "badge-belum", 1)
        }
    } else if occupied {
        ("Lunas", "badge-lunas", 2)
    } else {
        ("Kosong", "badge-kosong", 3)
    };

    let wa_link = match (&payer, unpaid.first()) {
        (Some(p), Some(oldest)) if outstanding > 0 => {
            let text = wa::render_template(
                &settings.wa_template,
                &p.name,
                &room.name,
                &oldest.period.label(),
                &format_rupiah(outstanding),
                &long_date(oldest.due_date),
            );
            wa::wa_link(&p.phone, &text)
        }
        _ => None,
    };

    Ok(RoomRow {
        room_id: room.id,
        name: room.name.clone(),
        payer: payer.map(|p| p.name).unwrap_or_default(),
        amount,
        outstanding,
        outstanding_text: format_rupiah(outstanding),
        badge,
        badge_class,
        wa_link,
        group,
    })
}

// Task 11 replaces the two helpers below with reports::month_report.
async fn expenses_in(conn: &mut SqliteConnection, period: Period) -> AppResult<Rupiah> {
    Ok(
        sqlx::query_scalar("SELECT COALESCE(SUM(amount), 0) FROM expenses WHERE spent_on LIKE ?1")
            .bind(format!("{period}-%"))
            .fetch_one(conn)
            .await?,
    )
}

/// Cash basis: payments received minus refunds paid out, this month.
async fn cash_income_in(conn: &mut SqliteConnection, period: Period) -> AppResult<Rupiah> {
    let pattern = format!("{period}-%");
    let received: Rupiah = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount), 0) FROM payments WHERE received_on LIKE ?1",
    )
    .bind(&pattern)
    .fetch_one(&mut *conn)
    .await?;
    let refunds: Rupiah = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount), 0) FROM settlements WHERE kind = 'refund' AND settled_on LIKE ?1",
    )
    .bind(&pattern)
    .fetch_one(conn)
    .await?;
    Ok(received - refunds)
}

pub async fn home(State(state): State<AppState>) -> AppResult<Response> {
    let today = today_wib();
    let this = Period::of(today);
    let mut tx = state.pool.begin().await?;
    let s = settings::load(&mut tx).await?;
    if s.start_period.is_none() {
        return Ok(Redirect::to("/setup").into_response());
    }
    billing::ensure_bills(&mut tx, today).await?;
    tx.commit().await?;

    let mut conn = state.pool.acquire().await?;
    let month_bills = ledger::bills_for_period(&mut conn, this).await?;
    let billed: Rupiah = month_bills.iter().map(|b| b.amount).sum();
    let received: Rupiah = month_bills.iter().map(|b| b.paid).sum();
    let expenses = expenses_in(&mut conn, this).await?;
    let net = cash_income_in(&mut conn, this).await? - expenses;

    let mut rows = Vec::new();
    for room in rooms::list_rooms(&mut conn).await? {
        let row = build_row(&mut conn, &room, today, &s).await?;
        if room.active || row.outstanding > 0 {
            rows.push(row);
        }
    }
    let total_outstanding: Rupiah = rows.iter().map(|r| r.outstanding).sum();
    let count_late = rows.iter().filter(|r| r.group == 0).count();
    let count_unpaid = rows.iter().filter(|r| r.group == 1).count();
    let count_paid = rows.iter().filter(|r| r.group == 2).count();
    // Stable sort keeps natural room order within each group.
    rows.sort_by_key(|r| r.group);

    Ok(render(&HomeTemplate {
        period_label: this.label(),
        billed: format_rupiah(billed),
        received: format_rupiah(received),
        outstanding: format_rupiah(total_outstanding),
        expenses: format_rupiah(expenses),
        net: format_rupiah(net),
        count_paid,
        count_unpaid,
        count_late,
        rows,
    })?
    .into_response())
}

#[derive(Deserialize)]
pub struct PayForm {
    method: String,
}

fn is_busy(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| matches!(c.as_ref(), "5" | "6" | "261" | "517"))
}

async fn row_response(
    conn: &mut SqliteConnection,
    room_id: i64,
    htmx: bool,
) -> AppResult<Response> {
    if !htmx {
        return Ok(Redirect::to("/").into_response());
    }
    let room = rooms::get_room(conn, room_id).await?;
    let s = settings::load(conn).await?;
    let row = build_row(conn, &room, today_wib(), &s).await?;
    Ok(render(&RoomRowTemplate { row })?.into_response())
}

pub async fn pay_all(
    State(state): State<AppState>,
    Path(room_id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<PayForm>,
) -> AppResult<Response> {
    let method = Method::parse(&form.method)
        .ok_or_else(|| AppError::BadRequest("Metode pembayaran tidak valid".into()))?;
    let htmx = headers.contains_key("hx-request");
    let today = today_wib();

    let mut tx = match state.pool.begin_with("BEGIN IMMEDIATE").await {
        Ok(tx) => tx,
        // Another writer holds the database: it is most likely this same payment.
        Err(e) if is_busy(&e) => {
            let mut conn = state.pool.acquire().await?;
            return row_response(&mut conn, room_id, htmx).await;
        }
        Err(e) => return Err(e.into()),
    };
    rooms::get_room(&mut tx, room_id).await?;
    ledger::pay_all(&mut tx, room_id, today, method).await?;
    let res = row_response(&mut tx, room_id, htmx).await?;
    tx.commit().await?;
    Ok(res)
}
