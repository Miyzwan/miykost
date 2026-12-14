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

    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        None | Some("serve") => {}
        Some("create-user") => {
            let username = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("usage: miykost create-user <username>"))?;
            return create_user(&pool, &username).await;
        }
        Some("backup") => {
            let dest = args
                .next()
                .ok_or_else(|| anyhow::anyhow!("usage: miykost backup <dest_path>"))?;
            db::backup(&pool, std::path::Path::new(&dest)).await?;
            println!("backup written to {dest}");
            return Ok(());
        }
        Some(other) => {
            anyhow::bail!(
                "unknown command {other:?} (use: serve | create-user <username> | backup <dest_path>)"
            )
        }
    }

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

async fn create_user(pool: &sqlx::SqlitePool, username: &str) -> anyhow::Result<()> {
    let password = match std::env::var("MIYKOST_PASSWORD") {
        Ok(p) => p,
        Err(_) => {
            eprint!("Password for {username}: ");
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            line.trim_end_matches(['\r', '\n']).to_string()
        }
    };
    let mut conn = pool.acquire().await?;
    let id = miykost::auth::create_user(&mut conn, username, &password)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    println!("created user {username} (id {id})");
    Ok(())
}
