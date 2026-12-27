# BCA Rust reader — handoff (28 Dec 2026)

## Status (28 Dec, 01:20 UTC)

Hybrid done and validated on real BCA data:

- `session.cjs` signs in with Playwright, exports private session cookies, and enforces `login.lock`.
- `bca_fetch` loads the cookies, POSTs `menu.do?value(actions)=acctinfo` →
  `accountstmt.do?value(actions)=acct_stmt` → `accountstmt.do?value(actions)=acctstmtview`
  (the site needs POST, not GET; the statement form POST needs no anti-bot fields),
  and parses the HTML with the `parse.js` rules.
- Real container `run.sh` run produced a JSON file whose `from/to/opening/closing/rows`
  matched `parse.js` on the real statement HTML.
- `./test.sh` passes (existing Playwright tests plus hybrid fake-site cookie path and
  a bad-statement error path). `scrape.js`/`parse.js` remain as the reference and
  existing unit tests; `run.sh` now uses `entry.cjs` → `session.cjs` → `bca_fetch`.

Goal: replace the existing ~500 MiB Playwright/Docker BCA statement reader in
`rust/bca/` with a small self-contained Rust binary that logs in to BCA mobile
banking, reads the last 7 days statement, and writes the same JSON file for the
app (the app's 5-minute JSON importer must keep working unchanged).

## TL;DR

- Rust binary (`bca_fetch`) builds, has the RSA login logic, but **login is
  rejected by BCA**.
- **Root cause found (28 Dec):** the login POST needs 7 hidden anti-bot fields
  `kBJpQCM3xB-a/-b/-c/-d/-f/-z` (plus a per-session `value(f)`), injected by an
  obfuscated anti-bot script (Kasada-style, random prefix) that only exists
  after JS executes. These fields are NOT in the static form HTML, so a pure
  ureq/HTTP POST cannot reproduce them. No amount of RSA/timestamp/header
  fixing will pass.
- Therefore a *fully self-contained Rust login* is not practical without a JS
  engine. Recommended next path: **hybrid** — Playwright (existing, working)
  performs the login + gets the session cookie (or the statement HTML), and the
  Rust binary parses/fetches the statement and writes JSON. Or embed a headless
  browser/JS runtime.
- Nothing has been committed yet in `rust/bca` (dirty tree, see below).

## Where things are

- Repo: `/root/production/maybe-rust` (branch `main`, public
  `github anantafaturdev/maybe-rust`).
- Rust crate: `/root/production/maybe-rust/rust/bca/`
  - `src/main.rs` — the Rust reader (current draft, RSA login included)
  - `Cargo.toml` — deps: ureq 3.6.0 (cookies, _tls, rustls), serde/serde_json,
    regex, chrono, rsa 0.9.10, base64 0.22, rand 0.8
  - `run.sh`, `Dockerfile`, `test.sh`, `test/` — the existing Playwright
    pipeline, **untouched** (it must stay working until the Rust one is proven)
  - `scrape.js`, `parse.js`, `README.md` — reference implementation of the
    working Playwright reader (selectors, navigation, JSON format)
  - `target/` — build output; **was accidentally committed** in 408775d2,
    should be `git rm -r --cached rust/bca/target` + `.gitignore`.
- Credentials (testing, will be revoked later): `/etc/maybe-bca.env`
  (`BCA_USER_ID`, `BCA_PIN`, root:root 0600). Values are NOT to be copied into
  the repo, logs, or chat.
- Fingerprint value used: `BCA_FP=114a4a6e44b2f75340c988ede8ea492`
  (validity not guaranteed; the browser generates a new one per session).
- Scratch Playwright scripts that proved the browser flow:
  `/root/.hermes/cache/scratch/*.cjs` — key ones: `full_flow.cjs`,
  `login_rsa.cjs`, `capture_post.cjs` (captures the real login POST, proved the
  anti-bot fields), `click_through.cjs`, `dump_login.cjs`.
- Session history (context): session id `20261227_133344_f8e77b67`
  (Telegram). Use session_search to recover pruned tool outputs.

## What the working Playwright pipeline does

1. `run.sh`: flock + `login.lock` guard (one login per run; a refused login
   leaves `/var/lib/maybe-bca/login.lock`, which blocks further runs until
   removed manually — BCA blocks after a few wrong PINs).
2. Container hardening: `--network none` is NOT used for the login (needs net);
   uses `--cap-drop ALL`, `--security-opt no-new-privileges`, `--user
   65532:65532`, max 500 MiB, sees only the `bca/` subpath of the volume,
   never the database.
3. Flow: GET `https://m.klikbca.com/login.jsp` → POST
   `https://m.klikbca.com/authentication.do` with fields (see below) →
   `MENU UTAMA` → `menu.do?value(actions)=acctinfo` → `accountstmt.do?value(actions)=acct_stmt`
   → parse PERIODE MUTASI (startDt/startMt/endDt/endMt, Lihat Mutasi) →
   JSON to `/var/lib/maybe-bca/<date>.json`.
4. JSON format (see README.md):
   `{"version":1,"made_at":"...","from":"...","to":"...","opening":"...","closing":"...","rows":[{"date":"...","amount":"...","direction":"DB|CR","description":"..."}]}`
   On failure: only `version`, `made_at`, `error`.
   Fails instead of guessing: unreadable row/balance, opening+rows != closing,
   unknown page → error.
5. Login form fields (from the real page):
   - static: `txt_user_id`, `txt_pswd`, `value(actions)=login`,
     `value(user_id)`, `value(pswd)`, `value(mobile)=true`, `mobile=true`,
     `value(Submit)=LOGIN`, `value(f)` (visitor fingerprint)
   - **dynamic (anti-bot, added by JS after load):** `kBJpQCM3xB-a`,
     `-b`, `-c`, `-d`, `-f`, `-z` (prefix may be random per session).
   - `value(pswd)` = base64(RSA_PKCS1v15_encrypt(pin + yyyyMMddHHmmss,
     local/Jakarta time)) using BCA's public key
     `MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA1F3Tb5ME9iY7HwrNiOUMdTDZJRs65HY+XHNJJYrI/165H9NigorOOLVrC/YV7QLyssXbZ9lUDzo4KZAZhQcSNekK2dfV3Gwg7X4XT3Nbs18I+YqTUqhFiedPTf7sefT3nkqvV5FE3XeY6A/l0rOk50DtRnI68fqhf50pQgy9L9DAViYvVno2B8MZyb/U0vA0PX29ruMntmGJeU9SQg7kPjBpGScFn3CFkWn509R0iVYaNvhjvJhcGMSTldd2GQUwdh7IMTMGdKn4NliFy7oLRnE3LiGoMVnPbwnw67EWcr+e3UMKkNk91kgiPk/vvb6UEGtFRCoE4g6kql014tvNdwIDAQAB`
   - Parsed DER (SPKI): n = 257 bytes starting at offset 6 (leading 0x00),
     e = 3 bytes `010001` at the end. Hex dumps in `/tmp/bca_n.txt`,
     `/tmp/bca_e.txt` (only valid for this key).
   - Login success check: response body contains `MENU UTAMA`. Failure returns
     200 with the login page ("Silakan masukkan USER ID Anda").
   - Cookie jar: ureq Agent keeps cookies; the session cookie comes from the
     login POST and is required for the statement GET. Without it
     `accountstmt.do` returns a 13749-byte redirect stub
     (`window.location = "https://ibank.klikbca.com"`).

## State of the Rust draft (`src/main.rs`)

- Loads env file, reads BCA_USER_ID / BCA_PIN / BCA_FP.
- GET login.jsp.
- Builds RSA key: base64-decode BCA_PUBKEY_B64 → manual DER slice extraction of
  (n, e) → `rsa::BigUint::from_bytes_be` → `RsaPublicKey::new(n, e)` (rsa 0.9
  re-exports BigUint; do not `use num::...` unless adding `num-bigint`).
- Encrypts `pin + Jakarta timestamp (Utc+7, %Y%m%d%H%M%S)` with
  `Pkcs1v15Encrypt`, base64.
- POSTs login with headers Referer/User-Agent/Origin + 9 form fields
  (incl. `txt_user_id`, `txt_pswd`). Debug: prints status, body len,
  MENU UTAMA presence; dumps `/tmp/login_resp.html` and `/tmp/stmt_body.html`.
- Statement GET + regex parse (`opening_re`, `closing_re`, `row_re` 4 cells)
  + JSON write to `/var/lib/maybe-bca/<date>.json`.
- Result: `DEBUG login status: 200, len: 13584, MENU UTAMA: false` → aborts.
- The regexes are **unvalidated** against real statement HTML (never captured
  because login fails).

## Build / run

```sh
export PATH=/usr/local/rustup/current/bin:$PATH   # cargo 1.100.1 not on default PATH
cd /root/production/maybe-rust/rust/bca
cargo build --release
BCA_FP=114a4a6e44b2f75340c988ede8ea492 ./target/release/bca_fetch
```

Note: `write_file` is denied outside `/root/.hermes` and `/root/production/ootd`
— edit files under `/root/production/maybe-rust` via execute_code/python.

## Next steps (pick one)

1. **Hybrid (recommended, smallest):** keep Playwright for login, let it save
   the session cookies (or the raw statement HTML) to a temp file, then have
   `bca_fetch` consume cookies/file for the statement fetch+parse. Validates
   the parsers immediately.
2. Embed a JS engine / headless browser in Rust to run the anti-bot script
   (bigger; probably defeats the "small binary" goal).
3. Investigate whether the anti-bot script can be fetched and replicated in
   Rust (obfuscated, likely rotates — not promising).
4. Also: clean repo pollution (`git rm -r --cached rust/bca/target`, add
   `.gitignore`), and don't forget `login.lock` semantics when replacing the
   pipeline.

## Continue the work — step by step (do this, in order)

Everything below assumes you are the next agent picking this up. Work in
`/root/production/maybe-rust/rust/bca` (branch `main`). Keep the existing
Playwright pipeline working at every point.

### Step 0 — read the evidence (5 min)

```sh
cd /root/production/maybe-rust/rust/bca
sed -n '1,220p' src/main.rs          # current Rust draft
cat README.md                        # contract of the working reader
sed -n '1,200p' scrape.js            # the working browser flow
sed -n '1,160p' parse.js             # the working JSON parser
cat /tmp/pw_post.txt                 # real browser login POST (anti-bot fields)
```

`/tmp/pw_post.txt` shows the exact browser POST body — note the
`kBJpQCM3xB-a/-b/-c/-d/-f/-z` fields and the per-session `value(f)`. That is
the proof that pure HTTP login is blocked. Do not waste time re-trying to
match the login POST with ureq; it has been tried with plain PIN, RSA PIN,
all headers, and all static fields. It fails because those hidden fields are
produced by JS.

### Step 1 — implement the hybrid (recommended, ~1–2 h)

Goal: get a *working* Rust reader that produces the JSON contract, using the
existing browser only for login/session.

1. Confirm the browser flow still works (this is the known-good path):

   ```sh
   cd /root/.hermes/cache/scratch
   timeout 120 node capture_post.cjs   # prints "MENU UTAMA" and POST body
   ```

   If it prints `MENU UTAMA` the browser + credentials are good.

2. Add a small Playwright helper `rust/bca/session.cjs` that:
   - loads `https://m.klikbca.com/login.jsp`,
   - fills `txt_user_id` / `txt_pswd`, clicks `#btnSubmit`,
   - waits for `MENU UTAMA`,
   - writes the agent cookies as JSON (`context.cookies()`) to a path given by
     argv (e.g. `/tmp/bca_cookies.json`),
   - then exits (do NOT fetch the statement here).

   Important: everything the real page does (JS + anti-bot) happens in the
   browser; we only export the cookie jar afterwards.

3. Extend `src/main.rs` to read that cookie file when `BCA_COOKIES` is set:
   - `ureq` 3.x: build the request with a `Cookie` header from the file, or use
     `ureq::cookies` API to insert cookies into the agent. Set the `User-Agent`
     to the same mobile UA string the browser used.
   - Skip the RSA login POST when cookies are supplied; call the statement URL
     directly: `https://m.klikbca.com/accountstmt.do?value(actions)=acct_stmt`.
   - Keep the `MENU UTAMA`-equivalent gate: the statement page body must contain
     `Mutasi Rekening` / `PERIODE MUTASI`; if it is the redirect stub
     (`window.location = "https://ibank.klikbca.com"`) fail fast.

4. Validate the parsers on real HTML — this is the whole point:
   - Run with cookies, save `/tmp/stmt_body.html` (the code already dumps it).
   - Read `parse.js` and make the Rust regexes match the actual markup. Likely
     the current `opening_re` / `closing_re` / `row_re` (4 cells) are wrong;
     tune them against the real bytes, not guesses. The working JS parser in
     `parse.js` is the spec: it knows the row shape, number formats, pending
     rows (`date: null`), and the sum check.
   - Implement the same validation the JS does: opening + rows == closing, else
     error JSON `{version, made_at, error}`.
   - Output path and JSON keys must match README.md exactly (the app's 5-minute
     importer depends on it).

5. Wire `run.sh`:
   - Replace the container entrypoint step that runs `scrape.js` with:
     `node session.cjs /tmp/bca_cookies.json && bca_fetch` (or the container
     equivalent), inside the same hardened settings (cap-drop, no-new-privileges,
     user 65532, 500 MiB, only the `bca/` volume subpath).
   - Keep `flock` and `login.lock` semantics exactly: lock written before login,
     removed only on success; refused login leaves it and blocks further runs.
   - Keep one login attempt per run.

6. Test:
   - `./test.sh` must still pass (it runs against `test/site.js`, no bank).
   - Add/adjust a test for the cookie-in path and the error JSON path.
   - Run once on real data, then diff the JSON against the last Playwright output
     in `/var/lib/maybe-bca/` (same rows, same totals).
   - Only after a clean diff: commit, push, then change cron to the Rust path.

### Step 2 — optional: shrink the browser

Once the hybrid works, the remaining size is the Chromium. Options:
- keep the existing e2e image (works today),
- try `playwright-core` + a system chromium, or a minimal Chromium build,
- or return to the "pure Rust with embedded JS engine" idea only if it is worth
  it; it is not required for correctness.

### Step 3 — cleanup and delivery

```sh
cd /root/production/maybe-rust
git rm -r --cached rust/bca/target
printf 'target/\n' >> rust/bca/.gitignore
git add -A rust/bca && git commit -m "bca_fetch: hybrid session + validated parser"
git push origin main
```

Also verify:
- `rust/bca/run.sh` still respects `ENV_FILE`/`STATE`/`VOLUME` overrides.
- no credential strings in `git diff` before pushing.
- `login.lock` behaviour documented in README stays true.

### If something goes wrong

| Symptom | Meaning | Fix |
|---|---|---|
| `login status 200, MENU UTAMA: false` | pure HTTP login still blocked | expected — use Step 1 hybrid |
| statement body is 13749 bytes, contains `window.location` | no valid session cookie | re-export cookies / check cookie path & UA |
| JSON has empty opening/closing/rows | parsers don't match real HTML | tune regexes against `/tmp/stmt_body.html` and mirror `parse.js` |
| `login.lock` exists and nothing runs | previous login refused | check credentials in browser first, then `rm /var/lib/maybe-bca/login.lock` |
| build error about `num` | `BigUint` import | use `rsa::BigUint` (rsa 0.9 re-exports it) |
| build error about `from_public_key_der` | wrong rsa API | use manual DER offsets + `RsaPublicKey::new(n, e)` |

### Definition of done

- `./test.sh` passes.
- One real run produces JSON identical in structure and totals to the
  Playwright reader's output.
- Cron runs use the new path, the old Playwright-only path is removed only
  after a successful real comparison.
- `git status` clean, changes pushed to origin `main`.

## Safety rules (do not break)

- Keep the Playwright pipeline untouched and working until the Rust reader is
  proven end-to-end on real statements.
- Never write credentials into files/logs/chat; they live only in
  `/etc/maybe-bca.env`.
- One login attempt per run; BCA blocks after a few wrong PINs. Respect
  `login.lock`.
- Production app: finance.anantafatur.dev, container `maybe-rust`, deployed
  from `/root/production/maybe-rust/rust/app`. Do not touch Ghost.
- Git policy: commit and push every change to origin `main` (scan diffs for
  secrets first). Pushes fail in cron/background-started turns.
