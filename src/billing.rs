use std::time::Duration;

use chrono::NaiveDate;
use sqlx::{SqliteConnection, SqlitePool};

use crate::error::AppResult;
use crate::ledger;
use crate::period::{Period, today_wib};
use crate::rooms::{self, MAX_OCCUPANTS};
use crate::settings;

/// Creates any missing bills from `start_period` through the period of `today`.
///
/// For each active room, the occupant count on the first day of each period
/// decides the price; rooms empty on that day are skipped. Existing bills
/// (including voided ones) are never recreated, so this is idempotent.
/// Returns the number of bills created.
///
/// Not transactional by itself: the caller should pass a connection inside a
/// transaction (as `spawn_scheduler` does) and commit afterwards.
pub async fn ensure_bills(conn: &mut SqliteConnection, today: NaiveDate) -> AppResult<usize> {
    let settings = settings::load(conn).await?;
    let Some(start) = settings.start_period else {
        return Ok(0);
    };
    let last = Period::of(today);
    let rooms = rooms::list_rooms(conn).await?;
    let mut created = 0;
    let mut period = start;
    while period <= last {
        for room in rooms.iter().filter(|r| r.active) {
            let found = rooms::occupants_on(conn, room.id, period.first_day())
                .await?
                .len();
            // Clamp: backdated historical overlaps could exceed the maximum.
            let n = found.min(MAX_OCCUPANTS) as u32;
            if n == 0 {
                continue;
            }
            let Some(price) = settings.price_for(n) else {
                continue;
            };
            let due = period.day(settings.due_day);
            if ledger::create_bill(conn, room.id, period, price, n, due)
                .await?
                .is_some()
            {
                created += 1;
            }
        }
        period = period.next();
    }
    Ok(created)
}

async fn run_once(pool: &SqlitePool) -> AppResult<usize> {
    let mut tx = pool.begin().await?;
    let n = ensure_bills(&mut tx, today_wib()).await?;
    tx.commit().await?;
    Ok(n)
}

/// Runs `ensure_bills` at startup and every 15 minutes. Errors are logged.
pub fn spawn_scheduler(pool: SqlitePool) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15 * 60));
        loop {
            interval.tick().await;
            match run_once(&pool).await {
                Ok(0) => {}
                Ok(n) => tracing::info!("generated {n} bills"),
                Err(e) => tracing::error!("bill generation failed: {e:?}"),
            }
        }
    });
}
