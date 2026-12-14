CREATE TABLE settings (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  kost_name TEXT NOT NULL DEFAULT 'MiyKost',
  price_1 INTEGER NOT NULL DEFAULT 750000,
  price_2 INTEGER NOT NULL DEFAULT 800000,
  price_3 INTEGER NOT NULL DEFAULT 900000,
  due_day INTEGER NOT NULL DEFAULT 10 CHECK (due_day BETWEEN 1 AND 28),
  wa_template TEXT NOT NULL DEFAULT 'Halo {nama}, ini pengingat sewa kamar {kamar} bulan {bulan} sebesar {sisa}, batas bayar tanggal {batas}. Terima kasih.',
  start_period TEXT            -- 'YYYY-MM'; NULL = setup not finished
);
INSERT INTO settings (id) VALUES (1);

CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL);
CREATE TABLE sessions (token TEXT PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE, expires_at TEXT NOT NULL);

CREATE TABLE rooms (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, note TEXT NOT NULL DEFAULT '', active INTEGER NOT NULL DEFAULT 1);
CREATE TABLE tenants (
  id INTEGER PRIMARY KEY, room_id INTEGER NOT NULL REFERENCES rooms(id),
  name TEXT NOT NULL, phone TEXT NOT NULL DEFAULT '', emergency_contact TEXT NOT NULL DEFAULT '',
  check_in TEXT NOT NULL, check_out TEXT, is_payer INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE bills (
  id INTEGER PRIMARY KEY, room_id INTEGER NOT NULL REFERENCES rooms(id),
  period TEXT NOT NULL, amount INTEGER NOT NULL CHECK (amount >= 0),
  occupants INTEGER NOT NULL, due_date TEXT NOT NULL, voided INTEGER NOT NULL DEFAULT 0,
  UNIQUE (room_id, period)
);
CREATE TABLE payments (
  id INTEGER PRIMARY KEY, room_id INTEGER NOT NULL REFERENCES rooms(id),
  received_on TEXT NOT NULL, amount INTEGER NOT NULL CHECK (amount > 0),
  method TEXT NOT NULL CHECK (method IN ('cash','transfer','qris')), note TEXT NOT NULL DEFAULT ''
);
CREATE TABLE allocations (id INTEGER PRIMARY KEY, bill_id INTEGER NOT NULL REFERENCES bills(id), amount INTEGER NOT NULL CHECK (amount > 0));
CREATE TABLE settlements (
  id INTEGER PRIMARY KEY, room_id INTEGER NOT NULL REFERENCES rooms(id),
  settled_on TEXT NOT NULL, amount INTEGER NOT NULL CHECK (amount > 0),
  kind TEXT NOT NULL CHECK (kind IN ('refund','forfeit')), note TEXT NOT NULL DEFAULT ''
);
CREATE TABLE expense_categories (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, active INTEGER NOT NULL DEFAULT 1);
INSERT INTO expense_categories (name) VALUES ('Listrik'),('Air'),('Internet'),('Perbaikan'),('Kebersihan'),('Gaji'),('Lainnya');
CREATE TABLE expenses (
  id INTEGER PRIMARY KEY, spent_on TEXT NOT NULL, category_id INTEGER NOT NULL REFERENCES expense_categories(id),
  amount INTEGER NOT NULL CHECK (amount > 0), note TEXT NOT NULL DEFAULT ''
);
