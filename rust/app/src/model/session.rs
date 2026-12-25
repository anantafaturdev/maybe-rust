//! Signed-in browsers. They are rows in the database, so a restart signs nobody out.

use rusqlite::{Connection, params};

use super::now;
use crate::error::Result;
use crate::id::Id;

pub fn start(db: &Connection, user: Id, user_agent: Option<&str>, ip: &str) -> Result<Id> {
    Ok(db.query_row(
        "INSERT INTO sessions (user_id, user_agent, ip_address, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?4) RETURNING id",
        params![user, user_agent, ip, now()],
        |row| row.get(0),
    )?)
}

pub fn end(db: &Connection, id: Id, user: Id) -> Result<()> {
    db.execute(
        "DELETE FROM sessions WHERE id = ? AND user_id = ?",
        params![id, user],
    )?;
    Ok(())
}
