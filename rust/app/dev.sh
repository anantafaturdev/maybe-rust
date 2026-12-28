#!/bin/bash
# Runs the app next to the reference stack, and the browser tests of ../e2e against it.
# Start the reference stack first: cd ../reference && ./reference up demo
# Only image, memory-check and phone-test work without it.
#
#   ./dev.sh test [file or option...]   build, start with fresh demo data, run the browser tests
#   ./dev.sh up                         build and start with fresh demo data
#   ./dev.sh assets                     build the stylesheet and scripts into target/assets
#   ./dev.sh memory                     memory that the running app uses
#   ./dev.sh logs | down
#
#   ./dev.sh image                      build the container image maybe-rust
#   ./dev.sh image-test [file or option...]
#                                       build the image, start it with fresh demo data, run the browser tests, and
#                                       show its memory at the start, after the tests and after 600 requests
#   ./dev.sh memory-work                build the image, start it with fresh demo data, run a full sync, and fail
#                                       if it uses more than WORK_LIMIT (60 MiB)
#   ./dev.sh memory-check               build the image, start it with an empty database, and fail if it uses more
#                                       than MEMORY_LIMIT (20 MiB) at rest, before or after 600 requests
#   ./dev.sh phone-test [option...]     build the image, start it with an empty database, and run the browser tests
#                                       of phone screens, which make their own data
#
# The app runs in a container of its own on the network of the reference stack, which has no internet. There it
# finds a fake mail server, fake prices, a fake AI service, and browsers find it as http://maybe.test:3000. A name without a dot would
# not work, because browsers turn some of those into https.
set -euo pipefail
cd "$(dirname "$0")"

STACK="${REFERENCE_STACK:-maybe-reference}"
# Outside of the repository, because databases can hold real data.
DIR="${REFERENCE_DIR:-$HOME/maybe-reference}/rust"
NAME="$STACK-rust"
HOST=maybe.test
IMAGE=maybe-rust
FAKES=(-e BITCOIN_PRICE_URL=http://fakes:8081 -e ETF_PRICE_URL=http://fakes:8081
  -e SMTP_ADDRESS=fakes -e SMTP_PORT=2525 -e EMAIL_SENDER=reference@example.com
  -e OPENAI_ACCESS_TOKEN=fake -e OPENAI_BASE_URL=http://fakes:8080 -e OPENAI_MODEL=fake-model
  -e OPENAI_FAST_MODEL=fake-model)
PATH="$PATH:$HOME/.cargo/bin"

# Needs Node.js 22 or newer. Installs Tailwind again only when the list of packages changed.
build_assets() {
  local installed=assets/node_modules/.package-lock.json
  [ "$installed" -nt assets/package-lock.json ] || (cd assets && npm ci --ignore-scripts --no-audit --no-fund && touch node_modules/.package-lock.json)
  node assets/build.mjs target/assets
}

import_demo() {
  cargo build --release
  (umask 077 && mkdir -p "$DIR/data")
  rm -f "$DIR/data/$1".sqlite3*
  ./target/release/app import --container "$STACK-db" --database input_demo "$DIR/data/$1.sqlite3" | tail -1
}

# The app uses the real time, so the browser does too. Only the test that drags within a day needs the last day of the
# demo data, 26 December 2026: CLOCK_OFFSET, in seconds, sets the clock of the browser back, such as -86400 for a day.
# With it, the tests for two-factor codes and for the date in a new transaction fail, because the app has another time.
browser_tests() { # host [file or option...]
  local host="$1"
  shift
  docker run --rm --init --network "${STACK}_ref" --memory 1200m --shm-size 256m \
    -e CLOCK_OFFSET="${CLOCK_OFFSET:-0}" -e BASE_URL="http://$host:3000" \
    -v "$PWD/../e2e/tests:/e2e/tests:ro" -v "$PWD/../e2e/playwright.config.mjs:/e2e/playwright.config.mjs:ro" \
    maybe-e2e npx playwright test "$@"
}

down() { docker rm -f "$NAME" >/dev/null 2>&1 || true; }

up() {
  build_assets
  down
  import_demo demo
  docker run -d --name "$NAME" --network "${STACK}_ref" --network-alias "$HOST" --memory 200m \
    -v "$PWD/target/release/app:/app:ro" -v "$DIR/data:/data" -v "$PWD/target/assets:/assets:ro" \
    -e ASSETS_DIR=/assets -e APP_DOMAIN="$HOST:3000" -e HTTPS=false "${FAKES[@]}" \
    --entrypoint /app maybe-e2e serve /data/demo.sqlite3 >/dev/null
  for _ in $(seq 50); do
    [[ "$(docker logs "$NAME" 2>&1)" != *"listening on"* ]] || return 0
    sleep 0.1
  done
  docker logs "$NAME" >&2
  return 1
}

# Starts the image under a name of its own, so the app of "up" can keep running. Removed when this script ends.
start_image() { # name [docker option...]
  local name="$1"
  shift
  docker rm -fv "$name" >/dev/null 2>&1 || true
  # shellcheck disable=SC2064 # the name is known now
  trap "docker rm -fv $name >/dev/null 2>&1 || true" EXIT
  docker create --name "$name" --memory 200m -e HTTPS=false "$@" "$IMAGE" >/dev/null
}

wait_until_healthy() { # name
  docker start "$1" >/dev/null
  for _ in $(seq 100); do
    [ "$(docker inspect -f '{{.State.Health.Status}}' "$1")" != healthy ] || return 0
    sleep 0.1
  done
  docker logs "$1" >&2
  return 1
}

# Prints the memory of a container and leaves the higher of the two figures in USED, in KiB.
# "process" is the resident memory of the app. "container" is what Docker's limit counts, without file cache that
# the system can take back, plus swap: the same as in ../reference/measure_memory.py.
measure() { # name label
  local pid group rss swap container
  pid="$(docker inspect -f '{{.State.Pid}}' "$1")"
  group="/sys/fs/cgroup$(sed -n 's/^0:://p' "/proc/$pid/cgroup")"
  rss="$(awk '/^VmRSS/ { print $2 }' "/proc/$pid/status")"
  swap="$(awk '/^VmSwap/ { print $2 }' "/proc/$pid/status")"
  container="$(cat "$group/memory.current" "$group/memory.swap.current" "$group/memory.stat" |
    awk 'NF == 1 { sum += $1 } $1 == "inactive_file" { sum -= $2 } END { print int(sum / 1024) }')"
  awk -v label="$2" -v rss="$rss" -v swap="$swap" -v container="$container" 'BEGIN {
    printf "%-22s process %5.1f MiB (swap %.1f)   container %5.1f MiB\n", label, rss / 1024, swap / 1024, container / 1024 }'
  USED=$((rss > container ? rss : container))
}

# Loads the home page with everything on it, and the settings, 600 requests in total, six at a time like a browser.
visit() { # name cookies
  local base html list period page
  base="$(base_url "$1")"
  html="$(curl -sSf -b "$2" "$base/")"
  list="$(
    for period in last_7_days last_30_days last_90_days last_365_days last_5_years; do echo "/?period=$period"; done
    for page in profile preferences security hosting; do echo "/settings/$page"; done
    grep -oE '(src|href)="/(assets|accounts/[^"/]+/sparkline|accountable_sparklines)[^"]*"' <<<"$html" | cut -d'"' -f2 | sort -u
  )"
  # Every answer must be a page or a file, not a redirect or an error.
  awk '{ line[NR] = $0 } END { for (i = 0; i < 600; i++) print line[i % NR + 1] }' <<<"$list" | sed "s|.*|url = \"$base&\"\noutput = /dev/null|" |
    curl -sS -b "$2" --parallel --parallel-max 6 -w '%{http_code}\n' -K - | sort | uniq -c |
    awk '{ print "  " $1 " answers with status " $2; if ($2 != 200) bad = 1; else good = $1 } END { exit bad || good != 600 }'
}

base_url() { echo "http://$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$1"):3000"; }

# Threads that have nothing to do stop after ten seconds.
settle() { sleep 12; }

image_test() { # [file or option...]
  local name="$STACK-image-test" host=maybe-image.test jar failed=0
  docker build -t "$IMAGE" .
  import_demo image-test
  start_image "$name" --network "${STACK}_ref" --network-alias "$host" -e APP_DOMAIN="$host:3000" "${FAKES[@]}"
  # The image has no shell, so another one puts the database into the volume, owned by the user of the app.
  docker run --rm --network none --volumes-from "$name" -v "$DIR/data/image-test.sqlite3:/demo.sqlite3:ro" --entrypoint install \
    maybe-e2e -o 65532 -g 65532 -m 600 /demo.sqlite3 /data/app.sqlite3
  wait_until_healthy "$name"
  settle
  measure "$name" "started"
  browser_tests "$host" "$@" || failed=1
  settle
  measure "$name" "after the tests"
  jar="$(mktemp)"
  curl -sSf -o /dev/null -c "$jar" -d email=user@maybe.local -d password=password "$(base_url "$name")/sessions"
  visit "$name" "$jar" || failed=1
  rm -f "$jar"
  settle
  measure "$name" "after 600 requests"
  return "$failed"
}

memory_check() {
  local name="$STACK-memory-check" limit=$((${MEMORY_LIMIT:-20} * 1024)) jar base failed=0
  docker build -t "$IMAGE" .
  start_image "$name"
  wait_until_healthy "$name"
  settle
  measure "$name" "started"
  [ "$USED" -le "$limit" ] || failed=1

  jar="$(mktemp)"
  base="$(base_url "$name")"
  curl -sSf -o /dev/null -c "$jar" -d 'user[email]=memory@example.com' -d 'user[password]=Password1!' "$base/registration"
  curl -sSf -o /dev/null -b "$jar" -d _method=patch -d 'user[onboarded_at]=now' "$base/users/me"
  visit "$name" "$jar" || failed=1
  rm -f "$jar"
  settle
  measure "$name" "after 600 requests"
  [ "$USED" -le "$limit" ] || failed=1

  if [ "$failed" = 0 ]; then
    echo "passed: at most $((limit / 1024)) MiB"
  else
    echo "FAILED: more than $((limit / 1024)) MiB, or a page did not work" >&2
  fi
  return "$failed"
}

# The same work as ../reference/measure_memory.py gives the Rails app. The kernel keeps the highest figure of the
# container, which also counts file cache, so the real need is at most that.
memory_work() {
  local name="$STACK-memory-work" host=maybe-work.test limit=$((${WORK_LIMIT:-60} * 1024)) failed=0 pid group peak busy=
  docker build -t "$IMAGE" .
  import_demo memory-work
  start_image "$name" --network "${STACK}_ref" --network-alias "$host" -e APP_DOMAIN="$host:3000" "${FAKES[@]}"
  docker run --rm --network none --volumes-from "$name" -v "$DIR/data/memory-work.sqlite3:/demo.sqlite3:ro" --entrypoint install \
    maybe-e2e -o 65532 -g 65532 -m 600 /demo.sqlite3 /data/app.sqlite3
  wait_until_healthy "$name"
  settle
  measure "$name" "started"
  pid="$(docker inspect -f '{{.State.Pid}}' "$name")"
  group="/sys/fs/cgroup$(sed -n 's/^0:://p' "/proc/$pid/cgroup")"
  docker run --rm --network "${STACK}_ref" -e BASE_URL="http://$host:3000" -v "$PWD/../reference:/reference:ro" \
    maybe-e2e node /reference/workload.mjs sync
  # The sync runs after the answer.
  sleep 3
  while [ "$(docker top "$name" -o pid,time | awk 'NR == 2 { print $2 }')" != "${busy:-}" ]; do
    busy="$(docker top "$name" -o pid,time | awk 'NR == 2 { print $2 }')"
    sleep 3
  done
  measure "$name" "after the sync"
  peak="$(($(cat "$group/memory.peak") / 1024))"
  awk -v peak="$peak" -v process="$(awk '/^VmHWM/ { print $2 }' "/proc/$pid/status")" \
    'BEGIN { printf "%-22s process %5.1f MiB          container %5.1f MiB\n", "  highest so far", process / 1024, peak / 1024 }'
  [ "$peak" -le "$limit" ] || failed=1
  if [ "$failed" = 0 ]; then
    echo "passed: at most $((limit / 1024)) MiB"
  else
    echo "FAILED: more than $((limit / 1024)) MiB" >&2
  fi
  return "$failed"
}

# The image has a tag of its own, so that this does not replace the one that compose.yaml runs.
phone_test() { # [option...]
  local name="$STACK-phone-test" image="$IMAGE:phone-test" failed=0
  docker build -t "$image" .
  docker build -t maybe-e2e ../e2e
  # A network without internet, shared by the app and the browser.
  docker network inspect "$name" >/dev/null 2>&1 || docker network create --internal "$name" >/dev/null
  IMAGE="$image" start_image "$name" --network "$name" --network-alias "$HOST" -e APP_DOMAIN="$HOST:3000"
  # shellcheck disable=SC2064 # the name is known now
  trap "docker rm -fv $name >/dev/null 2>&1 || true; docker network rm $name >/dev/null 2>&1 || true" EXIT
  wait_until_healthy "$name"
  docker run --rm --init --network "$name" --memory 1200m --shm-size 256m -e BASE_URL="http://$HOST:3000" \
    -v "$PWD/../e2e/tests:/e2e/tests:ro" -v "$PWD/../e2e/playwright.config.mjs:/e2e/playwright.config.mjs:ro" \
    maybe-e2e npx playwright test phone "$@" || failed=1
  [ "$failed" = 0 ] || docker logs "$name" >&2
  return "$failed"
}

case "${1:-}" in
  up) up ;;
  assets) build_assets ;;
  test)
    shift
    up
    browser_tests "$HOST" "$@"
    ;;
  memory)
    pid="$(docker inspect -f '{{.State.Pid}}' "$NAME")"
    grep -E '^(VmHWM|VmRSS|RssAnon|RssFile|VmSwap|Threads)' "/proc/$pid/status"
    ;;
  image) docker build -t "$IMAGE" . ;;
  image-test)
    shift
    image_test "$@"
    ;;
  memory-check) memory_check ;;
  memory-work) memory_work ;;
  phone-test)
    shift
    phone_test "$@"
    ;;
  logs) docker logs "$NAME" ;;
  down) down ;;
  *) sed -n '2,/^$/s/^# \{0,1\}//p' "$0" ;;
esac
