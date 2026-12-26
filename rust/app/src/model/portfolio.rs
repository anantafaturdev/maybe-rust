//! The securities that an account has now, and what they brought.

use rusqlite::{Connection, params};

use super::account::Account;
use super::entry::Entry;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Rate};

pub struct Position {
    pub id: Id,
    pub security: Id,
    pub ticker: String,
    pub name: String,
    pub shares: i64,
    /// In the currency of the account.
    pub value: Amount,
    /// Of one share, as the average of all purchases. The number of shares in each does not count, like in Rails.
    pub average_cost: Amount,
}

/// The securities of an account, the most valuable first.
pub fn load(db: &Connection, account: &Account) -> Result<Vec<Position>> {
    let mut statement = db.prepare(
        "SELECT h.id, h.security_id, s.ticker, coalesce(s.name, s.ticker), h.qty, h.amount, h.price, h.date
         FROM (SELECT security_id, max(date) AS date FROM holdings WHERE account_id = ?1 AND currency = ?2 GROUP BY security_id) last
         JOIN holdings h ON h.account_id = ?1 AND h.security_id = last.security_id AND h.date = last.date AND h.currency = ?2
         JOIN securities s ON s.id = h.security_id
         WHERE h.qty <> 0 ORDER BY h.amount DESC, s.ticker, h.id",
    )?;
    let mut rows = statement.query(params![account.id, account.currency])?;
    let mut list = Vec::new();
    while let Some(row) = rows.next()? {
        let security = row.get(1)?;
        let date: String = row.get(7)?;
        let cost = average_cost(db, account, security, &date)?;
        list.push(Position {
            id: row.get(0)?,
            security,
            ticker: row.get(2)?,
            name: row.get(3)?,
            shares: row.get(4)?,
            value: row.get(5)?,
            average_cost: cost.map_or_else(|| row.get(6), Ok)?,
        });
    }
    Ok(list)
}

/// A purchase in another currency counts with the rate of its day, or 1:1 if there is none.
fn average_cost(
    db: &Connection,
    account: &Account,
    security: Id,
    until: &str,
) -> Result<Option<Amount>> {
    let mut statement = db.prepare(
        "SELECT t.price, r.rate FROM entries e CROSS JOIN trades t ON t.id = e.entryable_id
         LEFT JOIN exchange_rates r ON r.date = e.date AND r.from_currency = t.currency AND r.to_currency = ?3
         WHERE e.account_id = ?1 AND e.entryable_type = 'Trade' AND t.security_id = ?2 AND t.qty > 0
           AND t.price IS NOT NULL AND e.date <= ?4",
    )?;
    let mut rows = statement.query(params![account.id, security, account.currency, until])?;
    let mut prices = Vec::new();
    while let Some(row) = rows.next()? {
        let (price, rate): (Amount, Option<Rate>) = (row.get(0)?, row.get(1)?);
        prices.push(price.times(rate.unwrap_or(Rate::ONE))?);
    }
    let count = prices.len();
    let sum: Amount = prices.into_iter().sum();
    Ok((count > 0).then(|| sum.divided_by(count)))
}

impl Position {
    /// Also returns the account.
    pub fn find(db: &Connection, family: Id, id: Id) -> Result<Option<(Account, Self)>> {
        let mut statement =
            db.prepare("SELECT account_id, security_id FROM holdings WHERE id = ?")?;
        let mut rows = statement.query([id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let (account, security): (Id, Id) = (row.get(0)?, row.get(1)?);
        let Some(account) = Account::find(db, family, account)? else {
            return Ok(None);
        };
        // The row of a day changes to that of the next one, but the security stays.
        let position = load(db, &account)?;
        let position = position.into_iter().find(|p| p.security == security);
        Ok(position.map(|position| (account, position)))
    }

    /// What was paid for the shares that are left.
    pub fn cost(&self) -> Result<Amount> {
        let cost = self.average_cost.times(Rate::of_shares(self.shares))?;
        Ok(cost.round())
    }

    pub fn count(&self) -> Rate {
        Rate::of_units(self.shares.saturating_abs(), 4)
    }

    /// The share of the account, in percent.
    pub fn weight(&self, account: &Account) -> f64 {
        weight(self.value, account)
    }

    /// Deletes all trades with this security. What the account has is calculated from the rest.
    pub fn delete(&self, db: &Connection, account: Id) -> Result<()> {
        for trade in Entry::trades(db, account, self.security)? {
            trade.delete(db)?;
        }
        db.execute(
            "DELETE FROM holdings WHERE account_id = ? AND security_id = ?",
            params![account, self.security],
        )?;
        Ok(())
    }
}

pub fn weight(part: Amount, account: &Account) -> f64 {
    if account.balance.is_zero() || part.is_zero() {
        return 0.0;
    }
    part.to_f64() / account.balance.to_f64() * 100.0
}
