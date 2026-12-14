mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use http_body_util::BodyExt;
use miykost::{
    billing, ledger,
    period::{Period, today_wib},
    rooms, settings,
};
use sqlx::SqlitePool;
use tower::ServiceExt;

async fn body(res: axum::response::Response) -> String {
    String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

async fn get(app: &axum::Router, cookie: &str, uri: &str) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::get(uri)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn post(app: &axum::Router, cookie: &str, uri: &str, form: &str) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::post(uri)
                .header(header::COOKIE, cookie)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(form.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

fn location(res: &axum::response::Response) -> String {
    res.headers()["location"].to_str().unwrap().to_string()
}

fn settings_form(price_2: &str, due_day: &str) -> String {
    format!(
        "kost_name=Kost+Baru&price_1=750.000&price_2={price_2}&price_3=900.000&due_day={due_day}&wa_template=Halo+%7Bnama%7D"
    )
}

/// Room with two tenants present on the first day of the current period.
async fn room_with_two(pool: &SqlitePool, name: &str) -> i64 {
    let mut conn = pool.acquire().await.unwrap();
    let room = rooms::create_room(&mut conn, name, "").await.unwrap();
    let first = Period::of(today_wib()).first_day();
    for who in ["Budi", "Sari"] {
        rooms::check_in(
            &mut conn,
            room,
            rooms::NewTenant {
                name: who.into(),
                phone: "0812".into(),
                emergency_contact: String::new(),
                check_in: first,
            },
            today_wib(),
        )
        .await
        .unwrap();
    }
    room
}

#[tokio::test]
async fn settings_page_renders() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let res = get(&app, &cookie, "/settings").await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("750.000"), "{html}");
    assert!(html.contains("Belum diatur"), "{html}");
    assert!(html.contains("Perubahan harga berlaku mulai tagihan berikutnya."));
    assert!(html.contains("Listrik"));
}

#[tokio::test]
async fn price_change_applies_to_next_bills_only() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    {
        let mut conn = pool.acquire().await.unwrap();
        let mut s = settings::load(&mut conn).await.unwrap();
        s.start_period = Some(Period::of(today_wib()));
        settings::save(&mut conn, &s).await.unwrap();
    }
    let r1 = room_with_two(&pool, "A1").await;
    {
        let mut conn = pool.acquire().await.unwrap();
        billing::ensure_bills(&mut conn, today_wib()).await.unwrap();
    }
    let res = post(&app, &cookie, "/settings", &settings_form("850.000", "10")).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), "/settings?ok=settings");

    let r2 = room_with_two(&pool, "A2").await;
    let mut conn = pool.acquire().await.unwrap();
    billing::ensure_bills(&mut conn, today_wib()).await.unwrap();
    let old = ledger::room_bills(&mut conn, r1).await.unwrap();
    let new = ledger::room_bills(&mut conn, r2).await.unwrap();
    assert_eq!(old[0].amount, 800000);
    assert_eq!(new[0].amount, 850000);
    drop(conn);

    let html = body(get(&app, &cookie, "/settings?ok=settings").await).await;
    assert!(html.contains("Pengaturan disimpan"), "{html}");
    assert!(html.contains("Kost Baru"));
}

#[tokio::test]
async fn invalid_due_day_is_400_and_keeps_input() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let res = post(&app, &cookie, "/settings", &settings_form("850.000", "29")).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let html = body(res).await;
    assert!(html.contains("Tanggal batas bayar harus 1–28"), "{html}");
    assert!(html.contains("850.000"), "{html}");
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(settings::load(&mut conn).await.unwrap().price_2, 800000);
}

#[tokio::test]
async fn invalid_price_is_400() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let res = post(&app, &cookie, "/settings", &settings_form("abc", "10")).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn category_add_toggle_and_errors() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let res = post(&app, &cookie, "/settings/categories", "name=+Pajak+").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), "/settings?ok=category");

    let res = post(&app, &cookie, "/settings/categories", "name=pajak").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Kategori sudah ada"));

    let res = post(&app, &cookie, "/settings/categories", "name=+++").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Nama kategori wajib diisi"));

    let mut conn = pool.acquire().await.unwrap();
    let id = miykost::expenses::categories(&mut conn, true)
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.name == "Pajak")
        .unwrap()
        .id;
    drop(conn);
    let res = post(
        &app,
        &cookie,
        &format!("/settings/categories/{id}/toggle"),
        "",
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let mut conn = pool.acquire().await.unwrap();
    let cats = miykost::expenses::categories(&mut conn, true)
        .await
        .unwrap();
    assert!(!cats.iter().find(|c| c.id == id).unwrap().active);
    drop(conn);
    post(
        &app,
        &cookie,
        &format!("/settings/categories/{id}/toggle"),
        "",
    )
    .await;
    let mut conn = pool.acquire().await.unwrap();
    let cats = miykost::expenses::categories(&mut conn, true)
        .await
        .unwrap();
    assert!(cats.iter().find(|c| c.id == id).unwrap().active);
}

#[tokio::test]
async fn password_change_flow() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;

    let res = post(
        &app,
        &cookie,
        "/settings/password",
        "current=salahsalah&new=barubaru123&confirm=barubaru123",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Password lama salah"));

    let res = post(
        &app,
        &cookie,
        "/settings/password",
        "current=rahasia123&new=barubaru123&confirm=lainlain123",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Konfirmasi password tidak sama"));

    let res = post(
        &app,
        &cookie,
        "/settings/password",
        "current=rahasia123&new=pendek&confirm=pendek",
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Password minimal 8 karakter"));

    let res = post(
        &app,
        &cookie,
        "/settings/password",
        "current=rahasia123&new=barubaru123&confirm=barubaru123",
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), "/settings?ok=password");
    let html = body(get(&app, &cookie, "/settings?ok=password").await).await;
    assert!(html.contains("Password berhasil diganti"));

    // Old password no longer logs in; new one does.
    let login = |pw: &'static str| {
        let app = app.clone();
        async move {
            app.oneshot(
                Request::post("/login")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("username=owner&password={pw}")))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
        }
    };
    assert_eq!(login("rahasia123").await, StatusCode::OK);
    assert_eq!(login("barubaru123").await, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn password_change_logs_out_other_sessions() {
    let (app, pool) = common::test_app().await;
    let mine = common::login(&app, &pool).await;
    let res = app
        .clone()
        .oneshot(
            Request::post("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("username=owner&password=rahasia123"))
                .unwrap(),
        )
        .await
        .unwrap();
    let other = common::cookie_header(&res);
    assert_ne!(mine, other);
    assert_eq!(
        get(&app, &other, "/settings").await.status(),
        StatusCode::OK
    );

    let res = post(
        &app,
        &mine,
        "/settings/password",
        "current=rahasia123&new=barubaru123&confirm=barubaru123",
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(get(&app, &mine, "/settings").await.status(), StatusCode::OK);
    let res = get(&app, &other, "/settings").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), "/login");
}
