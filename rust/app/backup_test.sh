#!/bin/bash
# Tests backup.sh with the real image: saves things in a running app that are only in its write-ahead log, makes a
# backup, restores it into another container, and looks for them there. Also tests the backup of a file.
#
#   ./backup_test.sh          build the image and test. IMAGE=name uses an image that is already there
set -euo pipefail
cd "$(dirname "$0")"

STACK="${REFERENCE_STACK:-maybe-reference}"
SOURCE="$STACK-backup-test" RESTORED="$STACK-restore-test"
TMP="$(mktemp -d)"
# shellcheck disable=SC2064 # the names are known now
trap "docker rm -fv $SOURCE $RESTORED >/dev/null 2>&1 || true; rm -rf $TMP" EXIT
docker rm -fv "$SOURCE" "$RESTORED" >/dev/null 2>&1 || true

if [ -z "${IMAGE:-}" ]; then
  IMAGE=maybe-rust
  docker build -q -t "$IMAGE" . >/dev/null
fi

fail() { echo "FAILED: $*" >&2; exit 1; }
base() { echo "http://$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$1"):3000"; }
start() { # name
  docker start "$1" >/dev/null
  for _ in $(seq 100); do
    [ "$(docker inspect -f '{{.State.Health.Status}}' "$1")" != healthy ] || return 0
    sleep 0.1
  done
  docker logs "$1" >&2
  fail "$1 did not start"
}
# Puts files into the volume, owned by the user of the app. The image has no program that could do it.
fill() { # name folder
  docker cp -q "$2/." "$1:/data/"
  docker run --rm --network none --volumes-from "$1" --entrypoint chown maybe-e2e -R 65532:65532 /data
}
users() { # file
  python3 -I -c 'import sqlite3, sys; print(sqlite3.connect(sys.argv[1]).execute("SELECT count(*) FROM users WHERE email = ?", ("wal@example.com",)).fetchone()[0])' "$1"
}

docker create --name "$SOURCE" --memory 200m -e HTTPS=false "$IMAGE" >/dev/null
mkdir -p "$TMP/files/storage/ab/cd"
echo "an upload" >"$TMP/files/storage/ab/cd/abcd1234"
echo '{"rules": []}' >"$TMP/files/gmail.json"
fill "$SOURCE" "$TMP/files"
start "$SOURCE"

curl -sSf -o /dev/null -c "$TMP/cookies" -d 'user[email]=wal@example.com' -d 'user[password]=Password1!' "$(base "$SOURCE")/registration"
curl -sSf -o /dev/null -b "$TMP/cookies" -d _method=patch -d 'user[onboarded_at]=now' "$(base "$SOURCE")/users/me"

# Without this, the test would not show that the write-ahead log matters.
mkdir "$TMP/plain"
docker cp -q "$SOURCE:/data/app.sqlite3" "$TMP/plain/app.sqlite3"
[ "$(users "$TMP/plain/app.sqlite3" 2>/dev/null || echo 0)" = 0 ] || fail "the new user is in the main file already"

CONTAINER="$SOURCE" ./backup.sh "$TMP/backup"
[ "$(users "$TMP/backup/app.sqlite3")" = 1 ] || fail "the backup misses what was saved last"
[ "$(stat -c %a "$TMP/backup/app.sqlite3.secret")" = 600 ] || fail "others can read the key"
! CONTAINER="$SOURCE" ./backup.sh "$TMP/backup" 2>/dev/null || fail "an older backup was written over"
! CONTAINER="$STACK-does-not-exist" ./backup.sh "$TMP/none" 2>/dev/null || fail "no error without a container"
[ -z "$(find "$TMP" -maxdepth 1 -name '*none*')" ] || fail "a failed backup left something"

docker create --name "$RESTORED" --memory 200m -e HTTPS=false "$IMAGE" >/dev/null
fill "$RESTORED" "$TMP/backup"
start "$RESTORED"
# The browser is still signed in, which needs the user, the session and the key.
# curl would not send a cookie to another address.
session="$(awk '$6 == "session_token" { print $7 }' "$TMP/cookies")"
status="$(curl -sS -o /dev/null -w '%{http_code}' -H "Cookie: session_token=$session" "$(base "$RESTORED")/settings/profile")"
[ "$status" = 200 ] || fail "the restored app does not know the session (status $status)"
for file in storage/ab/cd/abcd1234 gmail.json; do
  docker cp -q "$RESTORED:/data/$file" "$TMP/restored"
  cmp "$TMP/files/$file" "$TMP/restored" || fail "$file differs"
done
echo "container: restored with the session, the key and the files"

# A file of this machine, here the demo data if there are any.
SRC="${REFERENCE_DIR:-$HOME/maybe-reference}/rust/data/demo.sqlite3"
[ -f "$SRC" ] || SRC="$TMP/backup/app.sqlite3"
./backup.sh "$TMP/from-file" "$SRC"
python3 -I - "$SRC" "$TMP/from-file/app.sqlite3" <<'PY'
import sqlite3, sys
def counts(path):
    con = sqlite3.connect(path)
    names = [r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type='table'")]
    result = {n: con.execute(f'SELECT count(*) FROM "{n}"').fetchone()[0] for n in names}
    con.close()
    return result
a, b = (counts(path) for path in sys.argv[1:])
if a != b:
    sys.exit(f"restore differs: { {k: (a.get(k), b.get(k)) for k in set(a) | set(b) if a.get(k) != b.get(k)} }")
print(f"file: {len(a)} tables, {sum(a.values())} rows are the same")
PY
echo "passed"
