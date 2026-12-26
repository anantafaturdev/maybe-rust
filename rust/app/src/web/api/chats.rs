//! `/api/v1/chats` and their messages. A chat belongs to one person, not to the household.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::Connection;
use serde_json::{Value, json};

use super::super::chats::{ask, show_message};
use super::super::request::Request;
use super::{Caller, answer, handle, iso, page_of, pagination, within};
use crate::error::Result;
use crate::id::Id;
use crate::model::chat::{self, Chat};

const CHATS_PER_PAGE: usize = 20;
const MESSAGES_PER_PAGE: usize = 50;

/// Only for those who agreed to use the assistant.
fn with_consent(
    request: &mut Request,
    handler: impl FnOnce(&mut Request, &Caller) -> Result<Response>,
) -> Result<Response> {
    handle(request, |request, caller| {
        if !caller.user.ai_enabled {
            let body = json!({ "error": "feature_disabled", "message": "AI features are not enabled for this user" });
            return Ok(answer(StatusCode::FORBIDDEN, &body));
        }
        handler(request, caller)
    })
}

fn missing() -> Response {
    answer(StatusCode::NOT_FOUND, &json!({ "error": "Chat not found" }))
}

fn refused(what: &str, problem: &str) -> Response {
    let body = json!({ "error": what, "details": [problem] });
    answer(StatusCode::UNPROCESSABLE_ENTITY, &body)
}

/// What a program sent, as JSON or as a form.
fn sent(request: &Request, name: &str) -> Option<String> {
    match request.json() {
        Some(body) => body.get(name)?.as_str().map(str::to_owned),
        None => request.param(name).map(str::to_owned),
    }
}

/// The chat in the address, if it is one of this person.
fn find(db: &Connection, request: &Request, caller: &Caller, name: &str) -> Result<Option<Chat>> {
    match request.text(name).parse::<Id>() {
        Ok(id) => chat::find(db, caller.user.id, id),
        Err(_) => Ok(None),
    }
}

/// The reason why the last answer failed is stored as JSON.
fn error_of(chat: &Chat) -> Value {
    let error = chat.error.as_deref().filter(|error| !error.is_empty());
    error.map_or(Value::Null, |error| {
        serde_json::from_str(error).unwrap_or_else(|_| Value::from(error))
    })
}

fn summary(chat: &Chat) -> Value {
    json!({
        "id": chat.id.to_string(),
        "title": chat.title,
        "error": error_of(chat),
        "created_at": iso(&chat.created_at),
        "updated_at": iso(&chat.updated_at),
    })
}

/// Adds a field to an object.
fn set(body: &mut Value, name: &str, value: impl Into<Value>) {
    if let Value::Object(fields) = body {
        fields.insert(name.to_owned(), value.into());
    }
}

struct Message {
    id: Id,
    kind: String,
    content: String,
    model: Option<String>,
    created_at: String,
    updated_at: String,
}

impl Message {
    fn shown(&self) -> Value {
        let is_answer = self.kind == "AssistantMessage";
        let mut body = json!({
            "id": self.id.to_string(),
            "type": if is_answer { "assistant_message" } else { "user_message" },
            "role": if is_answer { "assistant" } else { "user" },
            "content": self.content,
            "created_at": iso(&self.created_at),
            "updated_at": iso(&self.updated_at),
        });
        if is_answer {
            set(&mut body, "model", json!(self.model));
        }
        body
    }
}

/// The questions and answers of a chat, from the first to the last.
fn messages(db: &Connection, chat: Id) -> Result<Vec<Message>> {
    let mut statement = db.prepare(
        "SELECT id, type, coalesce(content, ''), ai_model, created_at, updated_at FROM messages
         WHERE chat_id = ? AND type IN ('UserMessage', 'AssistantMessage') ORDER BY created_at, rowid",
    )?;
    let rows = statement.query_map([chat], |row| {
        Ok(Message {
            id: row.get(0)?,
            kind: row.get(1)?,
            content: row.get(2)?,
            model: row.get(3)?,
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// How many questions and answers a chat has, and when the first one was written.
fn count(db: &Connection, chat: Id) -> Result<(u32, Option<String>)> {
    Ok(db.query_row(
        "SELECT count(*), min(created_at) FROM messages
         WHERE chat_id = ? AND type IN ('UserMessage', 'AssistantMessage')",
        [chat],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

/// What the assistant looked up for an answer.
fn calls(db: &Connection, message: Id) -> Result<Vec<Value>> {
    let mut statement = db.prepare(
        "SELECT id, function_name, function_arguments, function_result, created_at FROM tool_calls
         WHERE message_id = ? ORDER BY created_at, rowid",
    )?;
    let parsed = |text: Option<String>| -> Value {
        text.and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    };
    let rows = statement.query_map([message], |row| {
        Ok(json!({
            "id": row.get::<_, Id>(0)?.to_string(),
            "function_name": row.get::<_, Option<String>>(1)?,
            "function_arguments": parsed(row.get(2)?),
            "function_result": parsed(row.get(3)?),
            "created_at": iso(&row.get::<_, String>(4)?),
        }))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A chat with one page of its messages.
fn whole(db: &Connection, chat: &Chat, page: usize) -> Result<Value> {
    let all = messages(db, chat.id)?;
    let page = within(page, MESSAGES_PER_PAGE, all.len());
    let mut shown = Vec::new();
    for message in all
        .iter()
        .skip((page - 1) * MESSAGES_PER_PAGE)
        .take(MESSAGES_PER_PAGE)
    {
        let mut body = message.shown();
        let calls = calls(db, message.id)?;
        if !calls.is_empty() {
            set(&mut body, "tool_calls", Value::from(calls));
        }
        shown.push(body);
    }
    let mut body = summary(chat);
    set(&mut body, "messages", Value::from(shown));
    set(
        &mut body,
        "pagination",
        pagination(page, MESSAGES_PER_PAGE, all.len()),
    );
    Ok(body)
}

pub fn index(request: &mut Request) -> Result<Response> {
    with_consent(request, |request, caller| {
        if let Err(refusal) = caller.may(false) {
            return Ok(*refusal);
        }
        let (page, _) = page_of(request, CHATS_PER_PAGE);
        let body = request.app.db.read(|db| {
            let chats = chat::list(db, caller.user.id)?;
            let page = within(page, CHATS_PER_PAGE, chats.len());
            let mut shown = Vec::new();
            for chat in chats
                .iter()
                .skip((page - 1) * CHATS_PER_PAGE)
                .take(CHATS_PER_PAGE)
            {
                let (count, first) = count(db, chat.id)?;
                let mut body = summary(chat);
                // The Rails app says the time of the first one, although the name says otherwise.
                set(
                    &mut body,
                    "last_message_at",
                    json!(first.as_deref().map(iso)),
                );
                set(&mut body, "message_count", json!(count));
                shown.push(body);
            }
            let pagination = pagination(page, CHATS_PER_PAGE, chats.len());
            Ok(json!({ "chats": shown, "pagination": pagination }))
        })?;
        Ok(answer(StatusCode::OK, &body))
    })
}

pub fn show(request: &mut Request) -> Result<Response> {
    with_consent(request, |request, caller| {
        if let Err(refusal) = caller.may(false) {
            return Ok(*refusal);
        }
        let (page, _) = page_of(request, MESSAGES_PER_PAGE);
        let body = request.app.db.read(|db| {
            let found = find(db, request, caller, "id")?;
            found.map(|chat| whole(db, &chat, page)).transpose()
        })?;
        Ok(body.map_or_else(missing, |body| answer(StatusCode::OK, &body)))
    })
}

pub fn create(request: &mut Request) -> Result<Response> {
    with_consent(request, |request, caller| {
        if let Err(refusal) = caller.may(true) {
            return Ok(*refusal);
        }
        let title = sent(request, "title").unwrap_or_default();
        if title.trim().is_empty() {
            return Ok(refused("Failed to create chat", "Title can't be blank"));
        }
        let question = sent(request, "message").filter(|text| !text.trim().is_empty());
        let model = model_of(request);
        let (mut body, question) = request.app.db.write(|db| {
            let id = chat::create(db, caller.user.id, &title)?;
            let question = question
                .map(|text| chat::add(db, id, false, &text, &model))
                .transpose()?;
            let found = chat::find(db, caller.user.id, id)?.ok_or("the new chat is gone")?;
            Ok((summary(&found), question))
        })?;
        if let Some(question) = question {
            ask(&request.app, caller.user.id, &question, None)?;
        }
        set(&mut body, "messages", json!([]));
        Ok(answer(StatusCode::CREATED, &body))
    })
}

/// The model that was asked for, or that of this install.
fn model_of(request: &Request) -> String {
    let asked = sent(request, "model").filter(|model| !model.is_empty());
    asked.unwrap_or_else(|| {
        let ai = request.app.ai.as_ref();
        ai.map_or_else(String::new, |ai| ai.model().to_owned())
    })
}

pub fn update(request: &mut Request) -> Result<Response> {
    with_consent(request, |request, caller| {
        if let Err(refusal) = caller.may(true) {
            return Ok(*refusal);
        }
        let title = sent(request, "title");
        let (page, _) = page_of(request, MESSAGES_PER_PAGE);
        request.app.db.write(|db| {
            let Some(found) = find(db, request, caller, "id")? else {
                return Ok(missing());
            };
            if let Some(title) = &title {
                if title.trim().is_empty() {
                    return Ok(refused("Failed to update chat", "Title can't be blank"));
                }
                chat::rename(db, found.id, title)?;
            }
            let found = chat::find(db, caller.user.id, found.id)?.ok_or("the chat is gone")?;
            Ok(answer(StatusCode::OK, &whole(db, &found, page)?))
        })
    })
}

pub fn delete(request: &mut Request) -> Result<Response> {
    with_consent(request, |request, caller| {
        if let Err(refusal) = caller.may(true) {
            return Ok(*refusal);
        }
        let deleted = request.app.db.write(|db| {
            let found = find(db, request, caller, "id")?;
            if let Some(found) = &found {
                chat::delete(db, found.id)?;
            }
            Ok(found.is_some())
        })?;
        Ok(if deleted {
            StatusCode::NO_CONTENT.into_response()
        } else {
            missing()
        })
    })
}

pub fn say(request: &mut Request) -> Result<Response> {
    with_consent(request, |request, caller| {
        if let Err(refusal) = caller.may(true) {
            return Ok(*refusal);
        }
        let content = sent(request, "content").filter(|text| !text.trim().is_empty());
        let model = model_of(request);
        let added = request.app.db.write(|db| {
            let Some(found) = find(db, request, caller, "chat_id")? else {
                return Ok(Err(missing()));
            };
            let Some(content) = &content else {
                let refusal = refused("Failed to create message", "Content can't be blank");
                return Ok(Err(refusal));
            };
            chat::set_error(db, found.id, None)?;
            chat::add(db, found.id, false, content, &model).map(Ok)
        })?;
        let question = match added {
            Ok(question) => question,
            Err(refusal) => return Ok(refusal),
        };
        request.app.live.send(
            caller.user.id,
            &show_message(&request.app.assets, &question),
        );
        ask(&request.app, caller.user.id, &question, None)?;
        let body = json!({
            "id": question.id.to_string(),
            "chat_id": question.chat_id.to_string(),
            "type": "user_message",
            "role": "user",
            "content": question.content,
            "created_at": iso(&question.created_at),
            "updated_at": iso(&question.created_at),
            "ai_response_status": "pending",
            "ai_response_message": "AI response is being generated",
        });
        Ok(answer(StatusCode::CREATED, &body))
    })
}

/// Another answer to the last question. The earlier one stays.
pub fn retry(request: &mut Request) -> Result<Response> {
    with_consent(request, |request, caller| {
        if let Err(refusal) = caller.may(true) {
            return Ok(*refusal);
        }
        let found = request.app.db.write(|db| {
            let Some(found) = find(db, request, caller, "chat_id")? else {
                return Ok(None);
            };
            let mut all = chat::messages(db, found.id)?;
            let is_answered = all.last().is_some_and(|last| last.is_answer);
            all.retain(|message| !message.is_answer);
            let question = all.pop().filter(|_| is_answered);
            if question.is_some() {
                chat::set_error(db, found.id, None)?;
            }
            // The id of the answer to come, so that the program can find it.
            let id: Id = db.query_row(
                "SELECT unhex(hex(randomblob(6)) || printf('4%03X%04X', random() & 4095, 32768 | (random() & 16383)) || hex(randomblob(6)))",
                [],
                |row| row.get(0),
            )?;
            Ok(Some(question.map(|question| (question, id))))
        })?;
        Ok(match found {
            None => missing(),
            Some(None) => answer(
                StatusCode::UNPROCESSABLE_ENTITY,
                &json!({ "error": "No assistant message to retry" }),
            ),
            Some(Some((question, id))) => {
                ask(&request.app, caller.user.id, &question, Some(id))?;
                let body = json!({ "message": "Retry initiated", "message_id": id.to_string() });
                answer(StatusCode::ACCEPTED, &body)
            }
        })
    })
}
