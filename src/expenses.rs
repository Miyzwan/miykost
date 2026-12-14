//! Owner-entered expenses and their categories. Not part of the ledger:
//! expenses are hard-deleted.

use chrono::NaiveDate;
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::error::{AppError, AppResult};
use crate::money::Rupiah;
use crate::period::Period;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expense {
    pub id: i64,
    pub spent_on: NaiveDate,
    pub category_id: i64,
    pub category: String,
    pub amount: Rupiah,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Category {
    pub id: i64,
    pub name: String,
    pub active: bool,
}

pub fn totals_by_category(expenses: &[Expense]) -> Vec<(String, Rupiah)> {
    let mut totals = std::collections::BTreeMap::new();
    for expense in expenses {
        *totals.entry(expense.category.as_str()).or_insert(0) += expense.amount;
    }
    let mut totals: Vec<_> = totals
        .into_iter()
        .map(|(name, amount)| (name.to_string(), amount))
        .collect();
    totals.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    totals
}

macro_rules! expense_select {
    ($tail:literal) => {
        concat!(
            "SELECT e.id, e.spent_on, e.category_id, c.name AS category, e.amount, e.note
             FROM expenses e JOIN expense_categories c ON c.id = e.category_id ",
            $tail
        )
    };
}

fn from_row(row: &SqliteRow) -> AppResult<Expense> {
    let spent_on: String = row.try_get("spent_on")?;
    Ok(Expense {
        id: row.try_get("id")?,
        spent_on: NaiveDate::parse_from_str(&spent_on, "%Y-%m-%d")
            .map_err(|e| AppError::Internal(anyhow::anyhow!("bad spent_on {spent_on:?}: {e}")))?,
        category_id: row.try_get("category_id")?,
        category: row.try_get("category")?,
        amount: row.try_get("amount")?,
        note: row.try_get("note")?,
    })
}

fn check(amount: Rupiah) -> AppResult<()> {
    if amount <= 0 {
        return Err(AppError::BadRequest("Jumlah tidak valid".into()));
    }
    Ok(())
}

async fn check_category(conn: &mut SqliteConnection, category_id: i64) -> AppResult<()> {
    let found: Option<i64> = sqlx::query_scalar("SELECT id FROM expense_categories WHERE id = ?1")
        .bind(category_id)
        .fetch_optional(conn)
        .await?;
    found
        .map(|_| ())
        .ok_or_else(|| AppError::BadRequest("Kategori tidak valid".into()))
}

pub async fn create(
    conn: &mut SqliteConnection,
    spent_on: NaiveDate,
    category_id: i64,
    amount: Rupiah,
    note: &str,
) -> AppResult<i64> {
    check(amount)?;
    check_category(conn, category_id).await?;
    let res = sqlx::query(
        "INSERT INTO expenses (spent_on, category_id, amount, note) VALUES (?1, ?2, ?3, ?4)",
    )
    .bind(spent_on.format("%Y-%m-%d").to_string())
    .bind(category_id)
    .bind(amount)
    .bind(note.trim())
    .execute(conn)
    .await?;
    Ok(res.last_insert_rowid())
}

pub async fn get(conn: &mut SqliteConnection, id: i64) -> AppResult<Expense> {
    let row = sqlx::query(expense_select!("WHERE e.id = ?1"))
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or(AppError::NotFound)?;
    from_row(&row)
}

pub async fn update(
    conn: &mut SqliteConnection,
    id: i64,
    spent_on: NaiveDate,
    category_id: i64,
    amount: Rupiah,
    note: &str,
) -> AppResult<()> {
    check(amount)?;
    check_category(conn, category_id).await?;
    let res = sqlx::query(
        "UPDATE expenses SET spent_on = ?2, category_id = ?3, amount = ?4, note = ?5 WHERE id = ?1",
    )
    .bind(id)
    .bind(spent_on.format("%Y-%m-%d").to_string())
    .bind(category_id)
    .bind(amount)
    .bind(note.trim())
    .execute(conn)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(())
}

pub async fn delete(conn: &mut SqliteConnection, id: i64) -> AppResult<()> {
    let res = sqlx::query("DELETE FROM expenses WHERE id = ?1")
        .bind(id)
        .execute(conn)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(())
}

/// Expenses whose `spent_on` falls in `period`, oldest first.
pub async fn list_month(conn: &mut SqliteConnection, period: Period) -> AppResult<Vec<Expense>> {
    let rows = sqlx::query(expense_select!(
        "WHERE e.spent_on LIKE ?1 ORDER BY e.spent_on, e.id"
    ))
    .bind(format!("{period}-%"))
    .fetch_all(conn)
    .await?;
    rows.iter().map(from_row).collect()
}

pub async fn categories(
    conn: &mut SqliteConnection,
    include_inactive: bool,
) -> AppResult<Vec<Category>> {
    let rows = sqlx::query("SELECT id, name, active FROM expense_categories ORDER BY id")
        .fetch_all(conn)
        .await?;
    rows.iter()
        .map(|r| {
            Ok(Category {
                id: r.try_get("id")?,
                name: r.try_get("name")?,
                active: r.try_get::<i64, _>("active")? != 0,
            })
        })
        .filter(|c: &AppResult<Category>| include_inactive || c.as_ref().map_or(true, |c| c.active))
        .collect()
}

pub async fn add_category(conn: &mut SqliteConnection, name: &str) -> AppResult<i64> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("Nama kategori kosong".into()));
    }
    let res = sqlx::query("INSERT INTO expense_categories (name) VALUES (?1)")
        .bind(name)
        .execute(conn)
        .await
        .map_err(|e| {
            if e.as_database_error()
                .is_some_and(|d| d.is_unique_violation())
            {
                AppError::BadRequest("Kategori sudah ada".into())
            } else {
                e.into()
            }
        })?;
    Ok(res.last_insert_rowid())
}

pub async fn set_category_active(
    conn: &mut SqliteConnection,
    id: i64,
    active: bool,
) -> AppResult<()> {
    let res = sqlx::query("UPDATE expense_categories SET active = ?2 WHERE id = ?1")
        .bind(id)
        .bind(active)
        .execute(conn)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(())
}
