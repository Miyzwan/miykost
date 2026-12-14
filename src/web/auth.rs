use super::{AppState, render};
use crate::auth;
use crate::error::{AppError, AppResult};
use askama::Template;
use axum::{
    Form,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::Deserialize;

pub const COOKIE_NAME: &str = "miykost_session";
const SESSION_DAYS: i64 = 30;

/// Id of the logged-in user, inserted into request extensions by `require_login`.
#[derive(Debug, Clone, Copy)]
pub struct CurrentUser(pub i64);

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate {
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct LoginForm {
    username: String,
    password: String,
}

fn login_page(status: StatusCode, error: Option<&str>) -> AppResult<Response> {
    let html: Html<String> = render(&LoginTemplate {
        error: error.map(str::to_string),
    })?;
    Ok((status, html).into_response())
}

pub async fn login_form() -> AppResult<Response> {
    login_page(StatusCode::OK, None)
}

pub(super) fn session_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE_NAME)
        .map(|(_, v)| v.to_string())
}

fn cookie_value(token: &str, max_age: i64, secure: bool) -> HeaderValue {
    let mut c =
        format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}");
    if secure {
        c.push_str("; Secure");
    }
    HeaderValue::from_str(&c).expect("cookie is ASCII")
}

fn new_token() -> String {
    use std::fmt::Write;
    let bytes: [u8; 32] = rand::random();
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn now_rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub async fn login(
    State(state): State<AppState>,
    Form(form): Form<LoginForm>,
) -> AppResult<Response> {
    let username = form.username.trim().to_string();
    if username.chars().count() > auth::MAX_USERNAME_LEN {
        return login_page(StatusCode::OK, Some("Username atau password salah"));
    }
    if !state.login_limiter.try_acquire(&username) {
        return login_page(
            StatusCode::TOO_MANY_REQUESTS,
            Some("Terlalu banyak percobaan. Coba lagi dalam 15 menit."),
        );
    }

    let row: Option<(i64, String)> =
        sqlx::query_as("SELECT id, password_hash FROM users WHERE username = ?")
            .bind(&username)
            .fetch_optional(&state.pool)
            .await?;
    let password = form.password;
    let user_id = match row {
        Some((id, hash)) => {
            let _permit = state.login_limiter.verify_permit().await;
            tokio::task::spawn_blocking(move || auth::verify_password(&password, &hash))
                .await
                .map_err(|e| AppError::Internal(e.into()))?
                .then_some(id)
        }
        None => {
            // Same wait as a real check, without spending CPU on it.
            let cost = tokio::task::spawn_blocking(auth::verify_cost)
                .await
                .map_err(|e| AppError::Internal(e.into()))?;
            tokio::time::sleep(cost).await;
            None
        }
    };
    let Some(user_id) = user_id else {
        return login_page(StatusCode::OK, Some("Username atau password salah"));
    };
    state.login_limiter.reset(&username);

    let now = Utc::now();
    let token = new_token();
    let expires = now_rfc3339(now + Duration::days(SESSION_DAYS));
    sqlx::query("DELETE FROM sessions WHERE expires_at < ?")
        .bind(now_rfc3339(now))
        .execute(&state.pool)
        .await?;
    sqlx::query("INSERT INTO sessions (token, user_id, expires_at) VALUES (?, ?, ?)")
        .bind(auth::session_key(&token))
        .bind(user_id)
        .bind(expires)
        .execute(&state.pool)
        .await?;

    let mut res = Redirect::to("/").into_response();
    res.headers_mut().insert(
        header::SET_COOKIE,
        cookie_value(&token, SESSION_DAYS * 86_400, state.cookie_secure),
    );
    Ok(res)
}

pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> AppResult<Response> {
    if let Some(token) = session_token(&headers) {
        sqlx::query("DELETE FROM sessions WHERE token = ?")
            .bind(auth::session_key(&token))
            .execute(&state.pool)
            .await?;
    }
    let mut res = Redirect::to("/login").into_response();
    res.headers_mut()
        .insert(header::SET_COOKIE, cookie_value("", 0, state.cookie_secure));
    Ok(res)
}

fn to_login(req: &Request) -> Response {
    if req.headers().contains_key("hx-request") {
        (StatusCode::OK, [("hx-redirect", "/login")]).into_response()
    } else {
        Redirect::to("/login").into_response()
    }
}

async fn lookup_session(state: &AppState, token: &str) -> AppResult<Option<i64>> {
    let row: Option<(i64, String)> =
        sqlx::query_as("SELECT user_id, expires_at FROM sessions WHERE token = ?")
            .bind(auth::session_key(token))
            .fetch_optional(&state.pool)
            .await?;
    Ok(row.and_then(|(uid, exp)| {
        let exp = DateTime::parse_from_rfc3339(&exp).ok()?;
        (exp > Utc::now()).then_some(uid)
    }))
}

pub async fn require_login(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let Some(token) = session_token(req.headers()) else {
        return to_login(&req);
    };
    match lookup_session(&state, &token).await {
        Ok(Some(uid)) => {
            req.extensions_mut().insert(CurrentUser(uid));
            next.run(req).await
        }
        Ok(None) => to_login(&req),
        Err(e) => e.into_response(),
    }
}

/// Reject state-changing requests whose `Origin` host differs from `Host`.
pub async fn csrf_origin_check(req: Request, next: Next) -> Response {
    use axum::http::Method;
    if !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        && let Some(origin) = req.headers().get(header::ORIGIN)
    {
        let origin_host = origin
            .to_str()
            .ok()
            .and_then(|o| o.split_once("://"))
            .map(|(_, rest)| rest.trim_end_matches('/'));
        let host = req
            .headers()
            .get(header::HOST)
            .and_then(|h| h.to_str().ok());
        let same = matches!((origin_host, host), (Some(o), Some(h)) if o.eq_ignore_ascii_case(h));
        if !same {
            return (StatusCode::FORBIDDEN, "Permintaan lintas situs ditolak").into_response();
        }
    }
    next.run(req).await
}
