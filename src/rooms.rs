use std::cmp::Ordering;

use chrono::NaiveDate;
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::error::{AppError, AppResult};

pub const MAX_OCCUPANTS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Room {
    pub id: i64,
    pub name: String,
    pub note: String,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tenant {
    pub id: i64,
    pub room_id: i64,
    pub name: String,
    pub phone: String,
    pub emergency_contact: String,
    pub check_in: NaiveDate,
    pub check_out: Option<NaiveDate>,
    pub is_payer: bool,
}

#[derive(Clone, Debug)]
pub struct NewTenant {
    pub name: String,
    pub phone: String,
    pub emergency_contact: String,
    pub check_in: NaiveDate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckIn {
    FirstInRoom { tenant_id: i64 },
    Joined { tenant_id: i64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckOut {
    OthersRemain,
    RoomNowEmpty,
}

macro_rules! tenant_select {
    ($tail:literal) => {
        concat!(
            "SELECT id, room_id, name, phone, emergency_contact, check_in, check_out, is_payer FROM tenants ",
            $tail
        )
    };
}

fn parse_date(s: &str) -> AppResult<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|e| AppError::Internal(anyhow::anyhow!("bad date {s:?} in db: {e}")))
}

fn tenant_from_row(row: &SqliteRow) -> AppResult<Tenant> {
    let check_out: Option<String> = row.try_get("check_out")?;
    Ok(Tenant {
        id: row.try_get("id")?,
        room_id: row.try_get("room_id")?,
        name: row.try_get("name")?,
        phone: row.try_get("phone")?,
        emergency_contact: row.try_get("emergency_contact")?,
        check_in: parse_date(&row.try_get::<String, _>("check_in")?)?,
        check_out: check_out.as_deref().map(parse_date).transpose()?,
        is_payer: row.try_get::<i64, _>("is_payer")? != 0,
    })
}

fn room_from_row(row: &SqliteRow) -> AppResult<Room> {
    Ok(Room {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        note: row.try_get("note")?,
        active: row.try_get::<i64, _>("active")? != 0,
    })
}

fn ymd(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// Splits a name into alternating digit / non-digit chunks.
fn chunks(s: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut cur: Option<bool> = None;
    for (i, c) in s.char_indices() {
        let is_digit = c.is_ascii_digit();
        match cur {
            Some(k) if k == is_digit => {}
            Some(k) => {
                out.push((k, &s[start..i]));
                start = i;
                cur = Some(is_digit);
            }
            None => cur = Some(is_digit),
        }
    }
    if let Some(k) = cur {
        out.push((k, &s[start..]));
    }
    out
}

fn cmp_numeric(a: &str, b: &str) -> Ordering {
    let a = a.trim_start_matches('0');
    let b = b.trim_start_matches('0');
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (ca, cb) = (chunks(a), chunks(b));
    for (x, y) in ca.iter().zip(cb.iter()) {
        let ord = match (x.0, y.0) {
            (true, true) => cmp_numeric(x.1, y.1),
            (false, false) => x.1.to_lowercase().cmp(&y.1.to_lowercase()),
            // digits sort before letters
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    ca.len().cmp(&cb.len()).then_with(|| a.cmp(b))
}

async fn name_taken(conn: &mut SqliteConnection, name: &str, except_id: i64) -> AppResult<bool> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM rooms WHERE name = ?1 AND id != ?2")
        .bind(name)
        .bind(except_id)
        .fetch_one(conn)
        .await?;
    Ok(n > 0)
}

pub async fn create_room(conn: &mut SqliteConnection, name: &str, note: &str) -> AppResult<i64> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("Nama kamar wajib diisi".into()));
    }
    if name_taken(conn, name, 0).await? {
        return Err(AppError::BadRequest("Nama kamar sudah dipakai".into()));
    }
    let res = sqlx::query("INSERT INTO rooms (name, note) VALUES (?1, ?2)")
        .bind(name)
        .bind(note.trim())
        .execute(conn)
        .await?;
    Ok(res.last_insert_rowid())
}

pub async fn get_room(conn: &mut SqliteConnection, id: i64) -> AppResult<Room> {
    let row = sqlx::query("SELECT id, name, note, active FROM rooms WHERE id = ?1")
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or(AppError::NotFound)?;
    room_from_row(&row)
}

pub async fn update_room(
    conn: &mut SqliteConnection,
    id: i64,
    name: &str,
    note: &str,
    active: bool,
) -> AppResult<()> {
    get_room(conn, id).await?;
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("Nama kamar wajib diisi".into()));
    }
    if name_taken(conn, name, id).await? {
        return Err(AppError::BadRequest("Nama kamar sudah dipakai".into()));
    }
    if !active {
        let occupied: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM tenants WHERE room_id = ?1 AND check_out IS NULL",
        )
        .bind(id)
        .fetch_one(&mut *conn)
        .await?;
        if occupied > 0 {
            return Err(AppError::BadRequest(
                "Kamar masih berisi penghuni, tidak bisa dinonaktifkan".into(),
            ));
        }
    }
    sqlx::query("UPDATE rooms SET name = ?1, note = ?2, active = ?3 WHERE id = ?4")
        .bind(name)
        .bind(note.trim())
        .bind(active as i64)
        .bind(id)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn list_rooms(conn: &mut SqliteConnection) -> AppResult<Vec<Room>> {
    let rows = sqlx::query("SELECT id, name, note, active FROM rooms")
        .fetch_all(conn)
        .await?;
    let mut rooms = rows
        .iter()
        .map(room_from_row)
        .collect::<AppResult<Vec<_>>>()?;
    rooms.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    Ok(rooms)
}

pub async fn get_tenant(conn: &mut SqliteConnection, id: i64) -> AppResult<Tenant> {
    let row = sqlx::query(tenant_select!("WHERE id = ?1"))
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or(AppError::NotFound)?;
    tenant_from_row(&row)
}

pub async fn occupants_on(
    conn: &mut SqliteConnection,
    room_id: i64,
    date: NaiveDate,
) -> AppResult<Vec<Tenant>> {
    let rows = sqlx::query(tenant_select!("WHERE room_id = ?1 AND check_in <= ?2 AND (check_out IS NULL OR check_out > ?2) ORDER BY check_in, id"))
    .bind(room_id)
    .bind(ymd(date))
    .fetch_all(conn)
    .await?;
    rows.iter().map(tenant_from_row).collect()
}

pub async fn current_occupants(
    conn: &mut SqliteConnection,
    room_id: i64,
    today: NaiveDate,
) -> AppResult<Vec<Tenant>> {
    occupants_on(conn, room_id, today).await
}

pub async fn payer(
    conn: &mut SqliteConnection,
    room_id: i64,
    today: NaiveDate,
) -> AppResult<Option<Tenant>> {
    Ok(occupants_on(conn, room_id, today)
        .await?
        .into_iter()
        .find(|t| t.is_payer))
}

/// Multi-statement: callers must wrap this in a transaction.
pub async fn check_in(
    conn: &mut SqliteConnection,
    room_id: i64,
    new: NewTenant,
    today: NaiveDate,
) -> AppResult<CheckIn> {
    let room = get_room(conn, room_id).await?;
    if !room.active {
        return Err(AppError::BadRequest("Kamar tidak aktif".into()));
    }
    let name = new.name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("Nama penghuni wajib diisi".into()));
    }
    if new.check_in > today {
        return Err(AppError::BadRequest(
            "Tanggal masuk tidak boleh setelah hari ini".into(),
        ));
    }
    let active: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM tenants WHERE room_id = ?1 AND check_out IS NULL")
            .bind(room_id)
            .fetch_one(&mut *conn)
            .await?;
    if active as usize >= MAX_OCCUPANTS
        || occupants_on(conn, room_id, new.check_in).await?.len() >= MAX_OCCUPANTS
    {
        return Err(AppError::BadRequest("Kamar sudah berisi 3 orang".into()));
    }
    let first = active == 0;
    let res = sqlx::query(
        "INSERT INTO tenants (room_id, name, phone, emergency_contact, check_in, is_payer)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )
    .bind(room_id)
    .bind(name)
    .bind(new.phone.trim())
    .bind(new.emergency_contact.trim())
    .bind(ymd(new.check_in))
    .bind(first as i64)
    .execute(conn)
    .await?;
    let tenant_id = res.last_insert_rowid();
    Ok(if first {
        CheckIn::FirstInRoom { tenant_id }
    } else {
        CheckIn::Joined { tenant_id }
    })
}

pub async fn update_tenant(
    conn: &mut SqliteConnection,
    id: i64,
    name: &str,
    phone: &str,
    emergency_contact: &str,
) -> AppResult<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("Nama penghuni wajib diisi".into()));
    }
    let res = sqlx::query(
        "UPDATE tenants SET name = ?1, phone = ?2, emergency_contact = ?3 WHERE id = ?4",
    )
    .bind(name)
    .bind(phone.trim())
    .bind(emergency_contact.trim())
    .bind(id)
    .execute(conn)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(())
}

/// Multi-statement: callers must wrap this in a transaction.
pub async fn set_payer(conn: &mut SqliteConnection, room_id: i64, tenant_id: i64) -> AppResult<()> {
    let t = get_tenant(conn, tenant_id).await?;
    if t.room_id != room_id {
        return Err(AppError::NotFound);
    }
    if t.check_out.is_some() {
        return Err(AppError::BadRequest("Penghuni sudah keluar".into()));
    }
    sqlx::query("UPDATE tenants SET is_payer = 0 WHERE room_id = ?1")
        .bind(room_id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("UPDATE tenants SET is_payer = 1 WHERE id = ?1")
        .bind(tenant_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Multi-statement: callers must wrap this in a transaction.
pub async fn check_out(
    conn: &mut SqliteConnection,
    tenant_id: i64,
    date: NaiveDate,
    new_payer: Option<i64>,
    today: NaiveDate,
) -> AppResult<CheckOut> {
    let t = get_tenant(conn, tenant_id).await?;
    if date > today {
        return Err(AppError::BadRequest(
            "Tanggal keluar tidak boleh setelah hari ini".into(),
        ));
    }
    if t.check_out.is_some() {
        return Err(AppError::BadRequest("Penghuni sudah keluar".into()));
    }
    if date < t.check_in {
        return Err(AppError::BadRequest(
            "Tanggal keluar tidak boleh sebelum tanggal masuk".into(),
        ));
    }
    let rows = sqlx::query(tenant_select!(
        "WHERE room_id = ?1 AND check_out IS NULL AND id != ?2"
    ))
    .bind(t.room_id)
    .bind(tenant_id)
    .fetch_all(&mut *conn)
    .await?;
    let others = rows
        .iter()
        .map(tenant_from_row)
        .collect::<AppResult<Vec<_>>>()?;

    let chosen = if t.is_payer && !others.is_empty() {
        match new_payer {
            Some(id) if others.iter().any(|o| o.id == id) => Some(id),
            _ => return Err(AppError::BadRequest("Pilih penanggung jawab baru".into())),
        }
    } else {
        None
    };

    sqlx::query("UPDATE tenants SET check_out = ?1, is_payer = 0 WHERE id = ?2")
        .bind(ymd(date))
        .bind(tenant_id)
        .execute(&mut *conn)
        .await?;
    if let Some(id) = chosen {
        set_payer(conn, t.room_id, id).await?;
    }
    Ok(if others.is_empty() {
        CheckOut::RoomNowEmpty
    } else {
        CheckOut::OthersRemain
    })
}

pub async fn past_tenants(conn: &mut SqliteConnection) -> AppResult<Vec<Tenant>> {
    let rows = sqlx::query(tenant_select!(
        "WHERE check_out IS NOT NULL ORDER BY check_out DESC, id DESC"
    ))
    .fetch_all(conn)
    .await?;
    rows.iter().map(tenant_from_row).collect()
}

#[cfg(test)]
mod tests {
    use super::natural_cmp;

    #[test]
    fn natural_order() {
        let mut v = vec!["A1", "10A", "10", "2", "1"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["1", "2", "10", "10A", "A1"]);
    }
}
