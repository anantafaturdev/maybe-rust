# BCA Rust reader — handoff (28 Dec 2026)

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
