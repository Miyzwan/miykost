use super::{AppState, render};
use crate::error::{AppError, AppResult};
use crate::money::format_rupiah;
use crate::period::{Period, format_date_id, today_wib};
use crate::reports;
use askama::Template;
use axum::{
    extract::{Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct PeriodQuery {
    period: Option<String>,
}

/// `?period=` missing or empty: the current WIB month; malformed: 400.
pub(super) fn period_from(q: &PeriodQuery) -> AppResult<Period> {
    match q.period.as_deref().map(str::trim) {
        None | Some("") => Ok(Period::of(today_wib())),
        Some(s) => Period::parse(s).ok_or_else(|| AppError::BadRequest("Bulan tidak valid".into())),
    }
}

pub(super) fn prev_period(p: Period) -> Period {
    if p.month == 1 {
        Period {
            year: p.year - 1,
            month: 12,
        }
    } else {
        Period {
            year: p.year,
            month: p.month - 1,
        }
    }
}

struct Line {
    label: String,
    amount: String,
}

struct PayLine {
    date: String,
    room: String,
    amount: String,
    method: &'static str,
}

#[derive(Template)]
#[template(path = "report.html")]
struct ReportTemplate {
    period: String,
    label: String,
    prev: String,
    next: String,
    income: Vec<Line>,
    income_total: String,
    refunds_total: String,
    net_income: String,
    expenses: Vec<Line>,
    expense_total: String,
    net: String,
    saldo_held: String,
    billed_total: String,
    billed_paid: String,
    billed_remaining: String,
    payments: Vec<PayLine>,
}

pub async fn report(
    State(state): State<AppState>,
    Query(q): Query<PeriodQuery>,
) -> AppResult<Response> {
    let period = period_from(&q)?;
    let mut conn = state.pool.acquire().await?;
    let r = reports::month_report(&mut conn, period).await?;
    let page = ReportTemplate {
        period: period.to_string(),
        label: period.label(),
        prev: prev_period(period).to_string(),
        next: period.next().to_string(),
        income: r
            .income_by_method
            .iter()
            .map(|(m, a)| Line {
                label: m.label().to_string(),
                amount: format_rupiah(*a),
            })
            .collect(),
        income_total: format_rupiah(r.income_total),
        refunds_total: format_rupiah(r.refunds_total),
        net_income: format_rupiah(r.net_income),
        expenses: r
            .expense_by_category
            .iter()
            .filter(|(_, a)| *a != 0)
            .map(|(n, a)| Line {
                label: n.clone(),
                amount: format_rupiah(*a),
            })
            .collect(),
        expense_total: format_rupiah(r.expense_total),
        net: format_rupiah(r.net),
        saldo_held: format_rupiah(r.saldo_held),
        billed_total: format_rupiah(r.billed_total),
        billed_paid: format_rupiah(r.billed_paid),
        billed_remaining: format_rupiah(r.billed_total - r.billed_paid),
        payments: r
            .payments
            .iter()
            .map(|p| PayLine {
                date: format_date_id(p.received_on),
                room: p.room_name.clone(),
                amount: format_rupiah(p.amount),
                method: p.method.label(),
            })
            .collect(),
    };
    Ok(render(&page)?.into_response())
}

pub async fn csv(
    State(state): State<AppState>,
    Query(q): Query<PeriodQuery>,
) -> AppResult<Response> {
    let period = period_from(&q)?;
    let mut conn = state.pool.acquire().await?;
    let r = reports::month_report(&mut conn, period).await?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"miykost-{period}.csv\""),
            ),
        ],
        reports::month_csv(&r),
    )
        .into_response())
}
