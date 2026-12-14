use super::{AppState, render};
use crate::error::{AppError, AppResult};
use crate::period::{Period, today_wib};
use crate::{billing, rooms, settings};
use askama::Template;
use axum::{
    Form,
    extract::State,
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;

#[derive(Template)]
#[template(path = "setup.html")]
struct SetupTemplate {
    room_count: usize,
    tenant_count: usize,
    default_period: String,
    error: Option<String>,
}

pub async fn setup_form(State(state): State<AppState>) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    if settings::load(&mut conn).await?.start_period.is_some() {
        return Ok(Redirect::to("/settings").into_response());
    }
    let today = today_wib();
    let list = rooms::list_rooms(&mut conn).await?;
    let mut tenant_count = 0;
    for room in list.iter().filter(|r| r.active) {
        tenant_count += rooms::current_occupants(&mut conn, room.id, today)
            .await?
            .len();
    }
    let page = SetupTemplate {
        room_count: list.iter().filter(|r| r.active).count(),
        tenant_count,
        default_period: Period::of(today).to_string(),
        error: None,
    };
    Ok(render(&page)?.into_response())
}

#[derive(Deserialize)]
pub struct SetupForm {
    start_period: String,
}

pub async fn setup_save(
    State(state): State<AppState>,
    Form(form): Form<SetupForm>,
) -> AppResult<Response> {
    let start = Period::parse(form.start_period.trim())
        .ok_or_else(|| AppError::BadRequest("Bulan mulai tidak valid".into()))?;
    let mut tx = state.pool.begin().await?;
    let mut s = settings::load(&mut tx).await?;
    if s.start_period.is_some() {
        return Ok(Redirect::to("/settings").into_response());
    }
    s.start_period = Some(start);
    settings::save(&mut tx, &s).await?;
    billing::ensure_bills(&mut tx, today_wib()).await?;
    tx.commit().await?;
    Ok(Redirect::to("/").into_response())
}
