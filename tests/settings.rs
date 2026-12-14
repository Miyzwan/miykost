mod common;

use miykost::error::AppError;
use miykost::period::Period;
use miykost::settings::{self, Settings};

#[tokio::test]
async fn defaults_load() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let s = settings::load(&mut conn).await.unwrap();
    assert_eq!((s.price_1, s.price_2, s.price_3), (750000, 800000, 900000));
    assert_eq!(s.due_day, 10);
    assert_eq!(s.start_period, None);
    assert_eq!(s.kost_name, "MiyKost");
}

#[tokio::test]
async fn price_for_occupants() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let s = settings::load(&mut conn).await.unwrap();
    assert_eq!(s.price_for(1), Some(750000));
    assert_eq!(s.price_for(2), Some(800000));
    assert_eq!(s.price_for(3), Some(900000));
    assert_eq!(s.price_for(0), None);
    assert_eq!(s.price_for(4), None);
}

#[tokio::test]
async fn save_rejects_invalid() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let base = settings::load(&mut conn).await.unwrap();
    let bad: Vec<Settings> = vec![
        Settings {
            due_day: 31,
            ..base.clone()
        },
        Settings {
            due_day: 0,
            ..base.clone()
        },
        Settings {
            price_2: 0,
            ..base.clone()
        },
        Settings {
            price_3: -5,
            ..base.clone()
        },
        Settings {
            kost_name: "  ".into(),
            ..base.clone()
        },
        Settings {
            wa_template: "".into(),
            ..base.clone()
        },
    ];
    for s in bad {
        assert!(matches!(
            settings::save(&mut conn, &s).await,
            Err(AppError::BadRequest(_))
        ));
    }
}

#[tokio::test]
async fn save_then_load_roundtrip() {
    let (_app, pool) = common::test_app().await;
    let mut conn = pool.acquire().await.unwrap();
    let mut s = settings::load(&mut conn).await.unwrap();
    s.price_1 = 700000;
    s.start_period = Period::parse("2026-12");
    settings::save(&mut conn, &s).await.unwrap();
    let l = settings::load(&mut conn).await.unwrap();
    assert_eq!(l.price_1, 700000);
    assert_eq!(l.start_period, Period::parse("2026-12"));
}
