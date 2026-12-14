use miykost::{AppState, auth::LoginLimiter, billing, build_app, config::Config, db};
use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "miykost=info,tower_http=info".into()),
        )
        .init();

    let cfg = Config::from_env()?;
    let pool = db::connect(&cfg.database_url).await?;
    billing::spawn_scheduler(pool.clone());
    let state = AppState {
        pool,
        cookie_secure: cfg.cookie_secure,
        login_limiter: Arc::new(LoginLimiter::default()),
    };
    let app = build_app(state);

    let listener = tokio::net::TcpListener::bind(&cfg.bind_addr).await?;
    tracing::info!("listening on {}", cfg.bind_addr);
    axum::serve(listener, app).await?;
    Ok(())
}
