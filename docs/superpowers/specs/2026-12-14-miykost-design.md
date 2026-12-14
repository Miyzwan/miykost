# MiyKost — Desain Webapp Manajemen Kost

Tanggal: 2026-12-14
Status: draf, menunggu persetujuan pemilik

Catatan: bagian 4, 4a, dan 6.4 berisi keputusan desainer — mohon dicek.

## 1. Latar belakang & tujuan

Pemilik menjalankan bisnis kost (saat ini 18 kamar, rencana bertambah ke 36
kamar di lokasi yang sama). Pencatatan uang masuk/keluar dan data penghuni
masih manual sehingga sulit dipantau: susah melihat siapa yang belum bayar,
berapa pemasukan dan pengeluaran tiap bulan.

MiyKost adalah webapp yang dipakai **pemilik sendiri** untuk:

1. Mengelola kamar dan penghuninya.
2. Membuat tagihan sewa bulanan dan mencatat pembayarannya.
3. Mencatat pengeluaran operasional.
4. Melihat ringkasan: siapa belum bayar / telat, pemasukan, pengeluaran, selisih
   per bulan.

Prinsip utama: **biaya operasional serendah mungkin** — tanpa layanan berbayar
per transaksi, cukup satu server kecil yang murah.

## 2. Tujuan, bukan-tujuan, anti-tujuan

**Tujuan**
- Pemilik bisa tahu status bayar semua kamar bulan ini dalam satu layar.
- Mencatat pembayaran cukup beberapa ketukan dari HP.
- Laporan bulanan pemasukan vs pengeluaran tanpa hitung manual.
- Biaya server ± Rp50–100 ribu/bulan atau kurang.

**Bukan tujuan (tahap ini)**
- Payment gateway / pencatatan pembayaran otomatis (pemilik memilih tidak memakai
  gateway; pembayaran dikonfirmasi manual).
- Akun/login untuk penghuni.
- Akun tambahan (penjaga, keluarga) — bisa ditambah nanti.
- Tagihan selain sewa kamar: deposit, listrik/air per kamar, biaya tambahan.
- Banyak lokasi/properti.
- Pengiriman pengingat otomatis (WhatsApp API, SMS, email).

**Anti-tujuan (gagal walau "jalan")**
- Mencatat pembayaran lebih repot daripada buku catatan.
- Muncul biaya bulanan/transaksi yang tidak terduga.
- Data keuangan hilang karena tidak ada backup.
- Tidak nyaman dipakai di HP.

## 3. Aturan bisnis (sudah diputuskan pemilik)

- **Kamar** diisi 1–3 orang.
- **Harga sewa per kamar per bulan ditentukan jumlah penghuni**: 1 orang
  Rp750.000, 2 orang Rp800.000, 3 orang Rp900.000. *(Tafsiran ini disampaikan ke
  pemilik dan tidak dikoreksi.)*
- **Satu tagihan per kamar**, dibayar oleh satu penghuni yang ditandai sebagai
  **penanggung jawab bayar**. Penghuni lain di kamar itu tetap tercatat (nama,
  kontak) tapi tidak punya tagihan sendiri.
- **Jatuh tempo sama untuk semua kamar.**
- **Metode bayar**: tunai, transfer bank, QRIS statis (dari bank pemilik). Semua
  dikonfirmasi manual oleh pemilik di aplikasi.
- **Bayar di muka / lebih bayar diperbolehkan.** Kelebihan uang menjadi **saldo
  kamar** yang otomatis dipakai untuk tagihan berikutnya.

## 4. Keputusan dari usulan (disampaikan ke pemilik, tidak dikoreksi)

- Satu akun login, untuk pemilik.
- Harga 750/800/900 disimpan sebagai **pengaturan** yang bisa diubah pemilik
  dari aplikasi.
- Perubahan jumlah penghuni di tengah bulan berlaku mulai **tagihan bulan
  berikutnya** (tanpa pro-rata otomatis).
- Tagihan bulanan dibuat otomatis **tanggal 1** untuk semua kamar yang terisi.
- **Batas bayar** bisa diatur (default tanggal 10). Lewat batas dan belum lunas
  → kamar berstatus **telat**.
- Penghuni yang **masuk di tengah bulan**: nominal tagihan bulan pertama diisi
  manual oleh pemilik saat check-in (penuh / sebagian sesuai kesepakatan); bulan
  berikutnya ikut jadwal normal.
- **Pembayaran sebagian (cicil)** didukung: satu tagihan bisa punya beberapa
  pembayaran; sisa tagihan terlihat.
- Tombol **"Ingatkan via WhatsApp"** untuk kamar belum lunas: membuka link
  `wa.me` ke nomor penanggung jawab dengan pesan tagihan sudah terisi (gratis,
  pemilik yang menekan kirim).
- Tampilan **mobile-first** dan berbahasa Indonesia.
- Data di SQLite di satu server, **dibackup otomatis**.

## 4a. Keputusan builder-check (keputusan desainer, belum dikonfirmasi pemilik)

- **Dua sudut pandang angka:**
  - *Beranda / status tagihan* dihitung per **periode tagihan** (tagihan bulan
    Desember tetap tagihan Desember walau dibayar 3 Januari).
  - *Laporan keuangan* (pemasukan vs pengeluaran, per metode, CSV) dihitung per
    **tanggal uang diterima** (basis kas), supaya cocok dengan buku kas pemilik.
    Laporan menampilkan juga untuk periode tagihan mana pembayaran itu.
- **Tunggakan bulan lalu tampil di beranda.** Kamar yang punya tagihan lama
  belum lunas ditandai *telat* dan berada di urutan atas; "Sisa" di beranda =
  sisa tagihan bulan ini + tunggakan. Isian WA `{sisa}` = total yang masih
  terutang kamar itu. Tombol **Lunas** mencatat pembayaran sebesar total
  terutang (dialokasikan ke tagihan tertua dulu, lihat 6.4).
- **Mulai pakai di tengah bulan:** saat setup, pemilik memasukkan kamar dan
  penghuni yang ada lalu memilih **bulan mulai**. Tagihan bulan mulai dibuat
  dan bisa langsung ditandai lunas atau diubah nominalnya. Tidak ada impor data
  lama; tagihan sebelum bulan mulai tidak pernah dibuat otomatis.
- **Check-in di tengah bulan:** jatuh tempo tagihan pertama default = tanggal
  check-in (bisa diubah), sehingga tidak langsung telat.
- **Check-out:** tagihan bulan berjalan tidak berubah otomatis; pemilik bisa
  mengubah nominalnya. Jika penanggung jawab keluar sementara masih ada
  penghuni lain, pemilik wajib memilih penanggung jawab baru. Kamar yang
  kosong tidak dibuatkan tagihan bulan berikutnya.

## 5. Pendekatan (approaches)

Dipertimbangkan tiga cara membangun webapp Rust:

| | Pendekatan | Kelebihan | Kekurangan |
|---|---|---|---|
| **A** | Server-rendered: Axum + template HTML + HTMX + SQLite | Satu binary + satu file DB; sangat ringan; VPS termurah cukup; backup = salin file; cocok untuk form & tabel | Tampilan tidak se-"app" SPA |
| B | Full-stack Rust Leptos (WASM) | Semua Rust, interaksi terasa app | Build & mental model jauh lebih rumit, iterasi lambat; berlebihan untuk aplikasi pencatatan |
| C | API Rust + frontend React/Next.js | UI paling fleksibel | Dua codebase & dua bahasa; sebagian besar kode bukan Rust; bertentangan dengan tujuan hemat & pakai Rust |

**Dipilih: A** (oleh pemilik, sesuai rekomendasi). Alasannya: kebutuhan berupa
form, daftar, dan ringkasan; biaya server dan perawatan paling kecil.

## 6. Desain

### 6.1 Arsitektur

- Satu proses Rust (Axum) yang menyajikan halaman HTML (template di-compile,
  mis. Askama) dan endpoint kecil untuk HTMX.
- Database SQLite (mis. via sqlx, dengan migrasi).
- Aset statis (CSS kecil, htmx.js) dibundel ke dalam binary atau disajikan dari
  folder — keputusan builder.
- Zona waktu bisnis: **Asia/Jakarta** untuk semua logika tanggal (tanggal 1,
  batas bayar, status telat).
- Uang disimpan sebagai **bilangan bulat rupiah** (tanpa desimal).

### 6.2 Model data (konseptual)

- **Pengaturan**: harga untuk 1/2/3 orang, tanggal batas bayar, nama kost,
  template pesan WhatsApp.
- **Kamar**: nomor/nama kamar, catatan, aktif/nonaktif (untuk kamar yang belum
  siap saat ekspansi).
- **Penghuni**: nama, no. WhatsApp, kontak darurat (opsional), kamar, tanggal
  masuk, tanggal keluar (kosong = masih tinggal), penanda penanggung jawab
  bayar. Penghuni yang keluar **tidak dihapus** — riwayat tetap ada.
- **Tagihan**: kamar, periode (bulan-tahun), nominal, jumlah penghuni saat
  dibuat, jatuh tempo. Nominal **disimpan saat tagihan dibuat** (snapshot),
  jadi perubahan harga/penghuni tidak mengubah tagihan lama. Unik per
  (kamar, periode).
- **Pembayaran** (uang diterima): **kamar**, tanggal terima, jumlah, metode
  (tunai / transfer / QRIS), catatan. Pembayaran dicatat ke kamar, bukan
  langsung ke satu tagihan.
- **Alokasi**: bagian pembayaran (atau saldo) yang dipakai untuk tagihan
  tertentu. Tagihan lunas bila total alokasi ≥ nominal.
- **Saldo kamar** = total pembayaran − total alokasi − pengembalian. Selalu ≥ 0.
- **Pengembalian saldo**: tanggal, jumlah, catatan — saat penghuni keluar dan
  sisa saldo dikembalikan (atau dicatat hangus atas kesepakatan).
- **Pengeluaran**: tanggal, kategori, jumlah, keterangan.
- **Kategori pengeluaran**: daftar yang bisa diubah pemilik (awal: Listrik, Air,
  Internet, Perbaikan, Kebersihan, Gaji, Lainnya).
- **Pengguna**: satu akun pemilik (username + hash password).

### 6.3 Status tagihan

- **Belum bayar**: total bayar = 0, belum lewat batas.
- **Sebagian**: 0 < total bayar < nominal.
- **Lunas**: total bayar ≥ nominal.
- **Telat**: belum lunas dan sudah lewat batas bayar (bisa bersamaan dengan
  "sebagian").

### 6.4 Saldo & bayar di muka (keputusan desainer)

- Saat pembayaran dicatat, uang dialokasikan otomatis ke tagihan belum lunas
  **tertua dulu**; sisanya masuk **saldo kamar**.
- Saat tagihan baru dibuat (tanggal 1 / check-in), saldo kamar **otomatis
  dialokasikan** ke tagihan itu.
- Halaman kamar menampilkan saldo dan perkiraan "sudah dibayar sampai bulan X"
  (dengan harga saat ini).
- Jika harga berubah karena jumlah penghuni berubah, saldo tetap dalam rupiah;
  tagihan berikutnya dipotong sesuai nominal barunya.
- **Check-out terakhir** dari kamar yang masih punya saldo: pemilik wajib
  memilih *kembalikan* atau *hangus*; keduanya tercatat. Saldo tidak pindah ke
  penghuni baru.
- Laporan kas: pembayaran dihitung pemasukan pada tanggal diterima (termasuk
  uang muka); pengembalian saldo ditampilkan sebagai pengurang pemasukan pada
  tanggal dikembalikan. Laporan juga menampilkan total saldo (uang muka) yang
  sedang dipegang.

### 6.5 Pembuatan tagihan

- Tagihan bulan berjalan dibuat untuk setiap kamar aktif yang punya penghuni,
  dengan nominal = harga sesuai jumlah penghuni aktif saat itu.
- Dibuat otomatis per tanggal 1 (Asia/Jakarta) dan **idempoten**: jika server
  mati pada tanggal 1, tagihan tetap dibuat saat aplikasi berikutnya berjalan /
  diakses; tidak pernah dobel.
- Pemilik bisa **mengubah nominal** atau **menghapus** tagihan secara manual
  (mis. kesalahan, kesepakatan khusus).
- Saat check-in penghuni pertama ke kamar kosong di tengah bulan, pemilik
  mengisi nominal tagihan bulan itu secara manual.

### 6.6 Halaman

1. **Login**.
2. **Beranda (bulan ini)** — layar terpenting:
   - Ringkasan: total tagihan, sudah diterima, sisa, jumlah kamar
     lunas/belum/telat, total pengeluaran bulan ini, selisih.
   - Daftar kamar dengan status; yang telat/belum di atas. Tiap baris: tombol
     **Lunas** (catat bayar penuh, pilih metode) dan **Ingatkan WA**.

   ```
   ┌─────────────────────────────┐
   │ Desember 2026               │
   │ Diterima  Rp10.400.000      │
   │ Sisa      Rp 3.950.000      │
   │ Keluar    Rp 2.100.000      │
   ├─────────────────────────────┤
   │ ● 07  Budi   900rb  TELAT   │
   │   [Lunas] [Ingatkan WA]     │
   │ ● 12  Sari   750rb  belum   │
   │   [Lunas] [Ingatkan WA]     │
   │ ✓ 01  Andi   800rb  lunas   │
   └─────────────────────────────┘
   ```
3. **Kamar** — daftar kamar & penghuni; detail kamar: penghuni aktif, riwayat
   tagihan & pembayaran; tambah/ubah kamar.
4. **Penghuni** — tambah (check-in), ubah, check-out, tandai penanggung jawab;
   riwayat penghuni lama.
5. **Catat pembayaran** — form per kamar: jumlah (default total terutang),
   tanggal, metode, catatan. Mendukung pembayaran sebagian dan bayar di muka;
   setelah simpan, tampil ringkasan alokasi (tagihan mana yang lunas, saldo
   tersisa).
6. **Pengeluaran** — daftar per bulan, tambah/ubah/hapus.
7. **Laporan** — per bulan: pemasukan (per metode), pengeluaran (per kategori),
   selisih; bisa mundur ke bulan-bulan sebelumnya. Ekspor CSV untuk satu bulan.
8. **Pengaturan** — harga per jumlah penghuni, batas bayar, nama kost,
   template pesan WA, kategori pengeluaran, ganti password.

### 6.7 Pesan WhatsApp

Template bisa diubah, dengan isian seperti `{nama}`, `{kamar}`, `{bulan}`,
`{sisa}`, `{batas}`. Contoh default:

> Halo {nama}, ini pengingat sewa kamar {kamar} bulan {bulan} sebesar {sisa},
> batas bayar tanggal {batas}. Terima kasih.

Nomor dinormalisasi ke format internasional (08xx → 628xx) untuk link `wa.me`.

### 6.8 Keamanan

- Login dengan password (hash Argon2), sesi via cookie HttpOnly + Secure.
- Akun pemilik pertama dibuat lewat perintah CLI / variabel lingkungan saat
  setup (tidak ada halaman daftar publik).
- Proteksi CSRF untuk semua aksi yang mengubah data.
- Pembatasan percobaan login sederhana.
- HTTPS wajib di produksi.

### 6.9 Hosting & backup

- Satu VPS kecil (Rp50–100 rb/bulan atau lebih murah), binary dijalankan
  sebagai service (systemd), di belakang reverse proxy dengan HTTPS otomatis
  (mis. Caddy).
- Backup SQLite otomatis harian (snapshot konsisten, mis. `VACUUM INTO` atau
  Litestream) ke penyimpanan di luar server, dengan retensi beberapa minggu.
  Penyimpanan tujuan dipilih yang gratis/murah — keputusan builder, catat
  biayanya.
- Dokumentasi singkat cara deploy dan cara restore backup.

## 7. Kendala

- Bahasa: Rust (permintaan pemilik).
- Biaya: tanpa biaya per transaksi; biaya bulanan minimal.
- Skala: ≤ 36 kamar, ≤ ~108 penghuni, 1 pengguna — performa bukan masalah.
- Antarmuka Bahasa Indonesia, format rupiah `Rp750.000`, tanggal Indonesia.

## 8. Diserahkan ke builder

- Pilihan crate spesifik (template engine, driver SQLite, session, auth) selama
  sesuai pendekatan A.
- Struktur kode, skema tabel persis, nama route.
- Gaya visual (CSS sederhana, mobile-first; tanpa framework JS berat).
- Mekanisme penjadwalan pembuatan tagihan (task dalam proses atau
  saat-akses), asalkan idempoten dan memakai Asia/Jakarta.
- Strategi testing — logika tagihan/status/harga wajib dites.
- Penyedia VPS dan tujuan backup.

## 9. Pengembangan nanti (di luar cakupan sekarang)

- Payment gateway (QRIS dinamis / VA) untuk pencatatan otomatis.
- Deposit, listrik/air per kamar, biaya tambahan di tagihan.
- Akun penjaga dengan hak terbatas.
- Portal penghuni.
- Banyak lokasi kost.
