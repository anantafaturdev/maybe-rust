#!/bin/bash
# Backs up everything of the Rust app while it runs: the database, the key that signs sessions, the uploaded files
# and exports, and the rules of the Gmail import. See "Backup" in README.md for how to restore it.
#
#   ./backup.sh /backups/maybe-2026-12-26                    from the running container (CONTAINER, default maybe-rust)
#   ./backup.sh /backups/maybe-2026-12-26 /srv/app.sqlite3   from a database file of this machine, and what is next to it
#
# The first argument is a new folder. It only appears when everything is in it. The files hold financial data and
# secrets, and only their owner can read them.
#
# The database is copied by the app itself with VACUUM INTO. Copying the file app.sqlite3 is not enough: what was
# saved last is only in app.sqlite3-wal, and the copy would be without it and still look fine.
set -euo pipefail
umask 077

OUT="${1:?usage: backup.sh OUT_FOLDER [SOURCE.sqlite3]}"
SRC="${2:-}"
CONTAINER="${CONTAINER:-maybe-rust}"

fail() { echo "backup failed: $*" >&2; exit 1; }

OUT="${OUT%/}"
[ ! -e "$OUT" ] || fail "$OUT exists already"
mkdir -p "$(dirname "$OUT")"
WORK="$(mktemp -d "$OUT.unfinished.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

# One setting of the container.
setting() { # name default
  local value
  value="$(docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$CONTAINER" | sed -n "s/^$1=//p" | tail -1)"
  echo "${value:-$2}"
}

# Copies a file or folder that may be missing. Any other problem ends the backup.
copy_if_there() { # path in the container, name in the backup
  local problem
  if ! problem="$(docker cp -q "$CONTAINER:$1" "$WORK/$2" 2>&1)"; then
    [[ "$problem" == *"Could not find the file"* ]] || fail "$problem"
    echo "not there, so not in the backup: $1"
  fi
}

if [ -z "$SRC" ]; then
  database="$(setting DATABASE_PATH /data/app.sqlite3)"
  data="$(dirname "$database")"
  # Written to the output, because the image has no program that could remove a file afterwards.
  docker exec "$CONTAINER" /app backup - >"$WORK/app.sqlite3" || fail "the app could not copy its database"
  docker cp -q "$CONTAINER:$database.secret" "$WORK/app.sqlite3.secret" || fail "no key file"
  copy_if_there "$(setting STORAGE_DIR "$data/storage")" storage
  copy_if_there "$(setting GMAIL_RULES "$data/gmail.json")" gmail.json
else
  [ -f "$SRC" ] || fail "no database at $SRC"
  python3 -I - "$SRC" "$WORK/app.sqlite3" <<'PY'
import sqlite3, sys
con = sqlite3.connect(sys.argv[1], isolation_level=None)
con.execute("VACUUM INTO ?", (sys.argv[2],))
con.close()
PY
  data="$(dirname "$SRC")"
  for pair in "$SRC.secret:app.sqlite3.secret" "$data/storage:storage" "$data/gmail.json:gmail.json"; do
    if [ -e "${pair%%:*}" ]; then
      cp -R "${pair%%:*}" "$WORK/${pair##*:}"
    else
      echo "not there, so not in the backup: ${pair%%:*}"
    fi
  done
fi

# Checked here as well, because the file could have been cut off on its way.
python3 -I - "$WORK/app.sqlite3" <<'PY' || fail "the copy of the database is damaged"
import sqlite3, sys
con = sqlite3.connect(sys.argv[1])
result = con.execute("PRAGMA integrity_check").fetchone()[0]
con.execute("SELECT count(*) FROM users").fetchone()
con.close()
if result != "ok":
    sys.exit(result)
PY
chmod -R go= "$WORK"
mv -T "$WORK" "$OUT"
echo "backup: $OUT ($(du -sh "$OUT" | cut -f1))"
