# Rust app

The Rust version of the app: one program with its SQLite database. The plan is in [`docs/rust-rewrite-plan.md`](../../docs/rust-rewrite-plan.md). `./dev.sh` lists the commands for development and tests.

## Docker

```sh
docker build -t maybe-rust rust/app

docker run -d --name maybe-rust --restart unless-stopped \
  -p 127.0.0.1:3000:3000 -v maybe-rust-data:/data \
  -e APP_DOMAIN=finance.example.com \
  maybe-rust
```

The app expects a reverse proxy that handles HTTPS. To try it without one, set `HTTPS=false` and leave out `APP_DOMAIN`, then open <http://localhost:3000>.

The image is built on `distroless/static`: no shell and no packages, only a user without rights, `/tmp` and certificates. The program contains its C library (musl), so it needs nothing else, and it uses less memory than with glibc.

To build for another processor, add `--platform linux/amd64` or `--platform linux/arm64`. Both work on either machine without emulation, because the compiler does the work.

### Settings

The names are those of the Rails app where it has the same setting.

| Variable | Default | |
|---|---|---|
| `APP_DOMAIN` | `localhost:3000` | Address of the app without `https://`, for links in emails and invitations |
| `HTTPS` | `true` | Browsers reach the app over HTTPS. With `true`, signing in does not work over plain HTTP |
| `PORT` | `3000` | Port inside the container |
| `DATABASE_PATH` | `/data/app.sqlite3` | The database file |
| `SMTP_ADDRESS` | | Mail server for password resets, email changes and invitations. Without it, no email is sent, and the settings show the link of an invitation to pass on |
| `SMTP_PORT` | `587`, or `465` with `SMTP_TLS_ENABLED` | |
| `SMTP_USERNAME`, `SMTP_PASSWORD` | | Only used when both are set |
| `SMTP_TLS_ENABLED` | `false` | Encrypted from the start. With `false`, the connection switches to encryption if the server offers it. With a username and password it has to |
| `EMAIL_SENDER` | `sender@maybe.local` | Address that emails are sent from |
| `REQUIRE_EMAIL_CONFIRMATION` | `true` | Until it is changed in the app |

### Gmail import

Every 15 minutes the app reads emails about payments from a Gmail inbox and adds them as transactions. It opens the inbox for reading only, so nothing is marked as read, and remembers every email by its `Message-ID`, so a transaction that you delete stays deleted.

| Variable | Default | |
|---|---|---|
| `GMAIL_ADDRESS`, `GMAIL_APP_PASSWORD` | | Without both, nothing is read. The password is an [app password](https://support.google.com/accounts/answer/185833) |
| `GMAIL_IMPORT_AFTER` | | Required, such as `2026-12-15T00:00:00+07:00`. Older emails are left alone, so payments that you typed in are not added again |
| `GMAIL_DRY_RUN` | `true` | Only write to the log what would be added. Set `false` to add it |
| `GMAIL_LOOKBACK_DAYS` | `2` | How far back to search |
| `GMAIL_RULES` | `gmail.json` next to the database | The file of rules |

Which emails mean what is in the file of rules. **It is personal, so keep it out of the repository.** [`tests/data/gmail/rules.json`](tests/data/gmail/rules.json) is an invented example with every setting:

- `account`: the account that transactions go to. `senders`: emails from these are read.
- Each rule has the `subject` of its emails, where `*` is any text, and the labels in front of the name, amount and date in `fields`, such as `Amount: Rp20.000`.
- `amount` is `indonesian` (`Rp1.234,50`) unless it is `digits`, where only the digits count.
- Optional: `name`, `merchant`, `category` and `account` of the transaction, `only_if`, `split` for an account number after the name, `products` for a list of what was bought, `overrides` for a certain merchant or account number, and `interest` for a deposit that ran out, where only what is more than was put in counts as income.

The rules that are switched on in the app run afterwards. An email that no rule can read is noted and left alone.

### AI

With an AI service, people can ask questions about their data in a chat, and rules can set categories and merchants. Each person has to switch the chat on first. Any service that speaks like OpenAI works.

| Variable | Default | |
|---|---|---|
| `OPENAI_ACCESS_TOKEN` | | Without it, there is no AI |
| `OPENAI_BASE_URL` | `https://api.openai.com` | With or without `/v1` |
| `OPENAI_MODEL` | `gpt-4.1` | The chat. It needs `/v1/chat/completions` with streaming and functions |
| `OPENAI_FAST_MODEL` | `gpt-4.1-mini` | Categories and merchants. It needs `/v1/responses` with a JSON schema |

The chat sends the question, the last 20 messages and whatever the model looks up in the data of the household: accounts, balances, income, expenses and transactions.

### API

Programs use `/api/v1`, with the same addresses and answers as the Rails app: accounts, transactions, usage, chats and messages. They send a key from Settings, API Key, in the `X-Api-Key` header.

### Uploaded files and exports

They are in the folder `storage` next to the database (`STORAGE_DIR`), or in a bucket, with the settings of the Rails app. Files are named as Rails names them, so an existing bucket can stay in use.

| `ACTIVE_STORAGE_SERVICE` | Settings |
|---|---|
| `local` (default) | |
| `amazon` | `S3_BUCKET`, `S3_ACCESS_KEY_ID`, `S3_SECRET_ACCESS_KEY`, `S3_REGION` (`us-east-1`). `S3_ENDPOINT` for another server that speaks S3 |
| `cloudflare` | `CLOUDFLARE_ACCOUNT_ID`, `CLOUDFLARE_BUCKET`, `CLOUDFLARE_ACCESS_KEY_ID`, `CLOUDFLARE_SECRET_ACCESS_KEY` |

### Data

Everything is in the volume `/data`: the database `app.sqlite3`, while the app runs also `app.sqlite3-wal` and `app.sqlite3-shm`, and `app.sqlite3.secret`, the key that signs sessions and links in emails. Without the key file the app makes a new one, and everybody has to sign in again.

- **No database yet:** the app creates an empty one and says so in its log. This also happens when the wrong volume is mounted, so an app that suddenly asks for a first account probably has the wrong volume.
- **Existing database:** its data is used as it is. The app only adds the tables and indexes that it needs.
- **The volume or the file cannot be written, or the file is not a database of this app:** the app stops with an error that names the file. It does not change the file.

Two things are not kept forever: a household has its last five exports, and the file of an import is removed 30 days after the import is finished. After that, an import can still be undone, but it needs the file again to try it with other columns.

**After a power failure** or a crash of the whole machine, changes of the last moments can be missing, although the app said that they were saved. The database itself stays whole. This makes saving faster; `src/db.rs` says how to change it. Stopping the app or its container loses nothing.

The app runs as user 65532. A new named volume gets the right owner by itself. A folder of the host needs `chown 65532:65532 <folder>`, or start the container with `--user` and the owner of the folder.

### Backup

`./backup.sh /backups/maybe-2026-12-26` makes a new folder with the database, its key, the uploaded files and exports, and the rules of the Gmail import. The app keeps running. `CONTAINER` names the container, `maybe-rust` if it is not set. Files in a bucket are not included. The folder holds everything somebody needs to read the data and to sign in, so keep it private.

**Do not copy `app.sqlite3` yourself while the app runs.** What was saved last is only in `app.sqlite3-wal`, so the copy would silently miss it. `app backup OUT` makes a complete copy of the database, and `docker exec maybe-rust /app backup - > app.sqlite3` does it for a container.

To restore, put the files into an empty volume and give them to the user of the app:

```sh
docker volume create maybe-rust-restored
docker run --rm -v maybe-rust-restored:/data -v /backups/maybe-2026-12-26:/backup:ro alpine \
  sh -c 'cp -R /backup/. /data/ && chown -R 65532:65532 /data'
```

Then start the app with this volume. `./backup_test.sh` does all of this with the image and throwaway data.

### Holdings and balances

The charts read the table `balances`, which the app calculates from entries, holdings and exchange rates. The holdings, how many shares an account has every day and their value, are calculated from trades and prices before that. At the start the app does both for accounts that were never calculated.

`app holdings FILE` and `app balances FILE` calculate all accounts, and print how many rows were new, changed or removed. Run them in this order, because balances depend on holdings. Rows that are already right are left alone, so on a file that was just imported, those numbers are the differences from the Rails app.

`app transfers FILE` finds transactions that are transfers between accounts, and prints how many are new. The app also does this at the start, after it calculated missing balances.

### Health and memory

`docker ps` shows whether the app answers. The check is `/app health`, which asks for `/up`.

`./dev.sh memory-check` builds the image, starts it with an empty database and fails if it uses more than 20 MiB at rest, before or after 600 requests. GitHub runs the same command for every change to `rust/app`. `./dev.sh image-test` runs the browser tests against the image with demo data, and also shows its memory.
