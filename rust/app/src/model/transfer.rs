//! Money that moves between two accounts of a household: two transactions that belong together. The one that arrives
//! is the inflow, and has a negative amount.

use std::collections::HashSet;

use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::account::{Account, Kind};
use super::{edited, entry, exchange_rate, family, now, to_date, transaction};
use crate::db::Pool;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Rate};

/// Days between the two transactions, at most.
const MAX_DAYS: i64 = 4;

/// The kind of a transaction that only moves money.
const MOVEMENT: &str = "funds_movement";

const TAKEN: &str = "Already part of another transfer";

/// Two transactions that could be a transfer.
#[derive(Debug, PartialEq)]
pub struct Candidate {
    pub inflow: Id,
    pub outflow: Id,
    /// Somebody said that these two do not belong together.
    pub is_rejected: bool,
    outflow_kind: &'static str,
}

/// One of the two transactions of a transfer.
pub struct Side {
    pub entry: Id,
    pub transaction: Id,
    pub account: Account,
    pub amount: Amount,
    pub currency: String,
    pub date: Date,
    pub name: String,
    pub category: Option<Id>,
}

pub struct Transfer {
    pub id: Id,
    /// False if it was found by itself and nobody looked at it yet.
    pub is_confirmed: bool,
    pub notes: String,
    pub inflow: Side,
    pub outflow: Side,
}

/// Pairs that could be transfers, the closest dates first, without transactions that are in a transfer already. With
/// `only`, just those with this transaction.
///
/// Rails does not say which of two equally close pairs comes first. Here it is the one whose inflow was made first,
/// which gives the same transfers for the demo data.
pub fn candidates(db: &Connection, family: Id, only: Option<Id>) -> Result<Vec<Candidate>> {
    let mut statement = db.prepare(
        "SELECT i.entryable_id, o.entryable_id, oa.accountable_type, i.currency = o.currency, i.amount, o.amount, r.rate,
                EXISTS (SELECT 1 FROM rejected_transfers x
                        WHERE x.inflow_transaction_id = i.entryable_id AND x.outflow_transaction_id = o.entryable_id)
         FROM accounts oa
         JOIN entries o ON o.account_id = oa.id AND o.entryable_type = 'Transaction' AND o.amount > 0
         JOIN accounts ia ON ia.family_id = oa.family_id AND ia.id <> oa.id AND ia.status IN ('draft', 'active')
         JOIN entries i ON i.account_id = ia.id AND i.entryable_type = 'Transaction' AND i.amount < 0
              AND i.date BETWEEN date(o.date, -?3 || ' days') AND date(o.date, ?3 || ' days')
         LEFT JOIN exchange_rates r ON i.currency <> o.currency
              AND r.from_currency = o.currency AND r.to_currency = i.currency AND r.date = o.date
         WHERE oa.family_id = ?1 AND oa.status IN ('draft', 'active')
           AND (?2 IS NULL OR ?2 IN (i.entryable_id, o.entryable_id))
           AND ((i.currency = o.currency AND i.amount = -o.amount) OR r.rate IS NOT NULL)
           AND NOT EXISTS (SELECT 1 FROM transfers t WHERE t.inflow_transaction_id = i.entryable_id)
           AND NOT EXISTS (SELECT 1 FROM transfers t WHERE t.outflow_transaction_id = o.entryable_id)
         ORDER BY abs(julianday(i.date) - julianday(o.date)), i.created_at, i.id, o.created_at, o.id",
    )?;
    let mut rows = statement.query(params![family, only, MAX_DAYS])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let is_same_currency: bool = row.get(3)?;
        if !is_same_currency {
            let (inflow, outflow): (Amount, Amount) = (row.get(4)?, row.get(5)?);
            let rate: Rate = row.get(6)?;
            // An amount that is too large to convert cannot be equal to one that fits.
            let is_close = outflow
                .times(rate)
                .is_ok_and(|expected| inflow.abs().is_within_5_percent_of(expected));
            if !is_close {
                continue;
            }
        }
        found.push(Candidate {
            inflow: row.get(0)?,
            outflow: row.get(1)?,
            is_rejected: row.get(7)?,
            outflow_kind: kind_for(&row.get::<_, String>(2)?),
        });
    }
    Ok(found)
}

/// Finds the transfers of a household, and returns how many are new.
pub fn match_all(db: &Connection, family: Id) -> Result<usize> {
    let mut matched = 0;
    let mut used = HashSet::new();
    for candidate in candidates(db, family, None)? {
        let Candidate {
            inflow, outflow, ..
        } = candidate;
        if candidate.is_rejected || used.contains(&inflow) || used.contains(&outflow) {
            continue;
        }
        insert(db, inflow, outflow, "pending", candidate.outflow_kind)?;
        used.extend([inflow, outflow]);
        matched += 1;
    }
    Ok(matched)
}

/// The same for all households, each saved on its own.
pub fn match_everywhere(db: &Pool) -> Result<usize> {
    let families = db.read(family::ids)?;
    let found = families
        .into_iter()
        .map(|family| db.write(|db| match_all(db, family)));
    found.sum()
}

/// How the transaction that leaves an account counts. Only `loan_payment` is an expense.
fn kind_for(account_type: &str) -> &'static str {
    match Kind::by_name(account_type) {
        Some(kind) if kind.name == "Loan" => "loan_payment",
        Some(kind) if kind.is_liability => "cc_payment",
        _ => MOVEMENT,
    }
}

fn insert(
    db: &Connection,
    inflow: Id,
    outflow: Id,
    status: &str,
    outflow_kind: &str,
) -> Result<()> {
    db.execute(
        "INSERT INTO transfers (inflow_transaction_id, outflow_transaction_id, status, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?4)",
        params![inflow, outflow, status, now()],
    )?;
    set_kind(db, inflow, MOVEMENT)?;
    set_kind(db, outflow, outflow_kind)
}

fn set_kind(db: &Connection, transaction: Id, kind: &str) -> Result<()> {
    db.execute(
        "UPDATE transactions SET kind = ?2, updated_at = ?3 WHERE id = ?1 AND kind <> ?2",
        params![transaction, kind, now()],
    )?;
    Ok(())
}

impl Side {
    /// By the id of the entry. None if it is not a transaction of this household.
    pub fn find(db: &Connection, family: Id, entry: Id) -> Result<Option<Self>> {
        Self::load(db, family, "e.id", entry)
    }

    pub fn of_transaction(db: &Connection, family: Id, transaction: Id) -> Result<Option<Self>> {
        Self::load(db, family, "e.entryable_id", transaction)
    }

    fn load(db: &Connection, family: Id, column: &'static str, id: Id) -> Result<Option<Self>> {
        let mut statement = db.prepare(&format!(
            "SELECT e.id, t.id, e.account_id, e.amount, coalesce(e.currency, 'USD'), e.date, e.name, t.category_id
             FROM entries e JOIN transactions t ON t.id = e.entryable_id JOIN accounts a ON a.id = e.account_id
             WHERE {column} = ?2 AND e.entryable_type = 'Transaction' AND a.family_id = ?1"
        ))?;
        let mut rows = statement.query(params![family, id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let Some(account) = Account::find(db, family, row.get(2)?)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            entry: row.get(0)?,
            transaction: row.get(1)?,
            account,
            amount: row.get(3)?,
            currency: row.get(4)?,
            date: to_date(row, 5)?,
            name: row.get(6)?,
            category: row.get(7)?,
        }))
    }

    pub fn is_inflow(&self) -> bool {
        self.amount < Amount::ZERO
    }
}

/// Why two transactions cannot be a transfer, with the texts of the Rails app.
fn problem(inflow: &Side, outflow: &Side) -> Option<&'static str> {
    let is_opposite = if inflow.currency == outflow.currency {
        inflow.amount == -outflow.amount
    } else {
        inflow.is_inflow() && outflow.amount > Amount::ZERO
    };
    let days = (inflow.date - outflow.date).get_days().unsigned_abs();
    if inflow.account.id == outflow.account.id {
        Some("Must be from different accounts")
    } else if !is_opposite {
        Some("Must have opposite amounts")
    } else if i64::from(days) > MAX_DAYS {
        Some("Must be within 4 days")
    } else {
        None
    }
}

fn is_taken(db: &Connection, transaction: Id) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM transfers WHERE ?1 IN (inflow_transaction_id, outflow_transaction_id))";
    Ok(db.query_row(sql, [transaction], |row| row.get(0))?)
}

/// Makes a transfer of two transactions that somebody chose, or confirms the one that they are. `Err` says why not.
pub fn connect(db: &Connection, one: &Side, other: &Side) -> Result<Result<(), &'static str>> {
    let (inflow, outflow) = if one.is_inflow() {
        (one, other)
    } else {
        (other, one)
    };
    if let Some(problem) = problem(inflow, outflow) {
        return Ok(Err(problem));
    }
    let (kind, now) = (kind_for(outflow.account.kind.name), now());
    let is_known = db.execute(
        "UPDATE transfers SET status = 'confirmed', updated_at = ?3
         WHERE inflow_transaction_id = ?1 AND outflow_transaction_id = ?2",
        params![inflow.transaction, outflow.transaction, now],
    )? > 0;
    if is_known {
        set_kind(db, inflow.transaction, MOVEMENT)?;
        set_kind(db, outflow.transaction, kind)?;
        return Ok(Ok(()));
    }
    if is_taken(db, inflow.transaction)? || is_taken(db, outflow.transaction)? {
        return Ok(Err(TAKEN));
    }
    insert(
        db,
        inflow.transaction,
        outflow.transaction,
        "confirmed",
        kind,
    )?;
    Ok(Ok(()))
}

/// Adds the missing half of a transfer to another account, with the same amount and day. The balances of that account
/// have to be calculated again afterwards. `Err` says why not.
pub fn connect_new(
    db: &Connection,
    one: &Side,
    target: &Account,
) -> Result<Result<(), &'static str>> {
    if one.account.id == target.id {
        return Ok(Err("Must be from different accounts"));
    }
    if is_taken(db, one.transaction)? {
        return Ok(Err(TAKEN));
    }
    let destination = if one.is_inflow() {
        &one.account
    } else {
        target
    };
    let new = entry::New {
        account: target.id,
        date: one.date,
        name: &format!("Transfer to {}", destination.name),
        amount: -one.amount,
        currency: &one.currency,
    };
    let (_, transaction) = new.transaction(db, "standard")?;
    let (inflow, outflow, from) = if one.is_inflow() {
        (one.transaction, transaction, target)
    } else {
        (transaction, one.transaction, &one.account)
    };
    insert(db, inflow, outflow, "confirmed", kind_for(from.kind.name))?;
    Ok(Ok(()))
}

/// Moves money that is not in any transaction yet. The kind follows from the account that receives it, unlike for a
/// transfer that is found. The balances of both accounts have to be calculated afterwards. `Err` says why not.
pub fn create(
    db: &Connection,
    from: &Account,
    to: &Account,
    date: Date,
    amount: Amount,
    notes: &str,
) -> Result<Result<(), String>> {
    // Rails counts it 1:1 without a rate for that day, which can be far off.
    let Some(rate) = exchange_rate::on(db, &from.currency, &to.currency, date)? else {
        return Ok(Err(format!(
            "There is no exchange rate from {} to {} for that day",
            from.currency, to.currency
        )));
    };
    let arrives = amount.times(rate)?.round();
    let what = if to.kind.is_liability {
        "Payment"
    } else {
        "Transfer"
    };
    let out = entry::New {
        account: from.id,
        date,
        name: &format!("{what} to {}", to.name),
        amount,
        currency: &from.currency,
    };
    let into = entry::New {
        account: to.id,
        date,
        name: &format!("{what} from {}", from.name),
        amount: -arrives,
        currency: &to.currency,
    };
    let (_, outflow) = out.transaction(db, "standard")?;
    let (_, inflow) = into.transaction(db, "standard")?;
    insert(db, inflow, outflow, "confirmed", kind_for(to.kind.name))?;
    db.execute(
        "UPDATE transfers SET notes = nullif(?2, '') WHERE inflow_transaction_id = ?1",
        params![inflow, notes],
    )?;
    Ok(Ok(()))
}

/// The accounts that money often moved between in the last three months, from and to, the most frequent ones first.
pub fn frequent(db: &Connection, family: Id, today: Date) -> Result<Vec<(Id, Id)>> {
    let start = today.checked_sub(90.days()).unwrap_or(today);
    let mut statement = db.prepare_cached(
        "SELECT o.account_id, i.account_id
         FROM transfers t
         JOIN entries o ON o.entryable_id = t.outflow_transaction_id AND o.entryable_type = 'Transaction'
         JOIN entries i ON i.entryable_id = t.inflow_transaction_id AND i.entryable_type = 'Transaction'
         JOIN accounts a ON a.id = o.account_id AND a.family_id = ?1
         WHERE o.date >= ?2
         GROUP BY o.account_id, i.account_id HAVING count(*) > 1
         ORDER BY count(*) DESC, max(o.date) DESC, o.account_id, i.account_id",
    )?;
    let rows = statement.query_map(params![family, start.to_string()], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl Transfer {
    pub fn find(db: &Connection, family: Id, id: Id) -> Result<Option<Self>> {
        let found = db
            .query_row(
                "SELECT inflow_transaction_id, outflow_transaction_id, status = 'confirmed', coalesce(notes, '')
                 FROM transfers WHERE id = ?",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((inflow, outflow, is_confirmed, notes)) = found else {
            return Ok(None);
        };
        let sides = (
            Side::of_transaction(db, family, inflow)?,
            Side::of_transaction(db, family, outflow)?,
        );
        let (Some(inflow), Some(outflow)) = sides else {
            return Ok(None);
        };
        Ok(Some(Self {
            id,
            is_confirmed,
            notes,
            inflow,
            outflow,
        }))
    }

    pub fn name(&self) -> String {
        let account = &self.inflow.account;
        let what = if account.kind.is_liability {
            "Payment"
        } else {
            "Transfer"
        };
        format!("{what} to {}", account.name)
    }

    /// Payments of a loan count as an expense, so they can have a category.
    pub fn has_category(&self) -> bool {
        self.inflow.account.kind.name == "Loan"
    }

    pub fn confirm(&self, db: &Connection) -> Result<()> {
        db.execute(
            "UPDATE transfers SET status = 'confirmed', updated_at = ?2 WHERE id = ?1",
            params![self.id, now()],
        )?;
        Ok(())
    }

    /// Whether the amount and the date are those of a bank, so that nobody can change them. Also if somebody typed a
    /// half that the bank told about later. Two currencies have no amount in common.
    pub fn is_fixed(&self, db: &Connection) -> Result<bool> {
        if self.inflow.currency != self.outflow.currency {
            return Ok(true);
        }
        Ok(db.query_row(
            "SELECT EXISTS (SELECT 1 FROM entries WHERE id IN (?1, ?2) AND plaid_id IS NOT NULL)
                 OR EXISTS (SELECT 1 FROM app_bca_rows WHERE entry_id IN (?1, ?2))
                 OR EXISTS (SELECT 1 FROM gmail_messages WHERE entry_id IN (?1, ?2))
                 OR EXISTS (SELECT 1 FROM app_notifications WHERE entry_id IN (?1, ?2))",
            params![self.inflow.entry, self.outflow.entry],
            |row| row.get(0),
        )?)
    }

    /// Changes both halves, and returns what undoes it, or None if nothing is different. The balances of both accounts
    /// have to be calculated afterwards. Not for one that `is_fixed`.
    pub fn change(
        &self,
        db: &Connection,
        family: Id,
        amount: Amount,
        date: Date,
    ) -> Result<Option<Id>> {
        // Two days that were found together stay, unless somebody chooses another one.
        let date = Some(date).filter(|date| *date != self.outflow.date);
        let mut changes = Vec::new();
        for (side, amount) in [(&self.outflow, amount), (&self.inflow, -amount)] {
            let entry = entry::Entry::find(db, family, side.entry)?;
            let entry = entry.ok_or("half of a transfer is gone")?;
            let before = edited::snapshot(db, &entry)?;
            let amount = Some(amount).filter(|amount| *amount != side.amount);
            transaction::change_half(db, &entry, amount, date)?;
            changes.push((before, edited::snapshot(db, &entry)?));
        }
        edited::keep_together(db, family, changes)
    }

    /// Removes the transfer, and remembers that these two do not belong together.
    pub fn reject(&self, db: &Connection) -> Result<()> {
        db.execute(
            "INSERT INTO rejected_transfers (inflow_transaction_id, outflow_transaction_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?3) ON CONFLICT DO NOTHING",
            params![self.inflow.transaction, self.outflow.transaction, now()],
        )?;
        self.remove(db)
    }

    /// Both transactions stay, and count as income and expense again.
    fn remove(&self, db: &Connection) -> Result<()> {
        db.execute("DELETE FROM transfers WHERE id = ?", [self.id])?;
        set_kind(db, self.inflow.transaction, "standard")?;
        set_kind(db, self.outflow.transaction, "standard")
    }

    pub fn set_notes(&self, db: &Connection, notes: &str) -> Result<()> {
        db.execute(
            "UPDATE transfers SET notes = nullif(?2, ''), updated_at = ?3 WHERE id = ?1",
            params![self.id, notes, now()],
        )?;
        Ok(())
    }

    /// Nothing happens if the category belongs to another household.
    pub fn set_category(&self, db: &Connection, family: Id, category: Option<Id>) -> Result<()> {
        db.execute(
            "UPDATE transactions SET category_id = ?2, updated_at = ?4
             WHERE id = ?1 AND (?2 IS NULL OR EXISTS (SELECT 1 FROM categories WHERE id = ?2 AND family_id = ?3))",
            params![self.outflow.transaction, category, family, now()],
        )?;
        Ok(())
    }
}

/// The categories for expenses, by name.
pub fn expense_categories(db: &Connection, family: Id) -> Result<Vec<(String, String)>> {
    let mut statement = db.prepare(
        "SELECT id, name FROM categories WHERE family_id = ? AND classification = 'expense'
         ORDER BY name COLLATE NOCASE, id",
    )?;
    let rows = statement.query_map([family], |row| {
        Ok((row.get::<_, Id>(0)?.to_string(), row.get(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests;
