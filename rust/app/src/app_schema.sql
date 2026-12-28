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

-- Transactions that were deleted within the last hour, so that they can come back. See model/deleted.rs.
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
