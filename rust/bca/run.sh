#!/bin/bash
# Reads the BCA statement once, for cron. See README.md.
#
#   ENV_FILE  file with BCA_USER_ID and BCA_PIN, readable only by root   /etc/maybe-bca.env
#   STATE     folder for the lock file                                   /var/lib/maybe-bca
#   VOLUME    data volume of the app                                     maybe-rust_app-data
#
# The container only sees the folder bca/ of the volume, not the database.
set -euo pipefail

ENV_FILE="${ENV_FILE:-/etc/maybe-bca.env}"
STATE="${STATE:-/var/lib/maybe-bca}"
VOLUME="${VOLUME:-maybe-rust_app-data}"
IMAGE="${IMAGE:-maybe-bca}"
NAME="${NAME:-maybe-bca}"
APP_USER=65532:65532

mkdir -p "$STATE"
chown "$APP_USER" "$STATE"
chmod 700 "$STATE"
exec 9>"$STATE/running"
flock -n 9 || { echo "another run is not done yet" >&2; exit 0; }
if [ -e "$STATE/login.lock" ]; then
  echo "nothing was done, because the last login did not work: check the PIN, then remove $STATE/login.lock"
  exit 0
fi
[ -r "$ENV_FILE" ] || { echo "no file with the login: $ENV_FILE" >&2; exit 1; }
# Otherwise Docker would make a new, empty volume.
docker volume inspect "$VOLUME" >/dev/null

common=(--rm --init --pull never --cap-drop ALL --security-opt no-new-privileges --user "$APP_USER" --memory 500m --memory-swap 500m)
docker run "${common[@]}" --network none -v "$VOLUME:/data" --entrypoint mkdir "$IMAGE" -p /data/bca
inbox=(--mount "type=volume,src=$VOLUME,dst=/inbox,volume-subpath=bca")

# A container of that name can only be a rest, because of the lock above.
docker rm -f "$NAME" >/dev/null 2>&1 || true
code=0
timeout --signal TERM --kill-after 60 360 \
  docker run "${common[@]}" --name "$NAME" --env-file "$ENV_FILE" "${inbox[@]}" -v "$STATE:/state" "$IMAGE" || code=$?
case "$code" in
  # What went wrong is in the file for the app already.
  0 | 1 | 3) exit "$code" ;;
esac
docker rm -f "$NAME" >/dev/null 2>&1 || true
message="the program that reads the statement ended with code $code, perhaps because it had too little memory"
[ ! -e "$STATE/login.lock" ] || message="$message. Nobody saw whether the login worked, so nothing signs in again until you remove login.lock"
docker run "${common[@]}" --network none "${inbox[@]}" "$IMAGE" --report "$message"
exit "$code"
