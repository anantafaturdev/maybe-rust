//! The chat with the assistant: in the sidebar on large screens, and on pages of its own on phones. Both use a
//! `<turbo-frame>`, so only the chat changes when somebody moves through it.

use askama::Template;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::Connection;
use serde_json::json;

use super::App;
use super::access::missing;
use super::layout::Layout;
use super::markdown;
use super::request::{Current, Request, redirect};
use super::ui::{self, Page, show};
use crate::clock;
use crate::error::Result;
use crate::id::Id;
use crate::model::chat::{self, Chat, Message};
use crate::model::job;

/// The frame of the chat, as the Rails app calls it.
const FRAME: &str = "sidebar_chat";

/// Questions that are offered in an empty chat.
pub const SAMPLES: [(&str, &str); 3] = [
    ("chart-area", "Evaluate investment portfolio"),
    ("wallet-minimal", "Show spending insights"),
    ("alert-triangle", "Find unusual patterns"),
];

struct Row {
    chat: Chat,
    age: String,
    confirm: String,
}

/// A message, ready for the page.
#[derive(Template)]
#[template(path = "chats/message.html")]
struct Shown<'a> {
    page: Page<'a>,
    message: &'a Message,
    html: String,
}

#[derive(Template)]
#[template(path = "chats/thinking.html")]
struct Thinking<'a> {
    page: Page<'a>,
    text: &'a str,
}

#[derive(Template)]
#[template(path = "chats/error.html")]
struct Problem {
    chat: Id,
}

#[derive(Template)]
#[template(path = "chats/index.html")]
struct Index<'a> {
    page: Page<'a>,
    chats: Vec<Row>,
    first_name: &'a str,
}

#[derive(Template)]
#[template(path = "chats/show.html")]
struct Show<'a> {
    page: Page<'a>,
    /// None for a chat that has no question yet.
    chat: Option<&'a Chat>,
    title: &'a str,
    first_name: &'a str,
    messages: Vec<String>,
    is_thinking: bool,
    has_failed: bool,
    confirm: String,
}

#[derive(Template)]
#[template(path = "chats/title.html")]
struct Title<'a> {
    id: Id,
    title: &'a str,
    is_edited: bool,
}

/// The whole page around the frame, for phones.
#[derive(Template)]
#[template(path = "chats/page.html")]
struct FullPage<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
    frame: String,
}

/// A stream that changes the messages of one chat on every page that shows them.
fn to_messages(chat: Id, action: &str, inside: &str, content: &str) -> String {
    let targets = format!("#messages[data-chat='{chat}']{inside}");
    format!(
        r#"<turbo-stream action="{action}" targets="{targets}"><template>{content}</template></turbo-stream>"#
    )
}

/// Adds a message, or replaces it with how it is now.
pub fn show_message(assets: &super::assets::Assets, message: &Message) -> String {
    let shown = Shown {
        page: Page::new(assets, "", None, None),
        html: markdown::to_html(&message.content),
        message,
    };
    // Rendering into a text does not fail.
    let content = shown.render().unwrap_or_default();
    to_messages(message.chat_id, "append", "", &content)
}

pub fn remove_message(chat: Id, message: Id) -> String {
    to_messages(chat, "remove", &format!(" [data-message='{message}']"), "")
}

pub fn thinking(assets: &super::assets::Assets, chat: Id, text: &str) -> String {
    let content = Thinking {
        page: Page::new(assets, "", None, None),
        text,
    }
    .render()
    .unwrap_or_default();
    to_messages(chat, "replace", " [data-thinking]", &content)
}

pub fn stop_thinking(chat: Id) -> String {
    to_messages(chat, "remove", " [data-thinking]", "")
}

pub fn show_error(chat: Id) -> Result<String> {
    let content = Problem { chat }.render()?;
    Ok(to_messages(chat, "append", "", &content))
}

/// Such as "3 hours", the way Rails says how long ago something was.
fn age(then: &str) -> String {
    let seconds = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S%.f", then)
        .ok()
        .and_then(|then| jiff::tz::TimeZone::UTC.to_timestamp(then).ok())
        .map_or(0, |then| {
            i64::try_from(clock::unix(clock::now())).unwrap_or(0) - then.as_second()
        });
    let minutes = (seconds.max(0) + 30) / 60;
    let days = minutes / 1440;
    match minutes {
        0 => "less than a minute".into(),
        1 => "1 minute".into(),
        2..45 => format!("{minutes} minutes"),
        45..90 => "about 1 hour".into(),
        90..1440 => format!("about {} hours", (minutes + 30) / 60),
        1440..2520 => "1 day".into(),
        2520..43200 => format!("{} days", (minutes + 720) / 1440),
        43200..86400 => {
            format!("about {} months", (minutes + 21600) / 43200).replace("1 months", "1 month")
        }
        _ if days < 365 => format!("{} months", (days + 15) / 30),
        _ => format!("about {} years", (days + 182) / 365).replace("1 years", "1 year"),
    }
}

/// The frame alone when the page only asks for it, and otherwise the whole page around it.
fn framed(request: &Request, current: &Current, frame: String) -> Result<Response> {
    if request.frame() == Some(FRAME) {
        return Ok(([("content-type", "text/html; charset=utf-8")], frame).into_response());
    }
    let layout = request
        .app
        .db
        .read(|db| Layout::load(db, request, current, &["Home", "Assistant"]))?;
    show(&FullPage {
        page: request.page(Some(current)),
        layout,
        frame,
    })
}

fn first_name(current: &Current) -> &str {
    current.user.first_name.as_deref().unwrap_or("there")
}

fn address_chat(request: &Request, db: &Connection, current: &Current) -> Result<Option<Chat>> {
    match request.text("id").parse::<Id>() {
        Ok(id) => chat::find(db, current.user.id, id),
        Err(()) => Ok(None),
    }
}

pub fn index(request: &mut Request, current: &Current) -> Result<Response> {
    let chats = request.app.db.read(|db| chat::list(db, current.user.id))?;
    let chats = chats
        .into_iter()
        .map(|chat| Row {
            age: age(&chat.updated_at),
            confirm: ui::confirm_delete("chat"),
            chat,
        })
        .collect();
    let frame = Index {
        page: request.page(Some(current)),
        chats,
        first_name: first_name(current),
    }
    .render()?;
    framed(request, current, frame)
}

/// The frame of a chat, or of a new one.
fn frame_of(request: &Request, current: &Current, chat: Option<&Chat>) -> Result<String> {
    let messages = match chat {
        Some(chat) => request.app.db.read(|db| chat::messages(db, chat.id))?,
        None => Vec::new(),
    };
    let title = match chat {
        Some(chat) => chat.title.clone(),
        None => {
            let zone = current.family.timezone.as_deref();
            let zone = zone.and_then(|name| jiff::tz::TimeZone::get(name).ok());
            let now =
                jiff::Timestamp::try_from(clock::now()).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
            let now = zone.unwrap_or(jiff::tz::TimeZone::UTC).to_datetime(now);
            format!("New chat {}", now.strftime("%Y-%m-%d %H:%M"))
        }
    };
    let is_unanswered = messages.last().is_some_and(|message| !message.is_answer);
    let has_failed = chat.is_some_and(|chat| chat.error.is_some());
    let messages = messages
        .iter()
        .map(|message| {
            Shown {
                page: request.page(Some(current)),
                html: markdown::to_html(&message.content),
                message,
            }
            .render()
        })
        .collect::<askama::Result<Vec<_>>>()?;
    Ok(Show {
        page: request.page(Some(current)),
        chat,
        title: &title,
        first_name: first_name(current),
        messages,
        is_thinking: is_unanswered && !has_failed,
        has_failed: is_unanswered && has_failed,
        confirm: ui::confirm_delete("chat"),
    }
    .render()?)
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    let frame = frame_of(request, current, None)?;
    framed(request, current, frame)
}

pub fn show_chat(request: &mut Request, current: &Current) -> Result<Response> {
    let found = request
        .app
        .db
        .read(|db| address_chat(request, db, current))?;
    let Some(found) = found else {
        return missing(request, current);
    };
    request
        .app
        .db
        .write(|db| chat::view(db, current.user.id, Some(found.id)))?;
    let frame = frame_of(request, current, Some(&found))?;
    framed(request, current, frame)
}

/// Why a question cannot be asked.
fn refusal(app: &App, current: &Current, question: &str) -> Option<Response> {
    let (status, text) = if app.ai.is_none() || !current.user.ai_enabled {
        (StatusCode::FORBIDDEN, "The assistant is not enabled.")
    } else if question.trim().is_empty() {
        (StatusCode::UNPROCESSABLE_ENTITY, "The message is empty.")
    } else {
        return None;
    };
    Some((status, text).into_response())
}

/// Adds the job that answers this question.
pub fn ask(app: &App, user: Id, question: &Message, answer: Option<Id>) -> Result<()> {
    let key = format!("{} {}", job::CHAT, question.id);
    let payload = json!({
        "message": question.id.to_string(),
        "user": user.to_string(),
        "answer": answer.map(|id| id.to_string()),
    });
    app.later(job::CHAT, None, Some(&key), &payload)
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let app = request.app.clone();
    let question = request.text("chat[content]").to_owned();
    if let Some(refusal) = refusal(&app, current, &question) {
        return Ok(refusal);
    }
    let model = app.ai.as_ref().map_or("", |ai| ai.model());
    let message = app.db.write(|db| {
        let id = chat::create(db, current.user.id, &chat::title_of(&question))?;
        chat::view(db, current.user.id, Some(id))?;
        chat::add(db, id, false, &question, model)
    })?;
    ask(&app, current.user.id, &message, None)?;
    redirect(&format!("/chats/{}", message.chat_id))
}

/// Another question in a chat.
pub fn say(request: &mut Request, current: &Current) -> Result<Response> {
    let app = request.app.clone();
    let question = request.text("message[content]").to_owned();
    if let Some(refusal) = refusal(&app, current, &question) {
        return Ok(refusal);
    }
    let model = app.ai.as_ref().map_or("", |ai| ai.model());
    let message = app.db.write(|db| {
        let Some(found) = address_chat(request, db, current)? else {
            return Ok(None);
        };
        chat::set_error(db, found.id, None)?;
        chat::add(db, found.id, false, &question, model).map(Some)
    })?;
    let Some(message) = message else {
        return missing(request, current);
    };
    ask(&app, current.user.id, &message, None)?;
    redirect(&format!("/chats/{}", message.chat_id))
}

/// Asks the last question again, if it has no answer.
pub fn retry(request: &mut Request, current: &Current) -> Result<Response> {
    let app = request.app.clone();
    let found = app.db.write(|db| {
        let Some(found) = address_chat(request, db, current)? else {
            return Ok(None);
        };
        chat::set_error(db, found.id, None)?;
        let last = chat::messages(db, found.id)?.pop();
        Ok(Some((found.id, last.filter(|message| !message.is_answer))))
    })?;
    let Some((id, question)) = found else {
        return missing(request, current);
    };
    if let Some(question) = question {
        if let Some(refusal) = refusal(&app, current, &question.content) {
            return Ok(refusal);
        }
        ask(&app, current.user.id, &question, None)?;
    }
    redirect(&format!("/chats/{id}"))
}

pub fn edit(request: &mut Request, current: &Current) -> Result<Response> {
    let found = request
        .app
        .db
        .read(|db| address_chat(request, db, current))?;
    let Some(found) = found else {
        return missing(request, current);
    };
    show(&Title {
        id: found.id,
        title: &found.title,
        is_edited: true,
    })
}

pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    let title = request.text("chat[title]").trim().to_owned();
    let found = request.app.db.write(|db| {
        let Some(mut found) = address_chat(request, db, current)? else {
            return Ok(None);
        };
        if !title.is_empty() {
            chat::rename(db, found.id, &title)?;
            found.title.clone_from(&title);
        }
        Ok(Some(found))
    })?;
    let Some(found) = found else {
        return missing(request, current);
    };
    if request.wants_stream() {
        let content = Title {
            id: found.id,
            title: &found.title,
            is_edited: false,
        }
        .render()?;
        return Ok(ui::stream(&format!(
            r#"<turbo-stream action="replace" target="title_chat_{}"><template>{content}</template></turbo-stream>"#,
            found.id
        )));
    }
    request.notice("Chat updated");
    redirect(&format!("/chats/{}", found.id))
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    let is_deleted = request.app.db.write(|db| {
        let Some(found) = address_chat(request, db, current)? else {
            return Ok(false);
        };
        chat::delete(db, found.id)?;
        Ok(true)
    })?;
    if !is_deleted {
        return missing(request, current);
    }
    request.notice("Chat was successfully deleted");
    redirect("/chats")
}
