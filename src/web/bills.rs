use super::home::refresh_bills;
use super::rooms::{bad_request, begin_write, parse_date, redirect_room, ymd};
use super::{AppState, render};
use crate::error::{AppError, AppResult};
use crate::ledger::{self, PayState};
use crate::money::{Rupiah, format_rupiah, parse_rupiah};
use crate::period::{Period, format_date_id, today_wib};
use crate::rooms::{self, MAX_OCCUPANTS};
use crate::{settings, wa};
use askama::Template;
use axum::{
    Form,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use sqlx::SqliteConnection;
use std::collections::BTreeSet;

struct BillLine {
    id: i64,
    room_id: i64,
    room: String,
    payer: String,
    period: String,
    due_date: chrono::NaiveDate,
    due: String,
    amount: String,
    paid: String,
    remaining: String,
    open: bool,
    late: bool,
    badge: &'static str,
    class: &'static str,
    reminder: Option<String>,
}

struct PeriodOption {
    value: String,
    label: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "bills.html")]
struct BillsTemplate {
    rows: Vec<BillLine>,
    periods: Vec<PeriodOption>,
    search: String,
    status: &'static str,
    outstanding: String,
    overdue_amount: String,
    overdue_count: usize,
    approaching_count: usize,
    paid_count: usize,
    configured: bool,
}

#[derive(Deserialize)]
pub struct BillFilters {
    q: Option<String>,
    period: Option<String>,
    status: Option<String>,
}

pub async fn list(
    State(state): State<AppState>,
    Query(filters): Query<BillFilters>,
) -> AppResult<Response> {
    let today = today_wib();
    let period = filters.period.as_deref().unwrap_or_default().trim();
    let selected = if period.is_empty() {
        None
    } else {
        Some(
            Period::parse(period)
                .ok_or_else(|| AppError::BadRequest("Bulan tidak valid".into()))?,
        )
    };
    let status = match filters.status.as_deref() {
        Some("late") => "late",
        Some("partial") => "partial",
        Some("paid") => "paid",
        Some("all") => "all",
        _ => "open",
    };
    let search = filters.q.as_deref().unwrap_or_default().trim();
    let needle = search.to_lowercase();
    let mut conn = state.pool.acquire().await?;
    let prefs = settings::load(&mut conn).await?;
    let configured = prefs.start_period.is_some();
    if configured {
        drop(conn);
        refresh_bills(&state, today).await?;
        conn = state.pool.acquire().await?;
    }
    let mut all_periods = BTreeSet::from([Period::of(today)]);
    all_periods.extend(selected);
    let mut outstanding: Rupiah = 0;
    let mut overdue_amount: Rupiah = 0;
    let (mut overdue_count, mut approaching_count, mut paid_count) = (0, 0, 0);
    let mut rows = Vec::new();
    for room in rooms::list_rooms(&mut conn).await? {
        let bills = ledger::room_bills(&mut conn, room.id).await?;
        if bills.is_empty() {
            continue;
        }
        let payer = rooms::payer(&mut conn, room.id, today).await?;
        let room_matches = room.name.to_lowercase().contains(&needle);
        for bill in bills.into_iter().filter(|bill| !bill.voided) {
            all_periods.insert(bill.period);
            if selected.is_some_and(|period| bill.period != period) {
                continue;
            }
            // A newer tenant may have moved into a room with old unpaid bills.
            let responsible = payer
                .as_ref()
                .filter(|person| person.check_in <= bill.period.last_day());
            let payer_name = responsible.map_or("", |person| person.name.as_str());
            if !room_matches && !payer_name.to_lowercase().contains(&needle) {
                continue;
            }
            let billing = ledger::status(bill.amount, bill.paid, bill.due_date, today);
            let open = billing.state != PayState::Paid;
            let remaining = (bill.amount - bill.paid).max(0);
            outstanding += remaining;
            if billing.late {
                overdue_count += 1;
                overdue_amount += remaining;
            } else if open {
                approaching_count += 1;
            } else {
                paid_count += 1;
            }
            let visible = match status {
                "late" => billing.late,
                "partial" => billing.state == PayState::Partial,
                "paid" => !open,
                "all" => true,
                _ => open,
            };
            if !visible {
                continue;
            }
            let (badge, class) = match (billing.state, billing.late) {
                (PayState::Paid, _) => ("Lunas", "badge-lunas"),
                (PayState::Partial, true) => ("Telat · Sebagian", "badge-telat"),
                (_, true) => ("Telat", "badge-telat"),
                (PayState::Partial, false) => ("Sebagian", "badge-sebagian"),
                (PayState::Unpaid, false) => ("Belum lunas", "badge-belum"),
            };
            let label = bill.period.label();
            let due = format_date_id(bill.due_date);
            let remaining = format_rupiah(remaining);
            let reminder = responsible.filter(|_| open).and_then(|person| {
                let text = wa::render_template(
                    &prefs.wa_template,
                    &person.name,
                    &room.name,
                    &label,
                    &remaining,
                    &due,
                );
                wa::wa_link(&person.phone, &text)
            });
            rows.push(BillLine {
                id: bill.id,
                room_id: room.id,
                room: room.name.clone(),
                payer: payer_name.to_string(),
                period: label,
                due_date: bill.due_date,
                due,
                amount: format_rupiah(bill.amount),
                paid: format_rupiah(bill.paid),
                remaining,
                open,
                late: billing.late,
                badge,
                class,
                reminder,
            });
        }
    }
    rows.sort_by_key(|row| (!row.late, !row.open, row.due_date));
    let periods = all_periods
        .into_iter()
        .rev()
        .map(|period| PeriodOption {
            value: period.to_string(),
            label: period.label(),
            selected: Some(period) == selected,
        })
        .collect();
    Ok(render(&BillsTemplate {
        rows,
        periods,
        search: search.to_string(),
        status,
        outstanding: format_rupiah(outstanding),
        overdue_amount: format_rupiah(overdue_amount),
        overdue_count,
        approaching_count,
        paid_count,
        configured,
    })?
    .into_response())
}

#[derive(Template)]
#[template(path = "bill_form.html")]
struct BillFormTemplate {
    bill_id: i64,
    room_id: i64,
    room_name: String,
    period: String,
    current_amount: String,
    paid: String,
    due_display: String,
    error: Option<String>,
    amount: String,
    due_date: String,
}

#[derive(Deserialize, Default)]
pub struct BillInput {
    #[serde(default)]
    amount: String,
    #[serde(default)]
    due_date: String,
}

async fn form_page(
    conn: &mut SqliteConnection,
    bill_id: i64,
    error: Option<String>,
    input: Option<BillInput>,
) -> AppResult<BillFormTemplate> {
    let bill = ledger::get_bill(conn, bill_id).await?;
    let room = rooms::get_room(conn, bill.room_id).await?;
    let input = input.unwrap_or(BillInput {
        amount: bill.amount.to_string(),
        due_date: ymd(bill.due_date),
    });
    Ok(BillFormTemplate {
        bill_id,
        room_id: room.id,
        room_name: room.name,
        period: bill.period.label(),
        current_amount: format_rupiah(bill.amount),
        paid: format_rupiah(bill.paid),
        due_display: format_date_id(bill.due_date),
        error,
        amount: input.amount,
        due_date: input.due_date,
    })
}

pub async fn edit_form(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let page = form_page(&mut conn, id, None, None).await?;
    Ok(render(&page)?.into_response())
}

async fn do_update(state: &AppState, id: i64, form: &BillInput) -> AppResult<i64> {
    let mut tx = begin_write(&state.pool).await?;
    let bill = ledger::get_bill(&mut tx, id).await?;
    let amount = parse_rupiah(&form.amount)
        .ok()
        .filter(|a| *a >= 0)
        .ok_or_else(|| AppError::BadRequest("Jumlah tidak valid".into()))?;
    let due = parse_date(&form.due_date, bill.due_date)?;
    ledger::set_bill_amount(&mut tx, id, amount).await?;
    ledger::set_bill_due_date(&mut tx, id, due).await?;
    tx.commit().await?;
    Ok(bill.room_id)
}

pub async fn update(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<BillInput>,
) -> AppResult<Response> {
    match do_update(&state, id, &form).await {
        Ok(room_id) => Ok(redirect_room(room_id)),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let page = form_page(&mut conn, id, Some(msg), Some(form)).await?;
            Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
        }
    }
}

async fn do_void(state: &AppState, id: i64) -> AppResult<i64> {
    let mut tx = begin_write(&state.pool).await?;
    let bill = ledger::get_bill(&mut tx, id).await?;
    ledger::void_bill(&mut tx, id).await?;
    tx.commit().await?;
    Ok(bill.room_id)
}

pub async fn void(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    match do_void(&state, id).await {
        Ok(room_id) => Ok(redirect_room(room_id)),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let page = form_page(&mut conn, id, Some(msg), None).await?;
            Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
        }
    }
}

// ------------------------------------------------------------ add bill

#[derive(Template)]
#[template(path = "bill_new.html")]
struct BillNewTemplate {
    room_id: i64,
    room_name: String,
    error: Option<String>,
    period: String,
    amount: String,
    due_date: String,
    min: String,
    max: String,
}

#[derive(Deserialize, Default)]
pub struct NewBillInput {
    #[serde(default)]
    period: String,
    #[serde(default)]
    amount: String,
    #[serde(default)]
    due_date: String,
}

async fn new_page(
    conn: &mut SqliteConnection,
    room_id: i64,
    error: Option<String>,
    input: Option<NewBillInput>,
) -> AppResult<BillNewTemplate> {
    let today = today_wib();
    let now = Period::of(today);
    let room = rooms::get_room(conn, room_id).await?;
    let s = settings::load(conn).await?;
    let input = match input {
        Some(i) => i,
        None => {
            let n = rooms::current_occupants(conn, room_id, today).await?.len();
            let price = u32::try_from(n.max(1))
                .ok()
                .and_then(|n| s.price_for(n))
                .unwrap_or(0);
            NewBillInput {
                period: now.to_string(),
                amount: price.to_string(),
                due_date: ymd(now.day(s.due_day)),
            }
        }
    };
    Ok(BillNewTemplate {
        room_id,
        room_name: room.name,
        error,
        period: input.period,
        amount: input.amount,
        due_date: input.due_date,
        min: s.start_period.unwrap_or(now).to_string(),
        max: now.to_string(),
    })
}

/// `GET /rooms/{id}/bills/new`
pub async fn new_form(
    State(state): State<AppState>,
    Path(room_id): Path<i64>,
) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let page = new_page(&mut conn, room_id, None, None).await?;
    Ok(render(&page)?.into_response())
}

async fn do_create(state: &AppState, room_id: i64, form: &NewBillInput) -> AppResult<()> {
    let today = today_wib();
    let mut tx = begin_write(&state.pool).await?;
    rooms::get_room(&mut tx, room_id).await?;
    let s = settings::load(&mut tx).await?;
    let period = Period::parse(form.period.trim())
        .filter(|p| s.start_period.is_some_and(|start| *p >= start) && *p <= Period::of(today))
        .ok_or_else(|| AppError::BadRequest("Bulan tidak valid".into()))?;
    let amount = parse_rupiah(&form.amount)
        .ok()
        .filter(|a| *a > 0)
        .ok_or_else(|| AppError::BadRequest("Jumlah tidak valid".into()))?;
    let due = parse_date(&form.due_date, period.day(s.due_day))?;
    match ledger::bill_for_period(&mut tx, room_id, period).await? {
        Some(b) if !b.voided => {
            return Err(AppError::BadRequest("Tagihan bulan itu sudah ada".into()));
        }
        Some(b) => ledger::restore_bill(&mut tx, b.id, amount, due).await?,
        None => {
            let n = rooms::occupants_on(&mut tx, room_id, today.min(period.last_day()))
                .await?
                .len()
                .min(MAX_OCCUPANTS) as u32;
            ledger::create_bill(&mut tx, room_id, period, amount, n, due)
                .await?
                .ok_or_else(|| AppError::BadRequest("Tagihan bulan itu sudah ada".into()))?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// `POST /rooms/{id}/bills/new`: add a bill by hand, or bring back a voided one.
pub async fn create(
    State(state): State<AppState>,
    Path(room_id): Path<i64>,
    Form(form): Form<NewBillInput>,
) -> AppResult<Response> {
    match do_create(&state, room_id, &form).await {
        Ok(()) => Ok(redirect_room(room_id)),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let page = new_page(&mut conn, room_id, Some(msg), Some(form)).await?;
            Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
        }
    }
}
