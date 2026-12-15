# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

MiyKost is a single-owner web app for running a kost (boarding house): rooms, tenants, monthly bills, manual payments (cash/transfer/QRIS), arrears, expenses and reports. Rust (Axum + Askama + htmx) on SQLite, shipped as one binary. The owner uses it mostly on a phone. The user speaks Indonesian; all UI copy is Bahasa Indonesia.

Design and rationale: `docs/superpowers/specs/2026-12-14-miykost-design.md`. The original plan, with its Global Constraints and Review Focus, is in `docs/superpowers/plans/2026-12-14-miykost.md`. Deployment, backup and env vars are in `README.md`.

## Commands

Run `source "$HOME/.cargo/env"` first if `cargo` is not on PATH.

```sh
COOKIE_SECURE=false cargo run                  # serve on http://127.0.0.1:3000 (no HTTPS locally)
cargo run -- create-user <name>                # password via stdin or MIYKOST_PASSWORD (min 8 chars)
cargo run -- backup <dest.db>                  # VACUUM INTO snapshot; refuses to overwrite
cargo test                                     # all tests (each uses an in-memory DB)
cargo test --test rooms_web                    # one integration test file
cargo test --test rooms_web room_detail_shows  # one test by name filter
```

Run these before every commit:

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

CI and deploy run on GitHub Actions.
- `.github/workflows/ci.yml` runs fmt, clippy, the tests and `cargo audit`.
- `.github/workflows/deploy.yml` runs on every push to `main`. It reuses CI, builds on Ubuntu 24.04 and pipes the binary over SSH to `deploy/miykost-deploy.sh` on the VPS. That script stops the service, backs up the DB, installs the binary, checks `/healthz`, and rolls back if the check fails.
- Both workflows pin `RUST_TOOLCHAIN`. Bump it in both files when the local Rust version changes.
- Setup is in the README section "Deploy otomatis".

## Architecture

- **Domain modules** (`src/*.rs`) hold all business logic. Their functions take `&mut SqliteConnection` and return `AppResult<T>`. They do not depend on HTTP.
  - `ledger`: bills, payments, allocations, settlements, saldo.
  - `billing`: monthly bill generation and the scheduler.
  - `rooms`: rooms, tenants, check-in/out, payer.
  - `settings`, `expenses`, `reports`, `auth`.
  - `money`, `period`, `wa`: pure helpers.
- **Web layer** (`src/web/*.rs`) holds thin Axum handlers.
  - Each handler parses the form, calls domain functions inside a transaction, and renders an Askama template from `templates/` through `web::render`.
  - All routes live in `web::router`. Protected routes sit behind `auth::require_login`.
  - `csrf_origin_check` wraps everything. It rejects any non-GET request whose `Origin` host differs from `Host`. Integration tests that POST must send a matching `Origin`, or omit it.
- **Write transactions.** Use `begin_write(&state.pool)` from `src/web/rooms.rs`, not `pool.begin()`.
  - It issues `BEGIN IMMEDIATE`.
  - It maps SQLITE_BUSY to a friendly 400.
- **Ledger model** (read the module doc in `src/ledger.rs` before touching money):
  - A room's money is a pool. Payments go in. Allocations to that room's bills and settlements go out. Whatever remains is the room's **saldo**.
  - Allocations are only added by `reconcile_room`, which fills the oldest unpaid bills first.
  - Lowering or voiding a bill frees money, and it is reconciled again.
  - Voiding a payment takes money back from the newest bills first.
  - Bills, payments and tenants are never hard-deleted. Bills and payments are *voided*.
- **Billing.** `billing::spawn_scheduler` runs `ensure_bills` every 15 minutes. It creates any missing bills from the setup start period through the current period.
  - The occupant count on the 1st of the month sets the price.
  - Generation is idempotent. A voided bill still counts as existing, so it is never recreated.
- **Payment double-submit.** The payment form carries a `client_token` (`src/web/payments.rs`). A repeated tap must record nothing.
- **Static assets** (`static/app.css`, `static/htmx.min.js`, `static/images/*.webp`) are compiled into the binary with `include_str!`/`include_bytes!`. They are served with `Cache-Control: max-age=86400`.
  - **After changing `app.css`, bump the `?v=N` query** in both `templates/base.html` and `templates/login.html`, or browsers keep the old CSS.
  - New images must also be added to the match in `static_image` in `src/web/mod.rs`.
- **Templates** use Askama 0.16. `{% if let Some(x) = y %}` works. Template structs are the handler's view model.
  - Partials start with `_`: `_room_row.html` is swapped in by htmx after "Lunas", and `_brand_mark.html` is shared markup.
  - Integration tests assert on literal HTML fragments, so check `tests/` before renaming text, ids or classes.
- **Migrations** live in `migrations/` and run automatically in `db::connect`, which also turns on foreign keys and WAL.
  - Add a new numbered file. Never edit an applied one.
- **Tests.** Each file in `tests/` is its own integration crate.
  - `tests/common/mod.rs` provides `test_app()`, which returns an in-memory DB and the router, and `login()`, which creates `owner`/`rahasia123` and returns the cookie.
  - Requests are driven with `tower::ServiceExt::oneshot`.

## Invariants

- Money is `type Rupiah = i64`, never floats. Display is `Rp750.000`: dot thousands separator, no decimals, no space after `Rp` (`money::format_rupiah`). `parse_rupiah` accepts `750000`, `750.000`, `Rp 750.000` and similar. Bad input becomes a form error, never a 500.
- Business time is WIB, a fixed UTC+07:00. Every "today" or "this month" must come from `period::today_wib()` / `now_wib()`, never from local time or UTC.
- Defaults:
  - Prices are 750000 / 800000 / 900000 for 1 / 2 / 3 occupants. Max 3 occupants per room.
  - The due day is the 10th.
  - Payment methods are exactly `cash`, `transfer` and `qris`.
- Keep costs minimal: no paid third-party service and no payment gateway. Payments are confirmed manually. The only frontend dependencies are vendored htmx and one CSS file. There is no JS framework and no external fonts or CDNs.
- UI: mobile-first with a 375px baseline, light and dark mode via `prefers-color-scheme`, inline SVG icons, and design tokens as CSS variables at the top of `app.css`.
