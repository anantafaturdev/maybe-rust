# Rust rewrite checklist

Status: the first 5 questions were decided on 26 December 2026, and more features were dropped on 27 December 2026 (decisions 6 to 12). Dropped items are ticked; nothing of them is in the Rust app.

This lists what the live app contains: Maybe 0.6.0 plus the custom patches. It was built from the running image's routes, jobs, emails and settings. The switch to Rust only happens when every "Keep" item is done and checked against the reference app.

Tick a box when the item works in the Rust app and its check passes.

## Decisions

| # | Question | Decision |
|---|---|---|
| 1 | Plaid (US and EU bank connections). Not used by the live install, needs a paid Plaid account, and is one of the larger parts | **Decided: drop.** Live has 0 `plaid_items`, no `PLAID_*` settings and no Plaid requests; remove the Rust Plaid code to save memory |
| 2 | API sign-in for the mobile app (`/api/v1/auth`), OAuth app pages. Not used by the live install | **Decided: drop.** Live login is the web `/sessions` login (15 requests in 72 h); `/api/v1/auth` had 0 requests and `api_keys` has 0 rows. Remove the mobile sign-in/OAuth app pages from the Rust app |
| 3 | "What's new" and "Feedback" pages. They show Maybe's own releases and links | **Decided: drop** |
| 4 | Stock price lookup (Synth). The service no longer exists, so ticker search returns nothing today | **Decided: drop Synth**, keep typing a ticker by hand |
| 5 | Members who are not admins can change the "Self hosting" settings today | **Decided: admins only**. The Rust app does this; `tests/web.rs` checks it |
| 6 | S3 and R2 file storage | **Decided: drop.** Files stay in the local folder `storage` |
| 7 | Tags | **Decided: drop** from all pages, filters, rules and the AI. |
| 8 | Trades | **Decided: drop** the forms and pages, and the pages of holdings. Bitcoin and ETF accounts do not need them: they have columns of their own, and live has 0 trades and 0 holdings. The calculation of holdings stays, because balances of accounts with trades from the Rails app need it |
| 9 | Property, vehicle, loan, other asset and other liability accounts | **Decided: drop** adding and changing them. Existing ones are still shown, count in net worth and can be deleted. Live has none |
| 10 | Public API and API keys | **Decided: drop.** Live has 0 keys |
| 11 | Subscriptions | **Nothing to drop:** the Rust app never had them. Only the empty database table exists |
| 12 | CSV and Mint import, export of a household | **Decided: drop.** Live has 0 imports and 0 exports. The Gmail import and the importer from Postgres (`app import`) are something else and stay. Transactions that Rails imported are still shown and can be deleted, but an import can no longer be undone as a whole |

The database tables and the importer are not changed by decisions 6 to 12, so no data is lost.

## Pages

### Sign-in and access
- [x] Keep: sign in, sign out (`/sessions`)
- [x] Keep: register, with password rules and optional invite code (`/registration`). The first visit to an empty install opens this page
- [x] Keep: password reset by email (`/password_reset`), change password (`/password`)
- [x] Keep: confirm a changed email address (`/email_confirmation`)
- [x] Keep: two-factor login, backup codes, turning it off (`/mfa`)
- [x] Keep: accept an invitation (`/invitations/:id/accept`)
- [x] Keep: first-time setup: name, preferences, goals (`/onboarding`)
- [x] Dropped: trial step (`/onboarding/trial`)

### Dashboard and layout
- [x] Keep: net worth chart with period choice, assets and liabilities, cash flow diagram (`/`)
- [x] Keep: sidebar with account groups, tabs and small charts, remembered open or closed (`/accountable_sparklines`, `/accounts/:id/sparkline`, `/current_session`)
- [x] Keep: mobile layout, light and dark theme, installable app (`/manifest`). `/service-worker` is not there: the one of the Rails app is empty, and no page uses it
- [x] Keep: live updates when a sync finishes or a chat answer arrives
- [x] Keep: small helper addresses used by the pages, such as the category menu in a list (now `/transactions/:id/category`), currency details (`/currencies/:id`) and saving one budget amount (`/budgets/:month/budget_categories`)

### Accounts
- [x] Keep: list, sync one or all, turn off, delete (`/accounts`)
- [x] Keep: account page with chart, activity, search, and an overview for credit cards
- [x] Keep: cash, investment, credit card
- [x] Dropped (decision 9): property (value and address steps), vehicle, other asset, loan, other liability
- [x] Keep: Bitcoin account from a BTC amount (`/cryptos`, custom)
- [x] Keep: ETF account from ticker and shares (`/etfs`, custom)
- [x] Keep: balance updates with a preview before saving (`/valuations`)
- [x] Dropped (decision 8): trades: buy, sell, deposit, withdrawal, interest (`/trades`), and the pages of holdings (`/holdings`)
- [x] Dropped (decision 1): bank connections (`/plaid_items`); code removed

### Transactions
- [x] Keep: list with totals, filters, remembered filters, page size (`/transactions`)
- [x] Keep: search by text, or by amount such as `24.400` (custom)
- [x] Keep: order within a day by dragging (`/transactions/reorder`, custom)
- [x] Keep: new transaction form: IDR amounts, date shortcuts, stays open on outside click (custom)
- [x] Keep: details: category, merchant, notes, exclude, one-time, delete
- [x] Keep: change or delete many at once, with a clear message when deleting is blocked (part custom)
- [x] Keep: transfers, matching two transactions as a transfer, confirm or reject a match (`/transfers`, `/transfer_match`)
- [x] Keep: category and account shown on mobile rows (custom)

### Budgets
- [x] Keep: monthly budget, amounts per category, month picker (`/budgets`)
- [x] Keep: comparison over 2 to 12 months (`/budget_compare`, custom)

### Organising
- [x] Keep: categories with subcategories, default set, replace on delete, delete all (`/categories`)
- [x] Dropped (decision 7): tags with replace on delete, delete all (`/tags`)
- [x] Keep: merchants (`/family_merchants`)
- [x] Keep: rules with conditions, condition groups, actions, preview, apply, delete all, and the offer to create a rule after changing a category (`/rules`). Help text on the page is custom

### Import and export
- [x] Dropped (decision 12): CSV import of transactions, trades and accounts, and Mint files, with sample files and undo (`/imports`)
- [x] Dropped (decision 12): export everything as a zip of CSV and NDJSON files (`/family_exports`)
- [x] Keep: what was imported before is shown and can be deleted, and deleting a household also removes its rows of old imports and exports

### AI chat
- [x] Keep: chats in the sidebar and on mobile, rename, delete, retry, consent before first use (`/chats`)
- [x] Keep: answers appear while they are written. The AI can look up accounts, balance sheet, income statement and transactions
- [x] Keep: any OpenAI-compatible service, up to 5 lookup rounds, last 20 messages as history (custom)
- [x] New, not in Rails: a fallback model, and a Telegram bot: the assistant, which can also add, change and delete transactions there

### Settings
- [x] Keep: profile, picture, household name, members, invitations, reset data, delete account (`/settings/profile`)
- [x] Keep: currency, language, time zone, date format, country, default period, theme (`/settings/preferences`)
- [x] Keep: security (`/settings/security`)
- [x] Dropped (decision 10): API key (`/settings/api_key`)
- [x] Keep: self hosting: invite-only sign-up, email confirmation, invite codes, clear cached prices (`/settings/hosting`)
- [x] Dropped (decision 3): `/changelog`, `/feedback`; not in the Rust app

## API

- [x] Dropped (decision 10): accounts, transactions (list, filter, create, change, delete), usage, chats and messages (`/api/v1`)
- [x] Dropped (decision 10): API keys with read or read and write access, rate limits and their headers
- [x] Dropped (decision 2): `/api/v1/auth` sign-up, login and refresh, OAuth with PKCE (`/oauth`); code removed
- [x] Dropped (decision 1): Plaid webhooks (`/webhooks/plaid`, `/webhooks/plaid_eu`); code removed
- [x] Keep: health check (`/up`), uploaded files

## Background work

| Job | When | |
|---|---|---|
| [x] Sync balances and holdings, match transfers | After a change, or on request | Keep |
| [x] Clean up unfinished syncs | Every hour | Keep |
| [x] Import payment emails from Gmail | Every 15 minutes | Keep, custom |
| [x] Update Bitcoin value | Every hour | Keep, custom |
| [x] Update ETF value | Every hour | Keep, custom |
| [x] Apply rules, AI categories, AI merchants | After a sync, or on request | Keep |
| [x] CSV import and undo, export | On request | Dropped (decision 12) |
| [x] AI chat answers | On request | Keep |
| [x] Delete an account, user or household data, clear cached prices | On request, in the request itself. Prices stay, because nothing can fetch them again; balances are calculated again | Keep |
| Import market data, check securities | Weekdays | Dropped with Synth (4); not in the Rust app |
| Stripe events | On request | Drop |

## Emails

- [x] Keep: password reset, confirm a new email address
- [x] Keep: invitation. Self-hosted installs do not send it today. They show a link to copy instead

## Settings from the environment

- [x] Keep: database location, port, host name, HTTPS, SMTP, sender address, AI service and models, Gmail import, folder of uploaded files. Log level and encryption keys are not needed: the app only logs what matters, and makes its own key (`app.sqlite3.secret`)
- Drop: S3 and R2 storage, Plaid, Postgres, Redis, Sidekiq, Stripe, Synth, Intercom, Sentry, Logtail, Skylight, benchmarks

## Dropped

S3 and R2 storage, tags, trades and the pages of holdings, five account types, the public API with its keys, CSV and Mint import, the export (decisions 6 to 12), Plaid bank connections, Stripe billing and `/subscription`, `/settings/billing`, support access to other users' accounts (`/impersonation_sessions`), Intercom, Sentry, Logtail, Skylight, the design system browser (`/design-system`), the Sidekiq dashboard (`/sidekiq`), the Redis error page, Rails' unused inbound email pages, the native app navigation helpers from Turbo, links to Maybe's own terms and privacy pages, one-time data migrations.

## Behaviour to improve in the port

Found while making this list. None of it changes calculated amounts.

- Merchant logos come from `logo.synthfinance.com`, which belongs to the closed Synth service. Show the coloured initial instead.
- The import's assignment step turns text from the form into a Ruby class name. The Rust app has no such import (decision 12).
