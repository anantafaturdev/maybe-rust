# Reference app

A private copy of today's Rails app, which the Rust version is compared with. It runs next to the live app without touching it: its own network without internet, no published ports, and throwaway data.

Needs Docker, Python 3 and the image of the patched live app (`REFERENCE_IMAGE`).

## Commands

| Command | What it does |
|---|---|
| `./reference load-demo` | Fills a database with invented data and keeps a copy of it. Takes about 10 minutes, needed once |
| `./reference load-live <postgres container>` | Copies a live database, which is only read. In the copy, every password becomes `password` and two-factor login is off |
| `./reference up demo` or `up live` | Starts the app with a fresh copy of that data |
| `./reference test [file]` | Runs the browser tests from `../e2e` on fresh demo data |
| `./reference capture demo a` or `capture live a` | Syncs everything, then saves rows, totals, chart series, pages, API answers and exports, in `demo/a` or `live/a`. The tests of the Rust app read `demo/a` |
| `./reference matches demo` or `matches live` | Forgets all transfers in a separate database, lets the app find them again, and saves them. Takes about 20 seconds |
| `./reference measure` | Records memory at rest and during a sync, an import and an export |
| `./reference sql` | Opens the database |
| `./reference down` | Stops the app. `destroy` also removes its data |

Everything is saved in `~/maybe-reference` (`REFERENCE_DIR`). Results from live data are private, so the tool refuses to use a folder inside a git repository.

The tests in `../app/tests/demo_*.rs` say `SKIPPED` when the reference stack or its results are missing. With `REFERENCE_REQUIRED=1` that is a failure.

`./side-by-side.sh` copies the live database, lets both apps calculate for today, and fails on any difference and on anything that could not be compared.

Set `REFERENCE_STACK` to another name to run a second copy at the same time. One copy uses about 600 MiB at rest, and more while it works.

## How runs stay comparable

- The clock starts at 26 December 2026, 10:00 UTC on every run, so "today" is always the same day. `REFERENCE_DATE=2027-01-31` chooses another one. `side-by-side.sh` uses the real date, because live data gets newer every day.
- Scheduled jobs are off. Jobs only run when a test or a capture starts them.
- The database statistics are refreshed before the app starts and after the sync, because the order of some lists depends on them.
- Prices, AI answers and email come from `fakes.mjs`, with fixed answers.
- What still differs by chance is cleaned: `capture.mjs` hides tokens, session ids and the random colour in the forms for a new category or tag. `clean_run_ids.py` names budgets that the app creates during the capture after their month and category, and hides timestamps written during the capture. Everything that was already in the input keeps its real id and timestamps.

So two captures of the same app and data must be identical: `diff -r ~/maybe-reference/demo/a ~/maybe-reference/demo/b`.

## Demo logins

The password is `password`.

| Login | Household | API key |
|---|---|---|
| `user@maybe.local` | US dollars: 12 years of data, investments, foreign currencies, linked accounts, rules, tags | `demo-key-usd`, and `demo-key-usd-read` for a read-only member |
| `idr@maybe.local` | Rupiah: the custom features | `demo-key-idr` |
