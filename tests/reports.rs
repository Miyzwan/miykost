mod common;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use chrono::NaiveDate;
use http_body_util::BodyExt;
use miykost::{
    expenses,
    ledger::{self, Method, SettleKind},
    period::Period,
    reports, rooms,
};
use sqlx::SqlitePool;
use tower::ServiceExt;

fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

fn p(s: &str) -> Period {
    Period::parse(s).unwrap()
}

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

async fn room(pool: &SqlitePool, name: &str) -> i64 {
    let mut conn = pool.acquire().await.unwrap();
    rooms::create_room(&mut conn, name, "").await.unwrap()
}

async fn pay(pool: &SqlitePool, room: i64, date: &str, amount: i64, method: Method) {
    let mut conn = pool.acquire().await.unwrap();
    ledger::record_payment(&mut conn, room, d(date), amount, method, "", None)
        .await
        .unwrap();
}

async fn category(pool: &SqlitePool, name: &str) -> i64 {
    let mut conn = pool.acquire().await.unwrap();
    expenses::categories(&mut conn, false)
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.name == name)
        .unwrap()
        .id
}

async fn spend(pool: &SqlitePool, date: &str, cat: &str, amount: i64, note: &str) -> i64 {
    let cid = category(pool, cat).await;
    let mut conn = pool.acquire().await.unwrap();
    expenses::create(&mut conn, d(date), cid, amount, note)
        .await
        .unwrap()
}

#[tokio::test]
async fn payment_counts_in_month_received_not_billed() {
    let (_app, pool) = common::test_app().await;
    let r = room(&pool, "A1").await;
    {
        let mut conn = pool.acquire().await.unwrap();
        ledger::create_bill(&mut conn, r, p("2026-12"), 750000, 1, d("2026-12-10"))
            .await
            .unwrap();
    }
    pay(&pool, r, "2027-01-03", 750000, Method::Cash).await;
    let mut conn = pool.acquire().await.unwrap();
    let dec = reports::month_report(&mut conn, p("2026-12"))
        .await
        .unwrap();
    let jan = reports::month_report(&mut conn, p("2027-01"))
        .await
        .unwrap();
    assert_eq!(dec.income_total, 0);
    assert_eq!(jan.income_total, 750000);
    assert_eq!(jan.payments.len(), 1);
    // Billing basis: December's bill is fully paid, even though the cash arrived in January.
    assert_eq!(dec.billed_total, 750000);
    assert_eq!(dec.billed_paid, 750000);
    assert_eq!(jan.billed_total, 0);
}

#[tokio::test]
async fn december_totals() {
    let (_app, pool) = common::test_app().await;
    let a = room(&pool, "A1").await;
    let b = room(&pool, "A2").await;
    pay(&pool, a, "2026-12-02", 750000, Method::Cash).await;
    pay(&pool, b, "2026-12-05", 800000, Method::Transfer).await;
    spend(&pool, "2026-12-07", "Listrik", 300000, "").await;
    {
        // Room b's saldo is 800000; settle part is not possible, so refund all of room c's saldo.
        let c = room(&pool, "A3").await;
        pay(&pool, c, "2026-11-20", 100000, Method::Cash).await;
        let mut conn = pool.acquire().await.unwrap();
        let n = ledger::settle(&mut conn, c, d("2026-12-09"), SettleKind::Refund, "")
            .await
            .unwrap();
        assert_eq!(n, 100000);
    }
    let mut conn = pool.acquire().await.unwrap();
    let r = reports::month_report(&mut conn, p("2026-12"))
        .await
        .unwrap();
    assert_eq!(r.income_total, 1550000);
    assert_eq!(r.refunds_total, 100000);
    assert_eq!(r.net_income, 1450000);
    assert_eq!(r.expense_total, 300000);
    assert_eq!(r.net, 1150000);
    assert_eq!(
        r.income_by_method,
        vec![
            (Method::Cash, 750000),
            (Method::Transfer, 800000),
            (Method::Qris, 0)
        ]
    );
    assert_eq!(r.expense_by_category, vec![("Listrik".to_string(), 300000)]);
    assert_eq!(r.saldo_held, 750000 + 800000);

    let flow = reports::cash_flow(&mut conn, p("2026-11"), p("2027-01"))
        .await
        .unwrap();
    assert_eq!(flow.len(), 3);
    assert_eq!((flow[0].0, flow[0].1.income), (p("2026-11"), 100000));
    assert_eq!(
        (flow[1].1.income, flow[1].1.expenses, flow[1].1.refunds),
        (r.income_total, r.expense_total, r.refunds_total)
    );
    assert_eq!((flow[2].0, flow[2].1.income), (p("2027-01"), 0));
}

#[tokio::test]
async fn forfeit_excluded_from_refunds() {
    let (_app, pool) = common::test_app().await;
    let a = room(&pool, "A1").await;
    pay(&pool, a, "2026-12-02", 500000, Method::Cash).await;
    let mut conn = pool.acquire().await.unwrap();
    ledger::settle(&mut conn, a, d("2026-12-20"), SettleKind::Forfeit, "")
        .await
        .unwrap();
    let r = reports::month_report(&mut conn, p("2026-12"))
        .await
        .unwrap();
    assert_eq!(r.refunds_total, 0);
    assert_eq!(r.net_income, 500000);
}

#[tokio::test]
async fn csv_has_header_and_three_rows() {
    let (_app, pool) = common::test_app().await;
    let a = room(&pool, "A1").await;
    pay(&pool, a, "2026-12-02", 750000, Method::Cash).await;
    spend(&pool, "2026-12-07", "Listrik", 300000, "Token, \"PLN\"").await;
    let c = room(&pool, "A3").await;
    pay(&pool, c, "2026-12-01", 100000, Method::Qris).await;
    {
        let mut conn = pool.acquire().await.unwrap();
        ledger::settle(&mut conn, c, d("2026-12-09"), SettleKind::Refund, "")
            .await
            .unwrap();
    }
    let mut conn = pool.acquire().await.unwrap();
    let r = reports::month_report(&mut conn, p("2026-12"))
        .await
        .unwrap();
    let csv = reports::month_csv(&r);
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(
        lines[0],
        "tanggal,jenis,kamar,kategori_metode,jumlah,keterangan"
    );
    // payments x2, refund, expense
    assert_eq!(lines.len(), 5, "{csv}");
    assert_eq!(lines[1], "2026-12-01,pemasukan,A3,qris,100000,");
    assert_eq!(lines[2], "2026-12-02,pemasukan,A1,cash,750000,");
    assert_eq!(
        lines[3],
        "2026-12-07,pengeluaran,,Listrik,300000,\"Token, \"\"PLN\"\"\""
    );
    assert_eq!(lines[4], "2026-12-09,pengembalian,A3,,100000,");
}

#[tokio::test]
async fn expense_crud_and_categories() {
    let (_app, pool) = common::test_app().await;
    let id = spend(&pool, "2026-12-07", "Air", 50000, "PDAM").await;
    let cid = category(&pool, "Gaji").await;
    let mut conn = pool.acquire().await.unwrap();
    let list = expenses::list_month(&mut conn, p("2026-12")).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].category, "Air");
    expenses::update(&mut conn, id, d("2026-12-08"), cid, 60000, "x")
        .await
        .unwrap();
    let e = expenses::get(&mut conn, id).await.unwrap();
    assert_eq!((e.amount, e.category.as_str()), (60000, "Gaji"));
    expenses::delete(&mut conn, id).await.unwrap();
    assert!(
        expenses::list_month(&mut conn, p("2026-12"))
            .await
            .unwrap()
            .is_empty()
    );

    let n = expenses::add_category(&mut conn, "Pajak").await.unwrap();
    expenses::set_category_active(&mut conn, n, false)
        .await
        .unwrap();
    let active = expenses::categories(&mut conn, false).await.unwrap();
    let all = expenses::categories(&mut conn, true).await.unwrap();
    assert_eq!(all.len(), active.len() + 1);
}

#[tokio::test]
async fn reports_page_csv_and_bad_period() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let a = room(&pool, "A1").await;
    pay(&pool, a, "2026-12-02", 750000, Method::Cash).await;
    spend(&pool, "2026-12-07", "Listrik", 300000, "").await;

    let res = get(&app, &cookie, "/reports?period=2026-12").await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = body(res).await;
    assert!(html.contains("Rp750.000"));
    assert!(html.contains("Rp300.000"));
    assert!(html.contains("Selisih"));
    assert!(html.contains("Uang muka dipegang (saat ini)"));
    assert!(html.contains("period=2026-11") && html.contains("period=2027-01"));

    let res = get(&app, &cookie, "/reports?period=2026-13").await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body(res).await, "Bulan tidak valid");

    let res = get(&app, &cookie, "/reports.csv?period=2026-12").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()[header::CONTENT_TYPE],
        "text/csv; charset=utf-8"
    );
    assert_eq!(
        res.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename=\"miykost-2026-12.csv\""
    );
    assert!(body(res).await.starts_with("tanggal,jenis,"));
}

#[tokio::test]
async fn expense_web_flow() {
    let (app, pool) = common::test_app().await;
    let cookie = common::login(&app, &pool).await;
    let cid = category(&pool, "Listrik").await;

    let res = get(&app, &cookie, "/expenses/new").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(body(res).await.contains("Listrik"));

    // Future date rejected, input kept.
    let res = post(
        &app,
        &cookie,
        "/expenses/new",
        &format!("spent_on=2999-01-01&category_id={cid}&amount=1000&note=zzz"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let html = body(res).await;
    assert!(html.contains("Tanggal tidak boleh setelah hari ini"));
    assert!(html.contains("zzz"));

    let res = post(
        &app,
        &cookie,
        "/expenses/new",
        &format!("spent_on=2026-12-07&category_id={cid}&amount=abc&note="),
    )
    .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(body(res).await.contains("Jumlah tidak valid"));

    let res = post(
        &app,
        &cookie,
        "/expenses/new",
        &format!("spent_on=2026-12-07&category_id={cid}&amount=300000&note=token"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);

    let html = body(get(&app, &cookie, "/expenses?period=2026-12").await).await;
    assert!(html.contains("Rp300.000") && html.contains("token"));
    assert_eq!(
        get(&app, &cookie, "/expenses?period=bad").await.status(),
        StatusCode::BAD_REQUEST
    );

    let id: i64 = sqlx::query_scalar("SELECT id FROM expenses")
        .fetch_one(&pool)
        .await
        .unwrap();
    let res = post(
        &app,
        &cookie,
        &format!("/expenses/{id}/edit"),
        &format!("spent_on=2026-12-08&category_id={cid}&amount=400000&note=baru"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let html = body(get(&app, &cookie, "/expenses?period=2026-12").await).await;
    assert!(html.contains("Rp400.000"));

    let res = post(&app, &cookie, &format!("/expenses/{id}/delete"), "").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM expenses")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn voided_payment_excluded_from_report_and_csv() {
    let (_app, pool) = common::test_app().await;
    let a = room(&pool, "A1").await;
    pay(&pool, a, "2026-12-02", 750000, Method::Cash).await;
    pay(&pool, a, "2026-12-03", 100000, Method::Qris).await;
    let mut conn = pool.acquire().await.unwrap();
    let qris = ledger::room_payments(&mut conn, a)
        .await
        .unwrap()
        .into_iter()
        .find(|x| x.method == Method::Qris)
        .unwrap();
    ledger::void_payment(&mut conn, qris.id).await.unwrap();
    let r = reports::month_report(&mut conn, p("2026-12"))
        .await
        .unwrap();
    assert_eq!(r.income_total, 750000);
    assert_eq!(r.payments.len(), 1);
    assert_eq!(r.saldo_held, 750000);
    assert!(
        r.income_by_method
            .iter()
            .all(|(m, v)| *m != Method::Qris || *v == 0)
    );
    let csv = reports::month_csv(&r);
    assert!(!csv.contains("qris"), "{csv}");
    let flow = reports::cash_flow(&mut conn, p("2026-12"), p("2026-12"))
        .await
        .unwrap();
    assert_eq!(flow[0].1.income, r.income_total);
}

#[tokio::test]
async fn csv_neutralizes_spreadsheet_formulas() {
    let (_app, pool) = common::test_app().await;
    spend(
        &pool,
        "2026-12-07",
        "Listrik",
        300000,
        "=HYPERLINK(\"http://x\")",
    )
    .await;
    spend(&pool, "2026-12-08", "Air", 1000, "+62 tagihan").await;
    spend(&pool, "2026-12-09", "Air", 1000, "-diskon").await;
    spend(&pool, "2026-12-10", "Air", 1000, "@SUM(A1)").await;
    let mut conn = pool.acquire().await.unwrap();
    let r = reports::month_report(&mut conn, p("2026-12"))
        .await
        .unwrap();
    let csv = reports::month_csv(&r);
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(
        lines[1],
        "2026-12-07,pengeluaran,,Listrik,300000,\"'=HYPERLINK(\"\"http://x\"\")\""
    );
    assert_eq!(lines[2], "2026-12-08,pengeluaran,,Air,1000,'+62 tagihan");
    assert_eq!(lines[3], "2026-12-09,pengeluaran,,Air,1000,'-diskon");
    assert_eq!(lines[4], "2026-12-10,pengeluaran,,Air,1000,'@SUM(A1)");
}
