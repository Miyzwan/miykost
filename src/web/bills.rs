use super::rooms::{bad_request, begin_write, parse_date, redirect_room, ymd};
use super::{AppState, render};
use crate::error::{AppError, AppResult};
use crate::ledger;
use crate::money::{format_rupiah, parse_rupiah};
use crate::period::{Period, format_date_id, today_wib};
use crate::rooms::{self, MAX_OCCUPANTS};
use crate::settings;
use askama::Template;
use axum::{
    Form,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use sqlx::SqliteConnection;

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
