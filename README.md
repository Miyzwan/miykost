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

## Deploy otomatis (GitHub Actions)

- `.github/workflows/ci.yml` menjalankan format, clippy, semua test dan `cargo audit`. Ia
  jalan di setiap pull request, setiap push ke branch selain `main`, dan tiap Senin pagi.
- `.github/workflows/deploy.yml` jalan di setiap push ke `main`:
  1. CI dijalankan dulu.
  2. Bila lolos, program dibuild di server GitHub (Ubuntu 24.04) lalu dikirim lewat SSH.
  3. Di VPS, `miykost-deploy` menghentikan layanan, mem-backup database, memasang
     versi baru, lalu menjalankannya dan mengecek `/healthz`.
  4. Bila gagal, versi lama dan databasenya dipulihkan otomatis.

VPS tidak perlu Rust dan tidak ikut menanggung beban build. Yang diperbarui otomatis
hanya programnya. Perubahan pada `miykost.service`, `Caddyfile`, `backup.sh` atau
`miykost-deploy.sh` tetap dipasang manual.

**Syarat:** bagian [Deploy](#deploy) di atas sudah dijalankan sekali: user `miykost`,
layanan systemd dan Caddy.

### Setup sekali

1. **Di VPS**, pastikan `uname -m` menghasilkan `x86_64`. Kalau `aarch64`, ganti
   `runs-on` di `deploy.yml` menjadi `ubuntu-24.04-arm`.

2. **Di VPS**, pasang skrip deploy dan buat user `deploy`. User ini hanya boleh
   menjalankan skrip itu sebagai root, tidak bisa yang lain:

   ```sh
   sudo install -o root -g root -m 755 deploy/miykost-deploy.sh /usr/local/sbin/miykost-deploy
   sudo adduser --disabled-password --gecos "" deploy
   echo 'deploy ALL=(root) NOPASSWD: /usr/local/sbin/miykost-deploy' > /tmp/miykost-deploy.sudoers
   sudo visudo -cf /tmp/miykost-deploy.sudoers && \
     sudo install -o root -g root -m 440 /tmp/miykost-deploy.sudoers /etc/sudoers.d/miykost-deploy
   rm /tmp/miykost-deploy.sudoers
   ```

3. **Di Mac**, buat kunci SSH khusus deploy. Jangan pakai kunci pribadimu:

   ```sh
   ssh-keygen -t ed25519 -N "" -C github-deploy-miykost -f ~/.ssh/miykost_deploy
   cat ~/.ssh/miykost_deploy.pub
   ```

4. **Di VPS**, daftarkan public key tadi. `restrict,command=...` membuat kunci ini
   hanya bisa menjalankan skrip deploy, tanpa shell dan tanpa forwarding:

   ```sh
   sudo install -d -m 700 -o deploy -g deploy /home/deploy/.ssh
   echo 'restrict,command="sudo /usr/local/sbin/miykost-deploy" ssh-ed25519 AAAA...ISI-PUBLIC-KEY... github-deploy-miykost' \
     | sudo tee /home/deploy/.ssh/authorized_keys >/dev/null
   sudo chown deploy:deploy /home/deploy/.ssh/authorized_keys
   sudo chmod 600 /home/deploy/.ssh/authorized_keys
   ```

5. **Di VPS**, ambil baris `known_hosts`. GitHub memakainya untuk memastikan ia
   tersambung ke VPS-mu dan bukan ke server palsu. Ganti `IP_VPS` dengan IP publik
   atau domain yang akan dipakai di `DEPLOY_HOST`:

   ```sh
   awk -v h=IP_VPS '{print h, $1, $2}' /etc/ssh/ssh_host_ed25519_key.pub
   ```

6. **Di GitHub**, buka Settings → Environments → New environment, beri nama
   `production`, lalu tambahkan tiga secret:

   | Secret | Isi |
   |---|---|
   | `DEPLOY_HOST` | IP publik atau domain VPS |
   | `DEPLOY_SSH_KEY` | seluruh isi `~/.ssh/miykost_deploy`, yaitu private key-nya |
   | `DEPLOY_KNOWN_HOSTS` | baris dari langkah 5 |

   Kalau ingin menyetujui setiap deploy secara manual, aktifkan *Required reviewers*
   di environment ini.

   Setelah tersimpan di GitHub, private key di Mac boleh dihapus
   (`rm ~/.ssh/miykost_deploy`).

7. **Tes kunci dari Mac.** Perintah ini sengaja mengirim program kosong, jadi layanan
   tidak disentuh. Hasilnya harus `GAGAL: ukuran biner tidak wajar (0 byte)`, yang
   berarti kunci bisa masuk tapi hanya bisa menjalankan skrip deploy:

   ```sh
   ssh -i ~/.ssh/miykost_deploy deploy@IP_VPS < /dev/null
   ```

8. Buka tab **Actions → Deploy → Run workflow** untuk deploy pertama. Setelah itu,
   setiap push ke `main` otomatis ter-deploy.

**Port SSH:** IP server GitHub berubah-ubah, jadi port 22 harus terbuka untuk umum.
Pastikan login dengan password mati. Perintah
`sudo sshd -T | grep -E '^(passwordauthentication|permitrootlogin)'` harus menampilkan
`no` untuk keduanya.

**Kembali ke versi sebelumnya secara manual.** Setiap deploy menyimpan program lama di
`/usr/local/bin/miykost.prev` dan lima backup database terakhir di
`/var/backups/miykost/predeploy-*.db`:

```sh
sudo systemctl stop miykost
sudo install -m 755 /usr/local/bin/miykost.prev /usr/local/bin/miykost
sudo systemctl start miykost
```

Kalau versi baru menambah migrasi database, versi lama mungkin menolak jalan. Pulihkan
juga database dari `predeploy-*.db` yang terbaru, dengan cara seperti di
[Restore](#restore).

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
