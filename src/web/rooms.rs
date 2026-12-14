use super::home::is_busy;
use super::{AppState, render};
use crate::error::{AppError, AppResult};
use crate::ledger::{self, SettleKind};
use crate::money::{Rupiah, format_rupiah, parse_rupiah};
use crate::period::{Period, format_date_id, today_wib};
use crate::rooms::{self, CheckIn, CheckOut, NewTenant};
use crate::settings;
use askama::Template;
use axum::{
    Form,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use chrono::NaiveDate;
use serde::Deserialize;
use sqlx::{Sqlite, SqliteConnection, SqlitePool, Transaction};

/// Open a write transaction; a busy database becomes a retryable message.
pub(super) async fn begin_write(pool: &SqlitePool) -> AppResult<Transaction<'static, Sqlite>> {
    match pool.begin_with("BEGIN IMMEDIATE").await {
        Ok(tx) => Ok(tx),
        Err(e) if is_busy(&e) => Err(AppError::BadRequest(
            "Sistem sedang sibuk, coba lagi".into(),
        )),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn parse_date(s: &str, default: NaiveDate) -> AppResult<NaiveDate> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(default);
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|_| AppError::BadRequest("Tanggal tidak valid".into()))
}

pub(super) fn ymd(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

pub(super) fn redirect_room(room_id: i64) -> Response {
    Redirect::to(&format!("/rooms/{room_id}")).into_response()
}

/// Validation message and the form's status; other errors propagate.
pub(super) fn bad_request(e: AppError) -> AppResult<String> {
    match e {
        AppError::BadRequest(msg) => Ok(msg),
        other => Err(other),
    }
}

// ---------------------------------------------------------------- list

struct RoomListRow {
    id: i64,
    name: String,
    occupants: usize,
    payer: String,
    balance: String,
    active: bool,
    state: &'static str,
    badge: &'static str,
}

#[derive(Template)]
#[template(path = "rooms.html")]
struct RoomsTemplate {
    rows: Vec<RoomListRow>,
    error: Option<String>,
    name: String,
    note: String,
    query: String,
    view: &'static str,
    occupied: usize,
    vacant: usize,
    inactive: usize,
}

#[derive(Deserialize, Default)]
pub struct RoomFilters {
    q: Option<String>,
    view: Option<String>,
}

async fn rooms_page(
    conn: &mut SqliteConnection,
    error: Option<String>,
    name: String,
    note: String,
    filters: RoomFilters,
) -> AppResult<RoomsTemplate> {
    let today = today_wib();
    let query = filters.q.unwrap_or_default().trim().to_string();
    let needle = query.to_lowercase();
    let view = match filters.view.as_deref() {
        Some("terisi") => "terisi",
        Some("kosong") => "kosong",
        Some("nonaktif") => "nonaktif",
        _ => "",
    };
    let mut rows = Vec::new();
    let (mut occupied, mut vacant, mut inactive) = (0, 0, 0);
    for room in rooms::list_rooms(conn).await? {
        let occ = rooms::current_occupants(conn, room.id, today).await?;
        let (key, state, badge) = if !room.active {
            inactive += 1;
            ("nonaktif", "Nonaktif", "badge-plain")
        } else if occ.is_empty() {
            vacant += 1;
            ("kosong", "Kosong", "badge-kosong")
        } else {
            occupied += 1;
            ("terisi", "Terisi", "badge-lunas")
        };
        if (!view.is_empty() && view != key)
            || (!room.name.to_lowercase().contains(&needle)
                && !occ
                    .iter()
                    .any(|tenant| tenant.name.to_lowercase().contains(&needle)))
        {
            continue;
        }
        rows.push(RoomListRow {
            id: room.id,
            name: room.name,
            occupants: occ.len(),
            payer: occ
                .iter()
                .find(|t| t.is_payer)
                .map(|t| t.name.clone())
                .unwrap_or_default(),
            balance: format_rupiah(ledger::balance(conn, room.id).await?),
            active: room.active,
            state,
            badge,
        });
    }
    Ok(RoomsTemplate {
        rows,
        error,
        name,
        note,
        query,
        view,
        occupied,
        vacant,
        inactive,
    })
}

pub async fn list(
    State(state): State<AppState>,
    Query(filters): Query<RoomFilters>,
) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let page = rooms_page(&mut conn, None, String::new(), String::new(), filters).await?;
    Ok(render(&page)?.into_response())
}

#[derive(Deserialize)]
pub struct CreateRoomForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    note: String,
}

async fn do_create_room(state: &AppState, form: &CreateRoomForm) -> AppResult<i64> {
    let mut tx = begin_write(&state.pool).await?;
    let id = rooms::create_room(&mut tx, &form.name, &form.note).await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn create(
    State(state): State<AppState>,
    Form(form): Form<CreateRoomForm>,
) -> AppResult<Response> {
    match do_create_room(&state, &form).await {
        Ok(id) => Ok(redirect_room(id)),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let page = rooms_page(
                &mut conn,
                Some(msg),
                form.name,
                form.note,
                RoomFilters::default(),
            )
            .await?;
            Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
        }
    }
}

// -------------------------------------------------------------- detail

struct OccupantView {
    id: i64,
    name: String,
    phone: String,
    check_in: String,
    is_payer: bool,
}

struct BillView {
    id: i64,
    period: String,
    amount: String,
    paid: String,
    due: String,
    status: &'static str,
    status_class: &'static str,
    voided: bool,
}

struct PaymentView {
    id: i64,
    date: String,
    amount: String,
    method: &'static str,
    voided: bool,
}

struct RoomView {
    id: i64,
    name: String,
    active: bool,
}

#[derive(Template)]
#[template(path = "room_detail.html")]
pub(super) struct RoomDetailTemplate {
    room: RoomView,
    error: Option<String>,
    balance: String,
    paid_through: Option<String>,
    can_check_in: bool,
    /// Room is empty and still owes money: offer to write it off.
    show_writeoff: bool,
    /// Room is empty and still holds saldo: offer refund / forfeit.
    show_settle: bool,
    outstanding: String,
    /// Any unpaid amount on the room's open bills (shown in red).
    has_outstanding: bool,
    occupants: Vec<OccupantView>,
    bills: Vec<BillView>,
    payments: Vec<PaymentView>,
    edit_name: String,
    edit_note: String,
    edit_active: bool,
}

pub(super) struct RoomEdit {
    name: String,
    note: String,
    active: bool,
}

pub(super) async fn detail_page(
    conn: &mut SqliteConnection,
    room_id: i64,
    error: Option<String>,
    edit: Option<RoomEdit>,
) -> AppResult<RoomDetailTemplate> {
    let today = today_wib();
    let room = rooms::get_room(conn, room_id).await?;
    let s = settings::load(conn).await?;
    let occ = rooms::current_occupants(conn, room_id, today).await?;
    let balance = ledger::balance(conn, room_id).await?;
    let outstanding = ledger::outstanding(conn, room_id).await?;
    let bills = ledger::room_bills(conn, room_id).await?;

    let paid_through = bills
        .iter()
        .find(|b| !b.voided)
        .zip(u32::try_from(occ.len()).ok().and_then(|n| s.price_for(n)))
        .and_then(|(last, price)| ledger::paid_through(balance, last.period, price))
        .filter(|_| !occ.is_empty())
        .map(|p| p.label());

    let bill_views = bills
        .iter()
        .map(|b| {
            let (status, status_class) = if b.voided {
                ("Batal", "")
            } else {
                let st = ledger::status(b.amount, b.paid, b.due_date, today);
                match (st.state, st.late) {
                    (ledger::PayState::Paid, _) => ("Lunas", "badge-lunas"),
                    (_, true) => ("TELAT", "badge-telat"),
                    (ledger::PayState::Partial, false) => ("Sebagian", "badge-sebagian"),
                    (_, false) => ("Belum", "badge-belum"),
                }
            };
            BillView {
                id: b.id,
                period: b.period.label(),
                amount: format_rupiah(b.amount),
                paid: format_rupiah(b.paid),
                due: format_date_id(b.due_date),
                status,
                status_class,
                voided: b.voided,
            }
        })
        .collect();
    let payments = ledger::room_payments(conn, room_id)
        .await?
        .iter()
        .map(|p| PaymentView {
            id: p.id,
            date: format_date_id(p.received_on),
            amount: format_rupiah(p.amount),
            method: p.method.label(),
            voided: p.voided,
        })
        .collect();

    let edit = edit.unwrap_or(RoomEdit {
        name: room.name.clone(),
        note: room.note.clone(),
        active: room.active,
    });
    Ok(RoomDetailTemplate {
        can_check_in: room.active && occ.len() < rooms::MAX_OCCUPANTS,
        show_writeoff: occ.is_empty() && outstanding > 0,
        show_settle: occ.is_empty() && balance > 0,
        outstanding: format_rupiah(outstanding),
        has_outstanding: outstanding > 0,
        room: RoomView {
            id: room.id,
            name: room.name,
            active: room.active,
        },
        error,
        balance: format_rupiah(balance),
        paid_through,
        occupants: occ
            .iter()
            .map(|t| OccupantView {
                id: t.id,
                name: t.name.clone(),
                phone: t.phone.clone(),
                check_in: format_date_id(t.check_in),
                is_payer: t.is_payer,
            })
            .collect(),
        bills: bill_views,
        payments,
        edit_name: edit.name,
        edit_note: edit.note,
        edit_active: edit.active,
    })
}

pub async fn detail(State(state): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let page = detail_page(&mut conn, id, None, None).await?;
    Ok(render(&page)?.into_response())
}

#[derive(Deserialize)]
pub struct UpdateRoomForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    note: String,
    active: Option<String>,
}

async fn do_update_room(state: &AppState, id: i64, form: &UpdateRoomForm) -> AppResult<()> {
    let mut tx = begin_write(&state.pool).await?;
    rooms::get_room(&mut tx, id).await?;
    rooms::update_room(&mut tx, id, &form.name, &form.note, form.active.is_some()).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn update(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<UpdateRoomForm>,
) -> AppResult<Response> {
    match do_update_room(&state, id, &form).await {
        Ok(()) => Ok(redirect_room(id)),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let edit = RoomEdit {
                name: form.name,
                note: form.note,
                active: form.active.is_some(),
            };
            let page = detail_page(&mut conn, id, Some(msg), Some(edit)).await?;
            Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
        }
    }
}

#[derive(Deserialize)]
pub struct PayerForm {
    tenant_id: i64,
}

pub async fn set_payer(
    State(state): State<AppState>,
    Path(room_id): Path<i64>,
    Form(form): Form<PayerForm>,
) -> AppResult<Response> {
    let mut tx = begin_write(&state.pool).await?;
    rooms::get_room(&mut tx, room_id).await?;
    rooms::set_payer(&mut tx, room_id, form.tenant_id).await?;
    tx.commit().await?;
    Ok(redirect_room(room_id))
}

// ------------------------------------------------- empty-room money actions

async fn require_empty(conn: &mut SqliteConnection, room_id: i64) -> AppResult<()> {
    rooms::get_room(conn, room_id).await?;
    if !rooms::current_occupants(conn, room_id, today_wib())
        .await?
        .is_empty()
    {
        return Err(AppError::BadRequest("Kamar masih berisi penghuni".into()));
    }
    Ok(())
}

async fn detail_error(state: &AppState, room_id: i64, e: AppError) -> AppResult<Response> {
    let msg = bad_request(e)?;
    let mut conn = state.pool.acquire().await?;
    let page = detail_page(&mut conn, room_id, Some(msg), None).await?;
    Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
}

async fn do_writeoff(state: &AppState, room_id: i64) -> AppResult<()> {
    let mut tx = begin_write(&state.pool).await?;
    require_empty(&mut tx, room_id).await?;
    ledger::write_off(&mut tx, room_id).await?;
    tx.commit().await?;
    Ok(())
}

/// `POST /rooms/{id}/writeoff`: forgive an empty room's remaining debt.
pub async fn writeoff(
    State(state): State<AppState>,
    Path(room_id): Path<i64>,
) -> AppResult<Response> {
    match do_writeoff(&state, room_id).await {
        Ok(()) => Ok(redirect_room(room_id)),
        Err(e) => detail_error(&state, room_id, e).await,
    }
}

#[derive(Deserialize)]
pub struct SettleForm {
    #[serde(default)]
    kind: String,
}

fn settle_kind(s: &str) -> AppResult<SettleKind> {
    match s.trim() {
        "refund" => Ok(SettleKind::Refund),
        "forfeit" => Ok(SettleKind::Forfeit),
        _ => Err(AppError::BadRequest("Pilih Kembalikan atau Hangus".into())),
    }
}

async fn do_settle(state: &AppState, room_id: i64, form: &SettleForm) -> AppResult<()> {
    let mut tx = begin_write(&state.pool).await?;
    require_empty(&mut tx, room_id).await?;
    let kind = settle_kind(&form.kind)?;
    ledger::settle(&mut tx, room_id, today_wib(), kind, "Saldo kamar kosong").await?;
    tx.commit().await?;
    Ok(())
}

/// `POST /rooms/{id}/settle`: refund or forfeit an empty room's saldo, dated today.
pub async fn settle(
    State(state): State<AppState>,
    Path(room_id): Path<i64>,
    Form(form): Form<SettleForm>,
) -> AppResult<Response> {
    match do_settle(&state, room_id, &form).await {
        Ok(()) => Ok(redirect_room(room_id)),
        Err(e) => detail_error(&state, room_id, e).await,
    }
}

// ------------------------------------------------------------ check-in

const BLOCKED: &str = "Selesaikan tunggakan atau saldo kamar ini dulu";

#[derive(Template)]
#[template(path = "tenant_form.html")]
struct TenantFormTemplate {
    title: String,
    action: String,
    room_id: i64,
    error: Option<String>,
    is_new: bool,
    name: String,
    phone: String,
    emergency_contact: String,
    check_in: String,
    today: String,
    show_bill: bool,
    bill_amount: String,
    due_date: String,
    /// The month of the check-in already has a bill: explain instead of asking.
    bill_note: Option<String>,
    /// Empty room still has debt or saldo from the previous tenant.
    blocked: bool,
}

#[derive(Deserialize, Default)]
pub struct TenantInput {
    #[serde(default)]
    name: String,
    #[serde(default)]
    phone: String,
    #[serde(default)]
    emergency_contact: String,
    #[serde(default)]
    check_in: String,
    bill_amount: Option<String>,
    due_date: Option<String>,
}

/// The first-bill fields apply to an empty room once billing has started.
async fn first_bill_applicable(
    conn: &mut SqliteConnection,
    room_id: i64,
    today: NaiveDate,
) -> AppResult<Option<settings::Settings>> {
    let s = settings::load(conn).await?;
    let empty = rooms::current_occupants(conn, room_id, today)
        .await?
        .is_empty();
    Ok(match s.start_period {
        Some(start) if empty && Period::of(today) >= start => Some(s),
        _ => None,
    })
}

async fn check_in_page(
    conn: &mut SqliteConnection,
    room_id: i64,
    error: Option<String>,
    input: Option<TenantInput>,
) -> AppResult<TenantFormTemplate> {
    let today = today_wib();
    let room = rooms::get_room(conn, room_id).await?;
    let mut bill = first_bill_applicable(conn, room_id, today).await?;
    let input = input.unwrap_or_default();
    let or = |v: String, d: String| if v.trim().is_empty() { d } else { v };
    let check_in = or(input.check_in, ymd(today));
    let mut bill_note = None;
    if bill.is_some() {
        let period = Period::of(parse_date(&check_in, today).unwrap_or(today));
        if let Some(existing) = ledger::bill_for_period(conn, room_id, period).await? {
            bill = None;
            bill_note = Some(format!(
                "Tagihan {} untuk kamar ini sudah ada ({}). Ubah di halaman kamar bila perlu.",
                period.label(),
                format_rupiah(existing.amount)
            ));
        }
    }
    let empty = rooms::current_occupants(conn, room_id, today)
        .await?
        .is_empty();
    let blocked = empty
        && (ledger::outstanding(conn, room_id).await? > 0
            || ledger::balance(conn, room_id).await? > 0);
    // The blocked notice (with a link) replaces the same plain error.
    let error = error.filter(|m| !(blocked && m == BLOCKED));
    Ok(TenantFormTemplate {
        title: format!("Penghuni masuk: {}", room.name),
        action: format!("/rooms/{room_id}/tenants/new"),
        room_id,
        error,
        bill_note,
        blocked,
        is_new: true,
        name: input.name,
        phone: input.phone,
        emergency_contact: input.emergency_contact,
        today: ymd(today),
        show_bill: bill.is_some(),
        bill_amount: input
            .bill_amount
            .unwrap_or_else(|| bill.map(|s| s.price_1.to_string()).unwrap_or_default()),
        due_date: input.due_date.unwrap_or_else(|| check_in.clone()),
        check_in,
    })
}

pub async fn check_in_form(
    State(state): State<AppState>,
    Path(room_id): Path<i64>,
) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let page = check_in_page(&mut conn, room_id, None, None).await?;
    Ok(render(&page)?.into_response())
}

async fn do_check_in(state: &AppState, room_id: i64, form: &TenantInput) -> AppResult<()> {
    let today = today_wib();
    let mut tx = begin_write(&state.pool).await?;
    rooms::get_room(&mut tx, room_id).await?;
    let date = parse_date(&form.check_in, today)?;
    let s = settings::load(&mut tx).await?;
    let outcome = rooms::check_in(
        &mut tx,
        room_id,
        NewTenant {
            name: form.name.clone(),
            phone: form.phone.clone(),
            emergency_contact: form.emergency_contact.clone(),
            check_in: date,
        },
        today,
    )
    .await?;

    // Decided server-side from the real state, never from the form.
    if let CheckIn::FirstInRoom { .. } = outcome {
        // The previous tenant's debt or saldo must not pass to the new one.
        if ledger::outstanding(&mut tx, room_id).await? > 0
            || ledger::balance(&mut tx, room_id).await? > 0
        {
            return Err(AppError::BadRequest(BLOCKED.into()));
        }
        let period = Period::of(date);
        let billed = ledger::bill_for_period(&mut tx, room_id, period)
            .await?
            .is_some();
        // A month that already has a bill (voided or not) keeps it as is.
        if s.start_period.is_some_and(|start| period >= start) && !billed {
            let amount: Rupiah = parse_rupiah(form.bill_amount.as_deref().unwrap_or(""))
                .ok()
                .filter(|a| *a > 0)
                .ok_or_else(|| AppError::BadRequest("Jumlah tidak valid".into()))?;
            let due = parse_date(form.due_date.as_deref().unwrap_or(""), date)?;
            ledger::create_bill(&mut tx, room_id, period, amount, 1, due)
                .await?
                .ok_or_else(|| AppError::BadRequest("Tagihan bulan ini sudah ada".into()))?;
        }
    }
    tx.commit().await?;
    Ok(())
}

pub async fn check_in(
    State(state): State<AppState>,
    Path(room_id): Path<i64>,
    Form(form): Form<TenantInput>,
) -> AppResult<Response> {
    match do_check_in(&state, room_id, &form).await {
        Ok(()) => Ok(redirect_room(room_id)),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let page = check_in_page(&mut conn, room_id, Some(msg), Some(form)).await?;
            Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
        }
    }
}

// ----------------------------------------------------------- edit tenant

fn edit_page(
    t: &rooms::Tenant,
    error: Option<String>,
    input: Option<TenantInput>,
) -> TenantFormTemplate {
    let input = input.unwrap_or(TenantInput {
        name: t.name.clone(),
        phone: t.phone.clone(),
        emergency_contact: t.emergency_contact.clone(),
        ..TenantInput::default()
    });
    TenantFormTemplate {
        title: "Ubah penghuni".into(),
        action: format!("/tenants/{}/edit", t.id),
        room_id: t.room_id,
        error,
        is_new: false,
        name: input.name,
        phone: input.phone,
        emergency_contact: input.emergency_contact,
        check_in: String::new(),
        today: String::new(),
        show_bill: false,
        bill_amount: String::new(),
        due_date: String::new(),
        bill_note: None,
        blocked: false,
    }
}

pub async fn tenant_edit_form(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let t = rooms::get_tenant(&mut conn, id).await?;
    Ok(render(&edit_page(&t, None, None))?.into_response())
}

async fn do_edit_tenant(state: &AppState, id: i64, form: &TenantInput) -> AppResult<i64> {
    let mut tx = begin_write(&state.pool).await?;
    let t = rooms::get_tenant(&mut tx, id).await?;
    rooms::update_tenant(
        &mut tx,
        id,
        &form.name,
        &form.phone,
        &form.emergency_contact,
    )
    .await?;
    tx.commit().await?;
    Ok(t.room_id)
}

pub async fn tenant_edit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<TenantInput>,
) -> AppResult<Response> {
    match do_edit_tenant(&state, id, &form).await {
        Ok(room_id) => Ok(redirect_room(room_id)),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let t = rooms::get_tenant(&mut conn, id).await?;
            Ok((
                StatusCode::BAD_REQUEST,
                render(&edit_page(&t, Some(msg), Some(form)))?,
            )
                .into_response())
        }
    }
}

// -------------------------------------------------------------- checkout

struct OtherView {
    id: i64,
    name: String,
    selected: bool,
}

#[derive(Template)]
#[template(path = "checkout.html")]
struct CheckoutTemplate {
    tenant_id: i64,
    tenant_name: String,
    room_id: i64,
    room_name: String,
    error: Option<String>,
    date: String,
    today: String,
    need_payer: bool,
    others: Vec<OtherView>,
    need_debt: bool,
    outstanding: String,
    debt: String,
    need_settle: bool,
    balance: String,
    settle: String,
}

#[derive(Deserialize, Default)]
pub struct CheckoutForm {
    #[serde(default)]
    date: String,
    #[serde(default)]
    new_payer: String,
    /// `keep` or `writeoff`, when the last tenant leaves with debt.
    #[serde(default)]
    debt: String,
    #[serde(default)]
    settle: String,
}

async fn checkout_page(
    conn: &mut SqliteConnection,
    tenant_id: i64,
    error: Option<String>,
    input: CheckoutForm,
) -> AppResult<CheckoutTemplate> {
    let today = today_wib();
    let t = rooms::get_tenant(conn, tenant_id).await?;
    let room = rooms::get_room(conn, t.room_id).await?;
    let others: Vec<_> = rooms::current_occupants(conn, t.room_id, today)
        .await?
        .into_iter()
        .filter(|o| o.id != t.id)
        .collect();
    // What the room will owe / hold once this (last) tenant has left on the
    // chosen date: bills for later months get voided.
    let date = parse_date(&input.date, today).unwrap_or(today);
    let last = t.check_out.is_none() && others.is_empty();
    let (outstanding, balance) = if last {
        ledger::checkout_preview(conn, t.room_id, Period::of(date)).await?
    } else {
        (0, 0)
    };
    let chosen = input.new_payer.trim().parse::<i64>().ok();
    Ok(CheckoutTemplate {
        tenant_id: t.id,
        tenant_name: t.name,
        room_id: room.id,
        room_name: room.name,
        error,
        date: if input.date.trim().is_empty() {
            ymd(today)
        } else {
            input.date
        },
        today: ymd(today),
        need_payer: t.is_payer && !others.is_empty(),
        others: others
            .into_iter()
            .map(|o| OtherView {
                selected: chosen == Some(o.id),
                id: o.id,
                name: o.name,
            })
            .collect(),
        need_debt: outstanding > 0,
        outstanding: format_rupiah(outstanding),
        debt: input.debt,
        need_settle: balance > 0,
        balance: format_rupiah(balance),
        settle: input.settle,
    })
}

pub async fn checkout_form(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let page = checkout_page(&mut conn, id, None, CheckoutForm::default()).await?;
    Ok(render(&page)?.into_response())
}

async fn do_checkout(state: &AppState, id: i64, form: &CheckoutForm) -> AppResult<i64> {
    let today = today_wib();
    let mut tx = begin_write(&state.pool).await?;
    let t = rooms::get_tenant(&mut tx, id).await?;
    let date = parse_date(&form.date, today)?;
    let new_payer = match form.new_payer.trim() {
        "" => None,
        v => Some(
            v.parse::<i64>()
                .map_err(|_| AppError::BadRequest("Pilih penanggung jawab baru".into()))?,
        ),
    };
    let outcome = rooms::check_out(&mut tx, id, date, new_payer, today).await?;
    if outcome == CheckOut::RoomNowEmpty {
        let room = t.room_id;
        // Nobody lives here after `date`: later months are not owed.
        ledger::void_bills_after(&mut tx, room, Period::of(date)).await?;
        if ledger::outstanding(&mut tx, room).await? > 0 {
            match form.debt.trim() {
                "keep" => {}
                "writeoff" => ledger::write_off(&mut tx, room).await?,
                _ => {
                    return Err(AppError::BadRequest(
                        "Pilih Tetap ditagih atau Hapuskan".into(),
                    ));
                }
            }
        }
        if ledger::balance(&mut tx, room).await? > 0 {
            let kind = settle_kind(&form.settle)?;
            let note = format!("Keluar: {}", t.name);
            // Dated today: the day the money is actually returned.
            ledger::settle(&mut tx, room, today, kind, &note).await?;
        }
    }
    tx.commit().await?;
    Ok(t.room_id)
}

pub async fn checkout(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<CheckoutForm>,
) -> AppResult<Response> {
    match do_checkout(&state, id, &form).await {
        Ok(room_id) => Ok(redirect_room(room_id)),
        Err(e) => {
            let msg = bad_request(e)?;
            let mut conn = state.pool.acquire().await?;
            let page = checkout_page(&mut conn, id, Some(msg), form).await?;
            Ok((StatusCode::BAD_REQUEST, render(&page)?).into_response())
        }
    }
}

// ----------------------------------------------------------------- past

struct PastView {
    room_id: i64,
    room_name: String,
    name: String,
    phone: String,
    check_in: String,
    check_out: String,
}

#[derive(Template)]
#[template(path = "tenants_past.html")]
struct PastTemplate {
    tenants: Vec<PastView>,
}

pub async fn past(State(state): State<AppState>) -> AppResult<Response> {
    let mut conn = state.pool.acquire().await?;
    let mut tenants = Vec::new();
    for t in rooms::past_tenants(&mut conn).await? {
        let room = rooms::get_room(&mut conn, t.room_id).await?;
        tenants.push(PastView {
            room_id: room.id,
            room_name: room.name,
            name: t.name,
            phone: t.phone,
            check_in: format_date_id(t.check_in),
            check_out: t.check_out.map(format_date_id).unwrap_or_default(),
        });
    }
    Ok(render(&PastTemplate { tenants })?.into_response())
}
