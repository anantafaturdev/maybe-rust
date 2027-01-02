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
- Optional: `incoming` for an email about money that comes in, `name`, `merchant`, `category` and `account` of the transaction, `only_if`, `split` for an account number after the name, `products` for a list of what was bought, `overrides` for a certain merchant or account number, and `interest` for a deposit that ran out, where only what is more than was put in counts as income.

The rules that are switched on in the app run afterwards. An email that no rule can read is noted and left alone.

### Card notifications

The Honest card sends no email, so [`rust/notify`](../notify/README.md), a small Android app, sends its notifications to `POST /notifications`. A payment that worked becomes a transaction. If the same amount was typed in or imported from an email within a day, nothing is added twice. Other notifications that mention money are only told about in Telegram.

| Variable | Default | Meaning |
|---|---|---|
| `NOTIFY_TOKEN` | | At least 32 characters, such as from `openssl rand -hex 32`. Without it the address does not exist |
| `NOTIFY_ACCOUNT` | `CC Honest` | The name of the active account of the card, in IDR |

### BCA statements

[`rust/bca`](../bca/README.md) reads the statement of a BCA account twice a day and leaves it as a file in the folder `bca` next to the database. Every 5 minutes the app takes the files that are there, adds what is new to the account, and removes them. It never talks to the bank and does not know the login.

| Variable | Default | |
|---|---|---|
| `BCA_ACCOUNT` | `BCA` | The name of the active account that the statements are about. It must be in IDR, in the household of the bot |
| `BCA_IMPORT_AFTER` | | Required, a day such as `2026-12-15`. Rows from before that day are left alone |
| `BCA_DRY_RUN` | `true` | Add and remember nothing, only report. Set `false` to add |

- **Nothing twice:** the app remembers every row by its day, amount, direction and description, and how many look the same. So what you undo or delete stays away.
- **Recorded already:** if the account has a transaction with the same amount and direction at most one day away, typed in or from the bot, that one stands for the row. Each stands for one row only. A transaction that you type in after its row was added is there twice, so delete one.
- **Cash machines:** a withdrawal (`TARIKAN ATM`) is a transfer to the active account called `Cash`, not an expense. Without such an account it stays an expense.
- **Names:** transfers are called "Transfer to …" or "Transfer from …", and QR payments "QR …". Anything else keeps the text of the bank, which is always in the notes.
- **Pending:** rows that the bank shows as `PEND` are added right away, with the day of the statement. When the bank gives one a date within 7 days, it keeps its transaction, also if the description changed. One that the bank drops stays in the app, and the balances then differ.
- **Categories:** the rules that are switched on run on what was added, and the AI is asked about the rest if there is one. Transfers between accounts are found as usual.
- **Wrong numbers:** if the rows do not add up to the closing balance, nothing of the statement is added.

The Telegram bot tells everybody in `TELEGRAM_ALLOWED_IDS` what was added, each with a button to undo it, how the balance of the bank compares with the one in the app, and what failed. It says nothing if nothing is new and the balances agree. Without the bot, there is only a line in the log.

### Bitcoin wallets

A Bitcoin account can follow wallets instead of an amount that is typed by hand. The tab "Wallets" of the account takes their extended public keys (`xpub`, `ypub`, `zpub`), and shows what the coins cost, their average price, and the profit or loss. Until you choose "Use my wallets", the account keeps its typed amount.

| Variable | Default | |
|---|---|---|
| `BITCOIN_EXPLORER_URL` | `https://mempool.space` | The block explorer. Any that speaks like mempool.space works, also one on your own node |

- **OKX:** see below.
- **History:** once an account follows its wallets, its balance on past days is the coins it held then at the price of that day, and nothing before the first ones came. Net worth follows. Saved entries are not changed, so removing the wallets brings the old line back. Money that bought the coins only shows as gone if the account it came from has its records.
- **Cost:** the chain does not know what you paid. Until you type it in, coins cost the closing price of the day (UTC) on which they arrived, from Yahoo. For coins that were bought on an exchange and withdrawn later, that is the wrong day.
- **Average:** all coins of an account have the same average cost. Coins that are gone take their share of it along.
- **Own wallets:** a transaction between two wallets of an account only costs its fee, and between two Bitcoin accounts of the household the coins take their cost along. Both are found by themselves if both keys are there. Otherwise, open the transaction and say where the coins are: in a wallet that the app does not know, where they still count, or in another account, which counts them itself.
- **When:** once a week, because transactions are rare, and with "Check now". After a problem the next day, and every day while files from OKX are not there yet. Past prices are fetched every day. A `xpub` can stand for four kinds of addresses. "Check now" looks for all of them, the others only for those that were used.
- **Privacy:** the key stays in the database, in plain text, and so in the backups. It cannot spend anything, but shows everything that the wallet does. The explorer is only asked about single addresses. A public one could guess that they belong together.

Home has a card with the profit or loss of all Bitcoin and ETF accounts together, of those whose cost is known because they follow wallets or Pluang.

### OKX

With a key for the API of OKX, a Bitcoin account can also follow the coins there. The button "Connect OKX" is then in the tab "Wallets", for the household of the person who signed up first.

| Variable | Default | |
|---|---|---|
| `OKX_API_KEY`, `OKX_SECRET_KEY`, `OKX_PASSPHRASE` | | All three are needed. The app refuses a key that can trade or withdraw. Bind the key to the address of the server |
| `OKX_API_URL` | `https://openapi.okx.com` | `https://eea.okx.com` for accounts from the EU, `https://us.okx.com` for the US and Australia |

- **Cost:** spot trades and "Convert" count with what was really paid, with the fee. Dollars, USDT and USDC are converted with the rate of the day. Trades with other currencies count with the price of the day.
- **Older trades:** OKX only tells about the last three months. For what is older, but not more than two years ago, it makes a file for each quarter. The app asks for ten a day and reads them when they are ready.
- **Withdrawals** to a wallet that the app knows take their real cost along.
- **Not explained:** if the balance is another one than all of this gives, the difference is a line of its own, whose cost can be typed in. The balance has the funding, trading and flexible savings accounts, but not coins that are staked or lent for a fixed time.

### Pluang

An ETF account can follow the shares of the United States at Pluang, in the tab "Pluang". Somebody signs in at Pluang, which only sends people back to programs on their own computer. So the browser ends on a page that cannot be opened, and its address is pasted into the app. Only the right to read is asked for, and only the tools that read are called. The token is stored in the database, and is renewed with every reading, once a day. If Pluang ends it, the shares stay, and the Telegram bot says so.

- **Cost:** what was paid with fees, in rupiah at the rate of the trade. Pluang only tells the 20 newest trades of each kind, so the app keeps all that it has seen. Shares that no trade explains have an estimated cost.
- **History:** as for Bitcoin wallets.
- `PLUANG_MCP_URL` is `https://mcp.pluang.com` unless set.

### When an import stops

With the Telegram bot, the app looks every 15 minutes whether the imports still work. It says once that one is broken, and once that it works again. Working means that a run ended well, also if it found nothing new.

| Import | Broken if it has not worked for |
|---|---|
| Gmail | 1 hour |
| BCA | 25 hours |
| Pluang | 49 hours. A sign-out is told right away |
| Bitcoin wallets and OKX | 9 days, or if checks keep failing for 2 days |

It also says right away when a rule takes the subject of an email but cannot read the rest, because then a payment is missing.

### AI

With an AI service, people can ask questions about their data in a chat, and rules can set categories and merchants. Each person has to switch the chat on first. Any service that speaks like OpenAI works.

| Variable | Default | |
|---|---|---|
| `OPENAI_ACCESS_TOKEN` | | Without it, there is no AI |
| `OPENAI_BASE_URL` | `https://api.openai.com` | With or without `/v1` |
| `OPENAI_MODEL` | `gpt-4.1` | The chat and the Telegram bot. It needs `/v1/chat/completions` with streaming and functions |
| `OPENAI_FAST_MODEL` | `gpt-4.1-mini` | Categories and merchants. It needs `/v1/responses` with a JSON schema |
| `OPENAI_FALLBACK_MODEL` | | Asked once when one of the others fails. It needs whatever the others need |
| `OPENAI_FALLBACK_BASE_URL` | `OPENAI_BASE_URL` | Only if the fallback model is at another service |
| `OPENAI_FALLBACK_ACCESS_TOKEN` | `OPENAI_ACCESS_TOKEN` | Only if the fallback model is at another service |

The fallback model is asked after status 429, 408 or 5xx, a timeout, a refusal, or an answer that is of no use. It is not asked after other errors, such as a wrong key. In the chat it only steps in while nothing was shown or looked up yet, and then finishes that answer. Otherwise the answer fails as before, and Retry asks again. If the fallback model is at another service, set its own address and key as well.

The chat sends the question, the last 20 messages and whatever the model looks up in the data of the household: accounts, balances, income, expenses and transactions.

### Telegram bot

The bot is the assistant of the chat, in Telegram, and it can also add, change and delete transactions. Write to it like to a person: `lunch 25k`, `how much did I spend on food this month?`, `change today's lunch to 30k`, `delete the coffee from yesterday`.

These commands work without the AI: `/today` shows the transactions of today, `/balance` the accounts, `/new` starts a new conversation, and `/help` explains the rest.

| Variable | Default | |
|---|---|---|
| `TELEGRAM_BOT_TOKEN` | | The token from [@BotFather](https://t.me/BotFather). Use a new bot: only one program can read the messages of a bot, and it must not have a webhook |
| `TELEGRAM_ALLOWED_IDS` | | The numbers of the Telegram users who may use it, with commas between them. [@userinfobot](https://t.me/userinfobot) tells you yours |
| `TELEGRAM_API_URL` | `https://api.telegram.org` | Only for tests |

Without both of the first two, the bot is off. If they are wrong, the log says so and the app runs without the bot.

- **Household:** the bot belongs to the first super admin, or to whoever signed up first if there is none. Everybody in `TELEGRAM_ALLOWED_IDS` sees and changes the data of that household.
- **Who is answered:** only those people, and only in a private chat. Everybody else gets no answer.
- **Conversation:** it is a chat of that person in the app, so it is also on the web, and follow-up questions work. The model gets at most the last 20 messages and 12,000 letters. The chat on the web can go on with it, but it cannot change transactions.
- **Adding:** a new transaction is saved at once. The answer shows what is in the database, with a button to undo it. Without an account it is the active one called `Cash`, and without a day it is today. The amount is in the currency of the account.
- **Changing and deleting:** the bot shows the transaction before and after, with the buttons Confirm and Cancel. Nothing happens without Confirm. It works once, for 15 minutes, and not if the transaction was changed in the meantime.
- **Not possible:** changing or deleting transfers and valuations, for which there are the web pages, and moving a transaction to an account in another currency.
- **Amounts:** `10000`, `10k`, `10.5k`, `1.5m`, `25.000`, `25,000` or `Rp25.000`. A new amount is only taken if the same message has it, whatever the AI says, and saved only as often as the message has it. So after a question of the bot, send the amount again. Zero, negative numbers, ranges and what can be read in two ways, such as `1.500k`, are not taken.
- **What the AI says:** sentences in which it claims to have saved, changed or deleted something are left out. If nothing was done, the bot says so. The app finds these sentences by their words, in English and Indonesian.
- **Lists and totals:** the app adds up, not the AI. The AI gets 50 transactions at a time, and is told when there are more.
- **Nothing is done twice,** also after a restart. The app remembers the numbers of the messages.
- **AI:** the bot uses `OPENAI_MODEL` and the fallback model like the chat. It sends the same things: the conversation and whatever the model looks up in the data of the household, so also balances and transactions. This does not ask for the consent that the chat on the web needs: setting up the bot counts as that.

The app asks Telegram for new messages, so it needs no open port. Messages from while the app was off are handled later, up to a day.

### Uploaded files

Profile pictures are in the folder `storage` next to the database, or in the one that `STORAGE_DIR` names. Files are named as Rails names them, so the folder of the Rails app can be copied over.

### Data

Everything is in the volume `/data`: the database `app.sqlite3`, while the app runs also `app.sqlite3-wal` and `app.sqlite3-shm`, and `app.sqlite3.secret`, the key that signs sessions and links in emails. Without the key file the app makes a new one, and everybody has to sign in again.

- **No database yet:** the app creates an empty one and says so in its log. This also happens when the wrong volume is mounted, so an app that suddenly asks for a first account probably has the wrong volume.
- **Existing database:** its data is used as it is. The app only adds the tables and indexes that it needs.
- **The volume or the file cannot be written, or the file is not a database of this app:** the app stops with an error that names the file. It does not change the file.

Every save waits for the disk (`synchronous=FULL`), the same durability as Postgres: after a power failure or a crash of the whole machine, a change that the app reported as saved is kept. Stopping the app or its container loses nothing.

The app runs as user 65532. A new named volume gets the right owner by itself. A folder of the host needs `chown 65532:65532 <folder>`, or start the container with `--user` and the owner of the folder.

### Backup

`./backup.sh /backups/maybe-2026-12-26` makes a new folder with the database, its key, the uploaded files, and the rules of the Gmail import. The app keeps running. `CONTAINER` names the container, `maybe-rust` if it is not set. The folder holds everything somebody needs to read the data and to sign in, so keep it private.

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

`./dev.sh memory-check` builds the image, starts it with an empty database and fails if it uses more than 20 MiB at rest, before or after 600 requests. GitHub runs the same command for every change to `rust/app`. `./dev.sh phone-test` runs the browser tests of phone screens against the image, which make their own data, and GitHub runs it too. `./dev.sh image-test` runs the browser tests against the image with demo data, and also shows its memory.
