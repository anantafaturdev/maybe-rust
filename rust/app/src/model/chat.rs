//! Conversations with the assistant. The tables are those of the Rails app.

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};

use super::now;
use crate::ai::Call;
use crate::error::Result;
use crate::id::Id;

/// Earlier messages that are sent with a question.
const HISTORY: u32 = 20;
const TITLE: usize = 80;

pub struct Chat {
    pub id: Id,
    pub user_id: Id,
    pub title: String,
    /// Why the last answer failed.
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone)]
pub struct Message {
    pub id: Id,
    pub chat_id: Id,
    pub is_answer: bool,
    pub content: String,
    pub model: String,
    pub created_at: String,
}

/// The first letters of the first question.
pub fn title_of(question: &str) -> String {
    question.chars().take(TITLE).collect()
}

const CHAT: &str = "SELECT id, user_id, title, error, created_at, updated_at FROM chats";

fn chat(row: &Row<'_>) -> rusqlite::Result<Chat> {
    Ok(Chat {
        id: row.get(0)?,
        user_id: row.get(1)?,
        title: row.get(2)?,
        error: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

/// The chats of one person, the newest first.
pub fn list(db: &Connection, user: Id) -> Result<Vec<Chat>> {
    let sql = format!("{CHAT} WHERE user_id = ? ORDER BY created_at DESC, rowid DESC");
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map([user], chat)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Only a chat of this person.
pub fn find(db: &Connection, user: Id, id: Id) -> Result<Option<Chat>> {
    let sql = format!("{CHAT} WHERE user_id = ?1 AND id = ?2");
    Ok(db.query_row(&sql, params![user, id], chat).optional()?)
}

pub fn create(db: &Connection, user: Id, title: &str) -> Result<Id> {
    Ok(db.query_row(
        "INSERT INTO chats (user_id, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?3) RETURNING id",
        params![user, title, now()],
        |row| row.get(0),
    )?)
}

pub fn rename(db: &Connection, chat: Id, title: &str) -> Result<()> {
    db.execute(
        "UPDATE chats SET title = ?2, updated_at = ?3 WHERE id = ?1",
        params![chat, title, now()],
    )?;
    Ok(())
}

pub fn delete(db: &Connection, chat: Id) -> Result<()> {
    for sql in [
        "DELETE FROM tool_calls WHERE message_id IN (SELECT id FROM messages WHERE chat_id = ?)",
        "DELETE FROM messages WHERE chat_id = ?",
        "UPDATE users SET last_viewed_chat_id = NULL WHERE last_viewed_chat_id = ?",
        "DELETE FROM chats WHERE id = ?",
    ] {
        db.execute(sql, [chat])?;
    }
    Ok(())
}

/// The chat that the sidebar opens with.
pub fn view(db: &Connection, user: Id, chat: Option<Id>) -> Result<()> {
    db.execute(
        "UPDATE users SET last_viewed_chat_id = ?2 WHERE id = ?1",
        params![user, chat],
    )?;
    Ok(())
}

const MESSAGE: &str = "SELECT id, chat_id, type = 'AssistantMessage', coalesce(content, ''), coalesce(ai_model, ''), created_at
    FROM messages";
const SHOWN: &str = "type IN ('UserMessage', 'AssistantMessage')";

fn message(row: &Row<'_>) -> rusqlite::Result<Message> {
    Ok(Message {
        id: row.get(0)?,
        chat_id: row.get(1)?,
        is_answer: row.get(2)?,
        content: row.get(3)?,
        model: row.get(4)?,
        created_at: row.get(5)?,
    })
}

/// What people see, from the first to the last.
pub fn messages(db: &Connection, chat: Id) -> Result<Vec<Message>> {
    let sql = format!("{MESSAGE} WHERE chat_id = ? AND {SHOWN} ORDER BY created_at, rowid");
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map([chat], message)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn find_message(db: &Connection, id: Id) -> Result<Option<Message>> {
    let sql = format!("{MESSAGE} WHERE id = ?");
    Ok(db.query_row(&sql, [id], message).optional()?)
}

/// Adds a question, or an answer that is still being written.
pub fn add(
    db: &Connection,
    chat: Id,
    is_answer: bool,
    content: &str,
    model: &str,
) -> Result<Message> {
    let (kind, status) = if is_answer {
        ("AssistantMessage", "pending")
    } else {
        ("UserMessage", "complete")
    };
    let time = now();
    let id = db.query_row(
        "INSERT INTO messages (chat_id, type, status, content, ai_model, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6) RETURNING id",
        params![chat, kind, status, content, model, time],
        |row| row.get(0),
    )?;
    db.execute(
        "UPDATE chats SET updated_at = ?2 WHERE id = ?1",
        params![chat, time],
    )?;
    Ok(Message {
        id,
        chat_id: chat,
        is_answer,
        content: content.to_owned(),
        model: model.to_owned(),
        created_at: time,
    })
}

pub fn write(db: &Connection, message: Id, content: &str, is_complete: bool) -> Result<()> {
    let status = if is_complete { "complete" } else { "pending" };
    db.execute(
        "UPDATE messages SET content = ?2, status = ?3, updated_at = ?4 WHERE id = ?1",
        params![message, content, status, now()],
    )?;
    Ok(())
}

/// Removes answers that were never finished, because writing them failed or the app stopped. Gives back their ids.
pub fn drop_unfinished(db: &Connection, chat: Id) -> Result<Vec<Id>> {
    let mut statement = db.prepare(
        "DELETE FROM messages WHERE chat_id = ? AND type = 'AssistantMessage' AND status = 'pending' RETURNING id",
    )?;
    let rows = statement.query_map([chat], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The messages before a question, as they are sent to the model. Only questions that were answered, because some
/// models do not accept two questions in a row.
pub fn history(db: &Connection, question: &Message) -> Result<Vec<Value>> {
    history_before(db, question.chat_id, &question.created_at)
}

/// The same for a question that is not in the chat yet.
pub fn latest(db: &Connection, chat: Id) -> Result<Vec<Value>> {
    // After every time.
    history_before(db, chat, "9999")
}

fn history_before(db: &Connection, chat: Id, time: &str) -> Result<Vec<Value>> {
    let sql = format!(
        "{MESSAGE} WHERE chat_id = ?1 AND {SHOWN} AND created_at < ?2 ORDER BY created_at DESC, rowid DESC LIMIT ?3"
    );
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map(params![chat, time, HISTORY], message)?;
    let mut earlier = rows.collect::<rusqlite::Result<Vec<Message>>>()?;
    earlier.reverse();
    let mut history = Vec::new();
    for pair in earlier.windows(2) {
        if let [asked, answered] = pair
            && !asked.is_answer
            && answered.is_answer
        {
            history.push(json!({ "role": "user", "content": asked.content }));
            history.push(json!({ "role": "assistant", "content": answered.content }));
        }
    }
    Ok(history)
}

/// An answer, after the question before it.
pub fn with_question(db: &Connection, answer: Id) -> Result<Vec<Message>> {
    let Some(answer) = find_message(db, answer)? else {
        return Ok(Vec::new());
    };
    let mut messages = messages(db, answer.chat_id)?;
    let at = messages.iter().position(|message| message.id == answer.id);
    let at = at.unwrap_or(0);
    messages.truncate(at + 1);
    Ok(messages.split_off(at.saturating_sub(1)))
}

/// Adds a paragraph to an answer that is complete. None if the chat was deleted.
pub fn append(db: &Connection, answer: Id, text: &str) -> Result<Option<Message>> {
    db.execute(
        "UPDATE messages SET content = ltrim(coalesce(content, '') || char(10) || char(10) || ?2, char(10)),
                             updated_at = ?3 WHERE id = ?1",
        params![answer, text, now()],
    )?;
    find_message(db, answer)
}

pub fn set_error(db: &Connection, chat: Id, error: Option<&str>) -> Result<()> {
    let error = error.map(|text| Value::from(text).to_string());
    db.execute(
        "UPDATE chats SET error = ?2, updated_at = ?3 WHERE id = ?1",
        params![chat, error, now()],
    )?;
    Ok(())
}

/// Keeps what the model looked up for an answer, as the Rails app does.
pub fn save_call(db: &Connection, answer: Id, call: &Call, result: &Value) -> Result<()> {
    db.execute(
        "INSERT INTO tool_calls (message_id, provider_id, provider_call_id, type, function_name, function_arguments,
                                 function_result, created_at, updated_at)
         VALUES (?1, ?2, ?2, 'ToolCall::Function', ?3, ?4, ?5, ?6, ?6)",
        params![
            answer,
            call.id,
            call.name,
            Value::from(call.arguments.as_str()).to_string(),
            result.to_string(),
            now()
        ],
    )?;
    Ok(())
}
