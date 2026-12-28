//! Statements of a BCA account, as the program in `rust/bca` writes them, and which of their rows are new.

use std::collections::HashSet;

use jiff::civil::Date;
use rusqlite::{Connection, params};
use serde::Deserialize;

use super::account::Account;
use super::gmail::shorten;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::money::Amount;

/// The rows are in this currency.
const CURRENCY: &str = "IDR";
/// How many days a transaction that somebody typed in can be away from the row of the bank.
const NEARBY: i64 = 1;
const LONGEST_PROBLEM: usize = 500;
/// The bank counts this in its balance, but it cannot be spent, and the app does not count it.
const HELD: &str = "10000";

#[derive(Deserialize)]
struct File {
    version: u32,
    /// Why there is no statement.
    error: Option<String>,
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
    #[serde(default)]
    opening: String,
    #[serde(default)]
    closing: String,
    #[serde(default)]
    rows: Vec<FileRow>,
}

#[derive(Deserialize)]
struct FileRow {
    /// None while the bank says PEND.
    date: Option<String>,
    amount: String,
    direction: String,
    description: String,
}

pub struct Statement {
    pub from: Date,
    pub to: Date,
    /// The balance that the bank shows at the end, without what it holds back.
    pub closing: Amount,
    /// The same without the rows that are pending.
    pub booked: Amount,
    /// Those with a date.
    pub rows: Vec<Row>,
    pub pending: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub date: Date,
    /// Money that comes in is negative, as in an entry.
    pub amount: Amount,
    pub description: String,
}

impl Statement {
    /// Fails if the file is about a failure, or if its numbers do not fit together. Then nothing of it can be trusted.
    pub fn parse(text: &str) -> Result<Self> {
        let file: File =
            serde_json::from_str(text).map_err(|_| "the file of the statement cannot be read")?;
        if let Some(problem) = file.error {
            return Err(Error::Message(shorten(&problem, LONGEST_PROBLEM)));
        }
        if file.version != 1 {
            return Err("the file of the statement is from another version".into());
        }
        let wrong = "a value in the file of the statement cannot be read";
        let day = |text: &str| text.parse::<Date>().map_err(|_| Error::from(wrong));
        let amount = |text: &str| Amount::plain(text).ok_or(Error::from(wrong));
        let (mut rows, mut pending) = (Vec::new(), 0);
        let (mut spent, mut spent_pending) = (Amount::ZERO, Amount::ZERO);
        for row in file.rows {
            let size = amount(&row.amount)?;
            let size = match row.direction.as_str() {
                "DB" => size,
                "CR" => -size,
                _ => return Err(wrong.into()),
            };
            if let Some(date) = row.date {
                spent = spent + size;
                rows.push(Row {
                    date: day(&date)?,
                    amount: size,
                    description: row.description,
                });
            } else {
                spent_pending = spent_pending + size;
                pending += 1;
            }
        }
        let closing = amount(&file.closing)?;
        let booked = amount(&file.opening)? - spent;
        // The bank may or may not count what is pending.
        if closing != booked && closing != booked - spent_pending {
            return Err(
                "the rows of the statement do not add up to its closing balance, so nothing was imported"
                    .into(),
            );
        }
        let held = amount(HELD)?;
        Ok(Self {
            from: day(&file.from)?,
            to: day(&file.to)?,
            closing: closing - held,
            booked: booked - held,
            rows,
            pending,
        })
    }

    /// Whether the balance in the app is right. What is pending can be typed in already, or not.
    /// Cents do not count.
    pub fn agrees_with(&self, balance: Amount) -> bool {
        balance.whole() == self.closing.whole() || balance.whole() == self.booked.whole()
    }
}

impl Row {
    /// What the transaction is called.
    pub fn name(&self) -> String {
        match self.description.as_str() {
            "" => "BCA".into(),
            text => shorten(text, 120),
        }
    }
}

/// The active account with this name in a household.
pub fn account(db: &Connection, family: Id, name: &str) -> Result<Account> {
    let mut statement = db.prepare(
        "SELECT id FROM accounts WHERE family_id = ? AND name = ? AND status = 'active' LIMIT 2",
    )?;
    let ids = statement
        .query_map(params![family, name], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<Id>>>()?;
    let found = match ids.as_slice() {
        [only] => Account::find(db, family, *only)?,
        _ => None,
    };
    found
        .filter(|account| !account.is_linked && account.currency == CURRENCY)
        .ok_or_else(|| {
            Error::Message(format!(
                "there must be exactly one active account called {name}, and it must be in {CURRENCY}"
            ))
        })
}

/// A row that was not dealt with before.
pub struct New {
    pub row: Row,
    /// Which one it is of those that look the same.
    number: i64,
    /// The transaction for it, if somebody or something else recorded it already.
    pub entry: Option<Id>,
}

/// The rows since `after` that are not remembered. One transaction stands for one row only, those of the same day first.
pub fn new_rows(
    db: &Connection,
    account: Id,
    statement: &Statement,
    after: Date,
) -> Result<Vec<New>> {
    let mut known = db.prepare(
        "SELECT EXISTS (SELECT 1 FROM app_bca_rows
         WHERE account_id = ? AND date = ? AND amount = ? AND description = ? AND number = ?)",
    )?;
    let mut new: Vec<New> = Vec::new();
    for (place, row) in statement.rows.iter().enumerate() {
        if row.date < after {
            continue;
        }
        let same = statement.rows.iter().take(place).filter(|one| *one == row);
        let number = i64::try_from(same.count()).unwrap_or(i64::MAX - 1) + 1;
        let day = row.date.to_string();
        let is_known: bool = known.query_row(
            params![account, day, row.amount, row.description, number],
            |row| row.get(0),
        )?;
        if !is_known {
            new.push(New {
                row: row.clone(),
                number,
                entry: None,
            });
        }
    }
    let mut recorded = db.prepare(
        "SELECT e.id FROM entries e
         WHERE e.account_id = ?1 AND e.entryable_type = 'Transaction' AND e.amount = ?2 AND e.currency = ?3
           AND abs(julianday(e.date) - julianday(?4)) <= ?5
           AND NOT EXISTS (SELECT 1 FROM app_bca_rows r WHERE r.entry_id = e.id)
         ORDER BY e.date, e.created_at, e.id",
    )?;
    let mut taken = HashSet::new();
    for days in 0..=NEARBY {
        for one in new.iter_mut().filter(|one| one.entry.is_none()) {
            let day = one.row.date.to_string();
            let mut entries =
                recorded.query(params![account, one.row.amount, CURRENCY, day, days])?;
            while let Some(entry) = entries.next()? {
                let id: Id = entry.get(0)?;
                if taken.insert(id) {
                    one.entry = Some(id);
                    break;
                }
            }
        }
    }
    Ok(new)
}

/// Never look at this row again.
pub fn remember(db: &Connection, account: Id, new: &New, entry: Id) -> Result<()> {
    db.execute(
        "INSERT INTO app_bca_rows (account_id, date, amount, description, number, entry_id)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![
            account,
            new.row.date.to_string(),
            new.row.amount,
            new.row.description,
            new.number,
            entry
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(closing: &str) -> String {
        format!(
            r#"{{"version":1,"from":"2026-01-01","to":"2026-01-07","opening":"100000.00","closing":"{closing}","rows":[
                {{"date":"2026-01-02","amount":"30000.50","direction":"DB","description":"A"}},
                {{"date":"2026-01-02","amount":"5000.00","direction":"CR","description":"B"}},
                {{"date":null,"amount":"1000.00","direction":"DB","description":"C"}}]}}"#
        )
    }

    #[test]
    fn the_numbers_have_to_fit() {
        // With and without what is pending.
        for closing in ["73999.50", "74999.50"] {
            let statement = Statement::parse(&file(closing)).unwrap();
            assert_eq!((statement.rows.len(), statement.pending), (2, 1));
            assert_eq!(statement.booked.to_string(), "64999.5");
            assert_eq!(statement.rows[1].amount.to_string(), "-5000.0");
            assert!(statement.agrees_with(statement.booked));
            assert!(!statement.agrees_with(Amount::ZERO));
        }
        let problem = |text: &str| Statement::parse(text).err().unwrap().to_string();
        assert!(problem(&file("75000.00")).contains("do not add up"));
        assert!(problem(&file("74999.50").replace("CR", "XX")).contains("cannot be read"));
        assert!(problem(&file("74999.50").replace(":1,", ":2,")).contains("another version"));
        assert_eq!(problem(r#"{"version":1,"error":"Why"}"#), "Why");
    }
}
