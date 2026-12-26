//! People who can sign in.

use rusqlite::{Connection, OptionalExtension, Params, Row, params};

use super::now;
use crate::error::Result;
use crate::id::Id;

pub struct User {
    pub id: Id,
    pub family_id: Id,
    pub email: String,
    /// A new address that was not confirmed yet.
    pub unconfirmed_email: Option<String>,
    pub password_hash: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub role: String,
    pub theme: String,
    pub otp_secret: Option<String>,
    pub otp_required: bool,
    pub onboarded: bool,
    pub preferences_done: bool,
    pub goals_done: bool,
    pub show_sidebar: bool,
    pub show_ai_sidebar: bool,
    /// The key of the period that charts show first.
    pub default_period: String,
    /// Agreed to use the AI.
    pub ai_enabled: bool,
    pub last_viewed_chat: Option<Id>,
}

const SELECT: &str = "
    SELECT u.id, u.family_id, coalesce(u.email, ''), u.unconfirmed_email, u.password_digest, u.first_name, u.last_name,
           u.role, coalesce(u.theme, 'system'), u.otp_secret, u.otp_required, u.onboarded_at IS NOT NULL,
           u.set_onboarding_preferences_at IS NOT NULL, u.set_onboarding_goals_at IS NOT NULL,
           coalesce(u.show_sidebar, 1), coalesce(u.show_ai_sidebar, 1), coalesce(u.default_period, ''),
           u.ai_enabled, u.last_viewed_chat_id
    FROM users u";

/// The household of whoever runs the app: the first super admin, or whoever signed up first. None if nobody did.
pub fn household_of_owner(db: &Connection) -> Result<Option<Id>> {
    Ok(db
        .query_row(
            "SELECT family_id FROM users ORDER BY role = 'super_admin' DESC, created_at, id LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?)
}

impl User {
    pub fn find(db: &Connection, id: Id) -> Result<Option<Self>> {
        Self::first(db, "WHERE u.id = ?", [id])
    }

    pub fn find_by_email(db: &Connection, email: &str) -> Result<Option<Self>> {
        Self::first(db, "WHERE u.email = ?", [normalize_email(email)])
    }

    pub fn find_by_session(db: &Connection, session: Id) -> Result<Option<Self>> {
        Self::first(
            db,
            "JOIN sessions s ON s.user_id = u.id WHERE s.id = ?",
            [session],
        )
    }

    fn first(db: &Connection, condition: &str, params: impl Params) -> Result<Option<Self>> {
        let sql = format!("{SELECT} {condition}");
        Ok(db.query_row(&sql, params, Self::from_row).optional()?)
    }

    pub fn all_in(db: &Connection, family: Id) -> Result<Vec<Self>> {
        let mut statement = db.prepare(&format!(
            "{SELECT} WHERE u.family_id = ? ORDER BY u.created_at"
        ))?;
        let rows = statement.query_map([family], Self::from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// False on a new installation.
    pub fn any(db: &Connection) -> Result<bool> {
        Ok(db.query_row("SELECT EXISTS (SELECT 1 FROM users)", [], |row| row.get(0))?)
    }

    pub fn create(
        db: &Connection,
        family: Id,
        email: &str,
        password_hash: &str,
        role: &str,
    ) -> Result<Id> {
        Ok(db.query_row(
            "INSERT INTO users (family_id, email, password_digest, role, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5) RETURNING id",
            params![family, normalize_email(email), password_hash, role, now()],
            |row| row.get(0),
        )?)
    }

    /// Removes the user with everything that belongs only to them.
    pub fn delete(&self, db: &Connection) -> Result<()> {
        for sql in [
            "UPDATE users SET last_viewed_chat_id = NULL
             WHERE last_viewed_chat_id IN (SELECT id FROM chats WHERE user_id = ?1)",
            "DELETE FROM tool_calls WHERE message_id IN
             (SELECT m.id FROM messages m JOIN chats c ON c.id = m.chat_id WHERE c.user_id = ?1)",
            "DELETE FROM messages WHERE chat_id IN (SELECT id FROM chats WHERE user_id = ?1)",
            "DELETE FROM chats WHERE user_id = ?1",
            "DELETE FROM api_keys WHERE user_id = ?1",
            "DELETE FROM mobile_devices WHERE user_id = ?1",
            "DELETE FROM invitations WHERE inviter_id = ?1",
            "UPDATE sessions SET active_impersonator_session_id = NULL WHERE active_impersonator_session_id IN
             (SELECT id FROM impersonation_sessions WHERE ?1 IN (impersonator_id, impersonated_id))",
            "DELETE FROM impersonation_session_logs WHERE impersonation_session_id IN
             (SELECT id FROM impersonation_sessions WHERE ?1 IN (impersonator_id, impersonated_id))",
            "DELETE FROM impersonation_sessions WHERE ?1 IN (impersonator_id, impersonated_id)",
            "DELETE FROM sessions WHERE user_id = ?1",
            "DELETE FROM users WHERE id = ?1",
        ] {
            db.execute(sql, [self.id])?;
        }
        Ok(())
    }

    pub fn set_password(&self, db: &Connection, hash: &str) -> Result<()> {
        self.update(db, "password_digest = ?3", &hash)
    }

    pub fn set_email(&self, db: &Connection, email: &str) -> Result<()> {
        self.update(db, "email = ?3, unconfirmed_email = NULL", &email)
    }

    pub fn set_unconfirmed_email(&self, db: &Connection, email: &str) -> Result<()> {
        self.update(db, "unconfirmed_email = ?3", &email)
    }

    /// Two-factor login is only on after `enable_two_factor`.
    pub fn set_otp_secret(&self, db: &Connection, secret: &str) -> Result<()> {
        self.update(
            db,
            "otp_secret = ?3, otp_required = 0, otp_backup_codes = '[]'",
            &secret,
        )
    }

    pub fn enable_two_factor(&self, db: &Connection, backup_codes: &[String]) -> Result<()> {
        let codes = serde_json::Value::from(backup_codes).to_string();
        self.update(db, "otp_required = 1, otp_backup_codes = ?3", &codes)
    }

    pub fn disable_two_factor(&self, db: &Connection) -> Result<()> {
        self.update(
            db,
            "otp_secret = ?3, otp_required = 0, otp_backup_codes = '[]'",
            &None::<String>,
        )
    }

    /// Each backup code works once. False if there is no such code.
    pub fn use_backup_code(&self, db: &Connection, code: &str) -> Result<bool> {
        let used = db.execute(
            "UPDATE users SET otp_backup_codes =
                 (SELECT json_group_array(value) FROM json_each(otp_backup_codes) WHERE value <> ?2)
             WHERE id = ?1 AND EXISTS (SELECT 1 FROM json_each(otp_backup_codes) WHERE value = ?2)",
            params![self.id, code],
        )?;
        Ok(used == 1)
    }

    fn update(
        &self,
        db: &Connection,
        change: &str,
        value: &dyn rusqlite::types::ToSql,
    ) -> Result<()> {
        let sql = format!("UPDATE users SET {change}, updated_at = ?2 WHERE id = ?1");
        db.execute(&sql, params![self.id, now(), value])?;
        Ok(())
    }

    pub fn is_admin(&self) -> bool {
        matches!(self.role.as_str(), "admin" | "super_admin")
    }

    /// Whether this person decides about the whole installation: a super admin, or whoever signed up first. An admin
    /// only decides about their household, and everybody who signs up without an invitation is one.
    pub fn runs_the_app(&self, db: &Connection) -> Result<bool> {
        if self.role == "super_admin" {
            return Ok(true);
        }
        let first: Id = db.query_row(
            "SELECT id FROM users ORDER BY created_at, id LIMIT 1",
            [],
            |row| row.get(0),
        )?;
        Ok(first == self.id)
    }

    pub fn display_name(&self) -> String {
        match (&self.first_name, &self.last_name) {
            (Some(first), Some(last)) => format!("{first} {last}"),
            (Some(name), None) | (None, Some(name)) => name.clone(),
            (None, None) => self.email.clone(),
        }
    }

    /// Whether to offer a rule after a category was changed.
    pub fn wants_rule_offers(&self, db: &Connection) -> Result<bool> {
        Ok(db.query_row(
            "SELECT NOT coalesce(rule_prompts_disabled, 0)
                AND (rule_prompt_dismissed_at IS NULL OR julianday(?2) - julianday(rule_prompt_dismissed_at) > 1)
             FROM users WHERE id = ?1",
            params![self.id, now()],
            |row| row.get(0),
        )?)
    }

    pub fn dismiss_rule_offer(&self, db: &Connection, is_last: bool) -> Result<()> {
        db.execute(
            "UPDATE users SET rule_prompt_dismissed_at = ?2, rule_prompts_disabled = ?3, updated_at = ?2 WHERE id = ?1",
            params![self.id, now(), is_last],
        )?;
        Ok(())
    }

    pub fn initials(&self) -> String {
        let first = |text: &str| text.chars().next().into_iter().flat_map(char::to_uppercase);
        match (&self.first_name, &self.last_name) {
            (Some(name), Some(last)) => first(name).chain(first(last)).collect(),
            _ => first(&self.display_name()).collect(),
        }
    }

    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            family_id: row.get(1)?,
            email: row.get(2)?,
            unconfirmed_email: row.get(3)?,
            password_hash: row.get(4)?,
            first_name: row.get(5)?,
            last_name: row.get(6)?,
            role: row.get(7)?,
            theme: row.get(8)?,
            otp_secret: row.get(9)?,
            otp_required: row.get(10)?,
            onboarded: row.get(11)?,
            preferences_done: row.get(12)?,
            goals_done: row.get(13)?,
            show_sidebar: row.get(14)?,
            show_ai_sidebar: row.get(15)?,
            default_period: row.get(16)?,
            ai_enabled: row.get(17)?,
            last_viewed_chat: row.get(18)?,
        })
    }
}

/// What the forms on the profile, preferences and first-time setup pages change. `None` stays as it is.
#[derive(Default)]
pub struct Changes {
    /// Columns of `users` and `families` with their new text. The names must never come from a request.
    pub user: Vec<(&'static str, Option<String>)>,
    pub family: Vec<(&'static str, Option<String>)>,
    /// Columns that get the current time, unless they already have one.
    pub done: Vec<&'static str>,
}

impl Changes {
    pub fn save(&self, db: &Connection, user: &User) -> Result<()> {
        for (table, id, columns) in [
            ("users", user.id, &self.user),
            ("families", user.family_id, &self.family),
        ] {
            for (column, value) in columns {
                db.execute(
                    &format!("UPDATE {table} SET {column} = ?2, updated_at = ?3 WHERE id = ?1"),
                    params![id, value, now()],
                )?;
            }
        }
        for column in &self.done {
            db.execute(
                &format!("UPDATE users SET {column} = coalesce({column}, ?2), updated_at = ?2 WHERE id = ?1"),
                params![user.id, now()],
            )?;
        }
        Ok(())
    }
}

pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// The same rule as in Ruby, which is also what browsers check: letters, digits and some symbols, an @, and
/// names of up to 63 letters, digits and hyphens with dots between them.
pub fn is_email(text: &str) -> bool {
    let Some((name, domain)) = text.split_once('@') else {
        return false;
    };
    let name_ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&b));
    name_ok
        && domain.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_addresses() {
        for good in [
            "a@b",
            "user@maybe.local",
            "first.last+tag@mail-1.example.com",
        ] {
            assert!(is_email(good), "{good}");
        }
        for bad in [
            "",
            "a",
            "@b",
            "a@",
            "a@b..c",
            "a@-b",
            "a b@c",
            "<a>@b",
            "a@b\r\nBcc: c@d",
            "é@b",
        ] {
            assert!(!is_email(bad), "{bad}");
        }
    }
}
