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
