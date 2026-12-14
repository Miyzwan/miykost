use super::rooms::{bad_request, begin_write, parse_date, redirect_room, ymd};
use super::{AppState, render};
use crate::error::{AppError, AppResult};
use crate::ledger::{self, Bill, Method};
use crate::money::{Rupiah, format_rupiah, parse_rupiah};
use crate::period::today_wib;
use crate::rooms;
use crate::settings;
use askama::Template;
use axum::{
    Form,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::SqliteConnection;

#[derive(Template)]
#[template(path = "payment_form.html")]
struct PaymentFormTemplate {
    room_id: i64,
    room_name: String,
    error: Option<String>,
    balance: String,
    amount: String,
    date: String,
    today: String,
    method: String,
    note: String,
    client_token: String,
}

#[derive(Deserialize, Default)]
pub struct PaymentInput {
    #[serde(default)]
    amount: String,
    #[serde(default)]
    date: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    note: String,
    /// Idempotency token generated with the form (128-bit hex).
    #[serde(default)]
    client_token: String,
}

/// Fresh random 128-bit token, hex encoded.
fn new_client_token() -> String {
    use std::fmt::Write;
    let bytes: [u8; 16] = rand::random();
    bytes.iter().fold(String::with_capacity(32), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The submitted token if it looks like one we generated.
fn valid_token(t: &str) -> Option<&str> {
    let t = t.trim();
    (!t.is_empty() && t.len() <= 64 && t.bytes().all(|b| b.is_ascii_hexdigit())).then_some(t)
}

async fn form_page(
    conn: &mut SqliteConnection,
    room_id: i64,
    error: Option<String>,
    input: Option<PaymentInput>,
) -> AppResult<PaymentFormTemplate> {
    let today = today_wib();
    let room = rooms::get_room(conn, room_id).await?;
    let balance = ledger::balance(conn, room_id).await?;
    let input = match input {
        Some(i) => i,
        None => {
            let owed = ledger::outstanding(conn, room_id).await?;
            let amount = if owed > 0 {
                owed
            } else {
                let s = settings::load(conn).await?;
                let n = rooms::current_occupants(conn, room_id, today).await?.len();
                u32::try_from(n)
                    .ok()
                    .and_then(|n| s.price_for(n))
                    .unwrap_or(0)
            };
            PaymentInput {
                amount: if amount > 0 {
                    amount.to_string()
                } else {
                    String::new()
                },
                date: ymd(today),
                method: "cash".into(),
                note: String::new(),
                client_token: String::new(),
            }
        }
    };
    Ok(PaymentFormTemplate {
        room_id,
        room_name: room.name,
        error,
        balance: format_rupiah(balance),
        amount: input.amount,
        date: if input.date.trim().is_empty() {
            ymd(today)
        } else {
            input.date
        },
        today: ymd(today),
        method: input.method,
        note: input.note,
        // A failed submit inserted nothing, so its token can be reused.
        client_token: valid_token(&input.client_token)
            .map(str::to_string)
            .unwrap_or_else(new_client_token),
    })
}

pub async fn form(State(state): State<AppState>, Path(room_id): Path<i64>) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let page = form_page(&mut conn, room_id, None, None).await?;
    Ok(render(&page)?.into_response())
}

fn join_ids(ids: &[i64]) -> String {
    ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
}

fn is_paid(b: &Bill) -> bool {
    b.amount > 0 && b.paid >= b.amount
}

async fn do_record(state: &AppState, room_id: i64, form: &PaymentInput) -> AppResult<String> {
    let today = today_wib();
    let mut tx = begin_write(&state.pool).await?;
    rooms::get_room(&mut tx, room_id).await?;
    let token = valid_token(&form.client_token);
    if let Some(t) = token
        && let Some(existing) = ledger::payment_by_token(&mut tx, t).await?
    {
        // Same form submitted again: show the payment already recorded.
        return Ok(format!(
            "/rooms/{}/payments/{}/done",
            existing.room_id, existing.id
        ));
    }
    let amount: Rupiah = parse_rupiah(&form.amount)
        .ok()
        .filter(|a| *a > 0)
        .ok_or_else(|| AppError::BadRequest("Jumlah tidak valid".into()))?;
    let date = parse_date(&form.date, today)?;
    if date > today {
        return Err(AppError::BadRequest(
            "Tanggal tidak boleh setelah hari ini".into(),
        ));
    }
    let method = Method::parse(form.method.trim())
        .ok_or_else(|| AppError::BadRequest("Metode pembayaran tidak valid".into()))?;

    let before = ledger::room_bills(&mut tx, room_id).await?;
    let payment_id =
        ledger::record_payment(&mut tx, room_id, date, amount, method, &form.note, token).await?;
    let after = ledger::room_bills(&mut tx, room_id).await?;
    tx.commit().await?;

    let mut lunas = Vec::new();
    let mut sebagian = Vec::new();
    for a in after.iter().filter(|b| !b.voided) {
        let Some(b) = before.iter().find(|b| b.id == a.id) else {
            continue;
        };
        if a.paid == b.paid {
            continue;
        }
        if is_paid(a) && !is_paid(b) {
            lunas.push(a.id);
        } else if !is_paid(a) {
            sebagian.push(a.id);
        }
    }
    let mut url = format!("/rooms/{room_id}/payments/{payment_id}/done");
    let mut sep = '?';
    if !lunas.is_empty() {
        url.push_str(&format!("{sep}lunas={}", join_ids(&lunas)));
        sep = '&';
    }
    if !sebagian.is_empty() {
        url.push_str(&format!("{sep}sebagian={}", join_ids(&sebagian)));
    }
    Ok(url)
}

pub async fn create(
    State(state): State<AppState>,
    Path(room_id): Path<i64>,
    Form(form): Form<PaymentInput>,
) -> AppResult<Response> {
    match do_record(&state, room_id, &form).await {
        Ok(url) => Ok(Redirect::to(&url).into_response()),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let page = form_page(&mut conn, room_id, Some(msg), Some(form)).await?;
            Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
        }
    }
}

// ---------------------------------------------------------------- done

#[derive(Deserialize)]
pub struct DoneQuery {
    #[serde(default)]
    lunas: String,
    #[serde(default)]
    sebagian: String,
}

struct DoneBill {
    period: String,
    amount: String,
    paid: String,
    remaining: String,
}

#[derive(Template)]
#[template(path = "payment_done.html")]
struct PaymentDoneTemplate {
    room_id: i64,
    room_name: String,
    amount: String,
    date: String,
    method: &'static str,
    lunas: Vec<DoneBill>,
    sebagian: Vec<DoneBill>,
    balance: String,
}

fn parse_ids(s: &str) -> Vec<i64> {
    s.split(',').filter_map(|p| p.trim().parse().ok()).collect()
}

pub async fn done(
    State(state): State<AppState>,
    Path((room_id, payment_id)): Path<(i64, i64)>,
    Query(q): Query<DoneQuery>,
) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let room = rooms::get_room(&mut conn, room_id).await?;
    let payment = ledger::get_payment(&mut conn, payment_id).await?;
    if payment.room_id != room_id {
        return Err(AppError::NotFound);
    }
    let bills = ledger::room_bills(&mut conn, room_id).await?;
    let pick = |ids: &str| -> Vec<DoneBill> {
        let ids = parse_ids(ids);
        bills
            .iter()
            .filter(|b| !b.voided && ids.contains(&b.id))
            .map(|b| DoneBill {
                period: b.period.label(),
                amount: format_rupiah(b.amount),
                paid: format_rupiah(b.paid),
                remaining: format_rupiah((b.amount - b.paid).max(0)),
            })
            .collect()
    };
    let page = PaymentDoneTemplate {
        room_id,
        room_name: room.name,
        amount: format_rupiah(payment.amount),
        date: crate::period::format_date_id(payment.received_on),
        method: payment.method.label(),
        lunas: pick(&q.lunas),
        sebagian: pick(&q.sebagian),
        balance: format_rupiah(ledger::balance(&mut conn, room_id).await?),
    };
    Ok(render(&page)?.into_response())
}

// ---------------------------------------------------------------- void

async fn do_void(state: &AppState, payment_id: i64) -> AppResult<i64> {
    let mut tx = begin_write(&state.pool).await?;
    let p = ledger::get_payment(&mut tx, payment_id).await?;
    ledger::void_payment(&mut tx, payment_id).await?;
    tx.commit().await?;
    Ok(p.room_id)
}

pub async fn void(
    State(state): State<AppState>,
    Path(payment_id): Path<i64>,
) -> AppResult<Response> {
    match do_void(&state, payment_id).await {
        Ok(room_id) => Ok(redirect_room(room_id)),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let room_id = ledger::get_payment(&mut conn, payment_id).await?.room_id;
            let page = super::rooms::detail_page(&mut conn, room_id, Some(msg), None).await?;
            Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
        }
    }
}
