//! The merchants that a household made: saving and deleting them. Those of banks are not its own.

use rusqlite::{Connection, params};

use super::category::is_color;
use super::label::Label;
use super::now;
use crate::error::Result;
use crate::id::Id;

/// All of them by name.
pub fn list(db: &Connection, family: Id) -> Result<Vec<Label>> {
    let mut statement = db.prepare(
        "SELECT id, name, coalesce(color, '#737373') FROM merchants WHERE family_id = ? AND type = 'FamilyMerchant'
         ORDER BY name COLLATE NOCASE, id",
    )?;
    let rows = statement.query_map([family], |row| {
        Ok(Label {
            id: row.get(0)?,
            name: row.get(1)?,
            color: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Saves a new merchant, or changes the one with this id, which must be one of the household. Returns what is wrong
/// instead, if something is.
pub fn save(
    db: &Connection,
    family: Id,
    id: Option<Id>,
    name: &str,
    color: &str,
) -> Result<std::result::Result<Id, &'static str>> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(Err("Name can't be blank"));
    }
    let is_taken: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM merchants WHERE family_id = ?1 AND type = 'FamilyMerchant' AND name = ?2
         AND id IS NOT ?3)",
        params![family, name, id],
        |row| row.get(0),
    )?;
    if is_taken {
        return Ok(Err("Name has already been taken"));
    }
    if !is_color(color) {
        return Ok(Err("Color is not valid"));
    }
    let id = match id {
        None => db.query_row(
            "INSERT INTO merchants (family_id, name, color, type, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'FamilyMerchant', ?4, ?4) RETURNING id",
            params![family, name, color, now()],
            |row| row.get(0),
        )?,
        Some(id) => {
            db.execute(
                "UPDATE merchants SET name = ?3, color = ?4, updated_at = ?5 WHERE id = ?1 AND family_id = ?2",
                params![id, family, name, color, now()],
            )?;
            id
        }
    };
    Ok(Ok(id))
}

/// Deletes a merchant. Its transactions stay, without one. Returns false if the household has no such merchant.
pub fn delete(db: &Connection, family: Id, id: Id) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM merchants WHERE id = ? AND family_id = ? AND type = 'FamilyMerchant')";
    if !db.query_row(sql, params![id, family], |row| row.get::<_, bool>(0))? {
        return Ok(false);
    }
    db.execute(
        "UPDATE transactions SET merchant_id = NULL, updated_at = ?2 WHERE merchant_id = ?1",
        params![id, now()],
    )?;
    db.execute("DELETE FROM merchants WHERE id = ?", [id])?;
    Ok(true)
}
