//! Settings of the whole installation that can be changed in the app.

use rusqlite::{Connection, OptionalExtension, params};

use super::now;
use crate::error::Result;

pub const REQUIRE_INVITE: &str = "require_invite_for_signup";
pub const REQUIRE_EMAIL_CONFIRMATION: &str = "require_email_confirmation";

/// Rails saves these as small YAML documents.
const TRUE: &str = "--- true\n";
const FALSE: &str = "--- false\n";

pub fn get(db: &Connection, name: &str, default: bool) -> Result<bool> {
    let value: Option<Option<String>> = db
        .query_row("SELECT value FROM settings WHERE var = ?", [name], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(match value.flatten().as_deref() {
        Some(TRUE) => true,
        Some(FALSE) => false,
        _ => default,
    })
}

pub fn set(db: &Connection, name: &str, value: bool) -> Result<()> {
    db.execute(
        "INSERT INTO settings (var, value, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)
         ON CONFLICT (var) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![name, if value { TRUE } else { FALSE }, now()],
    )?;
    Ok(())
}
