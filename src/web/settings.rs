use super::auth::CurrentUser;
use super::rooms::{bad_request, begin_write};
use super::{AppState, render};
use crate::auth;
use crate::error::{AppError, AppResult};
use crate::expenses::{self, Category};
use crate::money::{Rupiah, format_rupiah, parse_rupiah};
use crate::settings;
use askama::Template;
use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::SqliteConnection;

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsTemplate {
    ok_settings: bool,
    ok_category: bool,
    ok_password: bool,
    settings_error: Option<String>,
    category_error: Option<String>,
    password_error: Option<String>,
    kost_name: String,
    price_1: String,
    price_2: String,
    price_3: String,
    due_day: String,
    wa_template: String,
    start_label: Option<String>,
    categories: Vec<Category>,
    new_category: String,
}

#[derive(Deserialize, Default, Clone)]
pub struct SettingsInput {
    #[serde(default)]
    kost_name: String,
    #[serde(default)]
    price_1: String,
    #[serde(default)]
    price_2: String,
    #[serde(default)]
    price_3: String,
    #[serde(default)]
    due_day: String,
    #[serde(default)]
    wa_template: String,
}

/// Which section failed validation, with the message and submitted input.
enum Failure {
    Settings(String, SettingsInput),
    Category(String, String),
    Password(String),
}

fn plain(r: Rupiah) -> String {
    format_rupiah(r).trim_start_matches("Rp").to_string()
}

async fn page(
    conn: &mut SqliteConnection,
    ok: Option<&str>,
    failure: Option<Failure>,
) -> AppResult<SettingsTemplate> {
    let s = settings::load(conn).await?;
    let mut t = SettingsTemplate {
        ok_settings: ok == Some("settings"),
        ok_category: ok == Some("category"),
        ok_password: ok == Some("password"),
        settings_error: None,
        category_error: None,
        password_error: None,
        kost_name: s.kost_name,
        price_1: plain(s.price_1),
        price_2: plain(s.price_2),
        price_3: plain(s.price_3),
        due_day: s.due_day.to_string(),
        wa_template: s.wa_template,
        start_label: s.start_period.map(|p| p.label()),
        categories: expenses::categories(conn, true).await?,
        new_category: String::new(),
    };
    match failure {
        Some(Failure::Settings(msg, i)) => {
            t.settings_error = Some(msg);
            t.kost_name = i.kost_name;
            t.price_1 = i.price_1;
            t.price_2 = i.price_2;
            t.price_3 = i.price_3;
            t.due_day = i.due_day;
            t.wa_template = i.wa_template;
        }
        Some(Failure::Category(msg, name)) => {
            t.category_error = Some(msg);
            t.new_category = name;
        }
        Some(Failure::Password(msg)) => t.password_error = Some(msg),
        None => {}
    }
    Ok(t)
}

async fn fail(state: &AppState, status: StatusCode, failure: Failure) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let p = page(&mut conn, None, Some(failure)).await?;
    Ok((status, render(&p)?).into_response())
}

#[derive(Deserialize)]
pub struct OkQuery {
    ok: Option<String>,
}

pub async fn show(State(state): State<AppState>, Query(q): Query<OkQuery>) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let p = page(&mut conn, q.ok.as_deref(), None).await?;
    Ok(render(&p)?.into_response())
}

async fn do_save(state: &AppState, f: &SettingsInput) -> AppResult<()> {
    let price =
        |s: &str| parse_rupiah(s).map_err(|_| AppError::BadRequest("Harga tidak valid".into()));
    let due_day = f
        .due_day
        .trim()
        .parse::<u32>()
        .map_err(|_| AppError::BadRequest("Tanggal batas bayar harus 1–28".into()))?;
    let mut tx = begin_write(&state.pool).await?;
    let mut s = settings::load(&mut tx).await?;
    s.kost_name = f.kost_name.clone();
    s.price_1 = price(&f.price_1)?;
    s.price_2 = price(&f.price_2)?;
    s.price_3 = price(&f.price_3)?;
    s.due_day = due_day;
    s.wa_template = f.wa_template.clone();
    settings::save(&mut tx, &s).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn save(
    State(state): State<AppState>,
    Form(form): Form<SettingsInput>,
) -> AppResult<Response> {
    match do_save(&state, &form).await {
        Ok(()) => Ok(Redirect::to("/settings?ok=settings").into_response()),
        Err(e) => {
            let msg = bad_request(e)?;
            fail(
                &state,
                StatusCode::BAD_REQUEST,
                Failure::Settings(msg, form),
            )
            .await
        }
    }
}

#[derive(Deserialize)]
pub struct CategoryForm {
    #[serde(default)]
    name: String,
}

async fn do_add_category(state: &AppState, name: &str) -> AppResult<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("Nama kategori wajib diisi".into()));
    }
    let mut tx = begin_write(&state.pool).await?;
    let dup = expenses::categories(&mut tx, true)
        .await?
        .iter()
        .any(|c| c.name.to_lowercase() == name.to_lowercase());
    if dup {
        return Err(AppError::BadRequest("Kategori sudah ada".into()));
    }
    expenses::add_category(&mut tx, name).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn add_category(
    State(state): State<AppState>,
    Form(form): Form<CategoryForm>,
) -> AppResult<Response> {
    match do_add_category(&state, &form.name).await {
        Ok(()) => Ok(Redirect::to("/settings?ok=category").into_response()),
        Err(e) => {
            let msg = bad_request(e)?;
            fail(
                &state,
                StatusCode::BAD_REQUEST,
                Failure::Category(msg, form.name),
            )
            .await
        }
    }
}

pub async fn toggle_category(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    let mut tx = begin_write(&state.pool).await?;
    let cat = expenses::categories(&mut tx, true)
        .await?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or(AppError::NotFound)?;
    expenses::set_category_active(&mut tx, id, !cat.active).await?;
    tx.commit().await?;
    Ok(Redirect::to("/settings?ok=category").into_response())
}

#[derive(Deserialize)]
pub struct PasswordForm {
    #[serde(default)]
    current: String,
    #[serde(default)]
    new: String,
    #[serde(default)]
    confirm: String,
}

async fn do_change_password(
    state: &AppState,
    user_id: i64,
    current_token: &str,
    f: PasswordForm,
) -> AppResult<()> {
    if f.new != f.confirm {
        return Err(AppError::BadRequest(
            "Konfirmasi password tidak sama".into(),
        ));
    }
    if f.new.chars().count() < auth::MIN_PASSWORD_LEN {
        return Err(AppError::BadRequest(format!(
            "Password minimal {} karakter",
            auth::MIN_PASSWORD_LEN
        )));
    }
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or(AppError::NotFound)?;
    let current = f.current;
    let ok = {
        let _permit = state.login_limiter.verify_permit().await;
        tokio::task::spawn_blocking(move || auth::verify_password(&current, &hash))
            .await
            .map_err(|e| AppError::Internal(e.into()))?
    };
    if !ok {
        return Err(AppError::BadRequest("Password lama salah".into()));
    }
    let new = f.new;
    let new_hash = {
        let _permit = state.login_limiter.verify_permit().await;
        tokio::task::spawn_blocking(move || auth::hash_password(&new))
            .await
            .map_err(|e| AppError::Internal(e.into()))??
    };
    let mut tx = begin_write(&state.pool).await?;
    sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
        .bind(new_hash)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    // Log out every other device; this one stays signed in.
    sqlx::query("DELETE FROM sessions WHERE user_id = ? AND token != ?")
        .bind(user_id)
        .bind(auth::session_key(current_token))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn change_password(
    State(state): State<AppState>,
    Extension(CurrentUser(user_id)): Extension<CurrentUser>,
    headers: HeaderMap,
    Form(form): Form<PasswordForm>,
) -> AppResult<Response> {
    // require_login guarantees the cookie is present.
    let token = super::auth::session_token(&headers).unwrap_or_default();
    match do_change_password(&state, user_id, &token, form).await {
        Ok(()) => Ok(Redirect::to("/settings?ok=password").into_response()),
        Err(e) => {
            let msg = bad_request(e)?;
            fail(&state, StatusCode::BAD_REQUEST, Failure::Password(msg)).await
        }
    }
}
