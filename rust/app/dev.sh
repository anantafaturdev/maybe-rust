#!/bin/bash
# Runs the app next to the reference stack, and the browser tests of ../e2e against it.
# Start the reference stack first: cd ../reference && ./reference up demo
#
#   ./dev.sh test [file or option...]   build, start with fresh demo data, run the browser tests
#   ./dev.sh up                         build and start with fresh demo data
#   ./dev.sh memory                     memory that the running app uses
#   ./dev.sh logs | down
#
# The app runs in a container of its own on the network of the reference stack, which has no internet. There it
# finds the fake mail server, and browsers find it as http://maybe.test:3000. A name without a dot would not
# work, because browsers turn some of those into https.
set -euo pipefail
cd "$(dirname "$0")"

STACK="${REFERENCE_STACK:-maybe-reference}"
IMAGE="${REFERENCE_IMAGE:-ghcr.io/maybe-finance/maybe:0.6.0-patched}"
# Outside of the repository, because databases can hold real data.
DIR="${REFERENCE_DIR:-$HOME/maybe-reference}/rust"
NAME="$STACK-rust"
HOST=maybe.test
PATH="$PATH:$HOME/.cargo/bin"

# The stylesheets and scripts of the Rails app, until this app builds its own.
copy_assets() {
  [ ! -f "$DIR/assets/importmap.json" ] || return 0
  mkdir -p "$DIR/assets"
  docker run --rm --entrypoint tar "$IMAGE" -C /rails/public/assets -c . | tar -x --no-same-owner -C "$DIR/assets"
  docker exec "$STACK-web" bin/importmap json | sed -n '/^{/,$p' >"$DIR/assets/importmap.new"
  mv "$DIR/assets/importmap.new" "$DIR/assets/importmap.json"
}

down() { docker rm -f "$NAME" >/dev/null 2>&1 || true; }

up() {
  cargo build --release
  umask 077
  mkdir -p "$DIR/data"
  copy_assets
  down
  rm -f "$DIR"/data/demo.sqlite3*
  ./target/release/app import --container "$STACK-db" --database input_demo "$DIR/data/demo.sqlite3" | tail -1
  docker run -d --name "$NAME" --network "${STACK}_ref" --network-alias "$HOST" --memory 200m \
    -v "$PWD/target/release/app:/app:ro" -v "$DIR/data:/data" -v "$DIR/assets:/assets:ro" \
    -e ASSETS_DIR=/assets -e APP_DOMAIN="$HOST:3000" -e HTTPS=false \
    -e SMTP_ADDRESS=fakes -e SMTP_PORT=2525 -e EMAIL_SENDER=reference@example.com \
    --entrypoint /app maybe-e2e serve /data/demo.sqlite3 >/dev/null
  for _ in $(seq 50); do
    [[ "$(docker logs "$NAME" 2>&1)" != *"listening on"* ]] || return 0
    sleep 0.1
  done
  docker logs "$NAME" >&2
  return 1
}

case "${1:-}" in
  up) up ;;
  test)
    shift
    up
    # The app uses the real time, so the browser does too.
    docker run --rm --init --network "${STACK}_ref" --memory 1200m --shm-size 256m \
      -e CLOCK_OFFSET=0 -e BASE_URL="http://$HOST:3000" \
      -v "$PWD/../e2e/tests:/e2e/tests:ro" -v "$PWD/../e2e/playwright.config.mjs:/e2e/playwright.config.mjs:ro" \
      maybe-e2e npx playwright test "$@"
    ;;
  memory)
    pid="$(docker inspect -f '{{.State.Pid}}' "$NAME")"
    grep -E '^(VmHWM|VmRSS|RssAnon|RssFile|VmSwap|Threads)' "/proc/$pid/status"
    ;;
  logs) docker logs "$NAME" ;;
  down) down ;;
  *) sed -n '2,/^$/s/^# \{0,1\}//p' "$0" ;;
esac
