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
    extract::{Path, Query, State},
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
    due: String,
    due_date: Option<NaiveDate>,
    active: bool,
    occupied: bool,
    occupant_names: Vec<String>,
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
struct HomeTemplate<'a> {
    kost_name: String,
    period_label: String,
    billed: String,
    received: String,
    outstanding: String,
    expenses: String,
    net: String,
    count_due: usize,
    show_rooms: bool,
    occupied: usize,
    active: usize,
    vacant: usize,
    other_vacancies: usize,
    vacant_names: String,
    /// Share of this month's billed amount already paid, 0-100.
    progress: u8,
    rows: &'a [RoomRow],
    recent_due: Vec<&'a RoomRow>,
    visible_rooms: Vec<&'a RoomRow>,
    list_title: &'static str,
    query: String,
    months: usize,
    chart_unit: &'static str,
    chart_ticks: Vec<String>,
    chart: Vec<CashBar>,
}

struct CashBar {
    period: String,
    month: &'static str,
    label: String,
    income: String,
    outgoing: String,
    income_height: f64,
    outgoing_height: f64,
    income_marker: String,
    current: bool,
}

#[derive(Deserialize)]
pub struct HomeQuery {
    q: Option<String>,
    view: Option<String>,
    months: Option<String>,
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
    let occupants = rooms::current_occupants(conn, room.id, today).await?;
    let payer = occupants.iter().find(|tenant| tenant.is_payer);
    let occupied = !occupants.is_empty();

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

    let wa_link = match (payer, unpaid.first()) {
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

    let due_date = unpaid.first().map(|bill| bill.due_date);
    Ok(RoomRow {
        room_id: room.id,
        name: room.name.clone(),
        payer: payer.map(|p| p.name.clone()).unwrap_or_default(),
        amount,
        outstanding,
        outstanding_text: format_rupiah(outstanding),
        badge,
        badge_class,
        wa_link,
        due: due_date.map_or_else(String::new, |date| {
            let month = Period::of(date).short_month();
            if date.year() == today.year() {
                format!("{} {month}", date.day())
            } else {
                format!("{} {month} {}", date.day(), date.year())
            }
        }),
        due_date,
        active: room.active,
        occupied,
        occupant_names: occupants.into_iter().map(|tenant| tenant.name).collect(),
        group,
        error: None,
    })
}

pub async fn home(
    State(state): State<AppState>,
    Query(params): Query<HomeQuery>,
) -> AppResult<Response> {
    let today = today_wib();
    let this = Period::of(today);
    if params.view.as_deref() == Some("tagihan") {
        return Ok(Redirect::to("/bills").into_response());
    }
    let mut conn = state.pool.acquire().await?;
    let s = settings::load(&mut conn).await?;
    if s.start_period.is_none() {
        return Ok(Redirect::to("/setup").into_response());
    }
    drop(conn);
    refresh_bills(&state, today).await?;

    let mut conn = state.pool.acquire().await?;
    let month_bills = ledger::bills_for_period(&mut conn, this).await?;
    let billed: Rupiah = month_bills.iter().map(|b| b.amount).sum();
    let billed_paid: Rupiah = month_bills.iter().map(|b| b.paid).sum();
    let months = match params.months.as_deref() {
        Some("3") => 3,
        Some("12") => 12,
        _ => 6,
    };
    let first = (1..months).fold(this, |period, _| period.prev());
    let cash = reports::cash_flow(&mut conn, first, this).await?;
    let (_, current_cash) = cash.last().expect("cash flow includes the current month");
    let (chart_unit, chart_ticks, chart) = cash_chart(&cash, this);

    let mut rows = Vec::new();
    for room in rooms::list_rooms(&mut conn).await? {
        let row = build_row(&mut conn, &room, today, &s).await?;
        if room.active || row.outstanding > 0 {
            rows.push(row);
        }
    }
    let total_outstanding: Rupiah = rows.iter().map(|r| r.outstanding).sum();
    let count_due = rows.iter().filter(|r| r.outstanding > 0).count();
    let active = rows.iter().filter(|r| r.active).count();
    let vacant: Vec<_> = rows.iter().filter(|r| r.active && !r.occupied).collect();
    let vacant_count = vacant.len();
    let vacant_names = vacant
        .iter()
        .take(2)
        .map(|row| row.name.as_str())
        .collect::<Vec<_>>()
        .join(" dan ");
    // Stable sort keeps natural room order within each group.
    rows.sort_by_key(|r| r.group);
    let mut recent_due: Vec<_> = rows.iter().filter(|r| r.outstanding > 0).collect();
    recent_due.sort_by_key(|row| (row.group, row.due_date));
    recent_due.truncate(3);
    let query = params.q.unwrap_or_default().trim().to_string();
    let needle = query.to_lowercase();
    let view = params.view.as_deref();
    let show_rooms = !needle.is_empty() || view == Some("kosong");
    let list_title = match view {
        _ if !needle.is_empty() => "Hasil pencarian",
        Some("kosong") => "Kamar kosong",
        _ => "Status kamar",
    };
    let visible_rooms = rows
        .iter()
        .filter(|row| {
            (needle.is_empty()
                || row.name.to_lowercase().contains(&needle)
                || row
                    .occupant_names
                    .iter()
                    .any(|name| name.to_lowercase().contains(&needle)))
                && match view {
                    Some("kosong") => row.active && !row.occupied,
                    _ => true,
                }
        })
        .collect();

    Ok(render(&HomeTemplate {
        kost_name: s.kost_name,
        period_label: this.label(),
        billed: display_rupiah(billed),
        received: display_rupiah(current_cash.income),
        outstanding: display_rupiah(total_outstanding),
        expenses: display_rupiah(current_cash.expenses),
        net: display_rupiah(current_cash.income - current_cash.refunds - current_cash.expenses),
        count_due,
        show_rooms,
        occupied: active - vacant_count,
        active,
        vacant: vacant_count,
        other_vacancies: vacant_count.saturating_sub(2),
        vacant_names,
        progress: progress_pct(billed_paid, billed),
        rows: &rows,
        recent_due,
        visible_rooms,
        list_title,
        query,
        months,
        chart_unit,
        chart_ticks,
        chart,
    })?
    .into_response())
}

pub(super) async fn refresh_bills(state: &AppState, today: NaiveDate) -> AppResult<()> {
    match state.pool.begin_with("BEGIN IMMEDIATE").await {
        Ok(mut tx) => {
            billing::ensure_bills(&mut tx, today).await?;
            tx.commit().await?;
        }
        // Another writer can finish bill generation while the page remains readable.
        Err(e) if is_busy(&e) => tracing::warn!("skipping bill generation, database busy: {e}"),
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn display_rupiah(amount: Rupiah) -> String {
    format_rupiah(amount).replacen("Rp", "Rp ", 1)
}

fn chart_number(value: f64) -> String {
    format!("{value:.2}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .replace('.', ",")
}

fn cash_chart(
    cash: &[(Period, reports::CashTotals)],
    current: Period,
) -> (&'static str, Vec<String>, Vec<CashBar>) {
    let peak = cash
        .iter()
        .map(|(_, totals)| totals.income.max(totals.expenses + totals.refunds))
        .max()
        .unwrap_or(0);
    let (unit, divisor) = if peak == 0 || peak >= 1_000_000 {
        ("juta", 1_000_000.0)
    } else if peak >= 1_000 {
        ("ribu", 1_000.0)
    } else {
        ("", 1.0)
    };
    let target_step = (peak as f64 / divisor / 4.0).max(0.25);
    let magnitude = 10_f64.powf(target_step.log10().floor());
    let step = [1.0, 2.0, 2.5, 3.0, 5.0, 10.0]
        .into_iter()
        .map(|n| n * magnitude)
        .find(|n| *n >= target_step)
        .unwrap_or(10.0 * magnitude);
    let ticks = (0..=4)
        .rev()
        .map(|tick| chart_number(f64::from(tick) * step))
        .collect();
    let scale = 100.0 / (4.0 * step * divisor);
    let chart = cash
        .iter()
        .map(|(period, totals)| {
            let outgoing = totals.expenses + totals.refunds;
            CashBar {
                period: period.to_string(),
                month: period.short_month(),
                label: period.label(),
                income: display_rupiah(totals.income),
                outgoing: display_rupiah(outgoing),
                income_height: totals.income as f64 * scale,
                outgoing_height: outgoing as f64 * scale,
                income_marker: chart_number(totals.income as f64 / divisor),
                current: *period == current,
            }
        })
        .collect();
    (unit, ticks, chart)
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
    let mut res = row_response(&mut tx, room_id, htmx, None).await?;
    tx.commit().await?;
    if htmx {
        // The payment changes both this row and the dashboard totals.
        res.headers_mut()
            .insert("hx-refresh", axum::http::HeaderValue::from_static("true"));
    }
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
