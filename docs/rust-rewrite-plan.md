# Rust rewrite plan

Status: **draft, waiting for approval**. No code has been written yet.

## Goal

Use as little RAM as possible when the app is running in containers. Effort is not a constraint. A smaller image is a side benefit.

| | Today | Target with SQLite | Target with Postgres |
|---|---|---|---|
| Containers | 4 (web, worker, Postgres, Redis) | 1 | 2 (app, Postgres) |
| Idle, whole stack | probably several hundred MB | under 20 MB | under 80 MB |
| During a sync or import | unknown | under 60 MB | under 150 MB |

None of these numbers are measured. "Today" is an estimate, and the targets are goals. Phase 0 replaces the estimates with measurements, and the targets are adjusted then if needed.

## Decisions

### 1. Database: SQLite or Postgres (open)

Final call at the end of Phase 0, once Postgres has been measured with low-memory settings. No data code is written before that.

| | SQLite | Postgres |
|---|---|---|
| Memory | Lowest: runs inside the app | Adds a server, roughly 30-60 MB idle when tuned (estimate), more under load |
| Existing data | Needs a one-time conversion | Works as is, same schema |
| Money values | No exact decimal type: stored as integers, with exact math in Rust | Exact decimals built in |
| Existing SQL | About 8 files to rewrite | Mostly reused |
| Checking against Rails | Convert the data first, then compare | Compare directly on copies of the same database |
| Going back to Rails | Changes made after the switch are lost | Possible while the schema stays unchanged |
| Backup | One database file plus uploads | `pg_dump` plus uploads |
| Scaling | One server only | Several servers possible |

**Recommendation:** SQLite, because lowest memory is the goal. Choose Postgres if there is already important data and the extra memory is affordable. It is the lower-risk option.

Either way, Rails, the separate worker and Redis all go away, and that is where most of the saving should come from.

Postgres-only SQL that SQLite would need rewritten:

| File | Uses |
|---|---|
| `app/models/balance/chart_series_builder.rb` | `generate_series`, `LATERAL`, `ANY(array)` |
| `app/models/income_statement/family_stats.rb`, `category_stats.rb` | `PERCENTILE_CONT`, `date_trunc` |
| `app/models/account.rb`, `app/models/holding/portfolio_snapshot.rb` | `DISTINCT ON` |
| `app/models/entry_search.rb`, `app/models/rule/condition_filter.rb`, `app/controllers/api/v1/transactions_controller.rb` | `ILIKE` (SQLite's `LIKE` only ignores case for ASCII letters) |

### 2. Features (proposed)

Unused features cost almost no memory in Rust, so everything useful to a self-hoster stays.

- **Keep:** accounts, transactions, trades, holdings, budgets, categories, tags, merchants, rules, transfers, CSV and Mint import, export, two-factor login, invitations and invite codes, email, Plaid, AI chat, public API with OAuth and API keys.
- **Drop:** Stripe billing, impersonation, Intercom, Sentry, Skylight, Logtail, Lookbook, the Sidekiq dashboard. Logs go to standard output.

### 3. Market data (proposed)

The current provider, Synth, is gone: `api.synthfinance.com` no longer resolves.

- **Exchange rates:** Frankfurter. Free, no key, 30 currencies.
- **Security prices:** Twelve Data. The free tier allows 800 requests a day and mainly covers US stocks and ETFs.
- Both sit behind one interface so they can be swapped.

Still needed: the currencies and stock exchanges you use.

### 4. Name (open, only matters if published)

The port stays under AGPLv3. The README says forks cannot use the "Maybe" name or logo, and must state that they are based on Maybe Finance but not affiliated with it.

## Architecture

The code lives in a new `rust/` folder. The Rails app stays untouched as the reference until cutover.

| Today | Rust version |
|---|---|
| Puma and Sidekiq, two Rails processes | One program (axum, tokio) |
| Active Record | rusqlite for SQLite, or sqlx for Postgres |
| ERB, ViewComponent (332 templates) | Askama templates, compiled into the program |
| Sidekiq, sidekiq-cron, Redis | Jobs table in the database plus a built-in scheduler |
| Action Cable | WebSocket feeding Turbo Streams |
| Doorkeeper | OAuth with PKCE and refresh tokens, same endpoints |
| libvips | Resizing in the browser |
| Turbo, Stimulus, D3, Tailwind | Kept, with small changes where the server side differs |

Live updates use one WebSocket per page with a small reconnect script. Server-sent events would be simpler, but browsers allow only six connections per site over HTTP/1.1, so several open tabs could block the app.

## Keeping memory low

1. **Few threads:** a single-threaded server, plus a small fixed pool for database and CPU work.
2. **One job at a time:** a sync and an import never peak together.
3. **Streaming:** Rails reads whole CSV uploads and builds the export zip in memory. The Rust version processes both row by row, using files.
4. **No image decoding on the server:** a 10 MB photo, today's limit, can take well over 100 MB once decoded. The browser shrinks it before upload, and the server rejects anything too large.
5. **Small caches:** fixed database cache size and few connections. Results are recomputed instead of cached unless a page proves slow.
6. **Allocator chosen by measurement** in Phase 1.
7. **Minimal image:** a static binary with no shell or operating system packages.
8. **Memory test in CI:** the build fails when the target is exceeded.

### How memory is measured

Per container on Linux: the cgroup figure without reclaimable file cache, plus the process's own resident memory. The same script runs against both apps:

1. After startup, before any request
2. Idle, after visiting every main page
3. Full sync of the demo family
4. CSV import of 10,000 rows (today's row limit)
5. Full export

## Correctness

The Rails app is the reference. The same data goes into both apps and the results are compared.

- **Balances and holdings:** every stored row must be identical.
- **Totals and charts:** identical at the four decimal places the database stores.
- **API responses:** identical JSON, apart from generated IDs and timestamps.
- **Pages:** the same browser tests run against both apps.
- **Tests:** about 5,000 lines of existing tests cover the money logic. They are ported before the code they cover.
- **External services:** the repo has recorded Plaid and OpenAI responses in `test/vcr_cassettes`. Real accounts still need a manual check.

Money rules: never floating point for stored amounts, and round half away from zero to four decimals, as the database does today. Exchange rates have no fixed precision in the current schema, so they are kept exactly as received.

### Existing behaviour to review

Income and spending totals treat a missing exchange rate as 1:1 without saying so. With Synth gone, new foreign-currency transactions are probably affected already. The port matches this first so that results can be compared, then shows a warning when a rate is missing.

## Existing data

| Data | Handling |
|---|---|
| Passwords, two-factor secrets | Keep working (bcrypt and TOTP are standard) |
| Login sessions | Everyone signs in once more |
| API keys | Encrypted with keys normally derived from `SECRET_KEY_BASE`, so that value is needed to read them |
| Plaid tokens | Stored unencrypted on self-hosted installs without Rails credentials. The Rust version encrypts them |
| OAuth tokens | Stored as hashes and carried over |
| Uploaded files | Copied from the storage volume |

With SQLite, a one-time importer reads the Postgres database without changing it.

`compose.example.yml` ships a public default `SECRET_KEY_BASE`. The Rust version generates its own secret on first start instead.

## Phases

### Phase 0: Baseline
- [ ] Install Rust, Colima and the Docker CLI
- [ ] Run the current app and load the demo data with a fixed seed (the generator refuses to run in production mode, so load it in another mode first)
- [ ] Record memory per container using the script above
- [ ] Measure Postgres with low-memory settings
- [ ] Save reference results: balances, holdings, API responses, pages

**Done when:** the targets are based on real numbers and the database is decided.

### Phase 1: Skeleton
- [ ] Schema and, for SQLite, the importer
- [ ] Registration, login, two-factor, password reset
- [ ] Layout, shared components, CSS and JavaScript build
- [ ] Dashboard, reading balances already computed by Rails
- [ ] Dockerfile for amd64 and arm64
- [ ] Memory test in CI

**Done when:** the dashboard matches Rails and memory is within target.

### Phase 2: Money logic
- [ ] Money, currencies and exchange rates
- [ ] Forward and reverse balance calculation
- [ ] Forward and reverse holdings calculation
- [ ] Balance sheet, income statement, chart data
- [ ] Transfer matching

**Done when:** all rows and totals match Rails on the demo data.

### Phase 3: Screens
- [ ] Accounts, all types
- [ ] Transactions, search, bulk edit, transfers
- [ ] Trades, holdings, valuations
- [ ] Categories, tags, merchants, budgets, rules
- [ ] Settings, invitations, onboarding

**Done when:** the browser tests pass against both apps.

### Phase 4: Background work
- [ ] Job queue and scheduler, with unfinished jobs resumed after a restart
- [ ] Sync, with live page updates
- [ ] Market data
- [ ] CSV and Mint import, export
- [ ] Email, and S3 or R2 file storage

**Done when:** a full sync and a 10,000-row import stay within target.

### Phase 5: Integrations
- [ ] Plaid, US and EU
- [ ] AI chat, auto-categorization, merchant detection
- [ ] Public API, OAuth, API keys, rate limits

**Done when:** recorded responses pass and you have checked real accounts.

### Phase 6: Cutover
- [ ] Trial run on a copy of your data
- [ ] New compose file and upgrade guide
- [ ] Backup command and tested restore
- [ ] Final memory comparison with Phase 0
- [ ] Remove the Rails code, after your approval

**Done when:** you have used it with your own data and approved the switch.

## Main risks

| Risk | Response |
|---|---|
| Money calculations differ slightly | Port tests first, compare every row with Rails |
| Behaviour hidden in Rails defaults is missed | Compare pages and API responses, not only database rows |
| Mistakes in login, sessions or OAuth | Use established libraries, port the existing tests, separate security review before cutover |
| Data lost during the switch | The importer only reads, and the old database is kept |
| Free market data does not cover your stocks | Swappable provider, manual prices as fallback |

## Needed from you

1. Approval to start Phase 0, including installing Rust, Colima and the Docker CLI on this Mac
2. SQLite or Postgres: now, or after the Phase 0 measurements
3. Whether there is an existing install with real data, and how much RAM its server has
4. The currencies and stock exchanges you need
