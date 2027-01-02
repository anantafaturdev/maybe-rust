-- What only this app has. Run on every start, so only "IF NOT EXISTS" and "IF EXISTS". The Rails app has these tables
-- in Redis.
-- Their names start with app_, so that the import does not look for them in Postgres.
CREATE TABLE IF NOT EXISTS app_jobs (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,
  family_id BLOB,
  dedupe TEXT,
  payload TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(payload)),
  status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'running', 'failed')),
  attempts INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  run_at TEXT NOT NULL,
  created_at TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS app_jobs_waiting ON app_jobs (dedupe) WHERE status = 'pending';

CREATE TABLE IF NOT EXISTS app_schedules (
  name TEXT PRIMARY KEY,
  slot INTEGER NOT NULL
) STRICT;

-- From a transaction, trade or valuation to its entry. Every one has exactly one.
CREATE UNIQUE INDEX IF NOT EXISTS app_entries_on_entryable ON entries (entryable_id, entryable_type);
-- Other indexes start with the same column, so these only cost time and space.
DROP INDEX IF EXISTS index_entries_on_account_id;
DROP INDEX IF EXISTS index_balances_on_account_id;

-- Messages to the Telegram bot that were handled, so that none is handled twice. The text is not kept. The number of the
-- bot is part of the key, because every bot counts the messages of a chat from 1.
CREATE TABLE IF NOT EXISTS app_telegram_messages (
  bot_id INTEGER NOT NULL,
  chat_id INTEGER NOT NULL,
  message_id INTEGER NOT NULL,
  -- The transaction that was added. Stays when that is deleted.
  entry_id BLOB,
  -- What the bot answers, until it is sent.
  reply TEXT,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (bot_id, chat_id, message_id)
) STRICT;

-- Where to go on reading.
CREATE TABLE IF NOT EXISTS app_telegram_bots (
  id INTEGER PRIMARY KEY,
  next_update INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
) STRICT;

-- The conversation in the app that goes on in a chat of Telegram.
CREATE TABLE IF NOT EXISTS app_telegram_chats (
  bot_id INTEGER NOT NULL,
  chat_id INTEGER NOT NULL,
  app_chat_id BLOB NOT NULL,
  PRIMARY KEY (bot_id, chat_id)
) STRICT;

-- What the bot did or wants to do with a transaction. Each is a message of its own, with buttons.
CREATE TABLE IF NOT EXISTS app_telegram_actions (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  bot_id INTEGER NOT NULL,
  chat_id INTEGER NOT NULL,
  -- The message that asked for it.
  message_id INTEGER NOT NULL,
  -- "create" was done and can be undone. The others wait for somebody to confirm them.
  kind TEXT NOT NULL CHECK (kind IN ('create', 'update', 'delete')),
  entry_id BLOB NOT NULL,
  -- The transaction when it was shown, the changes, and the transaction with them, to see that nothing is different.
  seen TEXT,
  wanted TEXT,
  outcome TEXT,
  -- What the message says, or said last.
  text TEXT NOT NULL,
  -- The answer in the app's chat that tells about it.
  answer_id BLOB NOT NULL,
  is_open INTEGER NOT NULL DEFAULT 1,
  is_sent INTEGER NOT NULL DEFAULT 0,
  -- When it was made, and then when it was sent.
  at INTEGER NOT NULL
) STRICT;

-- The rows of bank statements that were dealt with, so that none is added twice, also not after its transaction was
-- undone or deleted.
CREATE TABLE IF NOT EXISTS app_bca_rows (
  account_id BLOB NOT NULL,
  date TEXT NOT NULL,
  -- As in entries: money that comes in is negative.
  amount INTEGER NOT NULL,
  description TEXT NOT NULL,
  -- 1 for the first of several rows that look the same, 2 for the second, and so on.
  number INTEGER NOT NULL,
  -- The transaction that was added for it, or that was there already. Stays when that is deleted.
  entry_id BLOB NOT NULL,
  PRIMARY KEY (account_id, date, amount, description, number)
) STRICT;
CREATE INDEX IF NOT EXISTS app_bca_rows_on_entry ON app_bca_rows (entry_id);

-- Notifications from the phone, so that none counts twice. Without an entry nothing was added for it.
CREATE TABLE IF NOT EXISTS app_notifications (
  -- In milliseconds since 1970.
  posted INTEGER NOT NULL,
  title TEXT NOT NULL,
  text TEXT NOT NULL,
  -- The transaction that was added for it, or that was there already. Stays when that is deleted.
  entry_id BLOB,
  PRIMARY KEY (posted, title, text)
) STRICT;
CREATE INDEX IF NOT EXISTS app_notifications_on_entry ON app_notifications (entry_id);

-- Transactions that were deleted or changed within the last hour, so that they can come back or the change can be
-- undone. See model/deleted.rs and model/edited.rs.
CREATE TABLE IF NOT EXISTS app_deleted (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (randomblob(16)),
  family_id BLOB NOT NULL,
  content TEXT NOT NULL,
  at INTEGER NOT NULL
) STRICT;

-- What a household pays every month, such as the rent. See model/bill.rs.
CREATE TABLE IF NOT EXISTS app_bills (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (randomblob(16)),
  family_id BLOB NOT NULL,
  name TEXT NOT NULL,
  -- The words that the names of its payments have, in the form of `bill::words`.
  words TEXT NOT NULL,
  -- As in entries, always more than zero.
  amount INTEGER NOT NULL,
  -- Whether the amount is another one every month.
  is_estimate INTEGER NOT NULL DEFAULT 0,
  currency TEXT NOT NULL,
  category_id BLOB,
  -- Of the month. In a shorter month it is the last one.
  day INTEGER NOT NULL CHECK (day BETWEEN 1 AND 31),
  -- Nothing is missing before this day.
  first_due TEXT NOT NULL,
  remind INTEGER NOT NULL DEFAULT 1,
  -- The day it was due of the last reminder.
  reminded_for TEXT
) STRICT;
CREATE INDEX IF NOT EXISTS app_bills_on_family ON app_bills (family_id);

-- Only what somebody marked as paid. Payments that are transactions are found when they are needed.
CREATE TABLE IF NOT EXISTS app_bill_marks (
  bill_id BLOB NOT NULL REFERENCES app_bills (id) ON DELETE CASCADE,
  due TEXT NOT NULL,
  marked_on TEXT NOT NULL,
  PRIMARY KEY (bill_id, due)
) STRICT;

-- What is no bill, although it looks like one.
CREATE TABLE IF NOT EXISTS app_bill_refusals (
  family_id BLOB NOT NULL,
  words TEXT NOT NULL,
  PRIMARY KEY (family_id, words)
) STRICT;

-- Bitcoin accounts whose amount comes from wallets. See model/bitcoin.rs. Everything goes with its account.
-- A public key can spend nothing, but shows everything that its wallet does.
CREATE TABLE IF NOT EXISTS app_bitcoin_wallets (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (randomblob(16)),
  account_id BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  key TEXT NOT NULL,
  -- The kinds of addresses that are used, with spaces between them. Empty until that is known.
  scripts TEXT NOT NULL DEFAULT '',
  -- When it was read the last time, in seconds since 1970, and why the last attempt failed.
  read_at INTEGER,
  problem TEXT,
  UNIQUE (account_id, key)
) STRICT;

-- What each transaction did to a wallet, in satoshi. One between two wallets is there twice.
CREATE TABLE IF NOT EXISTS app_bitcoin_moves (
  wallet_id BLOB NOT NULL REFERENCES app_bitcoin_wallets (id) ON DELETE CASCADE,
  txid TEXT NOT NULL,
  -- In seconds since 1970. NULL until it is in a block.
  at INTEGER,
  amount INTEGER NOT NULL,
  -- Only if this wallet paid it.
  fee INTEGER NOT NULL,
  PRIMARY KEY (wallet_id, txid)
) STRICT;

-- What somebody said about a transaction.
CREATE TABLE IF NOT EXISTS app_bitcoin_notes (
  account_id BLOB NOT NULL REFERENCES accounts (id) ON DELETE CASCADE,
  txid TEXT NOT NULL,
  -- The other side: somebody else, an own wallet that the app does not know, or another Bitcoin account in the app that
  -- has no wallets yet.
  other TEXT NOT NULL CHECK (other IN ('stranger', 'own', 'account')),
  -- What was really paid or received, as in entries. NULL for the price of that day.
  paid INTEGER,
  PRIMARY KEY (account_id, txid)
) STRICT;

-- The accounts whose typed amount was replaced by that of their wallets.
CREATE TABLE IF NOT EXISTS app_bitcoin_accounts (
  account_id BLOB NOT NULL PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE
) STRICT;

-- What a bitcoin cost at the end of a day (UTC), in whole rupiah.
CREATE TABLE IF NOT EXISTS app_bitcoin_prices (
  date TEXT NOT NULL PRIMARY KEY,
  price INTEGER NOT NULL
) STRICT;

-- What an exchange says that coins cost or brought, in whole rupiah. Belongs to a row in app_bitcoin_moves.
CREATE TABLE IF NOT EXISTS app_bitcoin_values (
  wallet_id BLOB NOT NULL REFERENCES app_bitcoin_wallets (id) ON DELETE CASCADE,
  txid TEXT NOT NULL,
  paid INTEGER NOT NULL,
  PRIMARY KEY (wallet_id, txid)
) STRICT;

-- Trades at OKX, which only tells about the last three months without asking for files. See web/okx_job.rs.
CREATE TABLE IF NOT EXISTS app_okx_trades (
  wallet_id BLOB NOT NULL REFERENCES app_bitcoin_wallets (id) ON DELETE CASCADE,
  id TEXT NOT NULL,
  -- Trades of one order are shown as one.
  order_id TEXT NOT NULL,
  -- In seconds since 1970.
  at INTEGER NOT NULL,
  -- In satoshi, less than zero if they were sold, after the fee.
  amount INTEGER NOT NULL,
  -- The other side, such as 100.5 USDT. NULL if it was not money.
  currency TEXT,
  money TEXT,
  PRIMARY KEY (wallet_id, id)
) STRICT;

-- The files with older trades, one for each quarter such as 2025-Q3.
CREATE TABLE IF NOT EXISTS app_okx_quarters (
  wallet_id BLOB NOT NULL REFERENCES app_bitcoin_wallets (id) ON DELETE CASCADE,
  quarter TEXT NOT NULL,
  -- In seconds since 1970. NULL if it was not asked for yet.
  asked_at INTEGER,
  is_done INTEGER NOT NULL DEFAULT 0 CHECK (is_done IN (0, 1)),
  PRIMARY KEY (wallet_id, quarter)
) STRICT;

-- Pluang, where somebody of a household signed in to let the app read. See web/pluang_job.rs.
CREATE TABLE IF NOT EXISTS app_pluang (
  family_id BLOB NOT NULL PRIMARY KEY REFERENCES families (id) ON DELETE CASCADE,
  client_id TEXT NOT NULL,
  client_secret TEXT NOT NULL,
  -- Replaced by a new one each time it is used.
  refresh_token TEXT NOT NULL,
  -- When it was read the last time, in seconds since 1970, and why the last attempt failed.
  read_at INTEGER,
  problem TEXT,
  is_signed_out INTEGER NOT NULL DEFAULT 0 CHECK (is_signed_out IN (0, 1))
) STRICT;

-- A sign-in that was started and not finished.
CREATE TABLE IF NOT EXISTS app_pluang_signins (
  family_id BLOB NOT NULL PRIMARY KEY REFERENCES families (id) ON DELETE CASCADE,
  client_id TEXT NOT NULL,
  client_secret TEXT NOT NULL,
  state TEXT NOT NULL,
  verifier TEXT NOT NULL
) STRICT;

-- Shares are counted in billionths.
CREATE TABLE IF NOT EXISTS app_pluang_holdings (
  family_id BLOB NOT NULL REFERENCES app_pluang (family_id) ON DELETE CASCADE,
  symbol TEXT NOT NULL,
  units INTEGER NOT NULL,
  PRIMARY KEY (family_id, symbol)
) STRICT;

CREATE TABLE IF NOT EXISTS app_pluang_trades (
  family_id BLOB NOT NULL REFERENCES app_pluang (family_id) ON DELETE CASCADE,
  symbol TEXT NOT NULL,
  -- In seconds since 1970.
  at INTEGER NOT NULL,
  -- Less than zero if they were sold.
  units INTEGER NOT NULL,
  -- In whole rupiah, with fees.
  paid INTEGER NOT NULL,
  PRIMARY KEY (family_id, symbol, at, units)
) STRICT;

-- ETF accounts whose shares are those at Pluang.
CREATE TABLE IF NOT EXISTS app_pluang_accounts (
  account_id BLOB NOT NULL PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE
) STRICT;

-- What one share cost in whole rupiah at the end of a day.
CREATE TABLE IF NOT EXISTS app_share_prices (
  symbol TEXT NOT NULL,
  date TEXT NOT NULL,
  price INTEGER NOT NULL,
  PRIMARY KEY (symbol, date)
) STRICT;

-- These ran every six hours before. The number of a day is far smaller than that of six hours, so without this they
-- would never run again.
DELETE FROM app_schedules WHERE name IN ('bitcoin_wallets', 'pluang') AND slot > 50000;

-- What the AI wrote for the card above the list of transactions, so that it is only asked once about the same facts.
CREATE TABLE IF NOT EXISTS app_insights (
  family_id BLOB NOT NULL,
  -- What was sent to the AI.
  facts TEXT NOT NULL,
  sentence TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY (family_id, facts)
) STRICT;

-- When the price behind the value of a coin or fund account was looked up the last time, in seconds since 1970.
CREATE TABLE IF NOT EXISTS app_price_times (
  account_id BLOB NOT NULL PRIMARY KEY REFERENCES accounts (id) ON DELETE CASCADE,
  at INTEGER NOT NULL
) STRICT;

-- Whether each import still works. Times are in seconds since 1970.
CREATE TABLE IF NOT EXISTS app_imports (
  name TEXT NOT NULL PRIMARY KEY,
  worked_at INTEGER NOT NULL,
  failing_since INTEGER,
  problem TEXT,
  is_told INTEGER NOT NULL DEFAULT 0
) STRICT;
