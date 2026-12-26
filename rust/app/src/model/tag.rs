//! Tags of a household: saving and deleting them. They are listed with `label::tags`.

use std::collections::HashSet;

use rusqlite::{Connection, params};

use super::category::is_color;
use super::now;
use crate::error::Result;
use crate::id::Id;

/// Saves a new tag, or changes the one with this id, which must be one of the household. Returns what is wrong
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
        "SELECT EXISTS (SELECT 1 FROM tags WHERE family_id = ?1 AND name = ?2 AND id IS NOT ?3)",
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
            "INSERT INTO tags (family_id, name, color, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)
             RETURNING id",
            params![family, name, color, now()],
            |row| row.get(0),
        )?,
        Some(id) => {
            db.execute(
                "UPDATE tags SET name = ?3, color = ?4, updated_at = ?5 WHERE id = ?1 AND family_id = ?2",
                params![id, family, name, color, now()],
            )?;
            id
        }
    };
    Ok(Ok(id))
}

/// The tags of a household that transactions have.
pub fn used(db: &Connection, family: Id) -> Result<HashSet<Id>> {
    let mut statement = db.prepare(
        "SELECT g.id FROM tags g WHERE g.family_id = ? AND EXISTS
         (SELECT 1 FROM taggings WHERE tag_id = g.id AND taggable_type = 'Transaction')",
    )?;
    let rows = statement.query_map([family], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn is_own(db: &Connection, family: Id, id: Id) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM tags WHERE id = ? AND family_id = ?)";
    Ok(db.query_row(sql, params![id, family], |row| row.get(0))?)
}

/// Deletes a tag. What had it gets the replacement, if there is one. Returns false if the household has no such tag
/// or replacement.
pub fn delete(db: &Connection, family: Id, id: Id, replacement: Option<Id>) -> Result<bool> {
    if !is_own(db, family, id)? {
        return Ok(false);
    }
    if let Some(other) = replacement {
        if other == id || !is_own(db, family, other)? {
            return Ok(false);
        }
        // What has both already keeps one.
        db.execute(
            "UPDATE taggings SET tag_id = ?2, updated_at = ?3 WHERE tag_id = ?1
             AND NOT EXISTS (SELECT 1 FROM taggings d WHERE d.tag_id = ?2
                 AND d.taggable_type = taggings.taggable_type AND d.taggable_id = taggings.taggable_id)",
            params![id, other, now()],
        )?;
    }
    db.execute("DELETE FROM taggings WHERE tag_id = ?", [id])?;
    db.execute(
        "DELETE FROM import_mappings WHERE mappable_type = 'Tag' AND mappable_id = ?",
        [id],
    )?;
    db.execute("DELETE FROM tags WHERE id = ?", [id])?;
    Ok(true)
}

pub fn delete_all(db: &Connection, family: Id) -> Result<()> {
    let mut statement = db.prepare("SELECT id FROM tags WHERE family_id = ?")?;
    let ids = statement.query_map([family], |row| row.get(0))?;
    for id in ids.collect::<rusqlite::Result<Vec<Id>>>()? {
        delete(db, family, id, None)?;
    }
    Ok(())
}
