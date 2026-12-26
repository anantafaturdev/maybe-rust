//! Keys for programs that use the API. Only a hash is kept, so a key is shown once, when it is made.

use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use super::now;
use crate::auth::{random, to_hex};
use crate::clock;
use crate::error::Result;
use crate::id::Id;

pub const SCOPES: [&str; 2] = ["read", "read_write"];

pub struct ApiKey {
    pub id: Id,
    pub user_id: Id,
    pub name: String,
    pub scope: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

const SELECT: &str = "
    SELECT id, user_id, coalesce(name, ''), coalesce(scopes ->> '$[0]', ''), created_at, last_used_at FROM api_keys
    WHERE revoked_at IS NULL AND (expires_at IS NULL OR expires_at > ?1)";

fn hashed(key: &str) -> String {
    format!("sha256:{}", to_hex(&Sha256::digest(key.as_bytes())))
}

impl ApiKey {
    /// The key that a user made in the app.
    pub fn of(db: &Connection, user: Id) -> Result<Option<Self>> {
        Self::first(db, "AND user_id = ?2 AND source = 'web'", &user)
    }

    pub fn find(db: &Connection, key: &str) -> Result<Option<Self>> {
        Self::first(db, "AND display_key = ?2", &hashed(key))
    }

    fn first(
        db: &Connection,
        condition: &str,
        value: &dyn rusqlite::types::ToSql,
    ) -> Result<Option<Self>> {
        Ok(db
            .query_row(
                &format!("{SELECT} {condition}"),
                params![now(), value],
                |row| {
                    Ok(Self {
                        id: row.get(0)?,
                        user_id: row.get(1)?,
                        name: row.get(2)?,
                        scope: row.get(3)?,
                        created_at: row.get(4)?,
                        last_used_at: row.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    /// Makes a key and revokes the one before. Returns the key itself, which is not kept.
    pub fn create(db: &Connection, user: Id, name: &str, scope: &str) -> Result<String> {
        let key = to_hex(&random::<32>()?);
        Self::revoke(db, user)?;
        db.execute(
            "INSERT INTO api_keys (user_id, name, scopes, display_key, source, created_at, updated_at)
             VALUES (?1, ?2, json_array(?3), ?4, 'web', ?5, ?5)",
            params![user, name, scope, hashed(&key), now()],
        )?;
        Ok(key)
    }

    pub fn revoke(db: &Connection, user: Id) -> Result<bool> {
        let revoked = db.execute(
            "UPDATE api_keys SET revoked_at = ?2, updated_at = ?2
             WHERE user_id = ?1 AND source = 'web' AND revoked_at IS NULL",
            params![user, now()],
        )?;
        Ok(revoked > 0)
    }

    /// Whether it has to be noted that the key is used. Once a minute is enough, so that most requests that
    /// only read do not wait for those who save something.
    pub fn is_use_unknown(&self) -> bool {
        let minute_ago = clock::timestamp(clock::now() - Duration::from_secs(60));
        self.last_used_at
            .as_ref()
            .is_none_or(|used| *used < minute_ago)
    }

    pub fn used(&self, db: &Connection) -> Result<()> {
        db.execute(
            "UPDATE api_keys SET last_used_at = ?2 WHERE id = ?1",
            params![self.id, now()],
        )?;
        Ok(())
    }
}
