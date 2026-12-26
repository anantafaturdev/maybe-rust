//! The record of syncs, which the Rails app keeps too: when something was last calculated, and what failed.

use rusqlite::{Connection, params};

use super::now;
use crate::clock;
use crate::error::Result;
use crate::id::Id;

/// Notes that a sync of an account or a household started.
pub fn start(db: &Connection, kind: &str, id: Id) -> Result<Id> {
    Ok(db.query_row(
        "INSERT INTO syncs (syncable_type, syncable_id, status, pending_at, syncing_at, created_at, updated_at)
         VALUES (?1, ?2, 'syncing', ?3, ?3, ?3, ?3) RETURNING id",
        params![kind, id, now()],
        |row| row.get(0),
    )?)
}

pub fn complete(db: &Connection, sync: Id, family: Id) -> Result<()> {
    db.execute(
        "UPDATE syncs SET status = 'completed', completed_at = ?2, updated_at = ?2 WHERE id = ?1",
        params![sync, now()],
    )?;
    db.execute(
        "UPDATE families SET latest_sync_activity_at = ?2, latest_sync_completed_at = ?2 WHERE id = ?1",
        params![family, now()],
    )?;
    Ok(())
}

pub fn fail(db: &Connection, sync: Id, error: &str) -> Result<()> {
    db.execute(
        "UPDATE syncs SET status = 'failed', failed_at = ?2, error = ?3, updated_at = ?2 WHERE id = ?1",
        params![sync, now(), error],
    )?;
    Ok(())
}

/// Syncs that did not finish within a day never will.
pub fn clean(db: &Connection) -> Result<usize> {
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let before = clock::timestamp(clock::now() - day);
    Ok(db.execute(
        "UPDATE syncs SET status = 'stale', updated_at = ?2
         WHERE status IN ('pending', 'syncing') AND created_at < ?1",
        params![before, now()],
    )?)
}
