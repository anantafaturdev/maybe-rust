//! What happens in an account: transactions, trades, and valuations, which say what the account is worth on a day.

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{now, to_date};
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Rate};

pub struct Entry {
    pub id: Id,
    pub account: Id,
    pub date: Date,
    pub name: String,
    /// Money that comes in is negative. For a valuation, the balance.
    pub amount: Amount,
    pub currency: String,
    pub notes: String,
    /// Left out of reports.
    pub excluded: bool,
    /// Came from a bank connection.
    pub is_linked: bool,
    /// The row with the rest: a transaction, a trade or a valuation.
    pub detail: Id,
    pub kind: Kind,
}

pub enum Kind {
    Transaction {
        /// Such as `standard`, `one_time`, `loan_payment`.
        kind: String,
        category: Option<Category>,
        merchant: Option<Id>,
        transfer: Option<Transfer>,
    },
    Trade {
        security: Id,
        ticker: String,
        /// In ten-thousandths. Negative for a sale.
        shares: i64,
        price: Amount,
    },
    Valuation {
        /// The balance that the account started with.
        is_opening: bool,
    },
}

pub struct Category {
    pub id: Id,
    pub name: String,
    pub color: String,
    pub icon: String,
}

/// The transfer that a transaction belongs to.
pub struct Transfer {
    pub id: Id,
    pub is_confirmed: bool,
    /// Whether this transaction is the one that arrives. Its amount does not say so if it is zero.
    pub is_inflow: bool,
}

const COLUMNS: &str = "e.id, e.account_id, e.date, e.name, e.amount, coalesce(e.currency, 'USD'), coalesce(e.notes, ''),
    coalesce(e.excluded, 0), e.plaid_id IS NOT NULL, e.entryable_id, e.entryable_type,
    t.kind, c.name, c.color, coalesce(c.lucide_icon, ''), x.id, x.status = 'confirmed',
    r.security_id, s.ticker, coalesce(r.qty, 0), coalesce(r.price, 0), v.kind = 'opening_anchor', c.id, t.merchant_id,
    x.inflow_transaction_id = t.id";

const TABLES: &str = "entries e
    LEFT JOIN transactions t ON e.entryable_type = 'Transaction' AND t.id = e.entryable_id
    LEFT JOIN categories c ON c.id = t.category_id
    LEFT JOIN transfers x ON x.inflow_transaction_id = t.id OR x.outflow_transaction_id = t.id
    LEFT JOIN trades r ON e.entryable_type = 'Trade' AND r.id = e.entryable_id
    LEFT JOIN securities s ON s.id = r.security_id
    LEFT JOIN valuations v ON e.entryable_type = 'Valuation' AND v.id = e.entryable_id";

/// The newest first. On a day, the valuation comes after everything else, so it is on top.
const NEWEST: &str = "e.date DESC, e.entryable_type = 'Valuation' DESC, e.created_at DESC, e.id";

impl Entry {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let kind = match row.get_ref(10)?.as_str()? {
            "Trade" => Kind::Trade {
                security: row.get(17)?,
                ticker: row.get(18)?,
                shares: row.get(19)?,
                price: row.get(20)?,
            },
            "Valuation" => Kind::Valuation {
                is_opening: row.get(21)?,
            },
            _ => {
                let category: Option<String> = row.get(12)?;
                let transfer: Option<Id> = row.get(15)?;
                Kind::Transaction {
                    kind: row.get(11)?,
                    category: match category {
                        None => None,
                        Some(name) => Some(Category {
                            id: row.get(22)?,
                            name,
                            color: row.get(13)?,
                            icon: row.get(14)?,
                        }),
                    },
                    merchant: row.get(23)?,
                    transfer: match transfer {
                        None => None,
                        Some(id) => Some(Transfer {
                            id,
                            is_confirmed: row.get(16)?,
                            is_inflow: row.get(24)?,
                        }),
                    },
                }
            }
        };
        Ok(Self {
            id: row.get(0)?,
            account: row.get(1)?,
            date: to_date(row, 2)?,
            name: row.get(3)?,
            amount: row.get(4)?,
            currency: row.get(5)?,
            notes: row.get(6)?,
            excluded: row.get(7)?,
            is_linked: row.get(8)?,
            detail: row.get(9)?,
            kind,
        })
    }

    pub fn find(db: &Connection, family: Id, id: Id) -> Result<Option<Self>> {
        let mut statement = db.prepare(&format!(
            "SELECT {COLUMNS} FROM {TABLES}
             WHERE e.id = ?2 AND e.account_id IN (SELECT id FROM accounts WHERE family_id = ?1)"
        ))?;
        let mut rows = statement.query(params![family, id])?;
        Ok(rows.next()?.map(Self::from_row).transpose()?)
    }

    /// These entries, in this order.
    pub fn list(db: &Connection, ids: &[Id]) -> Result<Vec<Self>> {
        let mut statement =
            db.prepare(&format!("SELECT {COLUMNS} FROM {TABLES} WHERE e.id = ?"))?;
        let mut entries = Vec::with_capacity(ids.len());
        for id in ids {
            // One can be gone since somebody looked for it.
            entries.extend(statement.query_row([id], Self::from_row).optional()?);
        }
        Ok(entries)
    }

    /// All purchases and sales of a security in an account, the newest first.
    pub fn trades(db: &Connection, account: Id, security: Id) -> Result<Vec<Self>> {
        let mut statement = db.prepare(&format!(
            "SELECT {COLUMNS} FROM {TABLES} WHERE e.account_id = ? AND r.security_id = ? ORDER BY {NEWEST}"
        ))?;
        let rows = statement.query_map(params![account, security], Self::from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Changes what every entry has, and nothing that is `None`.
    pub fn update(
        &self,
        db: &Connection,
        date: Option<Date>,
        notes: Option<&str>,
        excluded: Option<bool>,
    ) -> Result<()> {
        db.execute(
            "UPDATE entries SET date = coalesce(?2, date), notes = CASE WHEN ?3 IS NULL THEN notes ELSE nullif(?3, '') END,
                 excluded = coalesce(?4, excluded), updated_at = ?5 WHERE id = ?1",
            params![self.id, date.map(|date| date.to_string()), notes, excluded, now()],
        )?;
        Ok(())
    }

    /// If it was one half of a transfer, the other one stays as a transaction of its own.
    pub fn delete(&self, db: &Connection) -> Result<()> {
        let table = match self.kind {
            Kind::Trade { .. } => "trades",
            Kind::Valuation { .. } => "valuations",
            Kind::Transaction { .. } => {
                for sql in [
                    "UPDATE transactions SET kind = 'standard' WHERE id IN (
                         SELECT iif(inflow_transaction_id = ?1, outflow_transaction_id, inflow_transaction_id)
                         FROM transfers WHERE ?1 IN (inflow_transaction_id, outflow_transaction_id))",
                    "DELETE FROM transfers WHERE ?1 IN (inflow_transaction_id, outflow_transaction_id)",
                    "DELETE FROM rejected_transfers WHERE ?1 IN (inflow_transaction_id, outflow_transaction_id)",
                    "DELETE FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = ?1",
                ] {
                    db.execute(sql, [self.detail])?;
                }
                "transactions"
            }
        };
        // An email that was imported once is not imported again.
        db.execute(
            "UPDATE gmail_messages SET entry_id = NULL WHERE entry_id = ?",
            [self.id],
        )?;
        db.execute("DELETE FROM entries WHERE id = ?", [self.id])?;
        db.execute(&format!("DELETE FROM {table} WHERE id = ?"), [self.detail])?;
        Ok(())
    }
}

/// A part of the entries of an account.
pub struct Found {
    pub entries: Vec<Entry>,
    pub total: usize,
}

/// The entries of an account whose name contains the text, or whose amount it is. An empty text finds everything.
pub fn search(
    db: &Connection,
    account: Id,
    text: &str,
    skip: usize,
    limit: usize,
) -> Result<Found> {
    let pattern = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let amount = typed_amount(text);
    let condition = "e.account_id = ?1 AND (e.name LIKE '%' || ?2 || '%' ESCAPE '\\' OR abs(abs(e.amount) - ?3) <= 100)";
    let total = db.query_row(
        &format!("SELECT count(*) FROM entries e WHERE {condition}"),
        params![account, pattern, amount],
        |row| row.get::<_, u32>(0),
    )?;
    let mut statement = db.prepare(&format!(
        "SELECT {COLUMNS} FROM {TABLES}
         WHERE e.id IN (SELECT e.id FROM entries e WHERE {condition} ORDER BY {NEWEST} LIMIT ?4 OFFSET ?5)
         ORDER BY {NEWEST}"
    ))?;
    let limits = (
        i64::try_from(limit).unwrap_or(i64::MAX),
        i64::try_from(skip).unwrap_or(i64::MAX),
    );
    let rows = statement.query_map(
        params![account, pattern, amount, limits.0, limits.1],
        Entry::from_row,
    )?;
    Ok(Found {
        entries: rows.collect::<rusqlite::Result<_>>()?,
        total: total as usize,
    })
}

/// "24.400" and "24400" are 24,400, "24.4" is 24.40, and "0.500" is a half. None if the text is not a number.
pub fn typed_amount(text: &str) -> Option<Amount> {
    let is_digit = |c: char| c.is_ascii_digit();
    let text = text.trim();
    let mut groups = text.split(['.', ',']);
    let first = groups.next()?;
    let rest: Vec<_> = groups.collect();
    let is_zero = first.bytes().all(|digit| digit == b'0');
    let is_thousands = !rest.is_empty()
        && first.len() <= 3
        && !is_zero
        && rest.iter().all(|group| group.len() == 3);
    if is_thousands {
        Amount::plain(&text.replace(['.', ','], ""))
    } else {
        Amount::plain(&text.replace(',', "."))
    }
    .filter(|_| text.starts_with(is_digit) && text.ends_with(is_digit))
}

/// What all kinds of entries have in common.
pub struct New<'a> {
    pub account: Id,
    pub date: Date,
    pub name: &'a str,
    pub amount: Amount,
    pub currency: &'a str,
}

impl New<'_> {
    fn insert(&self, db: &Connection, kind: &str, detail: Id) -> Result<Id> {
        Ok(db.prepare_cached(
            "INSERT INTO entries (account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8) RETURNING id",
        )?.query_row(
            params![
                self.account,
                kind,
                detail,
                self.amount,
                self.currency,
                self.date.to_string(),
                self.name,
                now()
            ],
            |row| row.get(0),
        )?)
    }

    /// Returns the entry and the transaction.
    pub fn transaction(&self, db: &Connection, kind: &str) -> Result<(Id, Id)> {
        let transaction = db.prepare_cached(
            "INSERT INTO transactions (kind, created_at, updated_at) VALUES (?1, ?2, ?2) RETURNING id",
        )?.query_row(
            params![kind, now()],
            |row| row.get(0),
        )?;
        Ok((self.insert(db, "Transaction", transaction)?, transaction))
    }

    pub fn valuation(&self, db: &Connection, kind: &str) -> Result<Id> {
        let valuation = db.query_row(
            "INSERT INTO valuations (kind, created_at, updated_at) VALUES (?1, ?2, ?2) RETURNING id",
            params![kind, now()],
            |row| row.get(0),
        )?;
        self.insert(db, "Valuation", valuation)
    }

    pub fn trade(&self, db: &Connection, security: Id, shares: i64, price: Amount) -> Result<Id> {
        let trade = db
            .prepare_cached(
                "INSERT INTO trades (security_id, qty, price, currency, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5) RETURNING id",
            )?
            .query_row(
                params![security, shares, price, self.currency, now()],
                |row| row.get(0),
            )?;
        self.insert(db, "Trade", trade)
    }
}

/// What a number of shares is worth.
pub fn value(shares: i64, price: Amount) -> Result<Amount> {
    let value = price.round().times(Rate::of_shares(shares))?;
    Ok(value.round())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_in_a_search() {
        let read = |text| typed_amount(text).map(|amount| amount.to_string());
        for (text, wanted) in [
            ("24.400", "24400.0"),
            ("24400", "24400.0"),
            ("1,250,000", "1250000.0"),
            ("24.4", "24.4"),
            (" 24,40 ", "24.4"),
            ("1234.567", "1234.567"),
            ("0.500", "0.5"),
            ("0,125", "0.125"),
        ] {
            assert_eq!(read(text).as_deref(), Some(wanted), "{text}");
        }
        for text in [
            "",
            "coffee",
            "24.400 IDR",
            "1.2.3",
            "0.500.000",
            "-5",
            ".5",
            "5.",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
