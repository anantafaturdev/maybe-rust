#!/bin/bash
# Restore test for backup.sh: make a backup of the demo database, restore it
# into a fresh file, and compare the table counts with the source.
set -euo pipefail
cd "$(dirname "$0")"
SRC="${1:-$HOME/maybe-reference/rust/data/demo.sqlite3}"
[ -f "$SRC" ] || { echo "no demo database at $SRC (run ./dev.sh up first)" >&2; exit 1; }
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

./backup.sh "$TMP/backup.sqlite3" "$SRC"
python3 - "$SRC" "$TMP/backup.sqlite3" <<'PY'
import sqlite3, sys
src, out = sys.argv[1], sys.argv[2]
def counts(path):
    con = sqlite3.connect(path)
    names = [r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type='table'")]
    result = {n: con.execute(f'SELECT count(*) FROM "{n}"').fetchone()[0] for n in names}
    con.close()
    return result
a, b = counts(src), counts(out)
if a != b:
    diff = {k: (a.get(k), b.get(k)) for k in set(a) | set(b) if a.get(k) != b.get(k)}
    sys.exit(f"restore differs: {diff}")
print(f"restore ok: {len(a)} tables, {sum(a.values())} rows")
PY
