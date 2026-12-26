//! The Telegram bot: takes expenses in plain English, shows balances, and undoes what it added.
//!
//! It has a thread of its own, so nothing else waits for Telegram, and nothing else notices when it fails. What a message
//! adds, that it was handled, and the answer are saved together. The answer is sent afterwards, again if needed.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use rusqlite::Connection;
use serde_json::{Value, json};

use super::App;
use super::transactions::is_still_used;
use crate::ai;
use crate::config::Telegram;
use crate::error::{Error, Result};
use crate::model::balance_sheet::BalanceSheet;
use crate::model::entry::Entry;
use crate::model::expense::{self, Choices, Expense};
use crate::model::family::Family;
use crate::model::telegram::{self as memory, Key};
use crate::model::{period, transaction, user};
use crate::money::Currency;
use crate::telegram::{self, Failure};

/// How long a question for new messages stays open, in seconds, and how long when an answer still has to be sent.
const WAIT: u32 = 50;
const SHORT_WAIT: u32 = 5;
/// Between questions that were answered at once.
const BREATH: Duration = Duration::from_millis(200);
const LONGEST_PAUSE: u64 = 300;
/// How long each AI model may take. Somebody is waiting.
const AI_AT_MOST: Duration = Duration::from_secs(45);
/// Longer ones are not about one payment.
const MAX_MESSAGE: usize = 500;
/// Telegram takes 4,096.
const MAX_REPLY: usize = 3500;

const HELP: &str = "Tell me what you spent or received, one payment per message:\n\
    • lunch 25k\n\
    • spent 10000 cash on food yesterday\n\
    • got 2.500.000 salary on my bank account\n\n\
    Without an account I use Cash, and without a day I use today. Amounts are in the currency of the account. \
    Every answer has a button to undo it. Editing a message changes nothing.\n\n\
    /balance shows your accounts\n/help shows this";
const AGAIN: &str =
    "Nothing was saved. Send the whole message again with this in it, such as: lunch 25k cash";
const BROKEN: &str = "Something went wrong, so nothing was saved. Please try again.";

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

/// What to do about a message.
enum Outcome {
    Reply(String),
    Save(Box<(Family, Expense)>),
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
        let done = catch_unwind(AssertUnwindSafe(|| -> Result<_> {
            let outcome = self.outcome(text.trim(), sent)?;
            let family = match &outcome {
                Outcome::Save(new) => Some(new.0.id),
                Outcome::Reply(_) => None,
            };
            db.write(|db| {
                match &outcome {
                    Outcome::Reply(reply) => memory::record(db, key, None, reply)?,
                    Outcome::Save(new) => {
                        let (family, expense) = new.as_ref();
                        let entry = expense.save(db, family)?;
                        memory::record(db, key, Some(entry), &expense.summary())?;
                    }
                }
                memory::set_next_update(db, key.bot, next)
            })?;
            Ok(family)
        }))
        .unwrap_or_else(|_| Err("handling a message crashed".into()));
        match done {
            Ok(family) => {
                if let Some(family) = family {
                    self.app.live.changed(family);
                }
            }
            Err(error) => {
                eprintln!("Telegram: a message was not handled: {error}");
                // If not even this can be saved, the message comes again.
                db.write(|db| {
                    memory::record(db, key, None, BROKEN)?;
                    memory::set_next_update(db, key.bot, next)
                })?;
            }
        }
        self.send_waiting()?;
        Ok(())
    }

    fn outcome(&self, text: &str, sent: i64) -> Result<Outcome> {
        let reply = |text: &str| Ok(Outcome::Reply(text.to_owned()));
        if text.is_empty() {
            return reply("I can only read text. /help shows what I understand.");
        }
        let app = self.app;
        // The bot belongs to the household of whoever runs the app.
        let family = app.db.read(|db| match user::household_of_owner(db)? {
            Some(id) => Family::find(db, id).map(Some),
            None => Ok(None),
        })?;
        let Some(family) = family else {
            return reply("Nobody has signed up in the app yet.");
        };
        if let Some(command) = text.strip_prefix('/') {
            // In some places Telegram adds the name of the bot: /balance@my_bot.
            let command = command.split([' ', '@', '\n']).next().unwrap_or("");
            return if command.eq_ignore_ascii_case("balance") {
                Ok(Outcome::Reply(app.db.read(|db| balances(db, &family))?))
            } else {
                reply(HELP)
            };
        }
        if text.chars().count() > MAX_MESSAGE {
            return reply("That is too long. Send one payment per message, such as: lunch 25k");
        }
        let Some(ai) = &app.ai else {
            return reply("No AI service is set up, so I cannot read this. /balance works.");
        };
        let today = family.today();
        let sent = Timestamp::from_second(sent)
            .ok()
            .filter(|sent| *sent > Timestamp::UNIX_EPOCH)
            .map_or(today, |sent| {
                period::day_of(sent, family.timezone.as_deref()).min(today)
            });
        let choices = app.db.read(|db| Choices::load(db, family.id))?;
        let question = ai::Question {
            instructions: expense::INSTRUCTIONS,
            input: &choices.input(text, sent),
            name: "expense",
            schema: &choices.schema(),
            at_most: AI_AT_MOST,
        };
        // Without the database, which others need while the AI thinks.
        let reading = match ai.structured(&question, |answer| choices.read(answer)) {
            Ok(reading) => reading,
            Err(error) => {
                eprintln!("Telegram: {error}");
                return reply(
                    "The AI service does not work at the moment, so nothing was saved. Please try again later.",
                );
            }
        };
        Ok(
            match choices.check(reading, text, &family.locale, sent, today) {
                Ok(expense) => Outcome::Save(Box::new((family, expense))),
                Err(question) => Outcome::Reply(format!("{question}\n\n{AGAIN}")),
            },
        )
    }

    /// Sends the answers that are not sent yet. Returns whether all of them are done.
    fn send_waiting(&self) -> Result<bool, Problem> {
        let db = &self.app.db;
        let mut is_done = true;
        for waiting in db.read(|db| memory::waiting(db, self.settings.bot))? {
            let Key { chat, message, .. } = waiting.key;
            let mut body = json!({
                "chat_id": chat,
                "text": waiting.reply,
                "reply_parameters": { "message_id": message, "allow_sending_without_reply": true },
            });
            if waiting.has_entry
                && let Some(object) = body.as_object_mut()
            {
                let undo = json!({ "text": "Undo", "callback_data": format!("undo {message}") });
                object.insert(
                    "reply_markup".into(),
                    json!({ "inline_keyboard": [[undo]] }),
                );
            }
            match telegram::call(self.settings, "sendMessage", &body) {
                Ok(()) => {}
                Err(failure) if failure.is_final() => {
                    eprintln!("Telegram: an answer cannot be sent: {failure}");
                }
                // Telegram asked to wait, so the others wait as well.
                Err(failure) if failure.pause.is_some() => return Err(failure.into()),
                Err(failure) => {
                    eprintln!("Telegram: an answer is sent again later: {failure}");
                    is_done = false;
                    continue;
                }
            }
            db.write(|db| memory::answered(db, waiting.key))?;
        }
        Ok(is_done)
    }

    /// Somebody pressed a button. The only one is Undo.
    fn press(&self, press: &Value, next: i64) -> Result<(), Problem> {
        let shown = press.get("message");
        let chat = shown.and_then(|message| message.get("chat"));
        let Some(chat) = self.allowed(press.get("from"), chat) else {
            return Ok(());
        };
        let data = press.get("data").and_then(Value::as_str).unwrap_or("");
        let message = data
            .strip_prefix("undo ")
            .and_then(|number| number.parse().ok());
        let Some(message) = message else {
            return Ok(());
        };
        let key = Key {
            bot: self.settings.bot,
            chat,
            message,
        };
        let db = &self.app.db;
        let undone = db.write(|db| {
            let undone = undo(db, key)?;
            memory::set_next_update(db, key.bot, next)?;
            Ok(undone)
        });
        let (notice, text) = match undone {
            Ok(Some((family, name))) => {
                self.app.live.changed(family.id);
                ("Undone", Some(format!("Undone: {name} was deleted.")))
            }
            Ok(None) => ("It was already deleted", None),
            Err(error) => {
                eprintln!("Telegram: an undo failed: {error}");
                db.write(|db| memory::set_next_update(db, key.bot, next))?;
                let notice = if is_still_used(&error) {
                    "Other data still uses it. Nothing was deleted"
                } else {
                    "Something went wrong. Nothing was deleted"
                };
                self.answer_press(press, notice);
                return Ok(());
            }
        };
        self.answer_press(press, notice);
        let mut body = json!({
            "chat_id": chat, "message_id": shown.and_then(|message| message.get("message_id"))
        });
        // Both take the button away. If that fails, pressing it again is harmless.
        let method = match (text, body.as_object_mut()) {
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

/// Deletes the transaction that a message added. None if it is gone already.
fn undo(db: &Connection, key: Key) -> Result<Option<(Family, String)>> {
    let Some(id) = memory::entry_of(db, key)? else {
        return Ok(None);
    };
    let Some(family) = user::household_of_owner(db)? else {
        return Ok(None);
    };
    let family = Family::find(db, family)?;
    let Some(entry) = Entry::find(db, family.id, id)? else {
        return Ok(None);
    };
    transaction::delete(db, &family, &entry)?;
    let amount = entry
        .amount
        .abs()
        .format(&Currency::new(&entry.currency, &family.locale));
    Ok(Some((family, format!("{}, {amount},", entry.name))))
}

fn balances(db: &Connection, family: &Family) -> Result<String> {
    let sheet = BalanceSheet::load(db, family, family.today())?;
    let mut text = String::new();
    for (_, _, side) in sheet.sides() {
        for row in side.groups.iter().flat_map(|group| &group.accounts) {
            let account = &row.account;
            let currency = Currency::new(&account.currency, &family.locale);
            let sign = if account.kind.is_liability {
                " (debt)"
            } else {
                ""
            };
            let balance = account.balance.format(&currency);
            text += &format!("{}{sign}: {balance}\n", account.name);
        }
    }
    if text.is_empty() {
        return Ok("There are no accounts yet.".into());
    }
    if text.chars().count() > MAX_REPLY {
        text = text.chars().take(MAX_REPLY).collect();
        text += "…\n";
    }
    let net_worth = sheet.net_worth().format(&sheet.currency);
    Ok(format!("{text}\nNet worth: {net_worth}"))
}
