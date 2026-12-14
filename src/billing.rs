use std::time::Duration;

use chrono::NaiveDate;
use sqlx::{SqliteConnection, SqlitePool};

use crate::error::AppResult;
use crate::ledger;
use crate::money::Rupiah;
use crate::period::{Period, today_wib};
use crate::rooms::{self, MAX_OCCUPANTS};
use crate::settings;

/// A bill the generator would create.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedBill {
    pub room_id: i64,
    pub period: Period,
    pub amount: Rupiah,
    pub occupants: u32,
    pub due_date: NaiveDate,
}

/// Bills missing from `start` through the period of `today`, without
/// creating anything.
///
/// For each active room, the occupant count decides the price: on the first
/// day of each period, except for the start period itself, where it is
/// counted on `min(today, last day of that period)` so tenants entered at
/// setup who moved in mid-month are billed too. Rooms empty on that day are
/// skipped; periods that already have a bill (including a voided one) are
/// skipped.
pub async fn plan_bills(
    conn: &mut SqliteConnection,
    start: Period,
    today: NaiveDate,
) -> AppResult<Vec<PlannedBill>> {
    let settings = settings::load(conn).await?;
    let last = Period::of(today);
    let rooms = rooms::list_rooms(conn).await?;
    let mut out = Vec::new();
    let mut period = start;
    while period <= last {
        let count_on = if period == start {
            today.min(period.last_day())
        } else {
            period.first_day()
        };
        for room in rooms.iter().filter(|r| r.active) {
            if ledger::bill_for_period(conn, room.id, period)
                .await?
                .is_some()
            {
                continue;
            }
            let found = rooms::occupants_on(conn, room.id, count_on).await?.len();
            // Clamp: backdated historical overlaps could exceed the maximum.
            let n = found.min(MAX_OCCUPANTS) as u32;
            if n == 0 {
                continue;
            }
            let Some(price) = settings.price_for(n) else {
                continue;
            };
            out.push(PlannedBill {
                room_id: room.id,
                period,
                amount: price,
                occupants: n,
                due_date: period.day(settings.due_day),
            });
        }
        period = period.next();
    }
    Ok(out)
}

/// Creates any missing bills from `start_period` through the period of
/// `today` (see [`plan_bills`]). Existing bills (including voided ones) are
/// never recreated, so this is idempotent. Returns the number of bills
/// created.
///
/// Not transactional by itself: the caller should pass a connection inside a
/// write transaction (`BEGIN IMMEDIATE`) and commit afterwards.
pub async fn ensure_bills(conn: &mut SqliteConnection, today: NaiveDate) -> AppResult<usize> {
    let Some(start) = settings::load(conn).await?.start_period else {
        return Ok(0);
    };
    let mut created = 0;
    for b in plan_bills(conn, start, today).await? {
        if ledger::create_bill(conn, b.room_id, b.period, b.amount, b.occupants, b.due_date)
            .await?
            .is_some()
        {
            created += 1;
        }
    }
    Ok(created)
}

async fn run_once(pool: &SqlitePool) -> AppResult<usize> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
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
