//! Transactions that were deleted a moment ago, so that somebody can get them back.
//!
//! Every row is kept as it was, whatever columns it has. Rows that others were deleted with, such as a transfer, only
//! come back if that is still possible.

use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Map, Value, json};

use super::account::{Account, Status};
use super::edited;
use super::entry::{Entry, Kind};
use super::transaction::is_transfer;
use crate::auth::{from_hex, to_hex};
use crate::error::Result;
use crate::id::Id;

/// Longer than the message with the button is shown, also in a page that stays open.
const KEPT_SECONDS: i64 = 60 * 60;

pub(super) type Row = Map<String, Value>;

/// Deletes these transactions, and returns what `restore` needs. The accounts have to be calculated again.
pub fn delete(db: &Connection, family: Id, entries: &[Entry]) -> Result<Id> {
    forget(db)?;
    let mut kept = Vec::new();
    for entry in entries {
        // Deleting its other half, if that is also in the list, needs to know that it is no transfer anymore. So each
        // one is kept as it is when its turn comes.
        kept.push(copy(db, entry)?);
        entry.delete(db)?;
    }
    Ok(db.query_row(
        "INSERT INTO app_deleted (family_id, content, at) VALUES (?1, ?2, unixepoch()) RETURNING id",
        params![family, Value::Array(kept).to_string()],
        |row| row.get(0),
    )?)
}

/// Also called by the jobs, so that nothing stays longer because nobody deletes anything else.
pub fn forget(db: &Connection) -> Result<()> {
    db.execute(
        "DELETE FROM app_deleted WHERE at < unixepoch() - ?",
        [KEPT_SECONDS],
    )?;
    Ok(())
}

fn copy(db: &Connection, entry: &Entry) -> Result<Value> {
    let table = match entry.kind {
        Kind::Transaction { .. } => "transactions",
        Kind::Trade | Kind::Valuation { .. } => {
            return Err("only transactions can come back".into());
        }
    };
    let halves = "?1 IN (inflow_transaction_id, outflow_transaction_id)";
    let of = |sql: &str, id: Id| rows(db, sql, id);
    Ok(json!({
        "entry": of("SELECT * FROM entries WHERE id = ?1", entry.id)?,
        "transaction": of(&format!("SELECT * FROM {table} WHERE id = ?1"), entry.detail)?,
        "transfers": of(&format!("SELECT * FROM transfers WHERE {halves}"), entry.detail)?,
        "rejected": of(&format!("SELECT * FROM rejected_transfers WHERE {halves}"), entry.detail)?,
        "taggings": of("SELECT * FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = ?1", entry.detail)?,
        "others": of(
            "SELECT t.id, t.kind FROM transfers f JOIN transactions t
             ON t.id = iif(f.inflow_transaction_id = ?1, f.outflow_transaction_id, f.inflow_transaction_id)
             WHERE ?1 IN (f.inflow_transaction_id, f.outflow_transaction_id)",
            entry.detail,
        )?,
        "emails": of("SELECT id FROM gmail_messages WHERE entry_id = ?1", entry.id)?,
    }))
}

/// What the button "Undo" did. The accounts have to be calculated again.
pub enum Restored {
    /// One account for each transaction that came back.
    Deleted(Vec<Id>),
    /// A change was undone. See `edited`. Has the accounts of what was changed.
    Changed(Vec<Id>),
    /// It is too late.
    Nothing,
}

/// Brings them back or undoes the change, once.
pub fn restore(db: &Connection, family: Id, id: Id) -> Result<Restored> {
    forget(db)?;
    let content: Option<String> = db
        .query_row(
            "DELETE FROM app_deleted WHERE id = ?1 AND family_id = ?2 RETURNING content",
            params![id, family],
            |row| row.get(0),
        )
        .optional()?;
    let Some(content) = content else {
        return Ok(Restored::Nothing);
    };
    let content: Value =
        serde_json::from_str(&content).map_err(|error| format!("a deleted entry: {error}"))?;
    let Some(kept) = content.as_array() else {
        let accounts = edited::revert(db, &content)?;
        return Ok(match accounts.is_empty() {
            true => Restored::Nothing,
            false => Restored::Changed(accounts),
        });
    };
    let mut accounts = Vec::new();
    // The last one was deleted when the others were gone already.
    for one in kept.iter().rev() {
        accounts.extend(restore_one(db, family, one)?);
    }
    Ok(Restored::Deleted(accounts))
}

fn restore_one(db: &Connection, family: Id, kept: &Value) -> Result<Option<Id>> {
    let list = |name: &str| {
        let rows = kept[name].as_array().into_iter().flatten();
        rows.filter_map(Value::as_object).cloned()
    };
    let (Some(mut entry), Some(mut transaction)) =
        (list("entry").next(), list("transaction").next())
    else {
        return Ok(None);
    };
    let account = id_in(&entry, "account_id").ok_or("a deleted entry without an account")?;
    let is_there = Account::find(db, family, account)?
        .is_some_and(|account| account.status != Status::Deleting);
    if !is_there {
        return Ok(None);
    }
    // What was deleted in the meantime.
    drop_missing(db, "imports", &mut entry, "import_id")?;
    drop_missing(db, "categories", &mut transaction, "category_id")?;
    drop_missing(db, "merchants", &mut transaction, "merchant_id")?;
    insert(db, "transactions", &transaction)?;
    insert(db, "entries", &entry)?;
    for tagging in list("taggings") {
        if exists(db, "tags", &tagging, "tag_id")? {
            insert(db, "taggings", &tagging)?;
        }
    }
    for email in list("emails") {
        db.execute(
            "UPDATE gmail_messages SET entry_id = ?1 WHERE id = ?2 AND entry_id IS NULL",
            params![id_in(&entry, "id"), id_in(&email, "id")],
        )?;
    }

    let halves = ["inflow_transaction_id", "outflow_transaction_id"];
    for rejected in list("rejected") {
        if exists(db, "transactions", &rejected, halves[0])?
            && exists(db, "transactions", &rejected, halves[1])?
        {
            insert(db, "rejected_transfers", &rejected)?;
        }
    }
    let own = id_in(&transaction, "id");
    let mut is_whole = false;
    for transfer in list("transfers") {
        let mut is_free = true;
        for half in halves {
            // The other half can belong to another transfer by now.
            let is_used: bool = db.query_row(
                "SELECT EXISTS (SELECT 1 FROM transfers WHERE ?1 IN (inflow_transaction_id, outflow_transaction_id))",
                [id_in(&transfer, half)],
                |row| row.get(0),
            )?;
            is_free &= !is_used && exists(db, "transactions", &transfer, half)?;
        }
        if is_free {
            insert(db, "transfers", &transfer)?;
            is_whole = true;
        }
    }
    if is_whole {
        for other in list("others") {
            db.execute(
                "UPDATE transactions SET kind = ?1 WHERE id = ?2",
                params![
                    other.get("kind").and_then(Value::as_str),
                    id_in(&other, "id")
                ],
            )?;
        }
    } else if list("transfers").next().is_some()
        && transaction
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(is_transfer)
    {
        db.execute(
            "UPDATE transactions SET kind = 'standard' WHERE id = ?",
            [own],
        )?;
    }
    Ok(Some(account))
}

fn drop_missing(db: &Connection, table: &str, row: &mut Row, column: &str) -> Result<()> {
    if !exists(db, table, row, column)? {
        row.insert(column.to_owned(), Value::Null);
    }
    Ok(())
}

/// Whether the row that this column points to is there. Also true if it points to nothing.
pub(super) fn exists(db: &Connection, table: &str, row: &Row, column: &str) -> Result<bool> {
    let Some(id) = id_in(row, column) else {
        return Ok(true);
    };
    let sql = format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE id = ?)");
    Ok(db.query_row(&sql, [id], |row| row.get(0))?)
}

pub(super) fn id_in(row: &Row, column: &str) -> Option<Id> {
    row.get(column)?.get("hex")?.as_str()?.parse().ok()
}

pub(super) fn rows(db: &Connection, sql: &str, id: Id) -> Result<Vec<Value>> {
    let mut statement = db.prepare(sql)?;
    let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
    let rows = statement.query_map([id], |row| {
        let mut object = Row::new();
        for (place, column) in columns.iter().enumerate() {
            let value = match row.get_ref(place)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(number) => number.into(),
                ValueRef::Real(number) => number.into(),
                ValueRef::Text(text) => String::from_utf8_lossy(text).into(),
                ValueRef::Blob(bytes) => json!({ "hex": to_hex(bytes) }),
            };
            object.insert(column.clone(), value);
        }
        Ok(Value::Object(object))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn to_sql(value: &Value) -> Sql {
    match value {
        Value::Number(number) => match number.as_i64() {
            Some(number) => Sql::Integer(number),
            None => Sql::Real(number.as_f64().unwrap_or_default()),
        },
        Value::String(text) => Sql::Text(text.clone()),
        Value::Object(blob) => {
            let bytes = blob.get("hex").and_then(Value::as_str).and_then(from_hex);
            bytes.map_or(Sql::Null, Sql::Blob)
        }
        _ => Sql::Null,
    }
}

fn insert(db: &Connection, table: &str, row: &Row) -> Result<()> {
    let columns: Vec<String> = row.keys().map(|name| format!("\"{name}\"")).collect();
    let places = vec!["?"; row.len()].join(", ");
    let sql = format!(
        "INSERT INTO {table} ({}) VALUES ({places})",
        columns.join(", ")
    );
    db.execute(&sql, params_from_iter(row.values().map(to_sql)))?;
    Ok(())
}
