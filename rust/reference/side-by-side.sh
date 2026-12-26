#!/bin/bash
# Nightly side-by-side check between the Rails reference app and the Rust app.
#
# 1. Copies the live database read-only (or reuses the copy with --from-copy).
# 2. Lets Rails calculate its totals, charts and transfers from that copy.
# 3. Converts the same copy to SQLite and lets the Rust app calculate the same.
# 4. Reports every difference.
#
# Usage: ./side-by-side.sh [--from-copy]
#   --from-copy  use the already loaded input_live instead of reading live again
#
# Nothing here writes to the live app or its database. The live dump runs in a
# read-only transaction (see load_live in ./reference), and the Rust tests make
# their own SQLite copy.
#
# Both apps calculate for the real date, or for SIDE_BY_SIDE_DATE. Rails gets the
# clock of that day at 10:00 UTC, when it is the same date in Jakarta, UTC and
# New York: its background jobs use UTC, and its pages the time zone of the
# household. The Rust tests read the date from what Rails saved.
#
# A comparison that cannot run is a failure here, never a success.
set -euo pipefail
cd "$(dirname "$0")"

STACK=${REFERENCE_STACK:-maybe-reference}
DIR=${REFERENCE_DIR:-$HOME/maybe-reference}
LIVE=${LIVE_POSTGRES_CONTAINER:-finance-postgres}
DATE=${SIDE_BY_SIDE_DATE:-$(date +%F)}
NAME="side-by-side-$DATE"
export REFERENCE_DATE="$DATE" REFERENCE_REQUIRED=1
OUT="$DIR/side-by-side/$DATE"
LOG="$OUT/run.log"
mkdir -p "$OUT"

say() { echo "$*" | tee -a "$LOG"; }
: > "$LOG"

say "side by side: $DATE"
if [ "${1:-}" != "--from-copy" ]; then
    say "copying the live database (read only)..."
    ./reference load-live "$LIVE" >>"$LOG" 2>&1
else
    say "using the existing input_live copy"
fi

say "capturing the Rails numbers..."
./reference capture live "$NAME" >>"$LOG" 2>&1
./reference matches live >>"$LOG" 2>&1

REFERENCE_RESULTS="$DIR/live/$NAME"
REFERENCE_MATCHES="$DIR/live/matches"
grep -q "\"today\": \"$DATE\"" "$REFERENCE_RESULTS/calculations.json" || {
    say "side by side: FAILED, Rails did not calculate for $DATE (see $LOG)"
    exit 1
}

say "comparing Rust with Rails..."
status=0
(cd ../app && REFERENCE_STACK="$STACK" REFERENCE_DATABASE="input_live" REFERENCE_RESULTS="$REFERENCE_RESULTS" \
    cargo test --test demo_totals -- --nocapture) 2>&1 | tee -a "$LOG" || status=$?
(cd ../app && REFERENCE_STACK="$STACK" REFERENCE_DATABASE="input_live" REFERENCE_MATCHES="$REFERENCE_MATCHES" \
    cargo test --test demo_transfers -- --nocapture) 2>&1 | tee -a "$LOG" || status=$?

if [ "$status" = 0 ]; then
    say "side by side: no differences (see $LOG)"
else
    say "side by side: DIFFERENCES FOUND or a step failed (see $LOG)"
fi
exit "$status"
