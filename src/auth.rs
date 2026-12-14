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

/// How long one Argon2 verification takes on this machine, measured once.
/// Logins for unknown usernames wait this long without doing the work, so
/// response time does not reveal which usernames exist and a flood of
/// made-up usernames costs no CPU.
pub fn verify_cost() -> Duration {
    static COST: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *COST.get_or_init(|| {
        let hash = hash_password("dummy password for timing").expect("hash dummy password");
        let start = Instant::now();
        let _ = verify_password("not the dummy password", &hash);
        start.elapsed()
    })
}

/// Database key for a session cookie: SHA-256 hex. Only the hash is stored,
/// so a leaked database or backup holds no cookie that can log in.
pub fn session_key(token: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    Sha256::digest(token.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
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

/// Most usernames tracked at once; beyond it, new usernames are refused.
pub const MAX_TRACKED_KEYS: usize = 1000;
const MAX_CONCURRENT_VERIFY: usize = 4;
pub const MAX_USERNAME_LEN: usize = 64;

/// In-memory login throttle: at most 5 attempts per username per 15 minutes
/// (reset on successful login), plus a cap on concurrent Argon2 verifications.
#[derive(Debug)]
pub struct LoginLimiter {
    attempts: Mutex<HashMap<String, Vec<Instant>>>,
    verify_permits: tokio::sync::Semaphore,
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self {
            attempts: Mutex::new(HashMap::new()),
            verify_permits: tokio::sync::Semaphore::new(MAX_CONCURRENT_VERIFY),
        }
    }
}

impl LoginLimiter {
    fn key(username: &str) -> String {
        username.trim().to_lowercase()
    }

    /// Atomically count an attempt; `false` (and nothing recorded) when the
    /// username already has 5 attempts in the window.
    ///
    /// Memory is bounded: when [`MAX_TRACKED_KEYS`] usernames are tracked
    /// within the window, new usernames are refused (fail closed). Tracked
    /// entries are never evicted early, so flooding made-up usernames cannot
    /// reset the count for a real one.
    pub fn try_acquire(&self, username: &str) -> bool {
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        let key = Self::key(username);
        if !map.contains_key(&key) && map.len() >= MAX_TRACKED_KEYS {
            map.retain(|_, v| {
                v.retain(|t| t.elapsed() < WINDOW);
                !v.is_empty()
            });
            if map.len() >= MAX_TRACKED_KEYS {
                return false;
            }
        }
        let v = map.entry(key).or_default();
        v.retain(|t| t.elapsed() < WINDOW);
        if v.len() >= MAX_FAILURES {
            return false;
        }
        v.push(Instant::now());
        true
    }

    pub fn reset(&self, username: &str) {
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&Self::key(username));
    }

    /// Wait for a slot to run a password verification.
    pub async fn verify_permit(&self) -> tokio::sync::SemaphorePermit<'_> {
        self.verify_permits
            .acquire()
            .await
            .expect("semaphore never closed")
    }

    #[doc(hidden)]
    pub fn len(&self) -> usize {
        self.attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    #[doc(hidden)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
