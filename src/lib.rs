pub mod auth;
pub mod billing;
pub mod config;
pub mod db;
pub mod error;
pub mod expenses;
pub mod ledger;
pub mod money;
pub mod period;
pub mod reports;
pub mod rooms;
pub mod settings;
pub mod wa;
pub mod web;

pub use web::AppState;

pub fn build_app(state: AppState) -> axum::Router {
    web::router(state)
}
