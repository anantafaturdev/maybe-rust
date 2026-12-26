//! What the Telegram bot remembers, so that a restart or a repeated message never adds anything twice.

use rusqlite::{Connection, OptionalExtension, params};

use crate::clock;
use crate::error::Result;
use crate::id::Id;

/// After a quiet week, Telegram goes on with a random number, which can be lower. It keeps updates for a day, so an older
/// number is of no use.
const NUMBER_LASTS: i64 = 2 * 86_400;
/// An answer that cannot be sent for this long is dropped.
const REPLY_LASTS: i64 = 86_400;

/// One message to a bot.
#[derive(Clone, Copy, Debug)]
pub struct Key {
    pub bot: i64,
    pub chat: i64,
    pub message: i64,
}

/// An answer that is not sent yet.
pub struct Waiting {
    pub key: Key,
    pub has_entry: bool,
    pub reply: String,
}

fn seconds() -> i64 {
    i64::try_from(clock::unix(clock::now())).unwrap_or(i64::MAX)
}

/// Where to go on reading, if that is known.
pub fn next_update(db: &Connection, bot: i64) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT next_update FROM app_telegram_bots WHERE id = ? AND updated_at > ?",
            params![bot, seconds() - NUMBER_LASTS],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn set_next_update(db: &Connection, bot: i64, next: i64) -> Result<()> {
    db.execute(
        "INSERT INTO app_telegram_bots (id, next_update, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (id) DO UPDATE SET next_update = excluded.next_update, updated_at = excluded.updated_at",
        params![bot, next, seconds()],
    )?;
    Ok(())
}

pub fn is_handled(db: &Connection, key: Key) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM app_telegram_messages WHERE bot_id = ? AND chat_id = ? AND message_id = ?)",
        params![key.bot, key.chat, key.message],
        |row| row.get(0),
    )?)
}

/// Fails if the message was handled before.
pub fn record(db: &Connection, key: Key, entry: Option<Id>, reply: &str) -> Result<()> {
    db.execute(
        "INSERT INTO app_telegram_messages (bot_id, chat_id, message_id, entry_id, reply, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![key.bot, key.chat, key.message, entry, reply, seconds()],
    )?;
    Ok(())
}

/// The entry that a message added, also if it was deleted since then.
pub fn entry_of(db: &Connection, key: Key) -> Result<Option<Id>> {
    let entry: Option<Option<Id>> = db
        .query_row(
            "SELECT entry_id FROM app_telegram_messages WHERE bot_id = ? AND chat_id = ? AND message_id = ?",
            params![key.bot, key.chat, key.message],
            |row| row.get(0),
        )
        .optional()?;
    Ok(entry.flatten())
}

/// The answers that are not sent yet, the oldest first.
pub fn waiting(db: &Connection, bot: i64) -> Result<Vec<Waiting>> {
    let mut statement = db.prepare(
        "SELECT chat_id, message_id, entry_id IS NOT NULL, reply FROM app_telegram_messages
         WHERE bot_id = ? AND reply IS NOT NULL AND created_at > ? ORDER BY created_at, message_id LIMIT 20",
    )?;
    let rows = statement.query_map(params![bot, seconds() - REPLY_LASTS], |row| {
        Ok(Waiting {
            key: Key {
                bot,
                chat: row.get(0)?,
                message: row.get(1)?,
            },
            has_entry: row.get(2)?,
            reply: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The answer was sent, or never will be.
pub fn answered(db: &Connection, key: Key) -> Result<()> {
    db.execute(
        "UPDATE app_telegram_messages SET reply = NULL WHERE bot_id = ? AND chat_id = ? AND message_id = ?",
        params![key.bot, key.chat, key.message],
    )?;
    Ok(())
}
