//! Two ways to let somebody in: an invitation to a household, and a code that allows signing up at all.

use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Row, params};

use super::now;
use crate::auth::{random, to_hex};
use crate::clock;
use crate::error::Result;
use crate::id::Id;

const VALID_FOR: Duration = Duration::from_secs(3 * 24 * 60 * 60);

pub struct Invitation {
    pub id: Id,
    pub email: String,
    pub role: String,
    pub token: String,
    pub family_id: Id,
    pub family_name: String,
    pub inviter: String,
}

/// Invitations that can still be accepted. ?1 is the current time.
const PENDING: &str = "
    SELECT i.id, i.email, i.role, i.token, i.family_id, coalesce(f.name, ''),
           coalesce(nullif(concat_ws(' ', u.first_name, u.last_name), ''), u.email)
    FROM invitations i JOIN families f ON f.id = i.family_id JOIN users u ON u.id = i.inviter_id
    WHERE i.accepted_at IS NULL AND i.expires_at > ?1";

impl Invitation {
    pub fn pending(db: &Connection, token: &str) -> Result<Option<Self>> {
        let sql = format!("{PENDING} AND i.token = ?2");
        Ok(db
            .query_row(&sql, params![now(), token], Self::from_row)
            .optional()?)
    }

    pub fn pending_in(db: &Connection, family: Id) -> Result<Vec<Self>> {
        let mut statement = db.prepare(&format!(
            "{PENDING} AND i.family_id = ?2 ORDER BY i.created_at"
        ))?;
        let rows = statement.query_map(params![now(), family], Self::from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The token of the new invitation, or nothing if this person was already invited to the household.
    pub fn create(
        db: &Connection,
        family: Id,
        inviter: Id,
        email: &str,
        role: &str,
    ) -> Result<Option<String>> {
        let token = to_hex(&random::<32>()?);
        let created = db.execute(
            "INSERT INTO invitations (family_id, inviter_id, email, role, token, expires_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7) ON CONFLICT (email, family_id) DO NOTHING",
            params![
                family,
                inviter,
                email,
                role,
                token,
                clock::timestamp(clock::now() + VALID_FOR),
                now()
            ],
        )?;
        Ok((created == 1).then_some(token))
    }

    /// The address that the invited person opens.
    pub fn link(&self, base_url: &str) -> String {
        format!("{base_url}/invitations/{}/accept", self.token)
    }

    pub fn accept(&self, db: &Connection) -> Result<()> {
        db.execute(
            "UPDATE invitations SET accepted_at = ?2, updated_at = ?2 WHERE id = ?1",
            params![self.id, now()],
        )?;
        Ok(())
    }

    pub fn was_accepted_by(db: &Connection, email: &str, family: Id) -> Result<bool> {
        Ok(db.query_row(
            "SELECT EXISTS (SELECT 1 FROM invitations
                            WHERE email = ? AND family_id = ? AND accepted_at IS NOT NULL)",
            params![email, family],
            |row| row.get(0),
        )?)
    }

    /// False if the household has no such invitation.
    pub fn delete(db: &Connection, id: Id, family: Id) -> Result<bool> {
        let deleted = db.execute(
            "DELETE FROM invitations WHERE id = ? AND family_id = ?",
            params![id, family],
        )?;
        Ok(deleted == 1)
    }

    pub fn delete_for(db: &Connection, email: &str, family: Id) -> Result<()> {
        db.execute(
            "DELETE FROM invitations WHERE email = ? AND family_id = ?",
            params![email, family],
        )?;
        Ok(())
    }

    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            email: row.get(1)?,
            role: row.get(2)?,
            token: row.get(3)?,
            family_id: row.get(4)?,
            family_name: row.get(5)?,
            inviter: row.get(6)?,
        })
    }
}

pub fn codes(db: &Connection) -> Result<Vec<String>> {
    let mut statement = db.prepare("SELECT token FROM invite_codes ORDER BY created_at")?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn create_code(db: &Connection) -> Result<()> {
    db.execute(
        "INSERT INTO invite_codes (token, created_at, updated_at) VALUES (?1, ?2, ?2)",
        params![to_hex(&random::<4>()?), now()],
    )?;
    Ok(())
}

/// Uses up a code. False if there is no such code.
pub fn claim_code(db: &Connection, code: &str) -> Result<bool> {
    let claimed = db.execute(
        "DELETE FROM invite_codes WHERE token = ?",
        [code.trim().to_lowercase()],
    )?;
    Ok(claimed == 1)
}
