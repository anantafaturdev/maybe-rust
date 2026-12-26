-- Tables that only this app has. The Rails app has them in Redis. Run on every start, so only "IF NOT EXISTS".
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

-- PKCE (RFC 7636): what a client has to prove when it exchanges its code. Rails has no column for it.
CREATE TABLE IF NOT EXISTS app_oauth_challenges (
  grant_id INTEGER PRIMARY KEY,
  challenge TEXT NOT NULL,
  method TEXT NOT NULL CHECK (method IN ('plain', 'S256'))
) STRICT;
