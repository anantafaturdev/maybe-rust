//! Whether the imports still work, so that somebody hears about it when one stops.

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::Result;

/// What is known about one import. Times are in seconds since 1970.
pub struct State {
    /// When it worked the last time, or since when it is watched if it never did.
    pub worked_at: i64,
    pub failing_since: Option<i64>,
    /// Why the last run failed.
    pub problem: Option<String>,
    /// Somebody was told that it is broken.
    pub is_told: bool,
}

impl State {
    /// Broken if it did not work for `stale_after` seconds, or if it kept failing for `failing_after`.
    pub fn is_broken(&self, now: i64, stale_after: i64, failing_after: Option<i64>) -> bool {
        let failing = self.failing_since.zip(failing_after);
        now - self.worked_at > stale_after
            || failing.is_some_and(|(since, most)| now - since > most)
    }
}

/// Starts to watch an import, if it is not watched yet.
pub fn watch(db: &Connection, name: &str, now: i64) -> Result<()> {
    db.execute(
        "INSERT INTO app_imports (name, worked_at) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
        params![name, now],
    )?;
    Ok(())
}

/// Notes how an import is doing: when it worked the last time, if that is known, and what is wrong with it now.
pub fn note(
    db: &Connection,
    name: &str,
    worked_at: Option<i64>,
    problem: Option<&str>,
    now: i64,
) -> Result<()> {
    watch(db, name, now)?;
    db.execute(
        "UPDATE app_imports SET worked_at = coalesce(?2, worked_at), problem = ?3,
             failing_since = CASE WHEN ?3 IS NULL THEN NULL ELSE coalesce(failing_since, ?4) END
         WHERE name = ?1",
        params![name, worked_at, problem, now],
    )?;
    Ok(())
}

pub fn state(db: &Connection, name: &str) -> Result<Option<State>> {
    let sql = "SELECT worked_at, failing_since, problem, is_told FROM app_imports WHERE name = ?";
    Ok(db
        .query_row(sql, [name], |row| {
            Ok(State {
                worked_at: row.get(0)?,
                failing_since: row.get(1)?,
                problem: row.get(2)?,
                is_told: row.get(3)?,
            })
        })
        .optional()?)
}

pub fn set_told(db: &Connection, name: &str, is_told: bool) -> Result<()> {
    db.execute(
        "UPDATE app_imports SET is_told = ?2 WHERE name = ?1",
        params![name, is_told],
    )?;
    Ok(())
}

/// For an import that is not set up any more.
pub fn forget(db: &Connection, name: &str) -> Result<()> {
    db.execute("DELETE FROM app_imports WHERE name = ?", [name])?;
    Ok(())
}
