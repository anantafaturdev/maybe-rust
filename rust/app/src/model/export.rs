//! Everything of a household in one zip file, as the Rails app writes it: four CSV files and all.ndjson, which has a
//! JSON object on every line. Rows are read and written one at a time, so that the memory does not grow with them.

use std::io::{Seek, Write};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Params, Row, params};
use serde_json::{Map, Value};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use super::family::Family;
use super::{job, now};
use crate::error::{Error, Result};
use crate::id::Id;

/// How many finished exports a household keeps.
const KEPT: u32 = 5;

/// What tells that two jobs are for the same export.
pub fn job_key(export: Id) -> String {
    format!("export {export}")
}

pub struct Export {
    pub id: Id,
    /// `pending`, `processing`, `completed` or `failed`.
    pub status: String,
    pub created_at: String,
}

impl Export {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            status: row.get(1)?,
            created_at: row.get(2)?,
        })
    }

    pub fn create(db: &Connection, family: Id) -> Result<Id> {
        Ok(db.query_row(
            "INSERT INTO family_exports (family_id, created_at, updated_at) VALUES (?1, ?2, ?2) RETURNING id",
            params![family, now()],
            |row| row.get(0),
        )?)
    }

    pub fn find(db: &Connection, family: Id, id: Id) -> Result<Option<Self>> {
        Ok(db
            .query_row(
                "SELECT id, status, created_at FROM family_exports WHERE family_id = ?1 AND id = ?2",
                params![family, id],
                Self::from_row,
            )
            .optional()?)
    }

    /// The newest ten.
    pub fn newest(db: &Connection, family: Id) -> Result<Vec<Self>> {
        let mut statement = db.prepare(
            "SELECT id, status, created_at FROM family_exports WHERE family_id = ? ORDER BY created_at DESC LIMIT 10",
        )?;
        let rows = statement.query_map([family], Self::from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Forgets all but the last few that are finished, because each has everything that the ones before have. Returns
    /// which ones, for their files.
    pub fn take_outdated(db: &Connection, family: Id) -> Result<Vec<Id>> {
        let mut statement = db.prepare(
            "DELETE FROM family_exports WHERE id IN (
                 SELECT id FROM family_exports WHERE family_id = ?1 AND status IN ('completed', 'failed')
                 ORDER BY created_at DESC, rowid DESC LIMIT -1 OFFSET ?2)
             RETURNING id",
        )?;
        let rows = statement.query_map(params![family, KEPT], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_status(db: &Connection, id: Id, status: &str) -> Result<()> {
        db.execute(
            "UPDATE family_exports SET status = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, status, now()],
        )?;
        Ok(())
    }

    /// Such as `maybe_export_20261226_100000.zip`, from the time in UTC.
    pub fn filename(&self) -> String {
        let digits: String = self
            .created_at
            .chars()
            .filter(char::is_ascii_digit)
            .take(14)
            .collect();
        let (date, time) = digits.split_at(digits.len().min(8));
        format!("maybe_export_{date}_{time}.zip")
    }
}

/// An export that has no job that makes it never will be finished.
pub fn fail_abandoned(db: &Connection) -> Result<()> {
    let mut statement =
        db.prepare("SELECT id FROM family_exports WHERE status IN ('pending', 'processing')")?;
    let rows = statement.query_map([], |row| row.get::<_, Id>(0))?;
    for id in rows.collect::<rusqlite::Result<Vec<_>>>()? {
        if !job::has_waiting(db, &job_key(id))? {
            Export::set_status(db, id, "failed")?;
        }
    }
    Ok(())
}

/// The time zone of the household, in which times are written.
fn zone(family: &Family) -> TimeZone {
    let name = family.timezone.as_deref();
    name.and_then(|name| jiff::tz::db().get(name).ok())
        .unwrap_or(TimeZone::UTC)
}

/// A stored time in ISO 8601, such as `2026-12-26T17:05:17.731+07:00`, with `decimals` digits of the second.
pub fn iso_time(stored: &str, zone: &TimeZone, decimals: usize) -> String {
    let Ok(time) = format!("{}Z", stored.replacen(' ', "T", 1)).parse::<Timestamp>() else {
        return stored.to_owned();
    };
    let offset = zone.to_offset(time).seconds();
    let local = zone.to_datetime(time);
    let mut text = local.strftime("%Y-%m-%dT%H:%M:%S").to_string();
    if decimals > 0 {
        let fraction = format!("{:09}", local.subsec_nanosecond());
        text.push('.');
        text.push_str(fraction.get(..decimals).unwrap_or(&fraction));
    }
    if zone == &TimeZone::UTC {
        text.push('Z');
    } else {
        let sign = if offset < 0 { '-' } else { '+' };
        let minutes = offset.unsigned_abs() / 60;
        text.push_str(&format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60));
    }
    text
}

/// A whole number of units of 10^-`scale`, as Rails writes a decimal: with at least one digit after the point.
pub fn decimal(units: i64, scale: u32) -> String {
    let unit = 10u64.pow(scale);
    let digits = units.unsigned_abs();
    let sign = if units < 0 { "-" } else { "" };
    let fraction = format!("{:0width$}", digits % unit, width = scale as usize);
    let fraction = match fraction.trim_end_matches('0') {
        "" => "0",
        fraction => fraction,
    };
    format!("{sign}{}.{fraction}", digits / unit)
}

/// The decimals of a column that holds a decimal number.
fn scale(column: &str) -> Option<u32> {
    match column {
        "amount" | "price" | "qty" | "balance" | "cash_balance" | "budgeted_spending"
        | "expected_income" | "initial_balance" => Some(4),
        "available_credit" | "minimum_payment" | "apr" | "annual_fee" => Some(2),
        "interest_rate" => Some(3),
        "shares" => Some(6),
        "bitcoin_amount" => Some(8),
        _ => None,
    }
}

/// A row as a JSON object, the way Rails writes a record.
fn record(row: &Row<'_>, zone: &TimeZone) -> Result<Map<String, Value>> {
    let mut object = Map::new();
    for (place, name) in row.as_ref().column_names().enumerate() {
        let value = match row.get_ref(place)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(number) => match scale(name) {
                Some(scale) => decimal(number, scale).into(),
                None if name == "excluded" => (number != 0).into(),
                None => number.into(),
            },
            ValueRef::Real(number) => number.into(),
            ValueRef::Text(text) => {
                let text = String::from_utf8_lossy(text);
                match name {
                    "created_at" | "updated_at" => iso_time(&text, zone, 3).into(),
                    "locked_attributes" => serde_json::from_str(&text).unwrap_or(Value::Null),
                    _ => text.into_owned().into(),
                }
            }
            ValueRef::Blob(_) => row.get::<_, Id>(place)?.to_string().into(),
        };
        object.insert(name.to_owned(), value);
    }
    Ok(object)
}

/// Does something with every row of a query.
fn each(
    db: &Connection,
    sql: &str,
    values: impl Params,
    mut work: impl FnMut(&Row<'_>) -> Result<()>,
) -> Result<()> {
    let mut statement = db.prepare(sql)?;
    let mut rows = statement.query(values)?;
    while let Some(row) = rows.next()? {
        work(row)?;
    }
    Ok(())
}

/// The text of a column: empty if there is nothing.
fn text(row: &Row<'_>, place: usize) -> Result<String> {
    Ok(row.get::<_, Option<String>>(place)?.unwrap_or_default())
}

fn number(row: &Row<'_>, place: usize) -> Result<String> {
    let units: Option<i64> = row.get(place)?;
    Ok(units.map_or_else(String::new, |units| decimal(units, 4)))
}

/// A CSV file in the zip: the column names, and a line for every row of the query.
#[allow(clippy::too_many_arguments)]
fn table<W: Write + Seek>(
    db: &Connection,
    zip: &mut ZipWriter<W>,
    name: &str,
    header: &[&str],
    sql: &str,
    family: Id,
    line: impl Fn(&Row<'_>) -> Result<Vec<String>>,
) -> Result<()> {
    start(zip, name)?;
    let mut csv = csv::Writer::from_writer(zip);
    csv.write_record(header).map_err(unwritable)?;
    each(db, sql, [family], |row| {
        csv.write_record(line(row)?).map_err(unwritable)
    })?;
    csv.flush()?;
    Ok(())
}

fn unwritable(error: csv::Error) -> Error {
    Error::Message(format!("the export cannot be written: {error}"))
}

fn start<W: Write + Seek>(zip: &mut ZipWriter<W>, name: &str) -> Result<()> {
    zip.start_file(name, SimpleFileOptions::default())
        .map_err(|error| Error::Message(format!("the export cannot be written: {error}")))
}

/// Writes the zip file. The connection should be in a transaction, so that the files agree with each other.
pub fn write<W: Write + Seek>(db: &Connection, family: &Family, out: W) -> Result<()> {
    let zone = zone(family);
    let mut zip = ZipWriter::new(out);
    let id = family.id;
    table(
        db,
        &mut zip,
        "accounts.csv",
        &[
            "id",
            "name",
            "type",
            "subtype",
            "balance",
            "currency",
            "created_at",
        ],
        "SELECT id, name, accountable_type, subtype, balance, currency, created_at FROM accounts
         WHERE family_id = ? ORDER BY id",
        id,
        |row| {
            Ok(vec![
                row.get::<_, Id>(0)?.to_string(),
                text(row, 1)?,
                text(row, 2)?,
                text(row, 3)?,
                number(row, 4)?,
                text(row, 5)?,
                iso_time(&text(row, 6)?, &zone, 0),
            ])
        },
    )?;
    table(
        db,
        &mut zip,
        "transactions.csv",
        &["date", "account_name", "amount", "name", "category", "tags", "notes", "currency"],
        "SELECT e.date, a.name, e.amount, e.name, c.name,
                (SELECT group_concat(name, ',') FROM
                   (SELECT g.name FROM taggings x JOIN tags g ON g.id = x.tag_id
                    WHERE x.taggable_type = 'Transaction' AND x.taggable_id = t.id ORDER BY x.created_at, x.id)),
                e.notes, e.currency
         FROM transactions t
         JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = t.id
         JOIN accounts a ON a.id = e.account_id LEFT JOIN categories c ON c.id = t.category_id
         WHERE a.family_id = ? ORDER BY t.id",
        id,
        |row| {
            Ok(vec![
                text(row, 0)?,
                text(row, 1)?,
                number(row, 2)?,
                text(row, 3)?,
                text(row, 4)?,
                text(row, 5)?,
                text(row, 6)?,
                text(row, 7)?,
            ])
        },
    )?;
    table(
        db,
        &mut zip,
        "trades.csv",
        &[
            "date",
            "account_name",
            "ticker",
            "quantity",
            "price",
            "amount",
            "currency",
        ],
        "SELECT e.date, a.name, s.ticker, t.qty, t.price, e.amount, t.currency FROM trades t
         JOIN entries e ON e.entryable_type = 'Trade' AND e.entryable_id = t.id
         JOIN accounts a ON a.id = e.account_id JOIN securities s ON s.id = t.security_id
         WHERE a.family_id = ? ORDER BY t.id",
        id,
        |row| {
            Ok(vec![
                text(row, 0)?,
                text(row, 1)?,
                text(row, 2)?,
                number(row, 3)?,
                number(row, 4)?,
                number(row, 5)?,
                text(row, 6)?,
            ])
        },
    )?;
    table(
        db,
        &mut zip,
        "categories.csv",
        &["name", "color", "parent_category", "classification"],
        "SELECT c.name, c.color, p.name, c.classification FROM categories c
         LEFT JOIN categories p ON p.id = c.parent_id WHERE c.family_id = ? ORDER BY c.id",
        id,
        |row| {
            Ok(vec![
                text(row, 0)?,
                text(row, 1)?,
                text(row, 2)?,
                text(row, 3)?,
            ])
        },
    )?;
    start(&mut zip, "all.ndjson")?;
    lines(db, family.id, &zone, &mut zip)?;
    zip.finish()
        .map_err(|error| Error::Message(format!("the export cannot be written: {error}")))?;
    Ok(())
}

/// all.ndjson, with no line break after the last line, as in the Rails app.
fn lines(db: &Connection, family: Id, zone: &TimeZone, out: &mut impl Write) -> Result<()> {
    let mut is_first = true;
    let mut line = |kind: &str, data: Map<String, Value>| -> Result<()> {
        if !is_first {
            out.write_all(b"\n")?;
        }
        is_first = false;
        let object = serde_json::json!({ "type": kind, "data": data });
        out.write_all(object.to_string().as_bytes())?;
        Ok(())
    };

    let sql = "SELECT * FROM accounts WHERE family_id = ? ORDER BY id";
    each(db, sql, [family], |row| {
        let mut data = record(row, zone)?;
        let table = match data.get("accountable_type").and_then(Value::as_str) {
            Some("Depository") => "depositories",
            Some("Investment") => "investments",
            Some("Crypto") => "cryptos",
            Some("Property") => "properties",
            Some("Vehicle") => "vehicles",
            Some("Loan") => "loans",
            Some("CreditCard") => "credit_cards",
            Some("OtherAsset") => "other_assets",
            Some("OtherLiability") => "other_liabilities",
            Some("Etf") => "etfs",
            _ => return line("Account", data),
        };
        let detail: Option<Id> = row.get("accountable_id")?;
        let sql = format!("SELECT * FROM {table} WHERE id = ?");
        each(db, &sql, [detail], |detail| {
            data.insert("accountable".into(), record(detail, zone)?.into());
            Ok(())
        })?;
        line("Account", data)
    })?;

    for (kind, sql) in [
        ("Category", "SELECT * FROM categories WHERE family_id = ? ORDER BY id"),
        ("Tag", "SELECT * FROM tags WHERE family_id = ? ORDER BY id"),
        (
            "Merchant",
            "SELECT id, name, color, family_id, created_at, updated_at, logo_url, website_url, source,
                    provider_merchant_id
             FROM merchants WHERE family_id = ? AND type = 'FamilyMerchant' ORDER BY id",
        ),
    ] {
        each(db, sql, [family], |row| line(kind, record(row, zone)?))?;
    }

    let mut tags = db.prepare(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = ? ORDER BY tag_id",
    )?;
    let sql = "SELECT t.id, e.id AS entry_id, e.account_id, e.date, e.amount, e.currency, e.name, e.notes, e.excluded,
                      t.category_id, t.merchant_id, t.kind, t.created_at, t.updated_at
               FROM transactions t
               JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = t.id
               JOIN accounts a ON a.id = e.account_id WHERE a.family_id = ? ORDER BY t.id";
    each(db, sql, [family], |row| {
        let mut data = record(row, zone)?;
        let id: Id = row.get(0)?;
        let ids = tags.query_map([id], |row| row.get::<_, Id>(0))?;
        let ids = ids.map(|tag| Ok(Value::from(tag?.to_string())));
        let ids = ids.collect::<rusqlite::Result<Vec<_>>>()?;
        data.insert("tag_ids".into(), ids.into());
        line("Transaction", data)
    })?;

    for (kind, sql) in [
        (
            "Trade",
            "SELECT t.id, e.id AS entry_id, e.account_id, t.security_id, s.ticker, e.date, t.qty, t.price, e.amount,
                    t.currency, t.created_at, t.updated_at
             FROM trades t
             JOIN entries e ON e.entryable_type = 'Trade' AND e.entryable_id = t.id
             JOIN accounts a ON a.id = e.account_id JOIN securities s ON s.id = t.security_id
             WHERE a.family_id = ? ORDER BY t.id",
        ),
        (
            "Valuation",
            "SELECT e.entryable_id AS id, e.id AS entry_id, e.account_id, e.date, e.amount, e.currency, e.name,
                    e.created_at, e.updated_at
             FROM entries e JOIN accounts a ON a.id = e.account_id
             WHERE a.family_id = ? AND e.entryable_type = 'Valuation' ORDER BY e.id",
        ),
        ("Budget", "SELECT * FROM budgets WHERE family_id = ? ORDER BY id"),
        (
            "BudgetCategory",
            "SELECT c.* FROM budget_categories c JOIN budgets b ON b.id = c.budget_id
             WHERE b.family_id = ? ORDER BY c.id",
        ),
    ] {
        each(db, sql, [family], |row| line(kind, record(row, zone)?))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_times_look_like_in_rails() {
        assert_eq!(decimal(20_000_000, 4), "2000.0");
        assert_eq!(decimal(-1_331_200, 4), "-133.12");
        assert_eq!(decimal(5_250, 3), "5.25");
        assert_eq!(decimal(0, 8), "0.0");
        assert_eq!(decimal(1, 8), "0.00000001");

        let stored = "2026-12-26 10:05:17.731000";
        let jakarta = jiff::tz::db().get("Asia/Jakarta").unwrap();
        assert_eq!(
            iso_time(stored, &jakarta, 3),
            "2026-12-26T17:05:17.731+07:00"
        );
        assert_eq!(iso_time(stored, &jakarta, 0), "2026-12-26T17:05:17+07:00");
        assert_eq!(iso_time(stored, &TimeZone::UTC, 0), "2026-12-26T10:05:17Z");
    }

    #[test]
    fn file_names_say_when_the_export_was_made() {
        let export = Export {
            id: "00000000-0000-0000-0000-000000000001".parse().unwrap(),
            status: "completed".into(),
            created_at: "2026-12-26 10:05:17.731000".into(),
        };
        assert_eq!(export.filename(), "maybe_export_20261226_100517.zip");
    }
}
