use crate::error::{AppError, AppResult};
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use sqlx::SqliteConnection;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const MIN_PASSWORD_LEN: usize = 8;
const MAX_FAILURES: usize = 5;
const WINDOW: Duration = Duration::from_secs(15 * 60);

pub fn hash_password(p: &str) -> anyhow::Result<String> {
    let hash = Argon2::default()
        .hash_password(p.as_bytes())
        .map_err(|e| anyhow::anyhow!("hash password: {e}"))?;
    Ok(hash.to_string())
}

pub fn verify_password(p: &str, hash: &str) -> bool {
    Argon2::default()
        .verify_password(p.as_bytes(), hash)
        .is_ok()
}

pub async fn create_user(
    conn: &mut SqliteConnection,
    username: &str,
    password: &str,
) -> AppResult<i64> {
    let username = username.trim();
    if username.is_empty() {
        return Err(AppError::BadRequest("Username wajib diisi".into()));
    }
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(AppError::BadRequest(format!(
            "Password minimal {MIN_PASSWORD_LEN} karakter"
        )));
    }
    let hash = hash_password(password)?;
    let id = sqlx::query_scalar::<_, i64>(
        "INSERT INTO users (username, password_hash) VALUES (?, ?) RETURNING id",
    )
    .bind(username)
    .bind(hash)
    .fetch_one(conn)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref d) if d.is_unique_violation() => {
            AppError::BadRequest("Username sudah dipakai".into())
        }
        other => other.into(),
    })?;
    Ok(id)
}

/// In-memory login throttle: at most 5 failures per username per 15 minutes.
#[derive(Debug, Default)]
pub struct LoginLimiter {
    failures: Mutex<HashMap<String, Vec<Instant>>>,
}

impl LoginLimiter {
    fn key(username: &str) -> String {
        username.trim().to_lowercase()
    }

    /// `false` when the username has too many recent failures.
    pub fn check(&self, username: &str) -> bool {
        let mut map = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        let key = Self::key(username);
        match map.get_mut(&key) {
            Some(v) => {
                v.retain(|t| t.elapsed() < WINDOW);
                if v.is_empty() {
                    map.remove(&key);
                    true
                } else {
                    v.len() < MAX_FAILURES
                }
            }
            None => true,
        }
    }

    pub fn fail(&self, username: &str) {
        let mut map = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(Self::key(username))
            .or_default()
            .push(Instant::now());
    }

    pub fn reset(&self, username: &str) {
        let mut map = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&Self::key(username));
    }
}
