# maybe-rust

A self-hosted personal finance app, rewritten in Rust. It is a fork of [Maybe Finance](https://github.com/maybe-finance/maybe) v0.6.0 and is **not affiliated with or endorsed by** Maybe Finance Inc. "Maybe" is a trademark of Maybe Finance Inc.

One program in one container, with a SQLite database. No Postgres, Redis or separate worker.

## Memory use, before and after

Measured with `docker stats` on the author's install (2 users, about 2,900 entries), one snapshot each, on 27 December 2026:

| Container | Rails (before) | Rust (after) |
|---|---|---|
| Web app | 361 MiB | |
| Background worker (Sidekiq) | 411 MiB | |
| PostgreSQL | 60 MiB | |
| Redis (Valkey) | 5 MiB | |
| Single app container | | 7 MiB |
| **Total** | **836 MiB** | **7 MiB** |

About 99% less. The Rust figure was taken shortly after the start; other readings were between 4 and 7 MiB. In tests it stayed at about 12 MiB during a full sync and about 10 MiB after 600 requests.

## Features

- Accounts (bank, cash, credit card, investment, crypto, ETF), transactions, transfers, valuations
- Categories, merchants, rules, budgets, charts and net worth
- Automatic transaction import from payment emails in Gmail
- AI chat and AI categorising with any OpenAI-compatible service, with a fallback model
- Telegram bot: ask about your data, and add, change or delete transactions
- Password reset, email confirmation and household invitations over SMTP
- Import of an existing Maybe (Rails) Postgres database, with every value compared

Removed from the original: Plaid, public API and OAuth, CSV/Mint import and export, tags, trade entry, property/vehicle/loan accounts and S3 storage.

## Run it

```sh
cd rust/app
# create .env with your settings, see rust/app/README.md
docker compose up -d --build
```

The app listens on `127.0.0.1:3000` and expects a reverse proxy that handles HTTPS.

## Documentation

- [Settings, Gmail import, BCA statements, AI, Telegram bot, backup](rust/app/README.md)
- [Running, upgrading and restoring](docs/hosting/rust.md)
- [Rewrite plan](docs/rust-rewrite-plan.md) and [checklist](docs/rust-rewrite-checklist.md)

## Development

`./dev.sh` in `rust/app` lists the commands for development and tests.

The original Rails source was removed from this repository. It is in the git history and in the [upstream project](https://github.com/maybe-finance/maybe).

## License

[AGPLv3](LICENSE), as the original project.
