//! What an account is worth on a day, when somebody says it instead of leaving it to the calculation. The first of
//! these is the opening balance.

use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::account::{Account, Kind};
use super::{entry, now, to_date};
use crate::error::Result;
use crate::id::Id;
use crate::money::Amount;

/// The Rails app does not calculate further back than this.
const MAX_YEARS: i64 = 30;

/// How a balance update would change an account.
pub struct Preview {
    pub total: Amount,
    /// The rest is in securities.
    pub cash: Amount,
}

fn opening_name(kind: &Kind) -> &'static str {
    match kind.name {
        "Property" | "Vehicle" => "Original purchase price",
        "Loan" => "Original principal",
        "Investment" | "Crypto" | "OtherAsset" => "Opening account value",
        _ => "Opening balance",
    }
}

fn update_name(kind: &Kind) -> &'static str {
    match kind.name {
        "Property" | "Investment" | "Vehicle" | "Crypto" | "OtherAsset" => "Manual value update",
        "Loan" => "Manual principal update",
        _ => "Manual balance update",
    }
}

/// Adds the entry with today's balance of a linked account.
pub fn set_anchor(db: &Connection, account: &Account, balance: Amount, today: Date) -> Result<()> {
    let new = entry::New {
        account: account.id,
        date: today,
        name: match account.kind.name {
            "Property" | "Vehicle" => "Current market value",
            "Loan" => "Current loan balance",
            "Investment" | "Crypto" | "OtherAsset" => "Current account value",
            _ => "Current balance",
        },
        amount: balance,
        currency: &account.currency,
    };
    new.valuation(db, "current_anchor")?;
    Ok(())
}

/// The balance that the account starts with, two years ago, or the day before the first entry if that is earlier.
pub fn set_opening(db: &Connection, account: &Account, balance: Amount, today: Date) -> Result<()> {
    let known: Option<Id> = db
        .query_row(
            "SELECT e.id FROM entries e JOIN valuations v ON v.id = e.entryable_id
             WHERE e.account_id = ? AND e.entryable_type = 'Valuation' AND v.kind = 'opening_anchor' ORDER BY v.id LIMIT 1",
            [account.id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(entry) = known {
        return set_amount(db, entry, balance);
    }
    let first = db
        .query_row(
            "SELECT date FROM entries WHERE account_id = ? AND date IS NOT NULL ORDER BY date LIMIT 1",
            [account.id],
            |row| to_date(row, 0),
        )
        .optional()?;
    let usual = today.saturating_sub(2.years());
    let date = first.map_or(usual, |first| usual.min(first.saturating_sub(1.day())));
    let new = entry::New {
        account: account.id,
        date,
        name: opening_name(account.kind),
        amount: balance,
        currency: &account.currency,
    };
    new.valuation(db, "opening_anchor")?;
    Ok(())
}

fn set_amount(db: &Connection, entry: Id, amount: Amount) -> Result<()> {
    db.execute(
        "UPDATE entries SET amount = ?2, updated_at = ?3 WHERE id = ?1",
        params![entry, amount, now()],
    )?;
    Ok(())
}

/// Makes the balance of today the given one. Whoever only adds transactions wants the past to fit to it, so the
/// opening balance changes. Everybody else gets a balance update of today.
pub fn set_current(db: &Connection, account: &Account, balance: Amount, today: Date) -> Result<()> {
    let has_updates: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM entries e JOIN valuations v ON v.id = e.entryable_id
                        WHERE e.account_id = ? AND e.entryable_type = 'Valuation' AND v.kind = 'reconciliation')",
        [account.id],
        |row| row.get(0),
    )?;
    if account.kind.is_cash() && !has_updates {
        let opening: Amount = db
            .query_row(
                "SELECT e.amount FROM entries e JOIN valuations v ON v.id = e.entryable_id
                 WHERE e.account_id = ? AND e.entryable_type = 'Valuation' AND v.kind = 'opening_anchor' ORDER BY v.id LIMIT 1",
                [account.id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(Amount::ZERO);
        return set_opening(db, account, opening + balance - account.balance, today);
    }
    put(db, account, today, balance)
}

/// The entry with the balance of a day. There is at most one.
fn on(db: &Connection, account: Id, date: Date) -> Result<Option<Id>> {
    Ok(db
        .query_row(
            "SELECT id FROM entries WHERE account_id = ? AND entryable_type = 'Valuation' AND date = ? ORDER BY id LIMIT 1",
            params![account, date.to_string()],
            |row| row.get(0),
        )
        .optional()?)
}

/// Sets the balance of a day, also if that day has one already.
pub fn put(db: &Connection, account: &Account, date: Date, balance: Amount) -> Result<()> {
    if let Some(entry) = on(db, account.id, date)? {
        return set_amount(db, entry, balance);
    }
    let new = entry::New {
        account: account.id,
        date,
        name: update_name(account.kind),
        amount: balance,
        currency: &account.currency,
    };
    new.valuation(db, "reconciliation")?;
    Ok(())
}

/// Changes a balance update, which can move it to another day.
pub fn change(db: &Connection, entry: Id, date: Date, balance: Amount) -> Result<()> {
    db.execute(
        "UPDATE entries SET date = ?2, amount = ?3, updated_at = ?4 WHERE id = ?1",
        params![entry, date.to_string(), balance, now()],
    )?;
    Ok(())
}

/// Why an account cannot have a balance update on this day. `entry` is the one that is being changed.
pub fn problem(
    db: &Connection,
    account: Id,
    date: Date,
    entry: Option<Id>,
    today: Date,
) -> Result<Option<&'static str>> {
    if is_too_old(date, today) {
        return Ok(Some("Date must be within the last 30 years"));
    }
    let is_taken =
        entry.is_some() && on(db, account, date)?.is_some_and(|other| Some(other) != entry);
    Ok(is_taken.then_some("There is already a balance update on this date"))
}

pub fn is_too_old(date: Date, today: Date) -> bool {
    date <= today.saturating_sub(MAX_YEARS.years())
}

/// Securities keep their value of that day, so the cash is what changes.
pub fn preview(db: &Connection, account: &Account, date: Date, total: Amount) -> Result<Preview> {
    let invested: Option<Amount> = db
        .query_row(
            "SELECT end_balance - end_cash_balance FROM balances WHERE account_id = ? AND date = ? AND currency = ?",
            params![account.id, date.to_string(), account.currency],
            |row| row.get(0),
        )
        .optional()?;
    Ok(Preview {
        total,
        cash: invested.map_or(Amount::ZERO, |invested| total - invested),
    })
}

/// What the account was worth first: the price of a house, or the amount of a loan.
pub fn first(db: &Connection, account: &Account) -> Result<Amount> {
    let found = db
        .query_row(
            "SELECT amount FROM entries WHERE account_id = ? AND entryable_type = 'Valuation' ORDER BY date, id LIMIT 1",
            [account.id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.unwrap_or(account.balance))
}
