#!/bin/bash
# Consistent copy of the Rust app's SQLite database while the app is running.
# Uses SQLite VACUUM INTO: no downtime, no half-written pages.
#
#   ./backup.sh /backups/maybe-2026-12-26.sqlite3 [source.sqlite3]
#
# The source defaults to the copy taken from the running container (CONTAINER,
# default maybe-rust), or pass a file path as the second argument.
set -euo pipefail

OUT="${1:?usage: backup.sh OUT.sqlite3 [SOURCE.sqlite3]}"
CONTAINER="${CONTAINER:-maybe-rust}"
SRC="${2:-}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

if [ -z "$SRC" ]; then
    SRC="$WORK/app.sqlite3"
    docker cp "$CONTAINER:/data/app.sqlite3" "$SRC"
fi
[ -f "$SRC" ] || { echo "no database at $SRC" >&2; exit 1; }

# VACUUM INTO needs a target that does not exist yet.
rm -f "$OUT"
python3 - "$SRC" "$OUT" <<'PY'
import sqlite3, sys
src, out = sys.argv[1], sys.argv[2]
con = sqlite3.connect(src, isolation_level=None)
con.execute("VACUUM INTO ?", (out,))
con.close()
check = sqlite3.connect(out)
result = check.execute("PRAGMA integrity_check").fetchone()[0]
check.close()
if result != "ok":
    sys.exit(f"integrity check failed: {result}")
PY
echo "backup: $OUT ($(du -h "$OUT" | cut -f1))"
