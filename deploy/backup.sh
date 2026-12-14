#!/usr/bin/env bash
# Backup harian MiyKost: snapshot DB -> gzip -> upload ke penyimpanan cloud -> hapus yang > 30 hari.
set -euo pipefail
# File backup berisi data penghuni: jangan bisa dibaca user lain.
umask 077

BACKUP_DIR=/var/backups/miykost
DB_URL="sqlite:///var/lib/miykost/miykost.db?mode=rwc"
BIN=/usr/local/bin/miykost
REMOTE="miykost-backup:miykost/"
KEEP_DAYS=30

STAMP=$(date +%F)
FILE="$BACKUP_DIR/miykost-$STAMP.db"

mkdir -p "$BACKUP_DIR"
rm -f "$FILE" "$FILE.gz"

DATABASE_URL="$DB_URL" "$BIN" backup "$FILE"
gzip -f "$FILE"

rclone copy "$FILE.gz" "$REMOTE"

# Bersihkan salinan lokal dan remote yang lebih tua dari KEEP_DAYS hari.
find "$BACKUP_DIR" -name 'miykost-*.db.gz' -mtime +"$KEEP_DAYS" -delete
rclone delete "$REMOTE" --min-age "${KEEP_DAYS}d"

echo "Backup selesai: $FILE.gz"
