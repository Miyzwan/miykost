mod common;

use chrono::NaiveDate;
use miykost::error::AppError;
use miykost::rooms::{self, CheckIn, CheckOut, NewTenant};
use sqlx::SqliteConnection;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn nt(name: &str, check_in: NaiveDate) -> NewTenant {
    NewTenant {
        name: name.to_string(),
        phone: String::new(),
        emergency_contact: String::new(),
        check_in,
    }
}

async fn add(conn: &mut SqliteConnection, room: i64, name: &str, date: NaiveDate) -> CheckIn {
    rooms::check_in(conn, room, nt(name, date), date)
        .await
        .unwrap()
}

fn tid(c: &CheckIn) -> i64 {
    match c {
        CheckIn::FirstInRoom { tenant_id } | CheckIn::Joined { tenant_id } => *tenant_id,
    }
}

#[tokio::test]
async fn fourth_tenant_rejected() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let room = rooms::create_room(&mut conn, "1", "").await.unwrap();
    let day = d(2026, 12, 1);
    for n in ["A", "B", "C"] {
        add(&mut conn, room, n, day).await;
    }
    let err = rooms::check_in(&mut conn, room, nt("D", day), day)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::BadRequest(m) if m == "Kamar sudah berisi 3 orang"));
}

#[tokio::test]
async fn first_tenant_is_payer() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let room = rooms::create_room(&mut conn, "1", "").await.unwrap();
    let day = d(2026, 12, 1);
    let a = add(&mut conn, room, "A", day).await;
    assert!(matches!(a, CheckIn::FirstInRoom { .. }));
    let b = add(&mut conn, room, "B", day).await;
    assert!(matches!(b, CheckIn::Joined { .. }));
    let occ = rooms::current_occupants(&mut conn, room, day)
        .await
        .unwrap();
    let pa = occ.iter().find(|t| t.id == tid(&a)).unwrap();
    let pb = occ.iter().find(|t| t.id == tid(&b)).unwrap();
    assert!(pa.is_payer);
    assert!(!pb.is_payer);
    assert_eq!(
        rooms::payer(&mut conn, room, day)
            .await
            .unwrap()
            .unwrap()
            .id,
        tid(&a)
    );
}

#[tokio::test]
async fn payer_checkout_requires_new_payer() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let room = rooms::create_room(&mut conn, "1", "").await.unwrap();
    let day = d(2026, 12, 1);
    let a = tid(&add(&mut conn, room, "A", day).await);
    let b = tid(&add(&mut conn, room, "B", day).await);
    let out = d(2026, 12, 5);
    let err = rooms::check_out(&mut conn, a, out, None, out)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::BadRequest(m) if m == "Pilih penanggung jawab baru"));
    let r = rooms::check_out(&mut conn, a, out, Some(b), out)
        .await
        .unwrap();
    assert!(matches!(r, CheckOut::OthersRemain));
    let p = rooms::payer(&mut conn, room, out).await.unwrap().unwrap();
    assert_eq!(p.id, b);
}

#[tokio::test]
async fn last_checkout_empties_room() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let room = rooms::create_room(&mut conn, "1", "").await.unwrap();
    let a = tid(&add(&mut conn, room, "A", d(2026, 12, 1)).await);
    let out = d(2026, 12, 5);
    let r = rooms::check_out(&mut conn, a, out, None, out)
        .await
        .unwrap();
    assert!(matches!(r, CheckOut::RoomNowEmpty));
    assert!(
        rooms::occupants_on(&mut conn, room, out)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(rooms::past_tenants(&mut conn).await.unwrap().len(), 1);
    // a new tenant afterwards becomes the payer again
    let c = add(&mut conn, room, "C", d(2026, 12, 6)).await;
    assert!(matches!(c, CheckIn::FirstInRoom { .. }));
}

#[tokio::test]
async fn occupants_on_boundaries() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let room = rooms::create_room(&mut conn, "1", "").await.unwrap();
    add(&mut conn, room, "A", d(2026, 11, 1)).await;
    let b = tid(&add(&mut conn, room, "B", d(2026, 11, 1)).await);
    let day = d(2026, 12, 1);
    rooms::check_out(&mut conn, b, day, None, day)
        .await
        .unwrap();
    add(&mut conn, room, "C", day).await;
    let occ = rooms::occupants_on(&mut conn, room, day).await.unwrap();
    let mut names: Vec<_> = occ.iter().map(|t| t.name.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["A", "C"]);
    let before = rooms::occupants_on(&mut conn, room, d(2026, 11, 30))
        .await
        .unwrap();
    assert_eq!(before.len(), 2);
}

#[tokio::test]
async fn list_rooms_natural_order() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    for n in ["10", "2", "1"] {
        rooms::create_room(&mut conn, n, "").await.unwrap();
    }
    let names: Vec<String> = rooms::list_rooms(&mut conn)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(names, vec!["1", "2", "10"]);
}

#[tokio::test]
async fn duplicate_room_and_deactivate_occupied() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let room = rooms::create_room(&mut conn, "1", "").await.unwrap();
    let err = rooms::create_room(&mut conn, "1", "").await.unwrap_err();
    assert!(matches!(err, AppError::BadRequest(m) if m == "Nama kamar sudah dipakai"));
    add(&mut conn, room, "A", d(2026, 12, 1)).await;
    let err = rooms::update_room(&mut conn, room, "1", "", false)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::BadRequest(_)));
}

#[tokio::test]
async fn future_checkin_rejected() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let room = rooms::create_room(&mut conn, "1", "").await.unwrap();
    let err = rooms::check_in(&mut conn, room, nt("A", d(2026, 12, 5)), d(2026, 12, 1))
        .await
        .unwrap_err();
    assert!(
        matches!(err, AppError::BadRequest(m) if m == "Tanggal masuk tidak boleh setelah hari ini")
    );
}

#[tokio::test]
async fn future_checkout_rejected() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let room = rooms::create_room(&mut conn, "1", "").await.unwrap();
    let a = tid(&add(&mut conn, room, "A", d(2026, 12, 1)).await);
    let err = rooms::check_out(&mut conn, a, d(2026, 12, 5), None, d(2026, 12, 2))
        .await
        .unwrap_err();
    assert!(
        matches!(err, AppError::BadRequest(m) if m == "Tanggal keluar tidak boleh setelah hari ini")
    );
}

#[tokio::test]
async fn backdated_checkin_respects_current_capacity() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let room = rooms::create_room(&mut conn, "1", "").await.unwrap();
    for n in ["A", "B", "C"] {
        add(&mut conn, room, n, d(2026, 12, 10)).await;
    }
    let err = rooms::check_in(&mut conn, room, nt("D", d(2026, 12, 1)), d(2026, 12, 14))
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::BadRequest(m) if m == "Kamar sudah berisi 3 orang"));
}
