use super::rooms::{bad_request, begin_write};
use super::{AppState, render};
use crate::error::{AppError, AppResult};
use crate::period::{Period, today_wib};
use crate::{billing, rooms, settings};
use askama::Template;
use axum::{
    Form,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::SqliteConnection;

/// How many months before the current one the start month may be.
const MAX_MONTHS_BACK: usize = 2;

#[derive(Template)]
#[template(path = "setup.html")]
struct SetupTemplate {
    room_count: usize,
    tenant_count: usize,
    default_period: String,
    min_period: String,
    max_period: String,
    /// Bills that starting with the default (current) month would create.
    bill_count: usize,
    error: Option<String>,
}

fn earliest_start(now: Period) -> Period {
    (0..MAX_MONTHS_BACK).fold(now, |p, _| p.prev())
}

async fn setup_page(
    conn: &mut SqliteConnection,
    error: Option<String>,
    period: Option<String>,
) -> AppResult<SetupTemplate> {
    let today = today_wib();
    let now = Period::of(today);
    let list = rooms::list_rooms(conn).await?;
    let mut tenant_count = 0;
    for room in list.iter().filter(|r| r.active) {
        tenant_count += rooms::current_occupants(conn, room.id, today).await?.len();
    }
    Ok(SetupTemplate {
        room_count: list.iter().filter(|r| r.active).count(),
        tenant_count,
        default_period: period.unwrap_or_else(|| now.to_string()),
        min_period: earliest_start(now).to_string(),
        max_period: now.to_string(),
        bill_count: billing::plan_bills(conn, now, today).await?.len(),
        error,
    })
}

pub async fn setup_form(State(state): State<AppState>) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    if settings::load(&mut conn).await?.start_period.is_some() {
        return Ok(Redirect::to("/settings").into_response());
    }
    let page = setup_page(&mut conn, None, None).await?;
    Ok(render(&page)?.into_response())
}

#[derive(Deserialize)]
pub struct SetupForm {
    #[serde(default)]
    start_period: String,
}

/// `Ok(false)` when setup was already done.
async fn do_setup(state: &AppState, form: &SetupForm) -> AppResult<bool> {
    let today = today_wib();
    let now = Period::of(today);
    let start = Period::parse(form.start_period.trim())
        .ok_or_else(|| AppError::BadRequest("Bulan mulai tidak valid".into()))?;
    let earliest = earliest_start(now);
    if start < earliest || start > now {
        return Err(AppError::BadRequest(format!(
            "Bulan mulai harus antara {} dan {}",
            earliest.label(),
            now.label()
        )));
    }
    let mut tx = begin_write(&state.pool).await?;
    let mut s = settings::load(&mut tx).await?;
    if s.start_period.is_some() {
        return Ok(false);
    }
    s.start_period = Some(start);
    settings::save(&mut tx, &s).await?;
    billing::ensure_bills(&mut tx, today).await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn setup_save(
    State(state): State<AppState>,
    Form(form): Form<SetupForm>,
) -> AppResult<Response> {
    match do_setup(&state, &form).await {
        Ok(true) => Ok(Redirect::to("/").into_response()),
        Ok(false) => Ok(Redirect::to("/settings").into_response()),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let page = setup_page(&mut conn, Some(msg), Some(form.start_period)).await?;
            Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
        }
    }
}
