# MiyKost

Aplikasi web sederhana untuk mengelola kost: kamar, penghuni, tagihan bulanan,
pembayaran (tunai/transfer/QRIS), tunggakan, pengeluaran, dan laporan. Satu pemilik,
dioptimalkan untuk layar HP. Dibangun dengan Rust (Axum + Askama + htmx) dan SQLite;
satu file biner, tanpa layanan berbayar.

## Kebutuhan

- Rust stable (https://rustup.rs) untuk membangun.
- Server Linux dengan systemd + Caddy (hanya untuk produksi).
- `rclone` (opsional, untuk backup ke cloud).

## Jalankan lokal

```sh
COOKIE_SECURE=false cargo run            # http://127.0.0.1:3000
cargo run -- create-user owner           # buat akun (password diminta lewat stdin)
```

`COOKIE_SECURE=false` hanya untuk lokal tanpa HTTPS. Password bisa juga lewat
`MIYKOST_PASSWORD=... cargo run -- create-user owner` (minimal 8 karakter).

## Pertama kali dipakai

1. Login, buka **Pengaturan** (harga, batas bayar) bila perlu.
2. Tambah semua kamar.
3. Check-in penghuni yang saat ini sudah tinggal (nama, kamar, tanggal masuk).
4. Pilih **bulan mulai** pencatatan di halaman setup; tagihan dibuat otomatis tiap tanggal 1.

## Build untuk VPS Linux

Cara paling mudah: build langsung di VPS.

```sh
git clone <repo> && cd MiyKost
cargo build --release          # hasil: target/release/miykost
```

Opsional: cross-compile dari Mac (mis. dengan `cargo zigbuild --release --target
x86_64-unknown-linux-gnu`) lalu kirim biner dengan `scp`. SQLite sudah ikut
terkompilasi (bundled), jadi tidak perlu library tambahan. CSS dan htmx tertanam di
dalam biner, jadi tidak ada folder `static` yang perlu disalin.

## Deploy

```sh
# 1. User dan direktori
sudo useradd --system --home /var/lib/miykost --shell /usr/sbin/nologin miykost
sudo mkdir -p /var/lib/miykost /var/backups/miykost
sudo chown miykost:miykost /var/lib/miykost /var/backups/miykost
# Data penghuni & keuangan: hanya bisa dibaca user miykost.
sudo chmod 700 /var/lib/miykost /var/backups/miykost

# 2. Biner dan skrip backup
sudo install -m 755 target/release/miykost /usr/local/bin/miykost
sudo install -m 755 deploy/backup.sh /usr/local/bin/miykost-backup.sh

# 3. systemd
sudo cp deploy/miykost.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now miykost

# 4. Buat akun pemilik (database dibuat otomatis)
sudo -u miykost env DATABASE_URL='sqlite:///var/lib/miykost/miykost.db?mode=rwc' \
  /usr/local/bin/miykost create-user owner

# 5. Caddy (HTTPS otomatis)
sudo cp deploy/Caddyfile /etc/caddy/Caddyfile
sudo nano /etc/caddy/Caddyfile        # ganti kost.contoh.com dengan domain Anda
sudo systemctl reload caddy
```

**Domain/DNS:** buat record `A` untuk domain/subdomain ke IP VPS, dan buka port 80 dan
443 di firewall. Caddy akan mengurus sertifikat sendiri.

**Penting:** reverse proxy harus meneruskan header `Host` asli. Pengecekan CSRF
membandingkan `Origin` dengan `Host`; bila proxy mengubah `Host`, semua form POST
ditolak. Caddy meneruskan `Host` secara default, jadi `Caddyfile` di sini sudah benar.
Bila memakai Nginx, tambahkan `proxy_set_header Host $host;`.

Cek: `curl https://kost.contoh.com/healthz` harus mengembalikan `ok`.
Log: `journalctl -u miykost -f`.

## Backup

Perintah backup membuat salinan konsisten database (`VACUUM INTO`) dan menolak
menimpa file yang sudah ada:

```sh
miykost backup /var/backups/miykost/miykost-2026-01-01.db
```

`deploy/backup.sh` melakukannya tiap hari: snapshot, gzip, `rclone copy` ke remote
`miykost-backup:miykost/`, lalu hapus salinan lokal dan remote yang lebih dari 30 hari.

Siapkan remote gratis (pilih salah satu):

- **Cloudflare R2** - gratis 10 GB penyimpanan per bulan; cukup untuk bertahun-tahun
  backup database kecil. Buat bucket dan API token, lalu `rclone config` (tipe
  `s3`, provider `Cloudflare`).
- **Backblaze B2** - gratis 10 GB juga. `rclone config` (tipe `b2`).

Backup berisi data pribadi penghuni dan catatan keuangan. Sebaiknya enkripsi sebelum
diunggah: buat remote biasa (mis. `r2`), lalu remote kedua bertipe `crypt` yang menunjuk
ke `r2:nama-bucket/miykost` dan beri nama **`miykost-backup`**. File di cloud pun
terenkripsi; simpan password crypt di tempat aman, tanpa itu backup tidak bisa dibuka.

Beri nama remote **`miykost-backup`**, dan sesuaikan bucket di `REMOTE` pada
`backup.sh` bila perlu. Jalankan `rclone config` sebagai user yang menjalankan cron
(`sudo -u miykost -H rclone config`), tes manual
(`sudo -u miykost /usr/local/bin/miykost-backup.sh`), lalu pasang cron:

```sh
sudo crontab -u miykost -e
0 2 * * * /usr/local/bin/miykost-backup.sh
```

### Restore

```sh
sudo systemctl stop miykost
rclone copy miykost-backup:miykost/miykost-2026-01-01.db.gz /tmp/    # atau ambil dari /var/backups/miykost
gunzip /tmp/miykost-2026-01-01.db.gz
sudo rm -f /var/lib/miykost/miykost.db-wal /var/lib/miykost/miykost.db-shm
sudo cp /tmp/miykost-2026-01-01.db /var/lib/miykost/miykost.db
sudo chown miykost:miykost /var/lib/miykost/miykost.db
sudo systemctl start miykost
```

Uji restore sesekali di mesin lain supaya yakin backup benar-benar bisa dipakai.

## Perkiraan biaya bulanan

| Item | Biaya |
|---|---|
| VPS kecil (1 vCPU, 512 MB-1 GB) | sekitar Rp50.000-100.000 |
| Domain (opsional, bisa pakai IP/subdomain gratis) | sekitar Rp150.000-200.000 per tahun |
| Penyimpanan backup (R2/B2 dalam kuota gratis 10 GB) | Rp0 |

## Konfigurasi (environment variable)

| Variabel | Default | Keterangan |
|---|---|---|
| `DATABASE_URL` | `sqlite://miykost.db?mode=rwc` | Lokasi database SQLite |
| `BIND` | `127.0.0.1:3000` | Alamat dan port yang didengarkan |
| `COOKIE_SECURE` | `true` | Set `false` hanya untuk lokal tanpa HTTPS |
| `MIYKOST_PASSWORD` | (tanya via stdin) | Password untuk `create-user` |
| `RUST_LOG` | `miykost=info,tower_http=info` | Tingkat log |

Perintah: `miykost serve` (bawaan), `miykost create-user <username>`,
`miykost backup <path>`.
