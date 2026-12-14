use sqlx::{Row, SqliteConnection};

use crate::error::{AppError, AppResult};
use crate::money::Rupiah;
use crate::period::Period;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub kost_name: String,
    pub price_1: Rupiah,
    pub price_2: Rupiah,
    pub price_3: Rupiah,
    pub due_day: u32,
    pub wa_template: String,
    pub start_period: Option<Period>,
}

impl Settings {
    /// Monthly price for the given number of occupants (1..=3).
    pub fn price_for(&self, occupants: u32) -> Option<Rupiah> {
        match occupants {
            1 => Some(self.price_1),
            2 => Some(self.price_2),
            3 => Some(self.price_3),
            _ => None,
        }
    }
}

pub async fn load(conn: &mut SqliteConnection) -> AppResult<Settings> {
    let row = sqlx::query(
        "SELECT kost_name, price_1, price_2, price_3, due_day, wa_template, start_period \
         FROM settings WHERE id = 1",
    )
    .fetch_one(&mut *conn)
    .await?;
    let start: Option<String> = row.try_get("start_period")?;
    let due_day: i64 = row.try_get("due_day")?;
    Ok(Settings {
        kost_name: row.try_get("kost_name")?,
        price_1: row.try_get("price_1")?,
        price_2: row.try_get("price_2")?,
        price_3: row.try_get("price_3")?,
        due_day: due_day as u32,
        wa_template: row.try_get("wa_template")?,
        start_period: start.as_deref().and_then(Period::parse),
    })
}

fn bad(msg: &str) -> AppError {
    AppError::BadRequest(msg.to_string())
}

pub async fn save(conn: &mut SqliteConnection, s: &Settings) -> AppResult<()> {
    if s.kost_name.trim().is_empty() {
        return Err(bad("Nama kost wajib diisi"));
    }
    if s.price_1 <= 0 || s.price_2 <= 0 || s.price_3 <= 0 {
        return Err(bad("Harga harus lebih dari 0"));
    }
    if !(1..=28).contains(&s.due_day) {
        return Err(bad("Tanggal batas bayar harus 1–28"));
    }
    if s.wa_template.trim().is_empty() {
        return Err(bad("Template WhatsApp wajib diisi"));
    }
    sqlx::query(
        "UPDATE settings SET kost_name = ?, price_1 = ?, price_2 = ?, price_3 = ?, \
         due_day = ?, wa_template = ?, start_period = ? WHERE id = 1",
    )
    .bind(s.kost_name.trim())
    .bind(s.price_1)
    .bind(s.price_2)
    .bind(s.price_3)
    .bind(s.due_day as i64)
    .bind(&s.wa_template)
    .bind(s.start_period.map(|p| p.to_string()))
    .execute(&mut *conn)
    .await?;
    Ok(())
}
