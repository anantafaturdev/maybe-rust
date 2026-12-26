# Rust rewrite plan

Status: **Phase 4 (background work) is built and tested, apart from a comparison of Gmail imports over real emails** — `rust/app` has the SQLite schema and importer, sign-in and the account flows, the layout with the asset build, the dashboard, all account, transaction, budget and organising pages, and a 23.5 MB image that idles at 7.3 MiB. Phases 0 and 1 were checked again on 26 December 2026: 54 of 54 browser tests pass on the reference app, 7 of 7 sign-in tests on the Rust app. Cross-currency conversion matches Rails on demo data (40,810 numbers, 0 differ) and on the live copy (26,716 numbers, 0 differ). Transfer matching finds the same 461 pairs as Rails in the demo data. The checklist in `docs/rust-rewrite-checklist.md` still needs your answers to 5 questions. The database is decided: SQLite.

## Goal

Use as little RAM as possible when the app is running in containers. Effort is not a constraint. A smaller image is a side benefit.

| | Today | Target |
|---|---|---|
| Containers | 4 (web, worker, Postgres, Redis) | 1 |
| Idle, whole stack | about 600 MiB live; 523 MiB at startup and 648 MiB after visiting every page on the reference stack | under 20 MiB |
| During a sync or import | 981 MiB during a full sync, 1,515 MiB during a 10,000-row import, 1,426 MiB during a full export (reference stack, demo data) | under 60 MiB |

"Today" was measured on the live install on 26 December 2026: web 223 MiB, worker 324, Postgres 50 and Redis 7, each including swap. The reference stack, running the same image on the demo family, was measured with the same script: startup 523 MiB, after 44 pages 648, full sync 981 (248 s), CSV import of 10,000 rows 1,515 (611 s), full export 1,426 (21 s, 1,422 KiB zip).

The targets are goals. The only Rust number so far comes from a small test program that ran the app's main queries on the converted live data: about 11 MiB in total, and 12 MiB at most during a sync-like write. The web server, templates and live updates come on top of that.

## When the switch happens

The Rust app replaces the live app only when all of this is true:

1. **No feature is lost by accident.** Every page, API endpoint, background job and custom feature of the live app is on a checklist, marked keep or drop, and approved by you. Everything marked keep is done and checked.
2. **The money is identical.** Balances, holdings, totals and charts match the live app on a copy of the real data.
3. **One month side by side** (proposed length) showed no unexplained differences.

This cannot promise zero bugs. The app has about 37,000 lines of code plus the patches, and tests never cover everything. That is why the old app and its database stay available after the switch, until you approve removing them.

## Decisions

### 1. Database: SQLite (decided)

SQLite uses the least memory, because it runs inside the app. A trial on 26 December 2026 copied the live database into SQLite, without changing Postgres, and compared the two:

- **Data:** every value in all 63 tables came back identical, including calculated columns. The conversion took under two seconds.
- **Queries:** 12 kinds of query, rewritten for SQLite, gave the same results as Postgres. They cover charts, medians, monthly totals, search, transfer matching, net worth and the budget comparison. The slowest took 70 ms.
- **Not covered:** trades, holdings, security prices, exchange rates, tags, Plaid and API keys, because the live database has no rows for them.

What it costs: the app can only run on one server, and changes made after the switch do not reach the old Rails app. Values convert exactly in both directions, so a converter back to Postgres is possible, but it has not been built or tested.

**How values are stored.** All tables are `STRICT`, so a value of the wrong type is an error.

| Postgres | SQLite |
|---|---|
| Money, `numeric(19,4)` | Integer, counted in units of 0.0001. Exact, up to about 922 trillion |
| BTC amounts (8 decimals), ETF shares (6 decimals) | Integer, same idea |
| Exchange rates, no fixed precision | Text, exactly as received |
| `uuid` | 16-byte blob |
| `timestamp` | Text, always with six decimals, so text order is time order |
| `jsonb`, arrays | JSON text |
| Calculated columns | Calculated columns with the same formulas |

**Postgres-only SQL to rewrite: 12 files.**

| File | Uses | In SQLite |
|---|---|---|
| `app/models/balance/chart_series_builder.rb` | `generate_series`, `LATERAL`, `ANY(array)` | Dates generated in Rust, subquery for the latest balance |
| `app/models/income_statement/family_stats.rb`, `category_stats.rb` | `PERCENTILE_CONT`, `date_trunc` | Window functions, `strftime` |
| `app/models/account.rb`, `app/models/holding/portfolio_snapshot.rb` | `DISTINCT ON` | `ROW_NUMBER()` |
| `app/models/entry_search.rb`, `app/models/rule/condition_filter.rb`, `app/controllers/api/v1/transactions_controller.rb` | `ILIKE` | `LIKE` with `ESCAPE` |
| `app/models/concerns/enrichable.rb` | `jsonb` operator `?\|` | `json_each` |
| `app/models/family/auto_transfer_matchable.rb` | Date arithmetic | `date()`, `julianday()` |
| `app/models/mobile_device.rb` | `interval` | Calculated in Rust |
| `budget_compare_controller.rb` (custom) | `to_char` | `substr()` |

**Differences to watch:**

- One month after May 31 is July 1 in SQLite, but June 30 in Postgres. Rust generates these dates instead.
- `LIKE` only ignores case for the letters A to Z. That is enough for the live data today. A small Rust function can replace it if that changes.
- Dividing two integers drops the remainder. Averages and ratios are calculated in Rust with exact decimals.
- Only one write runs at a time. WAL mode lets pages read while a sync writes.

### 2. Features

**The reference is the live app, not stock Maybe.** It runs Maybe 0.6.0 with 51 patch files on top (about 3,900 lines). The patches are in the deployment repo under `finance/patches`, not in this repo.

Custom features, all in scope:

| Feature | What it does |
|---|---|
| Gmail import | Every 15 minutes, reads payment emails over IMAP and creates transactions: QR payments, outgoing transfers, deposit interest and online shopping paid by card. Skips emails it already handled. Rules run first, then AI categorises what is left |
| Bitcoin accounts | Stores an amount in BTC. The value in IDR is updated every hour |
| ETF accounts | Stores a ticker and a number of shares. The value in IDR is updated every hour |
| Order within a day | Transactions can be dragged into a different order within the same day, and the order is saved |
| Budget comparison | Spending per category over 2 to 12 months, with this month compared to the average |
| Amount search | Searching for `24.400` or `24400` also finds that amount |
| Transaction form | Always IDR, accepts amounts like `Rp32.200`, has date shortcut buttons, and stays open when you click outside it |
| AI endpoint | Works with any OpenAI-compatible service. Address and models come from environment variables. Chat can call tools for up to 5 rounds |
| Smaller changes | Category and account on mobile rows, help text on the rules page, a clear message when a bulk delete is blocked |

They add two tables (`gmail_messages`, `etfs`) and two columns (`cryptos.bitcoin_amount`, `entries.manual_position`).

Stock features (proposed). Unused features cost almost no memory in Rust, so everything useful to a self-hoster stays.

- **Keep:** accounts, transactions, trades, holdings, budgets, categories, tags, merchants, rules, transfers, CSV and Mint import, export, two-factor login, invitations and invite codes, email, Plaid, AI chat, public API with OAuth and API keys.
- **Drop:** Stripe billing, impersonation, Intercom, Sentry, Skylight, Logtail, Lookbook, the Sidekiq dashboard. Logs go to standard output.

**This repo is public.** Bank and shop names, account names, merchant rules, sample emails and anything taken from the live data stay out of it. The Gmail import reads its personal rules from a private config file.

### 3. Market data (proposed)

The stock provider, Synth, is gone: `api.synthfinance.com` no longer resolves. The live install only uses IDR, and the two sources already used by the patches are enough. Neither needs a key.

- **Bitcoin price:** CoinGecko, directly in IDR.
- **ETF prices and the USD rate:** Yahoo Finance, delayed. The endpoint is unofficial, so it may change or stop working. If a price cannot be fetched, the last value stays.
- **Later, only if needed:** Frankfurter for other exchange rates (free, no key, 30 currencies), and Twelve Data for stock prices (free tier of 800 requests a day, mainly US stocks and ETFs).

All of them sit behind one interface so they can be swapped.

### 4. Name (open)

The port stays under AGPLv3. The README says forks cannot use the "Maybe" name or logo, and must state that they are based on Maybe Finance but not affiliated with it. This repo is already public and still uses the name, so it needs a new name and its own README.

## Architecture

The code lives in a new `rust/` folder. The Rails app stays untouched as the reference until cutover.

| Today | Rust version |
|---|---|
| Puma and Sidekiq, two Rails processes | One program (axum, tokio) |
| Active Record, Postgres | rusqlite, with SQLite built into the program |
| ERB, ViewComponent (332 templates) | Askama templates, compiled into the program |
| Sidekiq, sidekiq-cron, Redis | Jobs table in the database plus a built-in scheduler |
| Action Cable | WebSocket feeding Turbo Streams |
| Doorkeeper | OAuth with PKCE and refresh tokens, same endpoints |
| Net::IMAP, Mail | Rust libraries for IMAP and for reading emails |
| ruby-openai | HTTP requests with streaming. Chat uses Chat Completions, categorisation and merchant detection use the Responses API |
| libvips | Resizing in the browser |
| Turbo, Stimulus, D3, Tailwind | Kept, with small changes where the server side differs |

Live updates use one WebSocket per page with a small reconnect script. Server-sent events would be simpler, but browsers allow only six connections per site over HTTP/1.1, so several open tabs could block the app.

## Keeping memory low

1. **Few threads:** a single-threaded server, plus a small fixed pool for database and CPU work.
2. **One job at a time:** a sync and an import never peak together.
3. **Streaming:** Rails reads whole CSV uploads and builds the export zip in memory. The Rust version processes both row by row, using files.
4. **No image decoding on the server:** a 10 MB photo, today's limit, can take well over 100 MB once decoded. The browser shrinks it before upload, and the server rejects anything too large.
5. **Small caches:** one write and two read connections with a 2 MB database cache each, as in the trial. Results are recomputed instead of cached unless a page proves slow.
6. **Allocator chosen by measurement** in Phase 1.
7. **Minimal image:** a static binary with no shell or operating system packages.
8. **Memory test in CI:** the build fails when the target is exceeded.

### How memory is measured

Per container on Linux: the cgroup figure without reclaimable file cache, plus swap, and the process's own resident memory. Swap has to be included, or the current app looks 135 MiB smaller than it is. The same script runs against both apps:

1. After startup, before any request
2. Idle, after visiting every main page
3. Full sync of the demo family
4. CSV import of 10,000 rows (today's row limit)
5. Full export

## Correctness

The live app, with its patches, is the reference. The same data goes into both apps and the results are compared.

- **Balances and holdings:** every stored row must be identical.
- **Totals and charts:** identical at the four decimal places the database stores.
- **API responses:** identical JSON, apart from generated IDs and timestamps.
- **Pages:** the same browser tests run against both apps. Only 59 exist and none cover the custom features, so the missing ones are written first.
- **Gmail import:** the same emails must give the same transactions.
- **Tests:** about 5,000 lines of existing tests cover the money logic. They are ported before the code they cover.
- **External services:** the repo has recorded Plaid and OpenAI responses in `test/vcr_cassettes`. Real accounts still need a manual check.
- **Features without live data** (trades, holdings, foreign currencies, tags, Plaid, API keys) can only be checked with demo data and tests.

Money rules: never floating point for stored amounts, and round half away from zero to four decimals, as the database does today. Exchange rates have no fixed precision in the current schema, so they are kept exactly as received. Amounts typed into a form are parsed once, on the server.

### Bugs fixed in the live app

Found while reading the patches, and fixed in the live app on 26 December 2026. The port needs a test for each one, so they do not come back.

| Bug | What the port must do |
|---|---|
| Amounts with decimals in the transaction form were saved too large: `Rp 1.250.000,50` became 125,000,050 | Parse the amount once, on the server |
| A deleted Gmail import came back if its email was less than about two days old | Keep the record that the email was handled when the transaction is deleted |
| The AI chat forgot earlier messages, and also its own earlier lookups within one answer | Read the last 20 messages from the database, and send every lookup back to the AI |
| The Gmail import marked emails as read | Open the mailbox read-only |

### Existing behaviour to review

- **Missing exchange rates:** income and spending totals treat a missing exchange rate as 1:1 without saying so. The live install is not affected, because everything is in IDR. The port matches this first so that results can be compared, then shows a warning when a rate is missing.
- **Time zones:** pages use the family's time zone, but background jobs use UTC. In time zones ahead of UTC, jobs still use yesterday's date in the early hours. The port matches this first, then jobs switch to the family's time zone.
- **PWA manifest:** `/manifest` returns 500 in the reference app (`MissingTemplate`: the controller renders HTML and there is no template), and the browser asks for it on every page. The live app runs the same image, so it is likely the same there. The port should serve a manifest, or drop the link.

## Existing data

A one-time importer reads the Postgres database without changing it, then compares every value, as in the trial.

| Data | Handling |
|---|---|
| Passwords, two-factor secrets | Keep working (bcrypt and TOTP are standard) |
| Login sessions | Everyone signs in once more |
| Gmail import history | Carried over, so no email is imported twice |
| API keys | Encrypted with keys normally derived from `SECRET_KEY_BASE`, so that value is needed to read them |
| Plaid tokens | Stored unencrypted on self-hosted installs without Rails credentials. The Rust version encrypts them |
| OAuth tokens | Stored as hashes and carried over |
| Uploaded files | Copied from the storage volume |

The live install has no API keys, Plaid tokens, OAuth tokens or uploaded files today. The importer checks this again at the switch, and stops if it finds something it cannot convert.

`compose.example.yml` ships a public default `SECRET_KEY_BASE`. The Rust version generates its own secret on first start instead.

## Phases

### Phase 0: Baseline
- [x] Measure idle memory per container on the live install
- [x] Decide the database, with a trial conversion of the live data
- [x] Write the checklist of pages, API endpoints, jobs and custom features, marked keep or drop (`docs/rust-rewrite-checklist.md`; 5 questions answered 26 December 2026: drop Plaid, drop mobile `/api/v1/auth` and OAuth app pages, drop What's new/Feedback, drop Synth, admins only for self-hosting settings)
- [x] Run the reference app from the patched image, separate from the live containers, with a copy of the live data
- [x] Load the demo data with a fixed seed for features without live data (the generator refuses to run in production mode, so load it in another mode first)
- [x] Record memory during a sync, an import and an export, using the script above
- [x] Write the missing browser tests, and pass them on the reference app (8 files, 54 tests, green twice in a row)
- [x] Save reference results: balances, holdings, API responses, pages. Results from live data stay out of this repo (demo captured twice, 672 files, byte-identical; live captured twice, 557 files, results kept in `~/maybe-reference/live`)

**Done when:** you have approved the checklist. The targets now rest on the measurements at the top of this document.

### Phase 1: Skeleton
- [x] SQLite schema, and the importer with its value-by-value check (63 tables; 1,043,078 values compared, 0 differ)
- [x] Registration, login, two-factor, password reset (access.spec.mjs 7/7)
- [x] Layout, shared components, CSS and JavaScript build (Tailwind 4.1.8 built from sources in the repo, 67 KiB stylesheet)
- [x] Dashboard, reading balances already computed by Rails (numbers match the Rails capture for both demo families)
- [x] Dockerfile for amd64 and arm64 (distroless/static, musl, 20.6 MB, 6.4 MiB idle; arm64 tested here, amd64 builds here and was run under QEMU)
- [x] Memory test in CI (`.github/workflows/rust-memory.yml`, fails over 20 MiB; the same check runs locally as `./dev.sh memory-check`; the workflow has not run on GitHub yet)

**Done when:** the dashboard matches Rails and memory is within target. — Both met (dashboard numbers match the Rails capture; 6.4 MiB idle against a 20 MiB target).

### Phase 2: Money logic
- [x] Money, currencies and exchange rates — cross-currency conversion matches Rails: demo 40,810 numbers / live 26,716 numbers, 0 differ; plus `missing_exchange_rates_are_shown` warning test
- [x] Forward and reverse balance calculation
- [x] Forward and reverse holdings calculation
- [x] Bitcoin and ETF values
- [x] Balance sheet, income statement, chart data
- [x] Transfer matching (`src/model/transfer.rs`, with the 8 tests of the Rails app and more). With all transfers forgotten, both apps find the same 461 pairs in the demo data and set the same kind on all 922 transactions. It runs after balances are calculated at the start, and with `app transfers FILE`
- [x] Confirm, reject, remove and match by hand: `/transfers/{id}` and `/transactions/{id}/transfer_match`.

Notes on transfer matching:

- **Equally close pairs:** Rails does not say which one wins, and leaves it to Postgres. Rust takes the pair whose inflow was made first. On the live copy both apps find 95 pairs, and 93 are the same. The other 2 are the same four transactions on the same day, paired the other way round. Running the Rails query with other Postgres plans there changes up to 8 pairs, so Rails does not always agree with itself either.
- **Same as Rails, perhaps not wanted:** a match that is found by itself gets its kind from the account that *pays*. A loan payment from a bank account becomes `funds_movement`, which is not an expense. The transfer form uses the account that *receives*, so there the same payment is `loan_payment`, which is an expense.
- **Different from Rails:** confirming a match keeps its notes and category. Rails empties both.

**Done when:** all rows and totals match Rails, on both the live copy and the demo data. — Met (demo: 40,810 numbers, live: 26,716 numbers, 0 differ; transfers as above). The comparisons are `cargo test --test demo_totals` with `REFERENCE_RESULTS` set to a capture folder, and `cargo test --test demo_transfers` after `./reference matches demo`. Without those files, a plain `cargo test` skips them and still passes.

### Phase 3: Screens
- [x] Accounts, all types, including Bitcoin and ETF (accounts.spec.mjs 6/6, and the 3 tests for Bitcoin, ETF and missing prices in custom.spec.mjs)
- [x] Transactions, search including amounts, bulk edit, transfers, order within a day (transactions.spec.mjs 7/7, and the tests for searching, order, phones and deleting an import in custom.spec.mjs)
- [x] Transaction form with IDR amounts and date shortcuts (the 2 tests in custom.spec.mjs)
- [x] Trades, holdings, valuations
- [x] Categories, tags, merchants, budgets, budget comparison, rules (organise.spec.mjs 6/6, and the tests for comparing months and the help text on the rules page in custom.spec.mjs)
- [x] Settings, invitations, onboarding (the settings tests in chat_settings.spec.mjs pass, 5/5. `/imports` is only a placeholder page; importing is Phase 4. The two AI chat tests in that file belong to Phase 5. "preferences: theme, date format and period are kept" failed now and then, cause not found)

Notes on settings:

- **Different from Rails:**
  - Resetting a household, deleting an account and clearing prices happen when the page answers.
  - An API key is shown once. Only its hash is kept. Keys made by the Rails app cannot be read without its secret, so they have to be made again (the live app has none).
  - Uploaded files are in a folder `storage` next to the database (`STORAGE_DIR` changes it), with the names of Active Storage.
  - The browser shrinks a profile picture to 300 pixels. The server never decodes pictures.

Notes on accounts:

- **Not there yet:** choosing several entries on the page of an account and deleting them at once. The transaction list can do that. "Import accounts" and "Import transactions" follow with the import. Bitcoin and ETF values are looked up when the account is saved. The hourly update is part of Phase 4.
- **Different from Rails:**
  - Syncing and deleting are done when the page answers, not some time later.
  - A mistake or a missing price shows the form again with everything that was typed. Rails forgets it.
  - Saving an account without changing its balance does not add a balance update.
  - Credit cards have an "Overview" tab. Rails has the page for it, but no link.
  - After a change in a drawer, the page behind it is loaded again when the drawer is closed, because there are no live updates yet.
- **Same as Rails, perhaps not wanted:** a loan starts with the amount that was borrowed, and the current balance typed for a new loan is not used. The average cost of a holding is the average of the prices, however many shares were bought at each.
- **Fake prices:** the Rust app does not accept the certificate of the reference stack, which is that of an authority and of a site at the same time. `fakes.mjs` therefore also answers without TLS, and `BITCOIN_PRICE_URL` and `ETF_PRICE_URL` point there. `cargo test real_sites -- --ignored` asks the real sites.

Notes on transactions:

- **Compared with Rails:** 30 lists with different filters and pages, on a copy of the same database (demo data). The rows, totals and order are the same, except for the differences below.
- **Not there yet:** the link to imports in the menu of the list.
- **Different from Rails:**
  - A transaction with two of the chosen tags is counted once. Rails counts it, and its amount, twice.
  - Transfers stay in their place within a day. Rails puts them below everything else, whatever order was saved.
  - "One-time" in the category menu marks a transaction as one-time. In Rails it excludes the transaction instead.
  - Only what is different is saved. Rails calculates the account again after every change, also of a name or a note.
  - The amount and the date of a transaction from a bank, and the amounts of a transfer, cannot be changed by a forged form either.
  - Amounts in a new transfer can be typed like in the form for transactions. Long amounts stay on one line.
  - If exchange rates are missing, the list says so. Rails counts them 1:1 without a word.
- **Same as Rails, perhaps not wanted:** the form always adds rupiah, also to an account in another currency.

Notes on categories, tags, merchants, rules and budgets:

- **Different from Rails:**
  - A sync runs only the rules that are switched on. Rails runs all of them.
  - "Create rule" after changing a category starts with that category filled in.
  - A merchant keeps the colour that was chosen. Rails picks a new one on every save.
  - A mistake shows the form again. Deleting a tag with a replacement does not give a transaction the same tag twice.
  - A colour of your own is chosen with the colour field of the browser.
  - Rule actions that need AI are only offered when a rule already has one, until there is AI.
  - The comparison of months converts other currencies, and says when a rate is missing. The custom page of the live app adds the amounts as they are.
- **Not covered by browser tests:** condition groups in a rule, the drawer of a category in a budget, the month picker and the edit menu in the category list of a transaction. The last three were tried once in a browser.

**Done when:** the browser tests pass against both apps.

### Phase 4: Background work
- [x] Job queue and scheduler, with unfinished jobs resumed after a restart
- [x] Sync, with live page updates
- [x] Gmail import, with personal rules in a private config file (tests/web/gmail.rs against a fake mailbox of invented emails; with the private rules, the parser gave what the Ruby parser gave on one sample email of each kind)
- [x] Hourly Bitcoin and ETF prices
- [x] CSV and Mint import, export (import_export.spec.mjs 6/6; the export of both demo households matches that of Rails; `./dev.sh memory-work`: full sync, 10,000-row import and export at most 16.4 MiB in the process and 30.8 MiB for the container, with file cache)
- [x] Email, and S3 or R2 file storage (tests/web.rs against a fake mail server and a fake bucket; the signature matches the example of Amazon's documentation. Not tried against real S3 or R2)

Notes on background work:

- Jobs are rows in `app_jobs`, done by one thread, one at a time. A job that was running when the app stopped is done again, at most 3 times. Times of schedules are kept in `app_schedules`, and missed ones are made up with one run. Tables that start with `app_` are not part of the import.
- Only the Sync buttons run in the background. Changes in forms are still calculated before the page answers.
- Open pages load again through a WebSocket at `/live` when a job of their household is done.
- Imports are published and reverted by a job, each in one write, so a file is imported completely or not at all. An import or export whose job is given up is marked as failed.
- The Gmail import runs as a scheduled job and is not retried. The next run, a quarter of an hour later, reads the same emails. See [`rust/app/README.md`](../rust/app/README.md) for its settings and the file of rules.
- **Different from Rails:** an invitation is sent by email when a mail server is set. The Rails app does not send it when self-hosted.
- **Different from Rails:** after a Gmail import only the rules that are switched on run. What they leave without a category is for the AI, as in the live app.
- **Different from Rails:** a quantity or price that is not a number is pointed out on the Clean page. An empty currency cell means the currency of the household. A trade import does not look up the exchange of a ticker. An export is downloaded from the app itself.

**Done when:** a full sync and a 10,000-row import stay within target, and the same emails give the same transactions in both apps.

### Phase 5: Integrations
- [x] AI chat, auto-categorization, merchant detection, with any OpenAI-compatible service (tests/web/ai.rs and chats.rs against fake services with recorded and invented answers, the 2 AI chat tests in chat_settings.spec.mjs, and tests/demo_assistant.rs, where the 4 lookup functions answer like those of Rails. Not tried against a real service)
- [x] Plaid, US and EU (tests/web/plaid.rs against a fake Plaid with recorded answers, and plaid.spec.mjs with a stand-in for Plaid's window. Never tried against the real Plaid, so accounts still have to be checked)
- [x] Public API, OAuth, API keys, rate limits (tests/web/api.rs, oauth.rs and chats.rs, api.spec.mjs, and tests/demo_api.rs, where 43 saved answers of Rails on the demo data are the same)

Notes on the AI:

- The chat uses Chat Completions and keeps the live app's limits: 5 lookup rounds, then one answer without functions, and the last 20 messages of answered questions. Categories and merchants use the Responses API, 20 transactions at a time.
- Chat answers have a queue of their own, so nobody waits for a sync or an import to end.
- **Different from Rails:**
  - An answer that fails halfway is removed, so that Retry works. Rails keeps the half answer, and then Retry does nothing.
  - HTML and pictures in an answer are not shown, and only web and mail links work, because a model reads names that others chose.
  - Merchants found by the AI have no logo, because the site for logos is gone.
  - A message needs the consent also when the form is sent by hand. Rails checks it only for further messages.

Notes on Plaid:

- Keys and settings are those of the Rails app. The recorded answers are from its test cassettes, except the transactions, which it has none of and were written for these tests.
- A bank that sends the browser to its own site to sign in (OAuth, common in the EU) returns to `/accounts`, and Plaid's window is not opened again there. The Rails app does the same.
- **Different from Rails:**
  - Access tokens are stored encrypted. Tokens that the importer copied are encrypted at the next start.
  - A sync is saved as a whole or not at all. Rails saves what it can and only reports the rest.
  - The securities of an investment account are kept also when it has holdings but no transactions.

Notes on the API:

- Addresses, JSON and limits are those of the Rails app. The limits are those of a self-hosted one: 10,000 requests an hour for a key or token, 20,000 from one address, and 10 a minute for OAuth tokens. They are counted in memory.
- **Different from Rails:**
  - Answers to a key have the headers `X-RateLimit-Limit`, `-Remaining` and `-Reset` with real numbers, and `/usage` shows them. A self-hosted Rails app says "Infinity" and counts nothing.
  - PKCE works. Rails has no column for the challenge, so it never checked it. A program without a secret has to use it.
  - A refresh token ends the pair it belonged to at once. Doorkeeper waits until the new token is used.
  - With a filter by tag, each transaction still shows all of its tags. Rails shows only the one that was asked for, and a program that sends the list back would remove the others.
  - A missing account or a missing `transaction` object is answered with 404 or 400 instead of 500. A change never alters the amount of a transfer or of a transaction from a bank.
  - `model` is that of this install if a message does not name one, not `gpt-4`.
  - There is no list of blocked user agents, and no `/oauth/introspect` or `/oauth/token/info`. The pages for OAuth applications can add and delete, not edit.
  - Keys from the Rails app do not work, as above. Tokens of OAuth should, because both keep the same hashes; not tried.

**Done when:** recorded responses pass and you have checked real accounts.

### Phase 6: Cutover
- [ ] Side by side for one month: every night, convert the latest live data, let the Rust app recalculate it, and report every difference. Its Gmail import only logs what it would create, and must find the same transactions (the runner is written: `rust/reference/side-by-side.sh`; not scheduled or run on live yet)
- [ ] You use the Rust app on the copy and confirm the checklist
- [x] New compose file and upgrade guide (`rust/app/compose.yaml`, `docs/hosting/rust.md`, one container and a SQLite volume)
- [ ] Backup: replace the Postgres dump in the backup script with a SQLite copy made by `VACUUM INTO`, and test a restore (`rust/app/backup.sh` and `rust/app/backup_test.sh` ready and tested: 69 tables, 74,958 rows; the live `/root/production/backup.sh` is not changed yet)
- [ ] Switch: stop the Rails app, run the importer one last time, compare every value, start the Rust app
- [x] Final memory comparison with Phase 0: Rust app (image `maybe-rust`, dev memory-check) 8.6 MiB process / 3.3 MiB container at idle and 11.4 MiB / 4.6 MiB after 600 requests, against a 20 MiB target; Phase 0 live stack was about 600 MiB idle (`./dev.sh memory-check` passed)
- [ ] Remove the Rails code and the old database, after your approval

**Done when:** you have used it with your own data and approved the switch.

## Main risks

| Risk | Response |
|---|---|
| A feature is forgotten | Checklist approved in Phase 0 and confirmed before the switch |
| Money calculations differ slightly | Port tests first, compare every row with Rails |
| SQLite behaves differently from Postgres | Known differences are listed above, and the trial's comparisons run again on every import |
| Behaviour hidden in Rails defaults is missed | Compare pages and API responses, not only database rows |
| Mistakes in login, sessions or OAuth | Use established libraries, port the existing tests, separate security review before cutover |
| Data lost during the switch | The importer only reads, and the old database is kept |
| The old app is needed again after the switch | The old database is kept, but newer changes are not in it. Decide before the switch whether to build a converter back to Postgres |
| A price source stops working | Swappable provider, the last value stays, manual values as fallback |
| Personal data ends up in this public repo | Personal rules in a private config file, reference results from live data kept elsewhere |

## Needed from you

1. Approval to start Phase 0
2. Where to run the reference app: on the Mac (needs Rust, Colima and the Docker CLI) or on the server (has Rust and Docker). Recommended: the Mac, because a second copy of the Rails stack needs about 600 MiB and the server has little to spare
3. Approval of the checklist during Phase 0. Dropping features you do not use saves the most work
4. A new name for the project
