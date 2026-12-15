mod common;

use axum::{Router, body::Body, http::Request, response::Response};
use http_body_util::BodyExt;
use miykost::auth;
use tower::ServiceExt;

async fn send(app: &Router, req: Request<Body>) -> Response {
    app.clone().oneshot(req).await.unwrap()
}

async fn text(res: Response) -> String {
    let b = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(b.to_vec()).unwrap()
}

fn login_req(user: &str, pass: &str) -> Request<Body> {
    Request::post("/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(format!("username={user}&password={pass}")))
        .unwrap()
}

#[test]
fn password_round_trip() {
    let h = auth::hash_password("rahasia123").unwrap();
    assert!(h.starts_with("$argon2"));
    assert!(auth::verify_password("rahasia123", &h));
    assert!(!auth::verify_password("salah", &h));
    assert!(!auth::verify_password("rahasia123", "bukan-hash"));
}

#[tokio::test]
async fn create_user_rejects_short_password() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        auth::create_user(&mut conn, "owner", "pendek")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn unauthenticated_root_redirects_to_login() {
    let (app, _pool) = common::test_app().await;
    let res = send(&app, Request::get("/").body(Body::empty()).unwrap()).await;
    assert_eq!(res.status(), 303);
    assert_eq!(res.headers()["location"], "/login");
}

#[tokio::test]
async fn htmx_request_gets_hx_redirect() {
    let (app, _pool) = common::test_app().await;
    let res = send(
        &app,
        Request::get("/")
            .header("hx-request", "true")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.headers()["hx-redirect"], "/login");
}

#[tokio::test]
async fn login_page_renders() {
    let (app, _pool) = common::test_app().await;
    let res = send(&app, Request::get("/login").body(Body::empty()).unwrap()).await;
    assert_eq!(res.status(), 200);
    let page = text(res).await;
    assert!(page.contains("Masuk"));
    assert!(page.contains(r#"href="/static/images/favicon.png""#));
}

#[tokio::test]
async fn correct_login_sets_cookie_and_redirects() {
    let (app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    auth::create_user(&mut conn, "owner", "rahasia123")
        .await
        .unwrap();
    drop(conn);
    let res = send(&app, login_req("owner", "rahasia123")).await;
    assert_eq!(res.status(), 303);
    assert_eq!(res.headers()["location"], "/");
    let sc = res.headers()["set-cookie"].to_str().unwrap();
    assert!(sc.contains("miykost_session="));
    assert!(sc.contains("HttpOnly"));
    assert!(sc.contains("SameSite=Strict"));
    assert!(sc.contains("Path=/"));
    assert!(sc.contains("Max-Age=2592000"));
    assert!(!sc.contains("Secure"));
}

#[tokio::test]
async fn authenticated_root_ok() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let res = send(
        &app,
        Request::get("/")
            .header("cookie", &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    // Logged in but not yet configured: lands on the setup flow, not the login page.
    assert_eq!(res.status(), 303);
    assert_eq!(res.headers()["location"], "/setup");
}

#[tokio::test]
async fn wrong_password_shows_error() {
    let (app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    auth::create_user(&mut conn, "owner", "rahasia123")
        .await
        .unwrap();
    drop(conn);
    let res = send(&app, login_req("owner", "salahsalah")).await;
    assert_eq!(res.status(), 200);
    assert!(text(res).await.contains("Username atau password salah"));
}

#[tokio::test]
async fn sixth_attempt_after_five_failures_is_blocked() {
    let (app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    auth::create_user(&mut conn, "owner", "rahasia123")
        .await
        .unwrap();
    drop(conn);
    for _ in 0..5 {
        let res = send(&app, login_req("Owner", "salahsalah")).await;
        assert!(text(res).await.contains("Username atau password salah"));
    }
    let res = send(&app, login_req("owner", "rahasia123")).await;
    assert!(text(res).await.contains("Terlalu banyak percobaan"));
}

#[tokio::test]
async fn logout_invalidates_session() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let res = send(
        &app,
        Request::post("/logout")
            .header("cookie", &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), 303);
    let res = send(
        &app,
        Request::get("/")
            .header("cookie", &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), 303);
    assert_eq!(res.headers()["location"], "/login");
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn expired_session_is_rejected() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    sqlx::query("UPDATE sessions SET expires_at = '2000-01-01T00:00:00Z'")
        .execute(&pool)
        .await
        .unwrap();
    let res = send(
        &app,
        Request::get("/")
            .header("cookie", &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), 303);
}

#[tokio::test]
async fn cross_origin_post_is_forbidden_even_unauthenticated() {
    let (app, _pool) = common::test_app().await;
    let res = send(
        &app,
        Request::post("/login")
            .header("host", "localhost:3000")
            .header("origin", "https://evil.example")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("username=a&password=b"))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn same_origin_post_is_allowed() {
    let (app, _pool) = common::test_app().await;
    let res = send(
        &app,
        Request::post("/login")
            .header("host", "localhost:3000")
            .header("origin", "http://localhost:3000")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("username=a&password=b"))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), 200);
}

#[tokio::test]
async fn static_and_healthz_are_public() {
    let (app, _pool) = common::test_app().await;
    let res = send(&app, Request::get("/healthz").body(Body::empty()).unwrap()).await;
    assert_eq!(res.status(), 200);
    let res = send(
        &app,
        Request::get("/static/app.css").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "text/css; charset=utf-8");
    assert_eq!(res.headers()["cache-control"], "public, max-age=86400");
    let res = send(
        &app,
        Request::get("/static/htmx.min.js")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), 200);
    assert!(
        res.headers()["content-type"]
            .to_str()
            .unwrap()
            .contains("javascript")
    );
    let res = send(
        &app,
        Request::get("/static/images/favicon.png")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "image/png");
    let icon = res.into_body().collect().await.unwrap().to_bytes();
    assert!(icon.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_wrong_logins_are_throttled() {
    let (app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    auth::create_user(&mut conn, "owner", "rahasia123")
        .await
        .unwrap();
    drop(conn);
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let app = app.clone();
        set.spawn(async move { send(&app, login_req("owner", "salahsalah")).await.status() });
    }
    let mut blocked = 0;
    while let Some(st) = set.join_next().await {
        if st.unwrap() == 429 {
            blocked += 1;
        }
    }
    assert!(
        10 - blocked <= 5,
        "only 5 may reach verification, blocked={blocked}"
    );
    let res = send(&app, login_req("owner", "rahasia123")).await;
    assert!(text(res).await.contains("Terlalu banyak percobaan"));
}

#[tokio::test]
async fn oversized_username_rejected_without_tracking() {
    let pool = miykost::db::connect("sqlite::memory:").await.unwrap();
    let limiter = std::sync::Arc::new(auth::LoginLimiter::default());
    let app = miykost::build_app(miykost::AppState {
        pool,
        cookie_secure: false,
        login_limiter: limiter.clone(),
    });
    let long = "a".repeat(200);
    let res = send(&app, login_req(&long, "whatever1")).await;
    assert_eq!(res.status(), 200);
    assert!(text(res).await.contains("Username atau password salah"));
    assert!(limiter.is_empty());
}

#[tokio::test]
async fn post_without_origin_is_allowed() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let res = send(
        &app,
        Request::post("/logout")
            .header("cookie", &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), 303);
}

#[tokio::test]
async fn origin_null_is_forbidden() {
    let (app, _pool) = common::test_app().await;
    let res = send(
        &app,
        Request::post("/login")
            .header("host", "localhost:3000")
            .header("origin", "null")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("username=a&password=b"))
            .unwrap(),
    )
    .await;
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn session_tokens_are_stored_hashed() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let token = cookie.split_once('=').unwrap().1.to_string();
    let stored: Vec<String> = sqlx::query_scalar("SELECT token FROM sessions")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert_ne!(
        stored[0], token,
        "a leaked database or backup must not hold usable cookies"
    );
    assert_eq!(stored[0].len(), 64, "sha-256 hex");

    // The cookie still logs in, and logout removes the stored session.
    let res = send(
        &app,
        Request::get("/")
            .header("cookie", &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_ne!(
        res.headers().get("location").map(|v| v.to_str().unwrap()),
        Some("/login")
    );
    send(
        &app,
        Request::post("/logout")
            .header("cookie", &cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn limiter_memory_is_bounded_and_fails_closed() {
    let limiter = auth::LoginLimiter::default();
    for _ in 0..4 {
        assert!(limiter.try_acquire("owner"));
    }
    // Flood with random usernames inside one window.
    for i in 0..5_000 {
        limiter.try_acquire(&format!("random{i}"));
    }
    assert!(
        limiter.len() <= auth::MAX_TRACKED_KEYS,
        "len={}",
        limiter.len()
    );
    // A tracked username keeps its count: the flood cannot reset it.
    assert!(limiter.try_acquire("owner"));
    assert!(!limiter.try_acquire("owner"));
    // While full, new usernames are refused rather than tracked.
    assert!(!limiter.try_acquire("someone-new"));
}

#[tokio::test]
async fn unknown_username_does_not_use_an_argon2_slot() {
    let pool = miykost::db::connect("sqlite::memory:").await.unwrap();
    let limiter = std::sync::Arc::new(auth::LoginLimiter::default());
    let app = miykost::build_app(miykost::AppState {
        pool,
        cookie_secure: false,
        login_limiter: limiter.clone(),
    });
    // Hold every verification slot: a request that needs Argon2 would wait forever.
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(limiter.verify_permit().await);
    }
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        send(&app, login_req("nobody", "whatever1")),
    )
    .await
    .expect("unknown usernames must not queue for Argon2");
    assert!(text(res).await.contains("Username atau password salah"));
    drop(held);
}
