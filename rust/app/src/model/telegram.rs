//! What the Telegram bot remembers, so that a restart or a repeated message never adds anything twice.

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::clock;
use crate::error::Result;
use crate::id::Id;

/// After a quiet week, Telegram goes on with a random number, which can be lower. It keeps updates for a day, so an older
/// number is of no use.
const NUMBER_LASTS: i64 = 2 * 86_400;
/// An answer that cannot be sent for this long is dropped.
const REPLY_LASTS: i64 = 86_400;
/// How many answers are sent in a row.
pub const AT_ONCE: usize = 20;
/// How long a change can be confirmed.
const CONFIRM_LASTS: i64 = 15 * 60;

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

/// Fails if the message was handled before. The answer can be set later.
pub fn record(db: &Connection, key: Key, reply: Option<&str>) -> Result<()> {
    db.execute(
        "INSERT INTO app_telegram_messages (bot_id, chat_id, message_id, reply, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![key.bot, key.chat, key.message, reply, seconds()],
    )?;
    Ok(())
}

/// Tells something that nobody asked for, with a button to undo the entry if there is one. These have numbers below
/// zero, which no message of Telegram has.
pub fn announce(db: &Connection, bot: i64, chat: i64, text: &str, entry: Option<Id>) -> Result<()> {
    db.execute(
        "INSERT INTO app_telegram_messages (bot_id, chat_id, message_id, entry_id, reply, created_at)
         SELECT ?1, ?2, min(0, coalesce(min(message_id), 0)) - 1, ?3, ?4, ?5
         FROM app_telegram_messages WHERE bot_id = ?1 AND chat_id = ?2",
        params![bot, chat, entry, text, seconds()],
    )?;
    Ok(())
}

pub fn set_reply(db: &Connection, key: Key, reply: Option<&str>) -> Result<()> {
    db.execute(
        "UPDATE app_telegram_messages SET reply = ?4 WHERE bot_id = ?1 AND chat_id = ?2 AND message_id = ?3",
        params![key.bot, key.chat, key.message, reply],
    )?;
    Ok(())
}

/// The entry that a message is about, also if it was deleted since then. Of the messages of people, only those from
/// before there were actions have one, but their buttons are still in Telegram.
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
         WHERE bot_id = ? AND reply IS NOT NULL AND created_at > ? ORDER BY created_at, abs(message_id) LIMIT ?",
    )?;
    let rows = statement.query_map(
        params![bot, seconds() - REPLY_LASTS, AT_ONCE as i64],
        |row| {
            Ok(Waiting {
                key: Key {
                    bot,
                    chat: row.get(0)?,
                    message: row.get(1)?,
                },
                has_entry: row.get(2)?,
                reply: row.get(3)?,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The answer was sent, or never will be.
pub fn answered(db: &Connection, key: Key) -> Result<()> {
    set_reply(db, key, None)
}

/// The conversation in the app, which can be deleted by now.
pub fn conversation(db: &Connection, bot: i64, chat: i64) -> Result<Option<Id>> {
    Ok(db
        .query_row(
            "SELECT app_chat_id FROM app_telegram_chats WHERE bot_id = ? AND chat_id = ?",
            [bot, chat],
            |row| row.get(0),
        )
        .optional()?)
}

/// None begins a new one with the next message.
pub fn set_conversation(db: &Connection, bot: i64, chat: i64, to: Option<Id>) -> Result<()> {
    db.execute(
        "DELETE FROM app_telegram_chats WHERE bot_id = ? AND chat_id = ?",
        [bot, chat],
    )?;
    if let Some(to) = to {
        db.execute(
            "INSERT INTO app_telegram_chats (bot_id, chat_id, app_chat_id) VALUES (?, ?, ?)",
            params![bot, chat, to],
        )?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Create,
    Update,
    Delete,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }
}

/// Something that the bot did or wants to do with a transaction.
#[derive(Debug)]
pub struct Action {
    pub kind: Kind,
    pub entry: Id,
    /// The transaction when it was shown.
    pub seen: Option<String>,
    /// The changes, as JSON.
    pub wanted: Option<String>,
    /// The transaction with the changes.
    pub outcome: Option<String>,
    pub text: String,
}

/// One that was kept.
pub struct Kept {
    pub id: i64,
    pub action: Action,
    /// The answer in the app's chat that tells about it.
    pub answer: Id,
    pub is_open: bool,
    at: i64,
}

impl Kept {
    /// Whether too much time went by to confirm it.
    pub fn is_old(&self) -> bool {
        seconds() - self.at > CONFIRM_LASTS
    }
}

pub fn keep(db: &Connection, key: Key, answer: Id, action: &Action) -> Result<()> {
    db.execute(
        "INSERT INTO app_telegram_actions
             (bot_id, chat_id, message_id, kind, entry_id, seen, wanted, outcome, text, answer_id, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            key.bot,
            key.chat,
            key.message,
            action.kind.name(),
            action.entry,
            action.seen,
            action.wanted,
            action.outcome,
            action.text,
            answer,
            seconds()
        ],
    )?;
    Ok(())
}

const ACTION: &str = "SELECT id, kind, entry_id, seen, wanted, outcome, text, answer_id, is_open, at, chat_id, message_id
    FROM app_telegram_actions";

fn kept(row: &Row<'_>) -> rusqlite::Result<Kept> {
    Ok(Kept {
        id: row.get(0)?,
        action: Action {
            kind: match row.get_ref(1)?.as_str()? {
                "create" => Kind::Create,
                "update" => Kind::Update,
                _ => Kind::Delete,
            },
            entry: row.get(2)?,
            seen: row.get(3)?,
            wanted: row.get(4)?,
            outcome: row.get(5)?,
            text: row.get(6)?,
        },
        answer: row.get(7)?,
        is_open: row.get(8)?,
        at: row.get(9)?,
    })
}

/// Only one of this chat.
pub fn find(db: &Connection, bot: i64, chat: i64, id: i64) -> Result<Option<Kept>> {
    let sql = format!("{ACTION} WHERE bot_id = ? AND chat_id = ? AND id = ?");
    Ok(db.query_row(&sql, [bot, chat, id], kept).optional()?)
}

/// Those whose message is not sent yet, the oldest first.
pub fn unsent(db: &Connection, bot: i64) -> Result<Vec<(Key, Kept)>> {
    let sql = format!(
        "{ACTION} WHERE bot_id = ? AND NOT is_sent AND is_open AND at > ? ORDER BY id LIMIT 20"
    );
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map([bot, seconds() - REPLY_LASTS], |row| {
        let key = Key {
            bot,
            chat: row.get(10)?,
            message: row.get(11)?,
        };
        Ok((key, kept(row)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The time to confirm it begins now.
pub fn sent(db: &Connection, id: i64) -> Result<()> {
    db.execute(
        "UPDATE app_telegram_actions SET is_sent = 1, at = ? WHERE id = ?",
        [seconds(), id],
    )?;
    Ok(())
}

/// Nothing more can be done with it. The text says what came of it.
pub fn close(db: &Connection, id: i64, text: &str) -> Result<()> {
    db.execute(
        "UPDATE app_telegram_actions SET is_open = 0, text = ? WHERE id = ?",
        params![text, id],
    )?;
    Ok(())
}
