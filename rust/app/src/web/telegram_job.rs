//! The Telegram bot: the assistant of the chat, which can also add, change and delete transactions here.
//!
//! It has a thread of its own, so nothing else waits for Telegram, and nothing else notices when it fails. What a message
//! does, that it was handled, and the answer are saved together. The answer is sent afterwards, again if needed.
//!
//! A new transaction is saved at once. A change or a deletion waits for a button. The model only asks for these. What
//! people read about them comes from the database, and what the model says about them is left out.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use rusqlite::Connection;
use serde_json::{Value, json};

use super::App;
use super::chat_job::{Listener, converse};
use super::chats;
use super::transactions::is_still_used;
use crate::ai::{Ai, Call};
use crate::config::Telegram;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::model::chat::{self, Message};
use crate::model::claims;
use crate::model::family::Family;
use crate::model::period;
use crate::model::telegram::{self as memory, Key, Kind};
use crate::model::telegram_tools::{self as tools, MAX_REPLY, Said};
use crate::model::user::User;
use crate::money::Amount;
use crate::telegram::{self, Failure};

/// How long a question for new messages stays open, in seconds, and how long when an answer still has to be sent.
const WAIT: u32 = 50;
const SHORT_WAIT: u32 = 5;
/// Between questions that were answered at once.
const BREATH: Duration = Duration::from_millis(200);
const LONGEST_PAUSE: u64 = 300;
/// How long the AI may take for each part of an answer, and for all of it. Somebody is waiting.
const PART_AT_MOST: Duration = Duration::from_secs(60);
const AI_AT_MOST: Duration = Duration::from_secs(180);
const MAX_MESSAGE: usize = 1000;
/// Letters of earlier messages that are sent with a question. There are also at most 20 messages.
const MAX_HISTORY: usize = 12_000;
/// Transactions that one message can add, change or delete.
const MAX_ACTIONS: usize = 5;

const HELP: &str = "Write to me like to a person:\n\
    • lunch 25k\n\
    • got 2.500.000 salary on my bank account yesterday\n\
    • how much did I spend on food this month?\n\
    • change today's lunch to 30k\n\
    • delete the coffee from yesterday\n\n\
    New transactions are saved at once, with a button to undo them. Without an account I use Cash, and without a day \
    today. I change or delete something only after you press Confirm. Editing a message changes nothing.\n\n\
    /today shows the transactions of today\n\
    /balance shows your accounts\n\
    /new starts a new conversation\n\
    /help shows this";
const BROKEN: &str = "Something went wrong with this message. Please try again.";
const NOTHING_DONE: &str = "Nothing was saved, changed or deleted.";
const AI_FAILS: &str = "The AI service does not work at the moment. Nothing was saved, changed or deleted. Please try again later.";
const REST_FAILS: &str =
    "The AI service stopped after this, so I could not answer the rest of your message.";
/// For the model, when it says that it did something, and it did not.
const NOT_TRUE: &str = "[From the app, not from the person] Nothing was saved, changed or deleted, because you called no \
    function that does it, or it returned an error. If the person wants it, call the function now. Otherwise answer again \
    without saying that something was done.";

/// What stopped a round, and how long to wait if Telegram said so.
struct Problem {
    error: Error,
    pause: Option<Duration>,
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        Self { error, pause: None }
    }
}

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        Self {
            error: failure.to_string().into(),
            pause: failure.pause,
        }
    }
}

/// One message that the assistant answers.
struct Turn<'a> {
    app: &'a App,
    key: Key,
    /// Where to go on reading after it.
    next: i64,
    owner: &'a User,
    family: &'a Family,
    said: Said<'a>,
    model: String,
    /// What the model wrote since it called something.
    written: String,
    until: Instant,
    /// The answer in the app's chat, once something was done.
    answer: Option<Id>,
    /// The amounts that were added.
    known: Vec<Amount>,
    actions: usize,
}

impl Listener for Turn<'_> {
    fn at_most(&self) -> Duration {
        let left = self.until.saturating_duration_since(Instant::now());
        // Zero would mean no limit.
        left.clamp(Duration::from_secs(1), PART_AT_MOST)
    }

    fn write(&mut self, text: &str) -> Result<()> {
        self.written.push_str(text);
        Ok(())
    }

    /// Nobody sees it before it is complete.
    fn is_untouched(&self) -> bool {
        true
    }

    fn use_model(&mut self, model: &str) {
        self.written.clear();
        model.clone_into(&mut self.model);
    }

    fn look_up(&mut self) {
        self.written.clear();
    }

    /// The model learns why something cannot be done, so that it can ask the person.
    fn call(&mut self, call: &Call) -> Result<Value> {
        let done = if tools::is_action(&call.name) {
            self.act(call)
        } else {
            let look_up = |db: &_| tools::look_up(db, self.family, &call.name, &call.arguments);
            self.app.db.read(look_up)
        };
        match done {
            Err(Error::Message(why)) => Ok(json!({ "error": why })),
            done => done,
        }
    }
}

impl Turn<'_> {
    /// Saves what the model wants together with the message, so that neither is there without the other.
    fn act(&mut self, call: &Call) -> Result<Value> {
        if self.actions == MAX_ACTIONS {
            return Err("One message can do no more than this. Tell the person".into());
        }
        let mut known = self.known.clone();
        let (action, answer) = self.app.db.write(|db| {
            let said = &self.said;
            let action = tools::act(
                db,
                self.family,
                said,
                &mut known,
                &call.name,
                &call.arguments,
            )?;
            let answer = self.record(db, &action.text)?;
            memory::keep(db, self.key, answer, &action)?;
            Ok((action, answer))
        })?;
        self.answer = Some(answer);
        self.known = known;
        self.actions += 1;
        let is_saved = action.kind == Kind::Create;
        if is_saved {
            self.app.live.changed(self.family.id);
        }
        Ok(json!({
            "status": if is_saved { "saved" } else { "waiting for the person to press Confirm" },
            "transaction_id": action.entry.to_string(),
            "shown_to_the_person": action.text,
        }))
    }

    /// Adds a text to the answer in the app's chat. The first time, this also keeps the question, and that the message was
    /// handled.
    fn record(&self, db: &Connection, text: &str) -> Result<Id> {
        if let Some(answer) = self.answer {
            chat::append(db, answer, text)?;
            return Ok(answer);
        }
        let Key { bot, chat, .. } = self.key;
        memory::record(db, self.key, None)?;
        memory::set_next_update(db, bot, self.next)?;
        let conversation = match conversation(db, self.key, self.owner)? {
            Some(id) => id,
            None => {
                let id = chat::create(db, self.owner.id, &chat::title_of(self.said.text))?;
                memory::set_conversation(db, bot, chat, Some(id))?;
                id
            }
        };
        // An error there is about an earlier question.
        chat::set_error(db, conversation, None)?;
        chat::add(db, conversation, false, self.said.text, &self.model)?;
        let answer = chat::add(db, conversation, true, text, &self.model)?;
        chat::write(db, answer.id, text, true)?;
        Ok(answer.id)
    }

    /// Asks the model. Returns what it called.
    fn ask(&mut self, ai: &Ai) -> Result<Vec<(Call, Value)>> {
        let (history, offered) = self.app.db.read(|db| {
            let history = match conversation(db, self.key, self.owner)? {
                Some(id) => chat::latest(db, id)?,
                None => Vec::new(),
            };
            Ok((history, tools::tools(db, self.family)?))
        })?;
        let instructions = tools::instructions(self.family, self.said.on);
        let mut messages = vec![json!({ "role": "system", "content": instructions })];
        messages.extend(shortened(history));
        messages.push(json!({ "role": "user", "content": self.said.text }));
        let mut calls = converse(ai, &mut messages, &offered, self)?;
        if self.actions == 0 && claims::without(&self.written).1 {
            let claim = std::mem::take(&mut self.written);
            messages.push(json!({ "role": "assistant", "content": claim }));
            messages.push(json!({ "role": "user", "content": NOT_TRUE }));
            calls.extend(converse(ai, &mut messages, &offered, self)?);
        }
        Ok(calls)
    }

    /// What of the model's words can be passed on. Nothing if there is only what the app says itself.
    fn words(&self, calls: &[(Call, Value)]) -> Option<String> {
        let (text, has_claim) = claims::without(&self.written.replace("**", ""));
        let text = shorten(&text);
        if self.actions > 0 {
            let is_only_ok = text.trim_end_matches(['.', '!']).eq_ignore_ascii_case("ok");
            return Some(text).filter(|text| !text.is_empty() && !is_only_ok);
        }
        let is_only_reading = !calls.is_empty()
            && calls.iter().all(|(call, result)| {
                !tools::is_action(&call.name) && result.get("error").is_none()
            });
        Some(match text.as_str() {
            "" => format!("{NOTHING_DONE} Please say it in another way, such as: lunch 25k"),
            _ if is_only_reading && !has_claim => text,
            _ => format!("{text}\n\n{NOTHING_DONE}"),
        })
    }

    /// Answers the message, and saves the answer.
    fn run(mut self, ai: &Ai) -> Result<()> {
        // Without the database, which others need while the AI thinks.
        let (calls, words) = match self.ask(ai) {
            Ok(calls) => {
                let words = self.words(&calls);
                (calls, words)
            }
            Err(error) => {
                eprintln!("Telegram: {error}");
                if self.answer.is_none() {
                    // Not a part of the conversation.
                    return self.app.db.write(|db| {
                        memory::record(db, self.key, Some(AI_FAILS))?;
                        memory::set_next_update(db, self.key.bot, self.next)
                    });
                }
                (Vec::new(), Some(REST_FAILS.to_owned()))
            }
        };
        let answer = self.app.db.write(|db| {
            let mut answer = self.answer;
            if let Some(words) = &words {
                answer = Some(self.record(db, words)?);
                memory::set_reply(db, self.key, Some(words))?;
            }
            for (call, result) in &calls {
                if let Some(answer) = answer {
                    chat::save_call(db, answer, call, result)?;
                }
            }
            Ok(answer)
        })?;
        let shown = self.app.db.read(|db| match answer {
            Some(answer) => chat::with_question(db, answer),
            None => Ok(Vec::new()),
        })?;
        for message in &shown {
            show(self.app, self.owner.id, message);
        }
        Ok(())
    }
}

/// The conversation that goes on, unless somebody deleted it.
fn conversation(db: &Connection, key: Key, owner: &User) -> Result<Option<Id>> {
    let Some(id) = memory::conversation(db, key.bot, key.chat)? else {
        return Ok(None);
    };
    Ok(chat::find(db, owner.id, id)?.map(|chat| chat.id))
}

/// Without the oldest questions and answers if it is too long.
fn shortened(history: Vec<Value>) -> Vec<Value> {
    let length = |message: &Value| {
        let text = message.get("content").and_then(Value::as_str);
        text.map_or(0, |text| text.chars().count())
    };
    let mut left = history.iter().map(length).sum::<usize>();
    let mut drop = 0;
    for pair in history.chunks(2) {
        if left <= MAX_HISTORY {
            break;
        }
        left -= pair.iter().map(length).sum::<usize>();
        drop += pair.len();
    }
    history.into_iter().skip(drop).collect()
}

fn shorten(text: &str) -> String {
    if text.chars().count() <= MAX_REPLY {
        return text.to_owned();
    }
    let start: String = text.chars().take(MAX_REPLY).collect();
    format!("{start}…\n\nThe answer was longer, but Telegram does not take more.")
}

/// Shows a message on the open pages.
fn show(app: &App, owner: Id, message: &Message) {
    app.live.send(owner, &chats::stop_thinking(message.chat_id));
    app.live
        .send(owner, &chats::show_message(&app.assets, message));
}

fn owner(db: &Connection) -> Result<Option<(User, Family)>> {
    let Some(owner) = User::owner(db)? else {
        return Ok(None);
    };
    let family = Family::find(db, owner.family_id)?;
    Ok(Some((owner, family)))
}

struct Bot<'a> {
    app: &'a App,
    settings: &'a Telegram,
}

/// Starts the bot if it is set up. The app runs without it if that fails.
pub fn start(app: &Arc<App>) {
    match &app.config.telegram {
        Ok(None) => return,
        Ok(Some(_)) => {}
        Err(error) => {
            eprintln!("Telegram: the bot is off, because {error}");
            return;
        }
    }
    let app = app.clone();
    let started = std::thread::Builder::new()
        .name("telegram".into())
        .spawn(move || {
            if let Ok(Some(settings)) = &app.config.telegram {
                run(&Bot {
                    app: &app,
                    settings,
                });
            }
        });
    if let Err(error) = started {
        eprintln!("Telegram: the bot is off, because {error}");
    }
}

fn run(bot: &Bot<'_>) {
    let mut failures = 0;
    let mut said = String::new();
    loop {
        let round = catch_unwind(AssertUnwindSafe(|| bot.round()))
            .unwrap_or_else(|_| Err(Error::from("the bot crashed").into()));
        let Err(Problem { error, pause }) = round else {
            failures = 0;
            said.clear();
            continue;
        };
        // Once, not every few minutes while Telegram is down.
        let text = error.to_string();
        if text != said {
            eprintln!("Telegram: {text}");
            said = text;
        }
        let usual = Duration::from_secs((1 << failures).min(LONGEST_PAUSE));
        failures = (failures + 1).min(10);
        std::thread::sleep(pause.unwrap_or(usual));
    }
}

impl Bot<'_> {
    /// Sends what is waiting, asks for new messages, and handles them.
    fn round(&self) -> Result<(), Problem> {
        let bot = self.settings.bot;
        let wait = if self.send_waiting()? {
            WAIT
        } else {
            SHORT_WAIT
        };
        let from = self.app.db.read(|db| memory::next_update(db, bot))?;
        let asked = Instant::now();
        let updates = telegram::updates(self.settings, from, wait)?;
        if updates.is_empty() && asked.elapsed() < BREATH {
            std::thread::sleep(BREATH);
        }
        let mut last = None;
        for update in &updates {
            let Some(number) = update.get("update_id").and_then(Value::as_i64) else {
                continue;
            };
            let next = number.saturating_add(1);
            if let Some(message) = update.get("message") {
                self.message(message, next)?;
            } else if let Some(press) = update.get("callback_query") {
                self.press(press, next)?;
            }
            last = Some(next);
        }
        // Also past what was ignored. Usually this is saved already.
        if let Some(next) = last
            && self.app.db.read(|db| memory::next_update(db, bot))? != Some(next)
        {
            self.app
                .db
                .write(|db| memory::set_next_update(db, bot, next))?;
        }
        Ok(())
    }

    /// The private chat with somebody who may write to the bot. `from` is who did something in `chat`.
    fn allowed(&self, from: Option<&Value>, chat: Option<&Value>) -> Option<i64> {
        let from = from?.get("id")?.as_i64()?;
        let is_private = chat?.get("type")?.as_str()? == "private";
        let is_theirs = chat?.get("id")?.as_i64()? == from;
        (is_private && is_theirs && self.settings.allowed.contains(&from)).then_some(from)
    }

    fn message(&self, message: &Value, next: i64) -> Result<(), Problem> {
        let number = message.get("message_id").and_then(Value::as_i64);
        let (Some(chat), Some(number)) = (
            self.allowed(message.get("from"), message.get("chat")),
            number,
        ) else {
            return Ok(());
        };
        let db = &self.app.db;
        let key = Key {
            bot: self.settings.bot,
            chat,
            message: number,
        };
        if db.read(|db| memory::is_handled(db, key))? {
            return Ok(());
        }
        let text = message.get("text").and_then(Value::as_str).unwrap_or("");
        let sent = message.get("date").and_then(Value::as_i64).unwrap_or(0);
        let done = catch_unwind(AssertUnwindSafe(|| {
            self.handle(key, next, text.trim(), sent)
        }))
        .unwrap_or_else(|_| Err("handling a message crashed".into()));
        if let Err(error) = done {
            eprintln!("Telegram: a message was not handled: {error}");
            // If not even this can be saved, the message comes again.
            db.write(|db| {
                if memory::is_handled(db, key)? {
                    // Something was done, and its own message says what.
                    memory::set_reply(db, key, Some(REST_FAILS))?;
                } else {
                    memory::record(db, key, Some(BROKEN))?;
                }
                memory::set_next_update(db, key.bot, next)
            })?;
        }
        self.send_waiting()?;
        Ok(())
    }

    /// Does what a message wants, and saves the answer.
    fn handle(&self, key: Key, next: i64, text: &str, sent: i64) -> Result<()> {
        let app = self.app;
        let reply = |text: &str| {
            app.db.write(|db| {
                memory::record(db, key, Some(text))?;
                memory::set_next_update(db, key.bot, next)
            })
        };
        if text.is_empty() {
            return reply("I can only read text. /help shows what I can do.");
        }
        // The bot belongs to whoever runs the app.
        let Some((owner, family)) = app.db.read(owner)? else {
            return reply("Nobody has signed up in the app yet.");
        };
        if let Some(command) = text.strip_prefix('/') {
            // In some places Telegram adds the name of the bot: /balance@my_bot.
            let command = command.split([' ', '@', '\n']).next().unwrap_or("");
            return match command.to_ascii_lowercase().as_str() {
                "balance" => reply(&app.db.read(|db| tools::balances(db, &family))?),
                "today" => reply(&app.db.read(|db| tools::day(db, &family))?),
                "new" => app.db.write(|db| {
                    memory::set_conversation(db, key.bot, key.chat, None)?;
                    memory::record(
                        db,
                        key,
                        Some("This is a new conversation. What is it about?"),
                    )?;
                    memory::set_next_update(db, key.bot, next)
                }),
                _ => reply(HELP),
            };
        }
        if text.chars().count() > MAX_MESSAGE {
            return reply("That is too long, so I did not read it. Please say it in fewer words.");
        }
        let Some(ai) = &app.ai else {
            return reply(
                "No AI service is set up, so I cannot read this. /today and /balance work.",
            );
        };
        let today = family.today();
        let on = Timestamp::from_second(sent)
            .ok()
            .filter(|sent| *sent > Timestamp::UNIX_EPOCH)
            .map_or(today, |sent| {
                period::day_of(sent, family.timezone.as_deref()).min(today)
            });
        Turn {
            app,
            key,
            next,
            owner: &owner,
            family: &family,
            said: Said { text, on },
            model: ai.model().to_owned(),
            written: String::new(),
            until: Instant::now() + AI_AT_MOST,
            answer: None,
            known: Vec::new(),
            actions: 0,
        }
        .run(ai)
    }

    /// Sends what is not sent yet: first what was done, then the answers. Returns whether all of it is sent.
    fn send_waiting(&self) -> Result<bool, Problem> {
        let db = &self.app.db;
        let bot = self.settings.bot;
        let mut is_done = true;
        for (key, kept) in db.read(|db| memory::unsent(db, bot))? {
            let id = kept.id;
            let buttons = match kept.action.kind {
                Kind::Create => json!([button("Undo", "revert", id)]),
                Kind::Update | Kind::Delete => {
                    json!([
                        button("Confirm", "confirm", id),
                        button("Cancel", "cancel", id)
                    ])
                }
            };
            if self.send(key, &kept.action.text, Some(&buttons))? {
                db.write(|db| memory::sent(db, id))?;
            } else {
                is_done = false;
            }
        }
        let answers = db.read(|db| memory::waiting(db, bot))?;
        // After as many as this there can be more.
        is_done &= answers.len() < memory::AT_ONCE;
        for waiting in answers {
            let key = waiting.key;
            let undo = json!([button("Undo", "undo", key.message)]);
            let buttons = waiting.has_entry.then_some(&undo);
            if self.send(key, &waiting.reply, buttons)? {
                db.write(|db| memory::answered(db, key))?;
            } else {
                is_done = false;
            }
        }
        Ok(is_done)
    }

    /// Returns whether it was sent, or never will be.
    fn send(&self, key: Key, text: &str, buttons: Option<&Value>) -> Result<bool, Problem> {
        let mut body = json!({
            "chat_id": key.chat,
            "text": text,
        });
        // What nobody asked for answers no message.
        if let (1.., Some(object)) = (key.message, body.as_object_mut()) {
            let to = json!({ "message_id": key.message, "allow_sending_without_reply": true });
            object.insert("reply_parameters".into(), to);
        }
        if let (Some(buttons), Some(object)) = (buttons, body.as_object_mut()) {
            let keyboard = json!({ "inline_keyboard": [buttons] });
            object.insert("reply_markup".into(), keyboard);
        }
        match telegram::call(self.settings, "sendMessage", &body) {
            Ok(()) => Ok(true),
            Err(failure) if failure.is_final() => {
                eprintln!("Telegram: an answer cannot be sent: {failure}");
                Ok(true)
            }
            // Telegram asked to wait, so the others wait as well.
            Err(failure) if failure.pause.is_some() => Err(failure.into()),
            Err(failure) => {
                eprintln!("Telegram: an answer is sent again later: {failure}");
                Ok(false)
            }
        }
    }

    /// Somebody pressed a button.
    fn press(&self, press: &Value, next: i64) -> Result<(), Problem> {
        let shown = press.get("message");
        let chat = shown.and_then(|message| message.get("chat"));
        let Some(chat) = self.allowed(press.get("from"), chat) else {
            return Ok(());
        };
        let data = press.get("data").and_then(Value::as_str).unwrap_or("");
        let Some((verb, number)) = data.split_once(' ') else {
            return Ok(());
        };
        let Ok(number) = number.parse::<i64>() else {
            return Ok(());
        };
        let (app, bot) = (self.app, self.settings.bot);
        let done = app.db.write(|db| {
            let pressed = pressed(db, bot, chat, verb, number)?;
            memory::set_next_update(db, bot, next)?;
            Ok(pressed)
        });
        let pressed = match done {
            Ok(Some(pressed)) => pressed,
            Ok(None) => return Ok(()),
            Err(error) => {
                eprintln!("Telegram: a button failed: {error}");
                app.db.write(|db| memory::set_next_update(db, bot, next))?;
                let notice = if is_still_used(&error) {
                    "Other data still uses it. Nothing was changed"
                } else {
                    "Something went wrong. Nothing was changed"
                };
                self.answer_press(press, notice);
                return Ok(());
            }
        };
        if let Some(family) = pressed.changed {
            app.live.changed(family);
        }
        if let Some((owner, message)) = &pressed.message {
            show(app, *owner, message);
        }
        self.answer_press(press, pressed.notice);
        let mut body = json!({
            "chat_id": chat, "message_id": shown.and_then(|message| message.get("message_id"))
        });
        // Both take the buttons away. If that fails, pressing one again is harmless.
        let method = match (pressed.text, body.as_object_mut()) {
            (Some(text), Some(object)) => {
                object.insert("text".into(), text.into());
                "editMessageText"
            }
            _ => "editMessageReplyMarkup",
        };
        let _ = telegram::call(self.settings, method, &body);
        Ok(())
    }

    /// Ends the waiting sign on the button. Nothing depends on it.
    fn answer_press(&self, press: &Value, notice: &str) {
        let body = json!({ "callback_query_id": press.get("id"), "text": notice });
        let _ = telegram::call(self.settings, "answerCallbackQuery", &body);
    }
}

fn button(text: &str, verb: &str, id: i64) -> Value {
    json!({ "text": text, "callback_data": format!("{verb} {id}") })
}

/// What a button did.
struct Pressed {
    notice: &'static str,
    /// What the message with the button says from now on. None leaves it.
    text: Option<String>,
    /// The household whose data changed.
    changed: Option<Id>,
    /// The answer in the app's chat, which says it as well, and whose it is.
    message: Option<(Id, Message)>,
}

const GONE: &str = "It was already deleted";

/// None for a button that this bot does not have. Pressing one again changes nothing, and shows again what came of it.
fn pressed(
    db: &Connection,
    bot: i64,
    chat: i64,
    verb: &str,
    number: i64,
) -> Result<Option<Pressed>> {
    let Some((owner, family)) = owner(db)? else {
        return Ok(None);
    };
    let only = |notice, text| {
        Ok(Some(Pressed {
            notice,
            text,
            changed: None,
            message: None,
        }))
    };
    if verb == "undo" {
        let message = number;
        let entry = memory::entry_of(db, Key { bot, chat, message })?;
        let text = match entry {
            Some(entry) => tools::undo(db, &family, entry)?,
            None => None,
        };
        let is_done = text.is_some();
        return Ok(Some(Pressed {
            notice: if is_done { "Undone" } else { GONE },
            text,
            changed: is_done.then_some(family.id),
            message: None,
        }));
    }
    let Some(kept) = memory::find(db, bot, chat, number)? else {
        return only("I do not know this button anymore", None);
    };
    let is_new = kept.action.kind == Kind::Create;
    if !matches!(
        (verb, is_new),
        ("revert", true) | ("confirm" | "cancel", false)
    ) {
        return Ok(None);
    }
    if !kept.is_open {
        return only("This is done already", Some(kept.action.text));
    }
    let (notice, text, is_changed) = match verb {
        "revert" => match tools::undo(db, &family, kept.action.entry)? {
            Some(text) => ("Undone", text, true),
            None => (GONE, format!("{GONE}."), false),
        },
        "cancel" => ("Cancelled", "Cancelled. Nothing was changed.".into(), false),
        _ => match tools::confirm(db, &family, &kept)? {
            Ok(text) => ("Done", text, true),
            Err(text) => ("Nothing was changed", text, false),
        },
    };
    memory::close(db, kept.id, &text)?;
    // So that the assistant knows it in the next question.
    let message = chat::append(db, kept.answer, &text)?;
    Ok(Some(Pressed {
        notice,
        text: Some(text),
        changed: is_changed.then_some(family.id),
        message: message.map(|message| (owner.id, message)),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_history_loses_its_oldest_part() {
        let message = |letter: &str, length| json!({ "content": letter.repeat(length) });
        let history = vec![
            message("a", 5_000),
            message("b", 5_000),
            message("c", 5_000),
            message("d", 5_000),
        ];
        assert_eq!(shortened(history.clone()), history[2..]);
        assert_eq!(shortened(history[2..].to_vec()), history[2..]);
        assert!(shortened(vec![message("a", 1), message("b", 20_000)]).is_empty());
    }
}
