//! Changes that somebody made a moment ago to a transaction, so that they can be undone. Every change is saved at
//! once, so it is easy to make one by accident.
//!
//! They are kept in `app_deleted` next to what was deleted, as long, and with the same button. The content of a
//! change is an object, that of a deletion a list.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::deleted::{self, Row, exists, id_in, rows, to_sql};
use super::entry::Entry;
use crate::error::Result;
use crate::id::Id;

/// What the database changes by itself along with the others. It alone is no change.
const FOLLOWS: [&str; 2] = ["updated_at", "locked_attributes"];

/// How a transaction is now.
pub fn snapshot(db: &Connection, entry: &Entry) -> Result<Value> {
    let first = |sql: &str, id: Id| -> Result<Value> {
        Ok(rows(db, sql, id)?.into_iter().next().unwrap_or_default())
    };
    Ok(json!({
        "entries": first("SELECT * FROM entries WHERE id = ?1", entry.id)?,
        "transactions": first("SELECT * FROM transactions WHERE id = ?1", entry.detail)?,
        "transfers": rows(
            db,
            "SELECT id, inflow_transaction_id, outflow_transaction_id FROM transfers
             WHERE ?1 IN (inflow_transaction_id, outflow_transaction_id)",
            entry.detail,
        )?,
    }))
}

/// What is kept of the changes since somebody opened the transaction.
pub enum Kept {
    /// Nothing is different now, and nothing was before.
    Nothing,
    /// What `deleted::restore` needs to undo them.
    Change(Id),
    /// The changes led back to the start, so an earlier button has nothing to do anymore.
    Reverted,
}

/// Remembers how to get from `after` back to `before`. Changes with the same `opening` are undone together, as long
/// as nothing else changed the transaction in between. Without an opening, each one is on its own.
pub fn keep(
    db: &Connection,
    family: Id,
    entry: &Entry,
    opening: &str,
    mut before: Value,
    after: Value,
) -> Result<Kept> {
    if !differs(&before, &after) {
        return Ok(Kept::Nothing);
    }
    deleted::forget(db)?;
    let entry = entry.id.to_string();
    let earlier: Option<String> = db
        .query_row(
            "DELETE FROM app_deleted WHERE family_id = ?1 AND ?3 <> ''
                 AND content ->> 'entry' = ?2 AND content ->> 'opening' = ?3 RETURNING content",
            params![family, entry, opening],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(earlier) = earlier {
        let mut earlier: Value =
            serde_json::from_str(&earlier).map_err(|error| format!("a change: {error}"))?;
        if !differs(earlier.get("after").unwrap_or(&Value::Null), &before) {
            before = earlier
                .get_mut("before")
                .map(Value::take)
                .unwrap_or_default();
        }
    }
    if !differs(&before, &after) {
        return Ok(Kept::Reverted);
    }
    let content = json!({ "entry": entry, "opening": opening, "before": before, "after": after });
    Ok(Kept::Change(insert(db, family, &content)?))
}

/// The same for transactions that were changed together, each with how it was before and after. They are also undone
/// together. None if nothing is different.
pub fn keep_together(
    db: &Connection,
    family: Id,
    changes: Vec<(Value, Value)>,
) -> Result<Option<Id>> {
    if !changes.iter().any(|(before, after)| differs(before, after)) {
        return Ok(None);
    }
    deleted::forget(db)?;
    let changes = changes.into_iter();
    let changes = changes.map(|(before, after)| json!({ "before": before, "after": after }));
    let content = json!({ "together": changes.collect::<Vec<_>>() });
    insert(db, family, &content).map(Some)
}

fn insert(db: &Connection, family: Id, content: &Value) -> Result<Id> {
    Ok(db.query_row(
        "INSERT INTO app_deleted (family_id, content, at) VALUES (?1, ?2, unixepoch()) RETURNING id",
        params![family, content.to_string()],
        |row| row.get(0),
    )?)
}

fn differs(one: &Value, other: &Value) -> bool {
    let same = |table: &str| {
        let empty = Row::new();
        let one = one[table].as_object().unwrap_or(&empty);
        changed(one, other[table].as_object().unwrap_or(&empty)).is_empty()
    };
    !same("entries") || !same("transactions") || one["transfers"] != other["transfers"]
}

/// The columns that are different, without those that only follow.
fn changed<'a>(before: &'a Row, after: &Row) -> Vec<&'a str> {
    let columns = before.keys().map(String::as_str);
    columns
        .filter(|column| !FOLLOWS.contains(column) && before.get(*column) != after.get(*column))
        .collect()
}

/// Puts back what was changed. Returns the accounts, which have to be calculated again. None, and nothing is put back,
/// if a transaction is gone, or if something else changed the same fields since.
pub fn revert(db: &Connection, kept: &Value) -> Result<Vec<Id>> {
    let changes = match kept["together"].as_array() {
        Some(changes) => changes.iter().collect(),
        None => vec![kept],
    };
    let mut checked = Vec::new();
    for change in changes {
        let Some(found) = check(db, change)? else {
            return Ok(Vec::new());
        };
        checked.push((change, found));
    }
    let mut accounts = Vec::new();
    for (change, Reversible { account, updates }) in checked {
        put_back(db, change, updates)?;
        accounts.push(account);
    }
    Ok(accounts)
}

/// A table, the id of the row, how it was, and the columns to put back.
type Update<'a> = (&'static str, Id, &'a Row, Vec<&'a str>);

struct Reversible<'a> {
    account: Id,
    updates: Vec<Update<'a>>,
}

/// None if this change cannot be undone anymore.
fn check<'a>(db: &Connection, kept: &'a Value) -> Result<Option<Reversible<'a>>> {
    let (before, after) = (&kept["before"], &kept["after"]);
    let mut updates = Vec::new();
    let mut account = None;
    for table in ["entries", "transactions"] {
        let (Some(before), Some(after)) = (before[table].as_object(), after[table].as_object())
        else {
            return Ok(None);
        };
        let id = id_in(after, "id").ok_or("a change without an id")?;
        let sql = format!("SELECT * FROM {table} WHERE id = ?1");
        let Some(Value::Object(current)) = rows(db, &sql, id)?.pop() else {
            return Ok(None);
        };
        let columns = changed(before, after);
        if columns
            .iter()
            .any(|column| current.get(*column) != after.get(*column))
        {
            return Ok(None);
        }
        if table == "entries" {
            account = id_in(&current, "account_id");
        }
        if !columns.is_empty() {
            updates.push((table, id, before, columns));
        }
    }
    Ok(account.map(|account| Reversible { account, updates }))
}

fn put_back(db: &Connection, kept: &Value, updates: Vec<Update>) -> Result<()> {
    let (before, after) = (&kept["before"], &kept["after"]);
    for (table, id, before, mut columns) in updates {
        columns.extend(FOLLOWS);
        for column in columns {
            // A category or merchant that was deleted in the meantime does not come back.
            let parent = match column {
                "category_id" => Some("categories"),
                "merchant_id" => Some("merchants"),
                _ => None,
            };
            let is_gone = match parent {
                Some(parent) => !exists(db, parent, before, column)?,
                None => false,
            };
            let value = if is_gone {
                &Value::Null
            } else {
                &before[column]
            };
            db.execute(
                &format!("UPDATE {table} SET \"{column}\" = ?2 WHERE id = ?1"),
                params![id, to_sql(value)],
            )?;
        }
    }
    // A change of the amount or the date can make it a half of a transfer.
    let known = before["transfers"].as_array().into_iter().flatten();
    let known: Vec<&Value> = known.collect();
    for transfer in after["transfers"].as_array().into_iter().flatten() {
        let Some(transfer) = transfer.as_object().filter(|_| !known.contains(&transfer)) else {
            continue;
        };
        let id = id_in(transfer, "id");
        if db.execute("DELETE FROM transfers WHERE id = ?1", [id])? == 0 {
            continue;
        }
        for half in ["inflow_transaction_id", "outflow_transaction_id"] {
            db.execute(
                "UPDATE transactions SET kind = 'standard' WHERE id = ?1",
                [id_in(transfer, half)],
            )?;
        }
    }
    Ok(())
}
