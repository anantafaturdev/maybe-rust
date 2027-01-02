# BCA statement reader — handoff

## Status

Complete and deployed. The cron path `/root/production/maybe-rust/rust/bca/run.sh`
uses the hybrid browser + Rust reader:

- `session.cjs` signs in with Blood Browser 0.1.14, driven by Playwright (BCA's
  login form needs fields added by its page scripts), saves the private session cookies and closes the
  browser.
- `bca_fetch` loads those cookies, fetches and parses the last 7 days statement,
  validates the rows against the opening and closing balances, writes the app's
  JSON file atomically with mode `0600`, and calls BCA logout afterwards.
- `entry.cjs` connects the two, removes the temporary cookie file, and reports
  failures through the same error JSON and exit codes.
- `run.sh` keeps the existing `flock` and `login.lock` semantics, runs the
  container hardened, and cleans up after a failure or timeout.

Cron runs twice a day at 08:00 and 20:00 WIB (`0 8,20 * * *`). Logs go to
`/var/log/maybe-bca.log`.

## Files

- `entry.cjs` — container entrypoint: login, run `bca_fetch`, remove cookies.
- `session.cjs` — Playwright login, cookie export, `login.lock` handling.
- `src/main.rs` — Rust statement fetch, parser, validation, logout, atomic JSON.
- `run.sh` — lock wrapper and locked-down Docker invocation for cron.
- `Dockerfile`, `.dockerignore` — image build.
- `test/site.js`, `test/entry.js`, `test/session.test.js`, `test.sh` — fake-site
  tests; they need no internet and never contact BCA.
- `README.md` — setup, safety and JSON contract for the app.

The old Playwright-only `scrape.js`/`parse.js` reference implementation and its
tests were removed; their coverage now lives in the Rust unit tests and the
hybrid tests.

## Test

```sh
cd /root/production/maybe-rust/rust/bca
./test.sh
```

This runs the Rust parser tests, builds the release binary, builds throwaway
images from a fake site, runs the `session.cjs` tests, and exercises `run.sh`
end to end: successful statement, refused login and lock, timeout report, bad
statement sum, and logout.

## Safety rules

- Never write credentials into the repo, logs, or chat. They live only in
  `/etc/maybe-bca.env` (root, `0600`) and the private app `.env` for the app.
- One login attempt per run; a refused login leaves
  `/var/lib/maybe-bca/login.lock` until checked and removed manually.
- BCA allows one session at a time. The reader logs out after reading.
- The reader fails instead of guessing if a row, balance, or form is unfamiliar.
- Commit and push changes to `origin main` after scanning the diff for secrets.

## Remaining follow-up

- After the next real cron run, confirm in the log/statement that logout worked
  and that manual BCA login is available.
- Blood Browser is young and has had no security audit. To go back to Chromium,
  revert the commit that brought it in and build the image again.
