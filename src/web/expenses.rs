use super::reports::{PeriodQuery, period_from, prev_period};
use super::rooms::{bad_request, begin_write, parse_date, ymd};
use super::{AppState, render};
use crate::error::{AppError, AppResult};
use crate::expenses::{self, Category};
use crate::money::{Rupiah, format_rupiah, parse_rupiah};
use crate::period::{format_date_id, today_wib};
use askama::Template;
use axum::{
    Form,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::SqliteConnection;

struct ExpenseLine {
    id: i64,
    date: String,
    category: String,
    amount: String,
    note: String,
}

struct CategoryLine {
    name: String,
    amount: String,
    percent: u8,
}

#[derive(Template)]
#[template(path = "expenses.html")]
struct ExpensesTemplate {
    label: String,
    prev: String,
    next: String,
    total: String,
    rows: Vec<ExpenseLine>,
    spending: Vec<CategoryLine>,
}

pub async fn list(
    State(state): State<AppState>,
    Query(q): Query<PeriodQuery>,
) -> AppResult<Response> {
    let period = period_from(&q)?;
    let mut conn = state.pool.acquire().await?;
    let list = expenses::list_month(&mut conn, period).await?;
    let total: Rupiah = list.iter().map(|e| e.amount).sum();
    let spending = expenses::totals_by_category(&list)
        .into_iter()
        .map(|(name, amount)| CategoryLine {
            name,
            amount: format_rupiah(amount),
            percent: (i128::from(amount) * 100 / i128::from(total)) as u8,
        })
        .collect();
    let page = ExpensesTemplate {
        label: period.label(),
        prev: prev_period(period).to_string(),
        next: period.next().to_string(),
        total: format_rupiah(total),
        spending,
        rows: list
            .into_iter()
            .map(|e| ExpenseLine {
                id: e.id,
                date: format_date_id(e.spent_on),
                category: e.category,
                amount: format_rupiah(e.amount),
                note: e.note,
            })
            .collect(),
    };
    Ok(render(&page)?.into_response())
}

#[derive(Template)]
#[template(path = "expense_form.html")]
struct ExpenseFormTemplate {
    /// `None` when creating.
    id: Option<i64>,
    error: Option<String>,
    date: String,
    today: String,
    categories: Vec<Category>,
    category_id: i64,
    amount: String,
    note: String,
}

#[derive(Deserialize, Default)]
pub struct ExpenseInput {
    #[serde(default)]
    spent_on: String,
    #[serde(default)]
    category_id: i64,
    #[serde(default)]
    amount: String,
    #[serde(default)]
    note: String,
}

/// Active categories, plus the expense's current one when editing.
async fn category_choices(
    conn: &mut SqliteConnection,
    keep: Option<i64>,
) -> AppResult<Vec<Category>> {
    let all = expenses::categories(conn, true).await?;
    Ok(all
        .into_iter()
        .filter(|c| c.active || Some(c.id) == keep)
        .collect())
}

async fn form_page(
    conn: &mut SqliteConnection,
    id: Option<i64>,
    error: Option<String>,
    input: Option<ExpenseInput>,
) -> AppResult<ExpenseFormTemplate> {
    let today = today_wib();
    let input = match (input, id) {
        (Some(i), _) => i,
        (None, Some(id)) => {
            let e = expenses::get(conn, id).await?;
            ExpenseInput {
                spent_on: ymd(e.spent_on),
                category_id: e.category_id,
                amount: e.amount.to_string(),
                note: e.note,
            }
        }
        (None, None) => ExpenseInput {
            spent_on: ymd(today),
            ..Default::default()
        },
    };
    let keep = match id {
        Some(id) => Some(expenses::get(conn, id).await?.category_id),
        None => None,
    };
    let categories = category_choices(conn, keep).await?;
    let category_id = if categories.iter().any(|c| c.id == input.category_id) {
        input.category_id
    } else {
        categories.first().map_or(0, |c| c.id)
    };
    Ok(ExpenseFormTemplate {
        id,
        error,
        date: if input.spent_on.trim().is_empty() {
            ymd(today)
        } else {
            input.spent_on
        },
        today: ymd(today),
        categories,
        category_id,
        amount: input.amount,
        note: input.note,
    })
}

pub async fn new_form(State(state): State<AppState>) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let page = form_page(&mut conn, None, None, None).await?;
    Ok(render(&page)?.into_response())
}

pub async fn edit_form(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let page = form_page(&mut conn, Some(id), None, None).await?;
    Ok(render(&page)?.into_response())
}

struct Valid {
    date: chrono::NaiveDate,
    amount: Rupiah,
}

fn validate(form: &ExpenseInput) -> AppResult<Valid> {
    let today = today_wib();
    let date = parse_date(&form.spent_on, today)?;
    if date > today {
        return Err(AppError::BadRequest(
            "Tanggal tidak boleh setelah hari ini".into(),
        ));
    }
    let amount = parse_rupiah(&form.amount)
        .ok()
        .filter(|a| *a > 0)
        .ok_or_else(|| AppError::BadRequest("Jumlah tidak valid".into()))?;
    Ok(Valid { date, amount })
}

fn redirect_to_month(date: chrono::NaiveDate) -> Response {
    Redirect::to(&format!(
        "/expenses?period={}",
        crate::period::Period::of(date)
    ))
    .into_response()
}

async fn do_save(state: &AppState, id: Option<i64>, form: &ExpenseInput) -> AppResult<Response> {
    let v = validate(form)?;
    let mut tx = begin_write(&state.pool).await?;
    match id {
        Some(id) => {
            expenses::update(&mut tx, id, v.date, form.category_id, v.amount, &form.note).await?
        }
        None => {
            expenses::create(&mut tx, v.date, form.category_id, v.amount, &form.note).await?;
        }
    }
    tx.commit().await?;
    Ok(redirect_to_month(v.date))
}

async fn save(state: AppState, id: Option<i64>, form: ExpenseInput) -> AppResult<Response> {
    match do_save(&state, id, &form).await {
        Ok(res) => Ok(res),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let page = form_page(&mut conn, id, Some(msg), Some(form)).await?;
            Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
        }
    }
}

pub async fn create(
    State(state): State<AppState>,
    Form(form): Form<ExpenseInput>,
) -> AppResult<Response> {
    save(state, None, form).await
}

pub async fn update(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<ExpenseInput>,
) -> AppResult<Response> {
    save(state, Some(id), form).await
}

pub async fn delete(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    let mut tx = begin_write(&state.pool).await?;
    let e = expenses::get(&mut tx, id).await?;
    expenses::delete(&mut tx, id).await?;
    tx.commit().await?;
    Ok(redirect_to_month(e.spent_on))
}
