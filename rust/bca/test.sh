#!/bin/bash
# Tests the reader and run.sh with an invented site, throwaway containers and a throwaway volume. Needs no internet, and
# never opens the site of the bank.
set -euo pipefail
cd "$(dirname "$0")"

if command -v cargo >/dev/null 2>&1; then
  cargo test --quiet
  cargo build --release --quiet
elif [ ! -x target/release/bca_fetch ]; then
  echo "build bca_fetch first: cargo build --release" >&2
  exit 1
fi

IMAGE=maybe-reference-bca
WORK="$(mktemp -d)"
export VOLUME="maybe-reference-bca-$$" STATE="$WORK/state" ENV_FILE="$WORK/login" IMAGE="$IMAGE-test" NAME="maybe-reference-bca-$$"
trap 'docker volume rm -f "$VOLUME" >/dev/null; rm -rf "$WORK"' EXIT

docker build -q -t maybe-reference-bca ${BASE:+--build-arg BASE="$BASE"} . >/dev/null
mkdir "$WORK/context"
cp -R test "$WORK/context/test"
printf 'FROM maybe-reference-bca\nCOPY test /bca/test\nENTRYPOINT ["node", "/bca/test/entry.js"]\n' >"$WORK/context/Dockerfile"
docker build -q -t "$IMAGE" "$WORK/context" >/dev/null

docker run --rm --init --network none --memory 500m --memory-swap 500m --entrypoint node "$IMAGE" --test /bca/test/session.test.js

docker volume create "$VOLUME" >/dev/null
docker run --rm --network none --user 0 -v "$VOLUME:/data" --entrypoint sh "$IMAGE" -c 'chown 65532:65532 /data && chmod 700 /data'
login() { (umask 077 && printf 'BCA_USER_ID=%s\nBCA_PIN=%s\n' "$1" "$2" >"$ENV_FILE"); }
# The files in the inbox, read by the user of the app, which are removed afterwards.
inbox() {
  docker run --rm --network none --user 65532 -v "$VOLUME:/data" --entrypoint sh "$IMAGE" -c 'cd /data/bca && ls -A | wc -l && cat *.json 2>/dev/null; rm -f *'
}
expect() { # code, count of files, text
  local code=0 found
  ./run.sh || code=$?
  found="$(inbox)"
  [ "$code" = "$1" ] && [ "$(head -1 <<<"$found")" = "$2" ] && [[ "$found" == *"$3"* ]] ||
    { echo "run.sh ended with $code instead of $1, or left another file: $found" >&2; exit 1; }
}
login INVENTED1 482913
expect 0 1 '"closing":"1312500.50"'
login KILLED 482913
expect 137 1 'ended with code 137'
login INVENTED1 000111
expect 1 1 'did not accept the login'
expect 0 0 ''
rm "$STATE/login.lock"
login INVENTED1 482913
expect 0 1 '"closing"'
login BADSUM 482913
expect 1 1 'do not add up'
echo "run.sh works"
