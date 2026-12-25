-- The database of the app: the 63 tables of the Rails app, with the same table, column and index names.
--
-- How Postgres types are stored (every table is STRICT, so a value of the wrong type is an error):
--   numeric(p,s)      INTEGER, counted in units of 10^-s. That is 0.0001, unless a comment behind the column says otherwise
--   numeric           TEXT, exactly as received
--   uuid              BLOB of 16 bytes
--   timestamp         TEXT in UTC, always as YYYY-MM-DD HH:MM:SS.ffffff, so text order is time order
--   date              TEXT as YYYY-MM-DD
--   boolean           INTEGER, 0 or 1
--   json, jsonb       TEXT with JSON
--   arrays            TEXT with a JSON array
--
-- The long default of the id columns makes a random (version 4) UUID, like gen_random_uuid() in Postgres.

PRAGMA user_version = 1;

CREATE TABLE accounts (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  subtype TEXT,
  family_id BLOB NOT NULL CHECK (length(family_id) = 16) REFERENCES families (id),
  name TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  accountable_type TEXT,
  accountable_id BLOB CHECK (length(accountable_id) = 16),
  balance INTEGER,
  currency TEXT,
  classification TEXT GENERATED ALWAYS AS (
    CASE WHEN accountable_type IN ('Loan', 'CreditCard', 'OtherLiability') THEN 'liability' ELSE 'asset' END
  ) VIRTUAL,
  import_id BLOB CHECK (length(import_id) = 16) REFERENCES imports (id),
  plaid_account_id BLOB CHECK (length(plaid_account_id) = 16) REFERENCES plaid_accounts (id),
  cash_balance INTEGER DEFAULT 0,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes)),
  status TEXT DEFAULT 'active'
) STRICT;
CREATE INDEX index_accounts_on_accountable_id_and_accountable_type ON accounts (accountable_id, accountable_type);
CREATE INDEX index_accounts_on_accountable_type ON accounts (accountable_type);
CREATE INDEX index_accounts_on_currency ON accounts (currency);
CREATE INDEX index_accounts_on_family_id ON accounts (family_id);
CREATE INDEX index_accounts_on_family_id_and_accountable_type ON accounts (family_id, accountable_type);
CREATE INDEX index_accounts_on_family_id_and_id ON accounts (family_id, id);
CREATE INDEX index_accounts_on_family_id_and_status ON accounts (family_id, status);
CREATE INDEX index_accounts_on_import_id ON accounts (import_id);
CREATE INDEX index_accounts_on_plaid_account_id ON accounts (plaid_account_id);
CREATE INDEX index_accounts_on_status ON accounts (status);

CREATE TABLE active_storage_attachments (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  name TEXT NOT NULL,
  record_type TEXT NOT NULL,
  record_id BLOB NOT NULL CHECK (length(record_id) = 16),
  blob_id BLOB NOT NULL CHECK (length(blob_id) = 16) REFERENCES active_storage_blobs (id),
  created_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_active_storage_attachments_on_blob_id ON active_storage_attachments (blob_id);
CREATE UNIQUE INDEX index_active_storage_attachments_uniqueness ON active_storage_attachments (record_type, record_id, name, blob_id);

CREATE TABLE active_storage_blobs (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  key TEXT NOT NULL,
  filename TEXT NOT NULL,
  content_type TEXT,
  metadata TEXT,
  service_name TEXT NOT NULL,
  byte_size INTEGER NOT NULL,
  checksum TEXT,
  created_at TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX index_active_storage_blobs_on_key ON active_storage_blobs (key);

CREATE TABLE active_storage_variant_records (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  blob_id BLOB NOT NULL CHECK (length(blob_id) = 16) REFERENCES active_storage_blobs (id),
  variation_digest TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX index_active_storage_variant_records_uniqueness ON active_storage_variant_records (blob_id, variation_digest);

CREATE TABLE addresses (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  addressable_type TEXT,
  addressable_id BLOB CHECK (length(addressable_id) = 16),
  line1 TEXT,
  line2 TEXT,
  county TEXT,
  locality TEXT,
  region TEXT,
  country TEXT,
  postal_code INTEGER,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_addresses_on_addressable ON addresses (addressable_type, addressable_id);

CREATE TABLE api_keys (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  name TEXT,
  user_id BLOB NOT NULL CHECK (length(user_id) = 16) REFERENCES users (id),
  scopes TEXT CHECK (json_valid(scopes)),
  last_used_at TEXT,
  expires_at TEXT,
  revoked_at TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  display_key TEXT NOT NULL,
  source TEXT DEFAULT 'web'
) STRICT;
CREATE UNIQUE INDEX index_api_keys_on_display_key ON api_keys (display_key);
CREATE INDEX index_api_keys_on_revoked_at ON api_keys (revoked_at);
CREATE INDEX index_api_keys_on_user_id ON api_keys (user_id);
CREATE INDEX index_api_keys_on_user_id_and_source ON api_keys (user_id, source);

CREATE TABLE ar_internal_metadata (
  key TEXT NOT NULL PRIMARY KEY,
  value TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE balances (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  account_id BLOB NOT NULL CHECK (length(account_id) = 16) REFERENCES accounts (id) ON DELETE CASCADE,
  date TEXT NOT NULL,
  balance INTEGER NOT NULL,
  currency TEXT NOT NULL DEFAULT 'USD',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  cash_balance INTEGER DEFAULT 0,
  start_cash_balance INTEGER NOT NULL DEFAULT 0,
  start_non_cash_balance INTEGER NOT NULL DEFAULT 0,
  cash_inflows INTEGER NOT NULL DEFAULT 0,
  cash_outflows INTEGER NOT NULL DEFAULT 0,
  non_cash_inflows INTEGER NOT NULL DEFAULT 0,
  non_cash_outflows INTEGER NOT NULL DEFAULT 0,
  net_market_flows INTEGER NOT NULL DEFAULT 0,
  cash_adjustments INTEGER NOT NULL DEFAULT 0,
  non_cash_adjustments INTEGER NOT NULL DEFAULT 0,
  flows_factor INTEGER NOT NULL DEFAULT 1,
  start_balance INTEGER GENERATED ALWAYS AS (start_cash_balance + start_non_cash_balance) VIRTUAL,
  end_cash_balance INTEGER GENERATED ALWAYS AS (
    start_cash_balance + (cash_inflows - cash_outflows) * flows_factor + cash_adjustments
  ) VIRTUAL,
  end_non_cash_balance INTEGER GENERATED ALWAYS AS (
    start_non_cash_balance + (non_cash_inflows - non_cash_outflows) * flows_factor + net_market_flows + non_cash_adjustments
  ) VIRTUAL,
  end_balance INTEGER GENERATED ALWAYS AS (
    start_cash_balance + (cash_inflows - cash_outflows) * flows_factor + cash_adjustments
    + start_non_cash_balance + (non_cash_inflows - non_cash_outflows) * flows_factor + net_market_flows + non_cash_adjustments
  ) VIRTUAL
) STRICT;
CREATE UNIQUE INDEX index_account_balances_on_account_id_date_currency_unique ON balances (account_id, date, currency);
CREATE INDEX index_balances_on_account_id ON balances (account_id);
CREATE INDEX index_balances_on_account_id_and_date ON balances (account_id, date DESC);

CREATE TABLE budget_categories (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  budget_id BLOB NOT NULL CHECK (length(budget_id) = 16) REFERENCES budgets (id),
  category_id BLOB NOT NULL CHECK (length(category_id) = 16) REFERENCES categories (id),
  budgeted_spending INTEGER NOT NULL,
  currency TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_budget_categories_on_budget_id ON budget_categories (budget_id);
CREATE UNIQUE INDEX index_budget_categories_on_budget_id_and_category_id ON budget_categories (budget_id, category_id);
CREATE INDEX index_budget_categories_on_category_id ON budget_categories (category_id);

CREATE TABLE budgets (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  family_id BLOB NOT NULL CHECK (length(family_id) = 16) REFERENCES families (id),
  start_date TEXT NOT NULL,
  end_date TEXT NOT NULL,
  budgeted_spending INTEGER,
  expected_income INTEGER,
  currency TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_budgets_on_family_id ON budgets (family_id);
CREATE UNIQUE INDEX index_budgets_on_family_id_and_start_date_and_end_date ON budgets (family_id, start_date, end_date);

CREATE TABLE categories (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  name TEXT NOT NULL,
  color TEXT NOT NULL DEFAULT '#6172F3',
  family_id BLOB NOT NULL CHECK (length(family_id) = 16) REFERENCES families (id),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  parent_id BLOB CHECK (length(parent_id) = 16),
  classification TEXT NOT NULL DEFAULT 'expense',
  lucide_icon TEXT NOT NULL DEFAULT 'shapes'
) STRICT;
CREATE INDEX index_categories_on_family_id ON categories (family_id);

CREATE TABLE chats (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  user_id BLOB NOT NULL CHECK (length(user_id) = 16) REFERENCES users (id),
  title TEXT NOT NULL,
  instructions TEXT,
  error TEXT CHECK (json_valid(error)),
  latest_assistant_response_id TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_chats_on_user_id ON chats (user_id);

CREATE TABLE credit_cards (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  available_credit INTEGER, -- numeric(10,2)
  minimum_payment INTEGER, -- numeric(10,2)
  apr INTEGER, -- numeric(10,2)
  expiration_date TEXT,
  annual_fee INTEGER, -- numeric(10,2)
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes))
) STRICT;

CREATE TABLE cryptos (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes)),
  bitcoin_amount INTEGER NOT NULL DEFAULT 0 -- numeric(20,8)
) STRICT;

CREATE TABLE data_enrichments (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  enrichable_type TEXT NOT NULL,
  enrichable_id BLOB NOT NULL CHECK (length(enrichable_id) = 16),
  source TEXT,
  attribute_name TEXT,
  value TEXT CHECK (json_valid(value)),
  metadata TEXT CHECK (json_valid(metadata)),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX idx_on_enrichable_id_enrichable_type_source_attribu_5be5f63e08 ON data_enrichments (enrichable_id, enrichable_type, source, attribute_name);
CREATE INDEX index_data_enrichments_on_enrichable ON data_enrichments (enrichable_type, enrichable_id);

CREATE TABLE depositories (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes))
) STRICT;

CREATE TABLE entries (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  account_id BLOB NOT NULL CHECK (length(account_id) = 16) REFERENCES accounts (id),
  entryable_type TEXT,
  entryable_id BLOB CHECK (length(entryable_id) = 16),
  amount INTEGER NOT NULL,
  currency TEXT,
  date TEXT,
  name TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  import_id BLOB CHECK (length(import_id) = 16) REFERENCES imports (id),
  notes TEXT,
  excluded INTEGER DEFAULT 0 CHECK (excluded IN (0, 1)),
  plaid_id TEXT,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes)),
  manual_position INTEGER
) STRICT;
CREATE INDEX index_entries_on_account_id ON entries (account_id);
CREATE INDEX index_entries_on_account_id_and_date ON entries (account_id, date);
CREATE INDEX index_entries_on_date ON entries (date);
CREATE INDEX index_entries_on_entryable_type ON entries (entryable_type);
CREATE INDEX index_entries_on_import_id ON entries (import_id);
CREATE INDEX index_entries_on_lower_name ON entries (lower(name));

CREATE TABLE etfs (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  symbol TEXT NOT NULL DEFAULT 'VGT',
  shares INTEGER NOT NULL DEFAULT 0, -- numeric(20,6)
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes)),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE exchange_rates (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  from_currency TEXT NOT NULL,
  to_currency TEXT NOT NULL,
  rate TEXT NOT NULL, -- numeric without a fixed precision
  date TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX index_exchange_rates_on_base_converted_date_unique ON exchange_rates (from_currency, to_currency, date);
CREATE INDEX index_exchange_rates_on_from_currency ON exchange_rates (from_currency);
CREATE INDEX index_exchange_rates_on_to_currency ON exchange_rates (to_currency);

CREATE TABLE families (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  name TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  currency TEXT DEFAULT 'USD',
  locale TEXT DEFAULT 'en',
  stripe_customer_id TEXT,
  date_format TEXT DEFAULT '%m-%d-%Y',
  country TEXT DEFAULT 'US',
  timezone TEXT,
  data_enrichment_enabled INTEGER DEFAULT 0 CHECK (data_enrichment_enabled IN (0, 1)),
  early_access INTEGER DEFAULT 0 CHECK (early_access IN (0, 1)),
  auto_sync_on_login INTEGER NOT NULL DEFAULT 1 CHECK (auto_sync_on_login IN (0, 1)),
  latest_sync_activity_at TEXT DEFAULT (strftime('%Y-%m-%d %H:%M:%f000', 'now')),
  latest_sync_completed_at TEXT DEFAULT (strftime('%Y-%m-%d %H:%M:%f000', 'now'))
) STRICT;

CREATE TABLE family_exports (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  family_id BLOB NOT NULL CHECK (length(family_id) = 16) REFERENCES families (id),
  status TEXT NOT NULL DEFAULT 'pending',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_family_exports_on_family_id ON family_exports (family_id);

CREATE TABLE gmail_messages (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  message_id TEXT NOT NULL,
  subject TEXT,
  sender TEXT,
  parsed_data TEXT DEFAULT '{}' CHECK (json_valid(parsed_data)),
  status TEXT NOT NULL DEFAULT 'pending',
  entry_id BLOB CHECK (length(entry_id) = 16) REFERENCES entries (id),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_gmail_messages_on_entry_id ON gmail_messages (entry_id);
CREATE UNIQUE INDEX index_gmail_messages_on_message_id ON gmail_messages (message_id);

CREATE TABLE holdings (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  account_id BLOB NOT NULL CHECK (length(account_id) = 16) REFERENCES accounts (id),
  security_id BLOB NOT NULL CHECK (length(security_id) = 16) REFERENCES securities (id),
  date TEXT NOT NULL,
  qty INTEGER NOT NULL,
  price INTEGER NOT NULL,
  amount INTEGER NOT NULL,
  currency TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX idx_on_account_id_security_id_date_currency_5323e39f8b ON holdings (account_id, security_id, date, currency);
CREATE INDEX index_holdings_on_account_id ON holdings (account_id);
CREATE INDEX index_holdings_on_security_id ON holdings (security_id);

CREATE TABLE impersonation_session_logs (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  impersonation_session_id BLOB NOT NULL CHECK (length(impersonation_session_id) = 16) REFERENCES impersonation_sessions (id),
  controller TEXT,
  action TEXT,
  path TEXT,
  method TEXT,
  ip_address TEXT,
  user_agent TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_impersonation_session_logs_on_impersonation_session_id ON impersonation_session_logs (impersonation_session_id);

CREATE TABLE impersonation_sessions (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  impersonator_id BLOB NOT NULL CHECK (length(impersonator_id) = 16) REFERENCES users (id),
  impersonated_id BLOB NOT NULL CHECK (length(impersonated_id) = 16) REFERENCES users (id),
  status TEXT NOT NULL DEFAULT 'pending',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_impersonation_sessions_on_impersonated_id ON impersonation_sessions (impersonated_id);
CREATE INDEX index_impersonation_sessions_on_impersonator_id ON impersonation_sessions (impersonator_id);

CREATE TABLE import_mappings (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  type TEXT NOT NULL,
  key TEXT,
  value TEXT,
  create_when_empty INTEGER DEFAULT 1 CHECK (create_when_empty IN (0, 1)),
  import_id BLOB NOT NULL CHECK (length(import_id) = 16),
  mappable_type TEXT,
  mappable_id BLOB CHECK (length(mappable_id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_import_mappings_on_import_id ON import_mappings (import_id);
CREATE INDEX index_import_mappings_on_mappable ON import_mappings (mappable_type, mappable_id);

CREATE TABLE import_rows (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  import_id BLOB NOT NULL CHECK (length(import_id) = 16) REFERENCES imports (id),
  account TEXT,
  date TEXT,
  qty TEXT,
  ticker TEXT,
  price TEXT,
  amount TEXT,
  currency TEXT,
  name TEXT,
  category TEXT,
  tags TEXT,
  entity_type TEXT,
  notes TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  exchange_operating_mic TEXT
) STRICT;
CREATE INDEX index_import_rows_on_import_id ON import_rows (import_id);

CREATE TABLE imports (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  column_mappings TEXT CHECK (json_valid(column_mappings)),
  status TEXT,
  raw_file_str TEXT,
  normalized_csv_str TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  col_sep TEXT DEFAULT ',',
  family_id BLOB NOT NULL CHECK (length(family_id) = 16) REFERENCES families (id),
  account_id BLOB CHECK (length(account_id) = 16),
  type TEXT NOT NULL,
  date_col_label TEXT,
  amount_col_label TEXT,
  name_col_label TEXT,
  category_col_label TEXT,
  tags_col_label TEXT,
  account_col_label TEXT,
  qty_col_label TEXT,
  ticker_col_label TEXT,
  price_col_label TEXT,
  entity_type_col_label TEXT,
  notes_col_label TEXT,
  currency_col_label TEXT,
  date_format TEXT DEFAULT '%m/%d/%Y',
  signage_convention TEXT DEFAULT 'inflows_positive',
  error TEXT,
  number_format TEXT,
  exchange_operating_mic_col_label TEXT,
  amount_type_strategy TEXT DEFAULT 'signed_amount',
  amount_type_inflow_value TEXT
) STRICT;
CREATE INDEX index_imports_on_family_id ON imports (family_id);

CREATE TABLE investments (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes))
) STRICT;

CREATE TABLE invitations (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  email TEXT,
  role TEXT,
  token TEXT,
  family_id BLOB NOT NULL CHECK (length(family_id) = 16) REFERENCES families (id),
  inviter_id BLOB NOT NULL CHECK (length(inviter_id) = 16) REFERENCES users (id),
  accepted_at TEXT,
  expires_at TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_invitations_on_email ON invitations (email);
CREATE UNIQUE INDEX index_invitations_on_email_and_family_id ON invitations (email, family_id);
CREATE INDEX index_invitations_on_family_id ON invitations (family_id);
CREATE INDEX index_invitations_on_inviter_id ON invitations (inviter_id);
CREATE UNIQUE INDEX index_invitations_on_token ON invitations (token);

CREATE TABLE invite_codes (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  token TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX index_invite_codes_on_token ON invite_codes (token);

CREATE TABLE loans (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  rate_type TEXT,
  interest_rate INTEGER, -- numeric(10,3)
  term_months INTEGER,
  initial_balance INTEGER,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes))
) STRICT;

CREATE TABLE merchants (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  name TEXT NOT NULL,
  color TEXT,
  family_id BLOB CHECK (length(family_id) = 16) REFERENCES families (id),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  logo_url TEXT,
  website_url TEXT,
  type TEXT NOT NULL,
  source TEXT,
  provider_merchant_id TEXT
) STRICT;
CREATE INDEX index_merchants_on_family_id ON merchants (family_id);
CREATE UNIQUE INDEX index_merchants_on_family_id_and_name ON merchants (family_id, name) WHERE type = 'FamilyMerchant';
CREATE UNIQUE INDEX index_merchants_on_source_and_name ON merchants (source, name) WHERE type = 'ProviderMerchant';
CREATE INDEX index_merchants_on_type ON merchants (type);

CREATE TABLE messages (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  chat_id BLOB NOT NULL CHECK (length(chat_id) = 16) REFERENCES chats (id),
  type TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'complete',
  content TEXT,
  ai_model TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  debug INTEGER DEFAULT 0 CHECK (debug IN (0, 1)),
  provider_id TEXT,
  reasoning INTEGER DEFAULT 0 CHECK (reasoning IN (0, 1))
) STRICT;
CREATE INDEX index_messages_on_chat_id ON messages (chat_id);

CREATE TABLE mobile_devices (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  user_id BLOB NOT NULL CHECK (length(user_id) = 16) REFERENCES users (id),
  device_id TEXT,
  device_name TEXT,
  device_type TEXT,
  os_version TEXT,
  app_version TEXT,
  last_seen_at TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  oauth_application_id INTEGER
) STRICT;
CREATE INDEX index_mobile_devices_on_oauth_application_id ON mobile_devices (oauth_application_id);
CREATE INDEX index_mobile_devices_on_user_id ON mobile_devices (user_id);
CREATE UNIQUE INDEX index_mobile_devices_on_user_id_and_device_id ON mobile_devices (user_id, device_id);

CREATE TABLE oauth_access_grants (
  id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
  resource_owner_id TEXT NOT NULL,
  application_id INTEGER NOT NULL REFERENCES oauth_applications (id),
  token TEXT NOT NULL,
  expires_in INTEGER NOT NULL,
  redirect_uri TEXT NOT NULL,
  scopes TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL,
  revoked_at TEXT
) STRICT;
CREATE INDEX index_oauth_access_grants_on_application_id ON oauth_access_grants (application_id);
CREATE INDEX index_oauth_access_grants_on_resource_owner_id ON oauth_access_grants (resource_owner_id);
CREATE UNIQUE INDEX index_oauth_access_grants_on_token ON oauth_access_grants (token);

CREATE TABLE oauth_access_tokens (
  id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
  resource_owner_id TEXT,
  application_id INTEGER NOT NULL REFERENCES oauth_applications (id),
  token TEXT NOT NULL,
  refresh_token TEXT,
  expires_in INTEGER,
  scopes TEXT,
  created_at TEXT NOT NULL,
  revoked_at TEXT,
  previous_refresh_token TEXT NOT NULL DEFAULT ''
) STRICT;
CREATE INDEX index_oauth_access_tokens_on_application_id ON oauth_access_tokens (application_id);
CREATE UNIQUE INDEX index_oauth_access_tokens_on_refresh_token ON oauth_access_tokens (refresh_token);
CREATE INDEX index_oauth_access_tokens_on_resource_owner_id ON oauth_access_tokens (resource_owner_id);
CREATE UNIQUE INDEX index_oauth_access_tokens_on_token ON oauth_access_tokens (token);

CREATE TABLE oauth_applications (
  id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
  name TEXT NOT NULL,
  uid TEXT NOT NULL,
  secret TEXT NOT NULL,
  redirect_uri TEXT NOT NULL,
  scopes TEXT NOT NULL DEFAULT '',
  confidential INTEGER NOT NULL DEFAULT 1 CHECK (confidential IN (0, 1)),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  owner_id BLOB CHECK (length(owner_id) = 16),
  owner_type TEXT
) STRICT;
CREATE INDEX index_oauth_applications_on_owner_id_and_owner_type ON oauth_applications (owner_id, owner_type);
CREATE UNIQUE INDEX index_oauth_applications_on_uid ON oauth_applications (uid);

CREATE TABLE other_assets (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes))
) STRICT;

CREATE TABLE other_liabilities (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes))
) STRICT;

CREATE TABLE plaid_accounts (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  plaid_item_id BLOB NOT NULL CHECK (length(plaid_item_id) = 16) REFERENCES plaid_items (id),
  plaid_id TEXT NOT NULL,
  plaid_type TEXT NOT NULL,
  plaid_subtype TEXT,
  current_balance INTEGER,
  available_balance INTEGER,
  currency TEXT NOT NULL,
  name TEXT NOT NULL,
  mask TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  raw_payload TEXT DEFAULT '{}' CHECK (json_valid(raw_payload)),
  raw_transactions_payload TEXT DEFAULT '{}' CHECK (json_valid(raw_transactions_payload)),
  raw_investments_payload TEXT DEFAULT '{}' CHECK (json_valid(raw_investments_payload)),
  raw_liabilities_payload TEXT DEFAULT '{}' CHECK (json_valid(raw_liabilities_payload))
) STRICT;
CREATE UNIQUE INDEX index_plaid_accounts_on_plaid_id ON plaid_accounts (plaid_id);
CREATE INDEX index_plaid_accounts_on_plaid_item_id ON plaid_accounts (plaid_item_id);

CREATE TABLE plaid_items (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  family_id BLOB NOT NULL CHECK (length(family_id) = 16) REFERENCES families (id),
  access_token TEXT,
  plaid_id TEXT NOT NULL,
  name TEXT,
  next_cursor TEXT,
  scheduled_for_deletion INTEGER DEFAULT 0 CHECK (scheduled_for_deletion IN (0, 1)),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  available_products TEXT DEFAULT '[]' CHECK (json_valid(available_products)),
  billed_products TEXT DEFAULT '[]' CHECK (json_valid(billed_products)),
  plaid_region TEXT NOT NULL DEFAULT 'us',
  institution_url TEXT,
  institution_id TEXT,
  institution_color TEXT,
  status TEXT NOT NULL DEFAULT 'good',
  raw_payload TEXT DEFAULT '{}' CHECK (json_valid(raw_payload)),
  raw_institution_payload TEXT DEFAULT '{}' CHECK (json_valid(raw_institution_payload))
) STRICT;
CREATE INDEX index_plaid_items_on_family_id ON plaid_items (family_id);
CREATE UNIQUE INDEX index_plaid_items_on_plaid_id ON plaid_items (plaid_id);

CREATE TABLE properties (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  year_built INTEGER,
  area_value INTEGER,
  area_unit TEXT,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes))
) STRICT;

CREATE TABLE rejected_transfers (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  inflow_transaction_id BLOB NOT NULL CHECK (length(inflow_transaction_id) = 16) REFERENCES transactions (id),
  outflow_transaction_id BLOB NOT NULL CHECK (length(outflow_transaction_id) = 16) REFERENCES transactions (id),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX idx_on_inflow_transaction_id_outflow_transaction_id_412f8e7e26 ON rejected_transfers (inflow_transaction_id, outflow_transaction_id);
CREATE INDEX index_rejected_transfers_on_inflow_transaction_id ON rejected_transfers (inflow_transaction_id);
CREATE INDEX index_rejected_transfers_on_outflow_transaction_id ON rejected_transfers (outflow_transaction_id);

CREATE TABLE rule_actions (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  rule_id BLOB NOT NULL CHECK (length(rule_id) = 16) REFERENCES rules (id),
  action_type TEXT NOT NULL,
  value TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_rule_actions_on_rule_id ON rule_actions (rule_id);

CREATE TABLE rule_conditions (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  rule_id BLOB CHECK (length(rule_id) = 16) REFERENCES rules (id),
  parent_id BLOB CHECK (length(parent_id) = 16) REFERENCES rule_conditions (id),
  condition_type TEXT NOT NULL,
  operator TEXT NOT NULL,
  value TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_rule_conditions_on_parent_id ON rule_conditions (parent_id);
CREATE INDEX index_rule_conditions_on_rule_id ON rule_conditions (rule_id);

CREATE TABLE rules (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  family_id BLOB NOT NULL CHECK (length(family_id) = 16) REFERENCES families (id),
  resource_type TEXT NOT NULL,
  effective_date TEXT,
  active INTEGER NOT NULL DEFAULT 0 CHECK (active IN (0, 1)),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  name TEXT
) STRICT;
CREATE INDEX index_rules_on_family_id ON rules (family_id);

CREATE TABLE schema_migrations (
  version TEXT NOT NULL PRIMARY KEY
) STRICT;

CREATE TABLE securities (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  ticker TEXT NOT NULL,
  name TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  country_code TEXT,
  exchange_mic TEXT,
  exchange_acronym TEXT,
  logo_url TEXT,
  exchange_operating_mic TEXT,
  offline INTEGER NOT NULL DEFAULT 0 CHECK (offline IN (0, 1)),
  failed_fetch_at TEXT,
  failed_fetch_count INTEGER NOT NULL DEFAULT 0,
  last_health_check_at TEXT
) STRICT;
CREATE INDEX index_securities_on_country_code ON securities (country_code);
CREATE INDEX index_securities_on_exchange_operating_mic ON securities (exchange_operating_mic);
CREATE UNIQUE INDEX index_securities_on_ticker_and_exchange_operating_mic_unique ON securities (upper(ticker), COALESCE(upper(exchange_operating_mic), ''));

CREATE TABLE security_prices (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  date TEXT NOT NULL,
  price INTEGER NOT NULL,
  currency TEXT NOT NULL DEFAULT 'USD',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  security_id BLOB CHECK (length(security_id) = 16) REFERENCES securities (id)
) STRICT;
CREATE INDEX index_security_prices_on_security_id ON security_prices (security_id);
CREATE UNIQUE INDEX index_security_prices_on_security_id_and_date_and_currency ON security_prices (security_id, date, currency);

CREATE TABLE sessions (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  user_id BLOB NOT NULL CHECK (length(user_id) = 16) REFERENCES users (id),
  user_agent TEXT,
  ip_address TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  active_impersonator_session_id BLOB CHECK (length(active_impersonator_session_id) = 16) REFERENCES impersonation_sessions (id),
  subscribed_at TEXT,
  prev_transaction_page_params TEXT DEFAULT '{}' CHECK (json_valid(prev_transaction_page_params)),
  data TEXT DEFAULT '{}' CHECK (json_valid(data))
) STRICT;
CREATE INDEX index_sessions_on_active_impersonator_session_id ON sessions (active_impersonator_session_id);
CREATE INDEX index_sessions_on_user_id ON sessions (user_id);

CREATE TABLE settings (
  id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
  var TEXT NOT NULL,
  value TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX index_settings_on_var ON settings (var);

CREATE TABLE subscriptions (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  family_id BLOB NOT NULL CHECK (length(family_id) = 16) REFERENCES families (id),
  status TEXT NOT NULL,
  stripe_id TEXT,
  amount INTEGER,
  currency TEXT,
  interval TEXT,
  current_period_ends_at TEXT,
  trial_ends_at TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX index_subscriptions_on_family_id ON subscriptions (family_id);

CREATE TABLE syncs (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  syncable_type TEXT NOT NULL,
  syncable_id BLOB NOT NULL CHECK (length(syncable_id) = 16),
  status TEXT DEFAULT 'pending',
  error TEXT,
  data TEXT CHECK (json_valid(data)),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  parent_id BLOB CHECK (length(parent_id) = 16) REFERENCES syncs (id),
  pending_at TEXT,
  syncing_at TEXT,
  completed_at TEXT,
  failed_at TEXT,
  window_start_date TEXT,
  window_end_date TEXT
) STRICT;
CREATE INDEX index_syncs_on_parent_id ON syncs (parent_id);
CREATE INDEX index_syncs_on_status ON syncs (status);
CREATE INDEX index_syncs_on_syncable ON syncs (syncable_type, syncable_id);

CREATE TABLE taggings (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  tag_id BLOB NOT NULL CHECK (length(tag_id) = 16) REFERENCES tags (id),
  taggable_type TEXT,
  taggable_id BLOB CHECK (length(taggable_id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_taggings_on_tag_id ON taggings (tag_id);
CREATE INDEX index_taggings_on_taggable ON taggings (taggable_type, taggable_id);

CREATE TABLE tags (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  name TEXT,
  color TEXT NOT NULL DEFAULT '#e99537',
  family_id BLOB NOT NULL CHECK (length(family_id) = 16) REFERENCES families (id),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_tags_on_family_id ON tags (family_id);

CREATE TABLE tool_calls (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  message_id BLOB NOT NULL CHECK (length(message_id) = 16) REFERENCES messages (id),
  provider_id TEXT NOT NULL,
  provider_call_id TEXT,
  type TEXT NOT NULL,
  function_name TEXT,
  function_arguments TEXT CHECK (json_valid(function_arguments)),
  function_result TEXT CHECK (json_valid(function_result)),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX index_tool_calls_on_message_id ON tool_calls (message_id);

CREATE TABLE trades (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  security_id BLOB NOT NULL CHECK (length(security_id) = 16) REFERENCES securities (id),
  qty INTEGER,
  price INTEGER,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  currency TEXT,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes))
) STRICT;
CREATE INDEX index_trades_on_security_id ON trades (security_id);

CREATE TABLE transactions (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  category_id BLOB CHECK (length(category_id) = 16) REFERENCES categories (id) ON DELETE SET NULL,
  merchant_id BLOB CHECK (length(merchant_id) = 16) REFERENCES merchants (id),
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes)),
  kind TEXT NOT NULL DEFAULT 'standard'
) STRICT;
CREATE INDEX index_transactions_on_category_id ON transactions (category_id);
CREATE INDEX index_transactions_on_kind ON transactions (kind);
CREATE INDEX index_transactions_on_merchant_id ON transactions (merchant_id);

CREATE TABLE transfers (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  inflow_transaction_id BLOB NOT NULL CHECK (length(inflow_transaction_id) = 16) REFERENCES transactions (id) ON DELETE CASCADE,
  outflow_transaction_id BLOB NOT NULL CHECK (length(outflow_transaction_id) = 16) REFERENCES transactions (id) ON DELETE CASCADE,
  status TEXT NOT NULL DEFAULT 'pending',
  notes TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX idx_on_inflow_transaction_id_outflow_transaction_id_8cd07a28bd ON transfers (inflow_transaction_id, outflow_transaction_id);
CREATE INDEX index_transfers_on_inflow_transaction_id ON transfers (inflow_transaction_id);
CREATE INDEX index_transfers_on_outflow_transaction_id ON transfers (outflow_transaction_id);
CREATE INDEX index_transfers_on_status ON transfers (status);

CREATE TABLE users (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  family_id BLOB NOT NULL CHECK (length(family_id) = 16) REFERENCES families (id),
  first_name TEXT,
  last_name TEXT,
  email TEXT,
  password_digest TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  role TEXT NOT NULL DEFAULT 'member',
  active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
  onboarded_at TEXT,
  unconfirmed_email TEXT,
  otp_secret TEXT,
  otp_required INTEGER NOT NULL DEFAULT 0 CHECK (otp_required IN (0, 1)),
  otp_backup_codes TEXT DEFAULT '[]' CHECK (json_valid(otp_backup_codes)),
  show_sidebar INTEGER DEFAULT 1 CHECK (show_sidebar IN (0, 1)),
  default_period TEXT NOT NULL DEFAULT 'last_30_days',
  last_viewed_chat_id BLOB CHECK (length(last_viewed_chat_id) = 16) REFERENCES chats (id),
  show_ai_sidebar INTEGER DEFAULT 1 CHECK (show_ai_sidebar IN (0, 1)),
  ai_enabled INTEGER NOT NULL DEFAULT 0 CHECK (ai_enabled IN (0, 1)),
  theme TEXT DEFAULT 'system',
  rule_prompts_disabled INTEGER DEFAULT 0 CHECK (rule_prompts_disabled IN (0, 1)),
  rule_prompt_dismissed_at TEXT,
  goals TEXT DEFAULT '[]' CHECK (json_valid(goals)),
  set_onboarding_preferences_at TEXT,
  set_onboarding_goals_at TEXT
) STRICT;
CREATE UNIQUE INDEX index_users_on_email ON users (email);
CREATE INDEX index_users_on_family_id ON users (family_id);
CREATE INDEX index_users_on_last_viewed_chat_id ON users (last_viewed_chat_id);
CREATE UNIQUE INDEX index_users_on_otp_secret ON users (otp_secret) WHERE otp_secret IS NOT NULL;

CREATE TABLE valuations (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes)),
  kind TEXT NOT NULL DEFAULT 'reconciliation'
) STRICT;

CREATE TABLE vehicles (
  id BLOB NOT NULL PRIMARY KEY DEFAULT (unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))) CHECK (length(id) = 16),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  year INTEGER,
  mileage_value INTEGER,
  mileage_unit TEXT,
  make TEXT,
  model TEXT,
  locked_attributes TEXT DEFAULT '{}' CHECK (json_valid(locked_attributes))
) STRICT;
