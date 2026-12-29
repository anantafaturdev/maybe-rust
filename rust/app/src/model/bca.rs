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
/// How many days can pass until the bank gives a pending row its date.
const LONGEST_PENDING: i64 = 7;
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
    /// The balance at the end with every row, pending ones too, and without what the bank holds back.
    pub balance: Amount,
    /// A pending row has the last day of the statement.
    pub rows: Vec<Row>,
    pub pending: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub date: Date,
    pub is_pending: bool,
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
            let is_pending = row.date.is_none();
            let date = match row.date {
                Some(date) => {
                    spent = spent + size;
                    day(&date)?
                }
                None => {
                    spent_pending = spent_pending + size;
                    pending += 1;
                    day(&file.to)?
                }
            };
            rows.push(Row {
                date,
                is_pending,
                amount: size,
                description: row.description,
            });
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
            balance: booked - spent_pending - held,
            rows,
            pending,
        })
    }

    /// Whether the balance in the app is right. Cents do not count.
    pub fn agrees_with(&self, balance: Amount) -> bool {
        balance.whole() == self.balance.whole()
    }
}

impl Row {
    /// Money taken out of a cash machine, which is still there as cash.
    pub fn is_withdrawal(&self) -> bool {
        self.amount > Amount::ZERO && self.description.starts_with("TARIKAN ATM")
    }

    /// What the transaction is called.
    pub fn name(&self) -> String {
        match self.description.as_str() {
            "" => "BCA".into(),
            _ if self.is_withdrawal() => "ATM withdrawal".into(),
            text => shorten(
                &transfer(text)
                    .or_else(|| qr_payment(text))
                    .unwrap_or_else(|| text.into()),
                120,
            ),
        }
    }
}

/// `TRSF E-BANKING DB 2912/FTSCY/WS95031 100000.00 ADA LOVELACE 0000` is "Transfer to Ada Lovelace". What somebody wrote
/// with the transfer stays in front of the name.
fn transfer(text: &str) -> Option<String> {
    let text = text.strip_prefix("TRSF E-BANKING ")?;
    let (way, text) = text.split_once(' ')?;
    let way = match way {
        "DB" => "to",
        "CR" => "from",
        _ => return None,
    };
    let (reference, text) = text.split_once(' ')?;
    let (amount, who) = text.split_once(' ')?;
    if !reference.contains("/FTSCY/") || Amount::plain(amount).is_none() {
        return None;
    }
    let who = match words(who)?.as_str() {
        // The bank cuts off "Fliptech Lentera Inspirasi Pertiwi".
        "Fliptech Lentera I" => "Flip".into(),
        _ => words(who)?,
    };
    Some(format!("Transfer {way} {who}"))
}

/// `TRANSAKSI DEBIT TGL: 1229 QR 451 00000.00COFFEE SHOP 0000` is "QR Coffee Shop".
fn qr_payment(text: &str) -> Option<String> {
    let text = text.strip_prefix("TRANSAKSI DEBIT TGL: ")?;
    let (_day, text) = text.split_once(' ')?;
    let (_bank, text) = text.strip_prefix("QR ")?.split_once(' ')?;
    let merchant = words(text.strip_prefix("00000.00")?)?;
    Some(format!("QR {merchant}"))
}

/// Without the `0000` at the end, and not all in capitals. None if nothing is left.
fn words(text: &str) -> Option<String> {
    let text = text.strip_suffix("0000").unwrap_or(text);
    let words: Vec<String> = text
        .split_whitespace()
        .map(|word| {
            let mut letters = word.chars();
            let first = letters.next().into_iter();
            first.chain(letters.flat_map(char::to_lowercase)).collect()
        })
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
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
    /// What was remembered while it was pending, now that it has a date.
    was_pending: Option<i64>,
}

/// The rows since `after` that are not remembered. One transaction stands for one row only, those of the same day first.
///
/// A pending row is remembered as such, with "PEND" and the day when it was first seen instead of a date. When the bank
/// gives it a date, maybe with another description, it keeps its transaction.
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
    let mut still_pending = db.prepare(
        "SELECT rowid FROM app_bca_rows
         WHERE account_id = ? AND date LIKE 'PEND %' AND amount = ? AND description = ? ORDER BY date",
    )?;
    let mut booked_now = db.prepare(
        "SELECT rowid, entry_id FROM app_bca_rows
         WHERE account_id = ?1 AND date LIKE 'PEND %' AND amount = ?2
           AND julianday(?4) - julianday(substr(date, 6)) BETWEEN -?5 AND ?6
         ORDER BY description != ?3, date",
    )?;
    let mut new: Vec<New> = Vec::new();
    // The records of pending rows that stand for a row of this statement.
    let mut used = HashSet::new();
    // Those that are still pending come first, so that no row with a date takes their record.
    for row in statement.rows.iter().filter(|row| row.is_pending) {
        let mut records = still_pending.query(params![account, row.amount, row.description])?;
        let mut is_known = false;
        while let Some(record) = records.next()? {
            if used.insert(record.get::<_, i64>(0)?) {
                is_known = true;
                break;
            }
        }
        if !is_known && row.date >= after {
            new.push(New {
                row: row.clone(),
                number: 0,
                entry: None,
                was_pending: None,
            });
        }
    }
    for (place, row) in statement.rows.iter().enumerate() {
        if row.is_pending || row.date < after {
            continue;
        }
        let same = statement.rows.iter().take(place).filter(|one| *one == row);
        let number = i64::try_from(same.count()).unwrap_or(i64::MAX - 1) + 1;
        let day = row.date.to_string();
        let is_known: bool = known.query_row(
            params![account, day, row.amount, row.description, number],
            |row| row.get(0),
        )?;
        if is_known {
            continue;
        }
        let mut one = New {
            row: row.clone(),
            number,
            entry: None,
            was_pending: None,
        };
        let mut records = booked_now.query(params![
            account,
            row.amount,
            row.description,
            day,
            NEARBY,
            LONGEST_PENDING
        ])?;
        while let Some(record) = records.next()? {
            let id = record.get(0)?;
            if used.insert(id) {
                one.was_pending = Some(id);
                one.entry = Some(record.get(1)?);
                break;
            }
        }
        new.push(one);
    }
    let mut recorded = db.prepare(
        "SELECT e.id FROM entries e
         WHERE e.account_id = ?1 AND e.entryable_type = 'Transaction' AND e.amount = ?2 AND e.currency = ?3
           AND abs(julianday(e.date) - julianday(?4)) <= ?5
           AND NOT EXISTS (SELECT 1 FROM app_bca_rows r WHERE r.entry_id = e.id)
         ORDER BY e.date, e.created_at, e.id",
    )?;
    let mut taken: HashSet<Id> = new.iter().filter_map(|one| one.entry).collect();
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
    if let Some(record) = new.was_pending {
        db.execute("DELETE FROM app_bca_rows WHERE rowid = ?", [record])?;
    }
    let (date, amount, description) = (new.row.date, new.row.amount, &new.row.description);
    let (date, number) = if new.row.is_pending {
        let date = format!("PEND {date}");
        let number = db.query_row(
            "SELECT coalesce(max(number), 0) + 1 FROM app_bca_rows
             WHERE account_id = ? AND date = ? AND amount = ? AND description = ?",
            params![account, date, amount, description],
            |row| row.get(0),
        )?;
        (date, number)
    } else {
        (date.to_string(), new.number)
    };
    db.execute(
        "INSERT INTO app_bca_rows (account_id, date, amount, description, number, entry_id)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![account, date, amount, description, number, entry],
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
    fn names_are_cleaned() {
        let name = |description: &str| {
            Row {
                date: Date::constant(2026, 1, 1),
                is_pending: false,
                amount: Amount::ZERO,
                description: description.into(),
            }
            .name()
        };
        for (description, clean) in [
            (
                "TRSF E-BANKING DB 2912/FTSCY/WS95031 100000.00 ADA LOVELACE 0000",
                "Transfer to Ada Lovelace",
            ),
            (
                "TRSF E-BANKING CR 2512/FTSCY/WS95271 500000.00 lunch ADA 0000",
                "Transfer from lunch Ada",
            ),
            (
                "TRSF E-BANKING DB 2512/FTSCY/WS95031 300371.00 FLIPTECH LENTERA I 0000",
                "Transfer to Flip",
            ),
            (
                "TRANSAKSI DEBIT TGL: 1229 QR 451 00000.00COFFEE SHOP 0000",
                "QR Coffee Shop",
            ),
        ] {
            assert_eq!(name(description), clean);
        }
        // What is unfamiliar stays as it is.
        for description in [
            "BIAYA ADM",
            "TRSF E-BANKING DB 0000",
            "TRANSAKSI DEBIT TGL: 1229 QR 451 00000.00 0000",
        ] {
            assert_eq!(name(description), description);
        }
    }

    #[test]
    fn the_numbers_have_to_fit() {
        // With and without what is pending.
        for closing in ["73999.50", "74999.50"] {
            let statement = Statement::parse(&file(closing)).unwrap();
            assert_eq!((statement.rows.len(), statement.pending), (3, 1));
            assert_eq!(statement.balance.to_string(), "63999.5");
            assert_eq!(statement.rows[1].amount.to_string(), "-5000.0");
            assert!(statement.agrees_with(statement.balance));
            assert!(!statement.agrees_with(Amount::ZERO));
        }
        let problem = |text: &str| Statement::parse(text).err().unwrap().to_string();
        assert!(problem(&file("75000.00")).contains("do not add up"));
        assert!(problem(&file("74999.50").replace("CR", "XX")).contains("cannot be read"));
        assert!(problem(&file("74999.50").replace(":1,", ":2,")).contains("another version"));
        assert_eq!(problem(r#"{"version":1,"error":"Why"}"#), "Why");
    }
}
