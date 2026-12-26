-- Forgets every transfer, so that finding them again can be compared. Runs in Postgres and in SQLite.
DELETE FROM transfers;
DELETE FROM rejected_transfers;
UPDATE transactions SET kind = 'standard' WHERE kind IN ('funds_movement', 'cc_payment', 'loan_payment');
