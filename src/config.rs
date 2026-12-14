use anyhow::Context;

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub bind_addr: String,
    pub cookie_secure: bool,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let database_url = std::env::var("DATABASE_URL")
            .unwrap_or_else(|_| "sqlite://miykost.db?mode=rwc".to_string());
        let bind_addr = std::env::var("BIND").unwrap_or_else(|_| "127.0.0.1:3000".to_string());
        let cookie_secure = match std::env::var("COOKIE_SECURE") {
            Ok(v) => v
                .parse::<bool>()
                .with_context(|| format!("COOKIE_SECURE must be true or false, got {v:?}"))?,
            Err(_) => true,
        };
        Ok(Self {
            database_url,
            bind_addr,
            cookie_secure,
        })
    }
}
