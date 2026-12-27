//! Answers a question in a chat. The model can look things up in the data of the household before it answers, and the
//! open pages see the answer while it is written.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::App;
use super::chats;
use crate::ai::{Ai, Call};
use crate::error::Result;
use crate::id::Id;
use crate::model::assistant;
use crate::model::chat::{self, Message};
use crate::model::family::Family;
use crate::model::job::Job;
use crate::model::user::User;

/// How often the model may look things up before it has to answer with what it has.
const ROUNDS: usize = 5;
/// The open pages and the database get the growing answer this often.
const PAUSE: Duration = Duration::from_millis(100);
const SAVE_PAUSE: Duration = Duration::from_millis(500);

/// The answer while it is written.
struct Answer<'a> {
    app: &'a App,
    family: &'a Family,
    user: Id,
    question: &'a Message,
    /// The one that writes the answer.
    model: String,
    message: Option<Message>,
    text: String,
    sent: Instant,
    saved: Instant,
}

impl Answer<'_> {
    fn add(&mut self, text: &str) -> Result<()> {
        self.text.push_str(text);
        let chat = self.question.chat_id;
        if self.message.is_none() {
            let app = self.app;
            let message = app
                .db
                .write(|db| chat::add(db, chat, true, &self.text, &self.model))?;
            app.live.send(self.user, &chats::stop_thinking(chat));
            app.live
                .send(self.user, &chats::show_message(&app.assets, &message));
            self.message = Some(message);
            (self.sent, self.saved) = (Instant::now(), Instant::now());
            return Ok(());
        }
        if self.sent.elapsed() < PAUSE {
            return Ok(());
        }
        self.send(self.saved.elapsed() >= SAVE_PAUSE, false)
    }

    /// Shows the text as far as it is, and saves it if wanted.
    fn send(&mut self, save: bool, is_complete: bool) -> Result<()> {
        let Some(message) = &mut self.message else {
            return Ok(());
        };
        message.content.clone_from(&self.text);
        if save {
            let id = message.id;
            self.app
                .db
                .write(|db| chat::write(db, id, &self.text, is_complete))?;
            self.saved = Instant::now();
        }
        self.app
            .live
            .send(self.user, &chats::show_message(&self.app.assets, message));
        self.sent = Instant::now();
        Ok(())
    }
}

pub fn run(app: &App, next: &Job) -> Result<()> {
    let question = next.id_of("message")?;
    let Some(question) = app.db.read(|db| chat::find_message(db, question))? else {
        // The chat was deleted in the meantime.
        return Ok(());
    };
    let user = next.id_of("user")?;
    let chat = question.chat_id;
    let Some(person) = app.db.read(|db| User::find(db, user))? else {
        return Ok(());
    };
    // What was left of an earlier try.
    for id in app.db.write(|db| chat::drop_unfinished(db, chat))? {
        app.live.send(user, &chats::remove_message(chat, id));
    }
    let family = app.db.read(|db| Family::find(db, person.family_id))?;
    let mut answer = Answer {
        app,
        family: &family,
        user,
        question: &question,
        model: question.model.clone(),
        message: None,
        text: String::new(),
        sent: Instant::now(),
        saved: Instant::now(),
    };
    let done = match &app.ai {
        Some(ai) if person.ai_enabled => respond(ai, &family, &mut answer),
        _ => Err("the assistant is not set up".into()),
    };
    if let Err(error) = done {
        eprintln!("chat: {error}");
        for id in app.db.write(|db| chat::drop_unfinished(db, chat))? {
            app.live.send(user, &chats::remove_message(chat, id));
        }
        // Not tried again by itself. The person can, with the button.
        let is_there = app
            .db
            .read(|db| Ok(chat::find(db, user, chat)?.is_some()))?;
        if is_there {
            app.db
                .write(|db| chat::set_error(db, chat, Some(&error.to_string())))?;
            app.live.send(user, &chats::stop_thinking(chat));
            app.live.send(user, &chats::show_error(chat)?);
        }
    }
    Ok(())
}

impl Listener for Answer<'_> {
    fn at_most(&self) -> Duration {
        // A long answer of a slow model can take minutes.
        Duration::from_secs(10 * 60)
    }

    fn write(&mut self, text: &str) -> Result<()> {
        self.add(text)
    }

    fn is_untouched(&self) -> bool {
        self.text.is_empty()
    }

    fn use_model(&mut self, model: &str) {
        model.clone_into(&mut self.model);
    }

    fn look_up(&mut self) {
        if self.message.is_none() {
            let chat = self.question.chat_id;
            let thinking = chats::thinking(&self.app.assets, chat, "Analyzing your data...");
            self.app.live.send(self.user, &thinking);
        }
    }

    fn call(&mut self, call: &Call) -> Result<Value> {
        let family = self.family;
        self.app
            .db
            .read(|db| assistant::call(db, family, family.today(), &call.name, &call.arguments))
    }
}

fn respond(ai: &Ai, family: &Family, answer: &mut Answer<'_>) -> Result<()> {
    let app = answer.app;
    let question = answer.question;
    let (history, tools) = app
        .db
        .read(|db| Ok((chat::history(db, question)?, assistant::tools(db, family)?)))?;
    let mut messages =
        vec![json!({ "role": "system", "content": assistant::instructions(family) })];
    messages.extend(history);
    messages.push(json!({ "role": "user", "content": question.content }));

    let looked_up = converse(ai, &mut messages, &tools, answer)?;
    let Some(message) = answer.message.as_ref().map(|message| message.id) else {
        return Err("the AI service gave no answer".into());
    };
    answer.send(true, true)?;
    app.db.write(|db| {
        for (call, result) in &looked_up {
            chat::save_call(db, message, call, result)?;
        }
        Ok(())
    })
}

/// Who gets the answer of the model: the chat of the web pages, or the Telegram bot.
pub trait Listener {
    /// How long the model may take for the next part.
    fn at_most(&self) -> Duration;
    /// More text of the answer.
    fn write(&mut self, text: &str) -> Result<()>;
    /// Whether nobody saw a part of the answer yet, so that another model can start it again.
    fn is_untouched(&self) -> bool;
    /// Another model starts the answer again.
    fn use_model(&mut self, model: &str);
    /// The model wants to call functions before it goes on.
    fn look_up(&mut self);
    fn call(&mut self, call: &Call) -> Result<Value>;
}

/// Asks the model, and runs the functions that it wants, until it has answered. Returns what it called, with the results.
/// These are added to `messages`, but not the text of the answer.
pub fn converse(
    ai: &Ai,
    messages: &mut Vec<Value>,
    tools: &[Value],
    listener: &mut dyn Listener,
) -> Result<Vec<(Call, Value)>> {
    let mut model = ai.chat_model();
    let mut looked_up: Vec<(Call, Value)> = Vec::new();
    let mut rounds = 0;
    let mut is_last = false;
    loop {
        let offered: &[Value] = if is_last { &[] } else { tools };
        // Another model only starts from the beginning: once something was shown or looked up, it would be there twice.
        let can_restart = looked_up.is_empty();
        let other = ai
            .fallback_for(model)
            .filter(|_| can_restart && listener.is_untouched());
        let at_most = listener.at_most();
        let reply = ai.chat(
            model,
            messages,
            offered,
            at_most,
            other.is_some(),
            &mut |text| listener.write(text),
        );
        let reply = match (reply, other) {
            (Err(failure), Some(other))
                if failure.is_worth_another_try && listener.is_untouched() =>
            {
                eprintln!("chat: asking the fallback model, because {}", failure.error);
                // For the rest of this answer, so that a lookup does not go back to the model that failed.
                model = other;
                listener.use_model(other.name);
                continue;
            }
            (reply, _) => reply?,
        };
        if reply.calls.is_empty() || is_last {
            return Ok(looked_up);
        }
        listener.look_up();
        messages.push(reply.message());
        // Some models ask for the same thing twice at once. It is looked up once, and every call gets an answer.
        let mut known: HashMap<(&str, &str), Value> = HashMap::new();
        for call in &reply.calls {
            let key = (call.name.as_str(), call.arguments.as_str());
            let result = match known.get(&key) {
                Some(result) => result.clone(),
                None => listener.call(call)?,
            };
            known.insert(key, result.clone());
            messages.push(
                json!({ "role": "tool", "tool_call_id": call.id, "content": result.to_string() }),
            );
            looked_up.push((call.clone(), result));
        }
        if rounds < ROUNDS {
            rounds += 1;
        } else {
            // One answer without functions, so that it cannot ask again.
            is_last = true;
        }
    }
}
