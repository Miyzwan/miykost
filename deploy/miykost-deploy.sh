#!/usr/bin/env bash
# Pasang versi baru MiyKost. Dipanggil GitHub Actions lewat SSH sebagai user `deploy`,
# yang hanya boleh menjalankan skrip ini lewat sudo (lihat README, "Deploy otomatis").
#
# Biner baru dibaca dari stdin; skrip tidak menerima argumen apa pun, jadi kunci deploy
# tidak bisa dipakai untuk hal lain. Urutannya:
#   stop layanan -> backup DB -> simpan biner lama -> pasang biner baru -> start -> cek /healthz
# Bila gagal di tengah jalan: biner lama dan database dari backup tadi dipulihkan.
#
# Pasang di VPS:  sudo install -o root -g root -m 755 deploy/miykost-deploy.sh /usr/local/sbin/miykost-deploy
set -euo pipefail
umask 077
cd /

BIN=/usr/local/bin/miykost
DB=/var/lib/miykost/miykost.db
DB_URL="sqlite://$DB?mode=rwc"
BACKUP_DIR=/var/backups/miykost
HEALTH_URL=http://127.0.0.1:3000/healthz
MAX_BYTES=$((100 * 1024 * 1024))
KEEP_PREDEPLOY=5

# Hanya satu deploy dalam satu waktu.
exec 9>/run/miykost-deploy.lock
if ! flock -n 9; then
	echo "GAGAL: deploy lain sedang berjalan" >&2
	exit 1
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
NEW="$WORK/miykost"

# 1. Terima biner. Dibaca ke file milik root, jadi isi stdin tidak bisa menunjuk ke file lain.
head -c "$((MAX_BYTES + 1))" >"$NEW"
size=$(stat -c %s "$NEW")
if [ "$size" -eq 0 ] || [ "$size" -gt "$MAX_BYTES" ]; then
	echo "GAGAL: ukuran biner tidak wajar ($size byte)" >&2
	exit 1
fi
if [ "$(head -c 4 "$NEW" | od -An -tx1 | tr -d ' \n')" != "7f454c46" ]; then
	echo "GAGAL: yang diterima bukan program Linux (ELF)" >&2
	exit 1
fi
# Arsitektur program (ELF e_machine, byte 18-19) harus cocok dengan VPS.
case "$(uname -m)" in
x86_64) want=3e00 ;;
aarch64) want=b700 ;;
*) want="" ;;
esac
got=$(od -An -tx1 -j18 -N2 "$NEW" | tr -d ' \n')
if [ -n "$want" ] && [ "$got" != "$want" ]; then
	echo "GAGAL: program dibuat untuk arsitektur lain (e_machine $got), VPS ini $(uname -m)" >&2
	exit 1
fi
echo "Biner diterima: $size byte"

SNAP=""
HAVE_PREV=0

restore_previous() {
	echo "Memulihkan versi sebelumnya..." >&2
	systemctl stop miykost || true
	if [ "$HAVE_PREV" -eq 1 ]; then
		install -o root -g root -m 755 "$BIN.prev" "$BIN"
	fi
	if [ -n "$SNAP" ]; then
		rm -f "$DB-wal" "$DB-shm"
		install -o miykost -g miykost -m 600 "$WORK/snapshot.db" "$DB"
	fi
	if systemctl start miykost; then
		echo "Versi sebelumnya berjalan lagi." >&2
	else
		echo "PERHATIAN: layanan tidak mau jalan, cek: journalctl -u miykost -n 50" >&2
	fi
}

fail() {
	echo "GAGAL: $1" >&2
	restore_previous
	exit 1
}

# 2. Hentikan layanan supaya backup konsisten dan tidak ada data yang hilang.
echo "Menghentikan layanan..."
systemctl stop miykost

# 3. Backup database dengan biner lama (yang pasti cocok dengan isi database).
if [ -f "$DB" ] && [ -x "$BIN" ]; then
	snap="$BACKUP_DIR/predeploy-$(date -u +%Y%m%dT%H%M%SZ).db"
	runuser -u miykost -- env DATABASE_URL="$DB_URL" "$BIN" backup "$snap" >/dev/null ||
		fail "backup database"
	# Salinan untuk pemulihan dibaca sebagai user miykost: root tidak membuka file
	# di folder milik miykost secara langsung.
	runuser -u miykost -- cat "$snap" >"$WORK/snapshot.db" || fail "menyalin backup"
	SNAP=$snap
	echo "Backup database: $SNAP"
fi

# 4. Simpan biner lama, pasang yang baru.
if [ -x "$BIN" ]; then
	install -o root -g root -m 755 "$BIN" "$BIN.prev" || fail "menyimpan biner lama"
	HAVE_PREV=1
fi
install -o root -g root -m 755 "$NEW" "$BIN" || fail "memasang biner baru"

# 5. Jalankan dan pastikan sehat (migrasi database berjalan saat start).
systemctl start miykost || fail "menjalankan layanan"
if ! curl -fsS --retry 15 --retry-all-errors --retry-delay 1 --max-time 5 "$HEALTH_URL" >/dev/null; then
	journalctl -u miykost -n 30 --no-pager >&2 || true
	fail "cek kesehatan /healthz"
fi

# 6. Simpan hanya beberapa backup pra-deploy terakhir.
# Nama berisi waktu UTC, jadi urutan abjad = urutan waktu.
shopt -s nullglob
snaps=("$BACKUP_DIR"/predeploy-*.db)
if [ "${#snaps[@]}" -gt "$KEEP_PREDEPLOY" ]; then
	rm -f -- "${snaps[@]:0:${#snaps[@]}-KEEP_PREDEPLOY}"
fi

echo "Deploy selesai: MiyKost versi baru berjalan."
