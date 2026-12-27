# maybe-rust

A self-hosted personal finance app, rewritten in Rust. It is a fork of [Maybe Finance](https://github.com/maybe-finance/maybe) v0.6.0 and is **not affiliated with or endorsed by** Maybe Finance Inc. "Maybe" is a trademark of Maybe Finance Inc.

One program in one container, with a SQLite database. No Postgres, Redis or separate worker. On the author's install, memory went from about 836 MiB (Rails, four containers) to under 10 MiB at rest.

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

- [Settings, Gmail import, AI, Telegram bot, backup](rust/app/README.md)
- [Running, upgrading and restoring](docs/hosting/rust.md)
- [Rewrite plan](docs/rust-rewrite-plan.md) and [checklist](docs/rust-rewrite-checklist.md)

## Development

`./dev.sh` in `rust/app` lists the commands for development and tests.

The original Rails source is still in this repository for reference and comparison.

## License

[AGPLv3](LICENSE), as the original project.
