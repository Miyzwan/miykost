use super::{AppState, render};
use crate::error::{AppError, AppResult};
use crate::ledger::{self, Method, PayState};
use crate::money::{Rupiah, format_rupiah};
use crate::period::{Period, format_date_id, today_wib};
use crate::settings::Settings;
use crate::{billing, reports, rooms, settings, wa};
use askama::Template;
use axum::{
    Form,
    extract::{Path, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use chrono::NaiveDate;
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
    /// Inline message after a failed "Lunas" action.
    error: Option<String>,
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
    /// Share of this month's billed amount already paid, 0-100.
    progress: u8,
    rows: Vec<RoomRow>,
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
                &format_date_id(oldest.due_date),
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
        error: None,
    })
}

pub async fn home(State(state): State<AppState>) -> AppResult<Response> {
    let today = today_wib();
    let this = Period::of(today);
    let mut conn = state.pool.acquire().await?;
    let s = settings::load(&mut conn).await?;
    if s.start_period.is_none() {
        return Ok(Redirect::to("/setup").into_response());
    }
    drop(conn);
    match state.pool.begin_with("BEGIN IMMEDIATE").await {
        Ok(mut tx) => {
            billing::ensure_bills(&mut tx, today).await?;
            tx.commit().await?;
        }
        // Someone else is writing (possibly the scheduler doing this same
        // work): show the page now, bills are generated on the next visit.
        Err(e) if is_busy(&e) => tracing::warn!("skipping bill generation, database busy: {e}"),
        Err(e) => return Err(e.into()),
    }

    let mut conn = state.pool.acquire().await?;
    let month_bills = ledger::bills_for_period(&mut conn, this).await?;
    let billed: Rupiah = month_bills.iter().map(|b| b.amount).sum();
    let received: Rupiah = month_bills.iter().map(|b| b.paid).sum();
    let report = reports::month_report(&mut conn, this).await?;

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
        expenses: format_rupiah(report.expense_total),
        net: format_rupiah(report.net),
        count_paid,
        count_unpaid,
        count_late,
        progress: progress_pct(received, billed),
        rows,
    })?
    .into_response())
}

fn progress_pct(paid: Rupiah, billed: Rupiah) -> u8 {
    if billed <= 0 {
        return 0;
    }
    (paid.clamp(0, billed) * 100 / billed) as u8
}

#[derive(Deserialize)]
pub struct PayForm {
    #[serde(default)]
    method: String,
}

pub(super) fn is_busy(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| matches!(c.as_ref(), "5" | "6" | "261" | "517"))
}

async fn row_response(
    conn: &mut SqliteConnection,
    room_id: i64,
    htmx: bool,
    error: Option<String>,
) -> AppResult<Response> {
    if !htmx {
        return match error {
            Some(msg) => Err(AppError::BadRequest(msg)),
            None => Ok(Redirect::to("/").into_response()),
        };
    }
    let room = rooms::get_room(conn, room_id).await?;
    let s = settings::load(conn).await?;
    let mut row = build_row(conn, &room, today_wib(), &s).await?;
    row.error = error;
    // 200 even on error so htmx swaps the row and shows the message.
    Ok(render(&RoomRowTemplate { row })?.into_response())
}

async fn do_pay_all(
    state: &AppState,
    room_id: i64,
    method: &str,
    htmx: bool,
) -> AppResult<Response> {
    let method = Method::parse(method)
        .ok_or_else(|| AppError::BadRequest("Metode pembayaran tidak valid".into()))?;
    let today = today_wib();

    let mut tx = match state.pool.begin_with("BEGIN IMMEDIATE").await {
        Ok(tx) => tx,
        // Another writer holds the database: it is most likely this same payment.
        Err(e) if is_busy(&e) => {
            let mut conn = state.pool.acquire().await?;
            return row_response(&mut conn, room_id, htmx, None).await;
        }
        Err(e) => return Err(e.into()),
    };
    rooms::get_room(&mut tx, room_id).await?;
    ledger::pay_all(&mut tx, room_id, today, method).await?;
    let res = row_response(&mut tx, room_id, htmx, None).await?;
    tx.commit().await?;
    Ok(res)
}

pub async fn pay_all(
    State(state): State<AppState>,
    Path(room_id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<PayForm>,
) -> AppResult<Response> {
    let htmx = headers.contains_key("hx-request");
    match do_pay_all(&state, room_id, &form.method, htmx).await {
        Ok(res) => Ok(res),
        Err(AppError::BadRequest(msg)) => {
            let mut conn = state.pool.acquire().await?;
            row_response(&mut conn, room_id, htmx, Some(msg)).await
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::progress_pct;

    #[test]
    fn progress_is_clamped_percentage() {
        assert_eq!(progress_pct(0, 0), 0);
        assert_eq!(progress_pct(1_500_000, 3_050_000), 49);
        assert_eq!(progress_pct(3_050_000, 3_050_000), 100);
        assert_eq!(progress_pct(4_000_000, 3_050_000), 100);
        assert_eq!(progress_pct(-10, 100), 0);
    }
}
