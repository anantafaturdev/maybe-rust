-- Rows as stored after a full sync, sorted by content. Generated ids and timestamps are left out.
\set ON_ERROR_STOP on
\pset format csv
\o /tmp/rows/accounts.csv
select id, family_id, name, accountable_type, subtype, classification, status, currency, balance, cash_balance from accounts order by id;
\o /tmp/rows/balances.csv
select account_id, date, currency, balance, cash_balance, start_cash_balance, start_non_cash_balance, cash_inflows, cash_outflows, non_cash_inflows, non_cash_outflows,
       net_market_flows, cash_adjustments, non_cash_adjustments, flows_factor, start_balance, end_cash_balance, end_non_cash_balance, end_balance
from balances order by account_id, date, currency;
\o /tmp/rows/holdings.csv
select account_id, security_id, date, currency, qty, price, amount from holdings order by account_id, security_id, date, currency;
\o /tmp/rows/entries.csv
select id, account_id, entryable_type, entryable_id, date, name, amount, currency, excluded, notes, manual_position from entries order by id;
\o /tmp/rows/transactions.csv
select id, category_id, merchant_id, kind from transactions order by id;
\o /tmp/rows/transfers.csv
select inflow_transaction_id, outflow_transaction_id, status, notes from transfers order by 1, 2;
\o /tmp/rows/taggings.csv
select tag_id, taggable_type, taggable_id from taggings order by 1, 2, 3;
\o
