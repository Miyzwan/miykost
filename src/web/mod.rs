pub mod auth;
pub mod bills;
pub mod expenses;
pub mod home;
pub mod payments;
pub mod reports;
pub mod rooms;
pub mod settings;
pub mod setup;

use crate::auth::LoginLimiter;
use crate::error::{AppError, AppResult};
use askama::Template;
use axum::{
    Router,
    http::header,
    middleware,
    response::{Html, IntoResponse},
    routing::{get, post},
};
use sqlx::SqlitePool;
use std::sync::Arc;
use tower_http::trace::TraceLayer;

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub cookie_secure: bool,
    pub login_limiter: Arc<LoginLimiter>,
}

/// Render an Askama template into an HTML response.
pub fn render(t: &impl Template) -> AppResult<Html<String>> {
    t.render()
        .map(Html)
        .map_err(|e| AppError::Internal(e.into()))
}

async fn healthz() -> &'static str {
    "ok"
}

const APP_CSS: &str = include_str!("../../static/app.css");
const HTMX_JS: &str = include_str!("../../static/htmx.min.js");

async fn static_css() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        APP_CSS,
    )
}

async fn static_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        HTMX_JS,
    )
}

pub fn router(state: AppState) -> Router {
    let public = Router::new()
        .route("/healthz", get(healthz))
        .route("/login", get(auth::login_form).post(auth::login))
        .route("/static/app.css", get(static_css))
        .route("/static/htmx.min.js", get(static_js));

    // Every route that needs a logged-in user goes here.
    let protected = Router::new()
        .route("/", get(home::home))
        .route("/setup", get(setup::setup_form).post(setup::setup_save))
        .route("/rooms/{id}/pay-all", post(home::pay_all))
        .route("/rooms", get(rooms::list).post(rooms::create))
        .route("/rooms/{id}", get(rooms::detail).post(rooms::update))
        .route(
            "/rooms/{id}/tenants/new",
            get(rooms::check_in_form).post(rooms::check_in),
        )
        .route("/rooms/{id}/payer", post(rooms::set_payer))
        .route("/rooms/{id}/writeoff", post(rooms::writeoff))
        .route("/rooms/{id}/settle", post(rooms::settle))
        .route(
            "/rooms/{id}/bills/new",
            get(bills::new_form).post(bills::create),
        )
        .route(
            "/tenants/{id}/edit",
            get(rooms::tenant_edit_form).post(rooms::tenant_edit),
        )
        .route(
            "/tenants/{id}/checkout",
            get(rooms::checkout_form).post(rooms::checkout),
        )
        .route("/tenants/past", get(rooms::past))
        .route(
            "/rooms/{id}/payments/new",
            get(payments::form).post(payments::create),
        )
        .route(
            "/rooms/{id}/payments/{payment_id}/done",
            get(payments::done),
        )
        .route("/payments/{id}/void", post(payments::void))
        .route("/bills/{id}/edit", get(bills::edit_form))
        .route("/bills/{id}", post(bills::update))
        .route("/bills/{id}/void", post(bills::void))
        .route("/expenses", get(expenses::list))
        .route(
            "/expenses/new",
            get(expenses::new_form).post(expenses::create),
        )
        .route(
            "/expenses/{id}/edit",
            get(expenses::edit_form).post(expenses::update),
        )
        .route("/expenses/{id}/delete", post(expenses::delete))
        .route("/settings", get(settings::show).post(settings::save))
        .route("/settings/categories", post(settings::add_category))
        .route(
            "/settings/categories/{id}/toggle",
            post(settings::toggle_category),
        )
        .route("/settings/password", post(settings::change_password))
        .route("/reports", get(reports::report))
        .route("/reports.csv", get(reports::csv))
        .route("/logout", post(auth::logout))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_login,
        ));

    Router::new()
        .merge(public)
        .merge(protected)
        // Outermost: CSRF check runs before login check.
        .layer(middleware::from_fn(auth::csrf_origin_check))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
