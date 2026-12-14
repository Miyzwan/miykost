use super::rooms::{bad_request, begin_write, parse_date, redirect_room, ymd};
use super::{AppState, render};
use crate::error::{AppError, AppResult};
use crate::ledger;
use crate::money::{format_rupiah, parse_rupiah};
use crate::period::format_date_id;
use crate::rooms;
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
