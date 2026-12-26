//! The Telegram bot, against a fake Telegram and a fake AI service.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::ai::{Answer, fake_ai_server, settings, wait};
use super::{ACCOUNTS, PEOPLE, Server};

const TOKEN: &str = "77:test-secret";
const ADA: i64 = 5;
const CASH: &str = "
    INSERT INTO accounts (id, family_id, name, accountable_type, balance, currency, created_at, updated_at) VALUES
      (unhex(printf('%032x', 23)), unhex(printf('%032x', 1)), 'Cash', 'Depository', 0, 'IDR', '', ''),
      (unhex(printf('%032x', 24)), unhex(printf('%032x', 2)), 'Cash', 'Depository', 0, 'USD', '', '');
    INSERT INTO categories (family_id, name, classification, created_at, updated_at) VALUES
      (unhex(printf('%032x', 1)), 'Food', 'expense', '', ''),
      (unhex(printf('%032x', 1)), 'Salary', 'income', '', '');";
const ENTRIES: &str = "SELECT count(*) FROM entries";
const BALANCE: &str =
    "SELECT balance / 10000 FROM accounts WHERE name = 'Cash' AND currency = 'IDR'";

#[derive(Default)]
struct State {
    updates: Vec<Value>,
    /// The `offset` of the last question.
    offset: Option<i64>,
    /// How many messages of the bot are refused with status 500.
    refuse: u32,
}

struct Telegram {
    address: String,
    state: Arc<Mutex<State>>,
    /// What the bot sent, with the name of the method.
    calls: Receiver<(String, Value)>,
}

impl Telegram {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let (sender, calls) = channel();
        let known = state.clone();
        std::thread::spawn(move || {
            for connection in listener.incoming() {
                let mut connection = connection.unwrap();
                let mut reader = BufReader::new(connection.try_clone().unwrap());
                let (mut first, mut length) = (String::new(), 0);
                reader.read_line(&mut first).unwrap();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let Some((name, value)) = line.trim_end().split_once(": ") else {
                        break;
                    };
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                if reader.read_exact(&mut body).is_err() {
                    continue;
                }
                let body: Value = serde_json::from_slice(&body).unwrap();
                let path = first.split(' ').nth(1).unwrap();
                let method = path.strip_prefix(&format!("/bot{TOKEN}/")).unwrap();
                let mut state = known.lock().unwrap();
                let mut status = 200;
                let mut result = json!(true);
                if method == "getUpdates" {
                    state.offset = body["offset"].as_i64();
                    let from = state.offset.unwrap_or(0);
                    let new = state.updates.iter();
                    let new = new.filter(|one| one["update_id"].as_i64() >= Some(from));
                    result = new.cloned().collect();
                } else if method == "sendMessage" && state.refuse > 0 {
                    state.refuse -= 1;
                    status = 500;
                } else {
                    let _ = sender.send((method.to_owned(), body));
                }
                drop(state);
                let text = json!({ "ok": status == 200, "result": result }).to_string();
                let _ = write!(
                    connection,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        Self {
            address,
            state,
            calls,
        }
    }

    fn push(&self, update: Value) {
        self.state.lock().unwrap().updates.push(update);
    }

    fn say(&self, update: i64, message: i64, from: i64, text: &str) {
        self.push(json!({ "update_id": update, "message": {
            "message_id": message, "date": 0, "text": text,
            "from": { "id": from }, "chat": { "id": from, "type": "private" },
        } }));
    }

    fn press(&self, update: i64, from: i64, data: &str) {
        self.push(json!({ "update_id": update, "callback_query": {
            "id": format!("press{update}"), "data": data, "from": { "id": from },
            "message": { "message_id": 900, "chat": { "id": from, "type": "private" } },
        } }));
    }

    fn next(&self) -> (String, Value) {
        self.calls.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    /// The next answer of the bot.
    fn reply(&self) -> (String, Value) {
        let (method, body) = self.next();
        assert_eq!(method, "sendMessage");
        (body["text"].as_str().unwrap().to_owned(), body)
    }

    fn read_until(&self, offset: i64) {
        wait(|| (self.state.lock().unwrap().offset == Some(offset)).then_some(()));
    }

    fn is_quiet(&self) -> bool {
        self.calls.recv_timeout(Duration::from_millis(500)).is_err()
    }
}

fn answer(text: &Value) -> Answer {
    let content = json!([{ "type": "output_text", "text": text.to_string() }]);
    let body = json!({ "output": [{ "type": "message", "content": content }] });
    (200, "application/json", body.to_string())
}

/// Understands "NAME AMOUNT", and takes everything for food.
fn reads(_: &str, body: &Value) -> Answer {
    let input = body["input"][0]["content"].as_str().unwrap();
    let input: Value = serde_json::from_str(input).unwrap();
    let message = input["message"].as_str().unwrap();
    let (name, amount) = message.split_once(' ').unwrap_or((message, ""));
    answer(&json!({
        "amount": amount, "currency": null, "date": null, "account": null, "category": "Food",
        "kind": "expense", "name": name, "question": null,
    }))
}

fn busy() -> Answer {
    let body = r#"{"error":{"message":"Too many requests"}}"#;
    (429, "application/json", body.to_owned())
}

fn start(name: &str, telegram: &Telegram, ai: String) -> Server {
    let mut env = settings(ai);
    env.extend([
        ("OPENAI_FALLBACK_MODEL", "test-fallback".into()),
        ("TELEGRAM_BOT_TOKEN", TOKEN.into()),
        ("TELEGRAM_ALLOWED_IDS", format!("{ADA}, 6")),
        ("TELEGRAM_API_URL", telegram.address.clone()),
    ]);
    Server::start_with(name, &format!("{PEOPLE}{ACCOUNTS}{CASH}"), env)
}

#[test]
fn an_expense_is_added_once_and_undone_once() {
    let telegram = Telegram::start();
    let (ai, asked) = fake_ai_server(reads);
    let mut server = start("telegram-add", &telegram, ai);
    telegram.say(100, 1, ADA, "Lunch 25k");
    let (text, body) = telegram.reply();
    for part in [
        "Expense saved",
        "Account: Cash",
        "Category: Food",
        "Amount: Rp25.000,00",
        "Name: Lunch",
    ] {
        assert!(text.contains(part), "{text}");
    }
    let button = &body["reply_markup"]["inline_keyboard"][0][0];
    assert_eq!(
        (&button["text"], &button["callback_data"]),
        (&json!("Undo"), &json!("undo 1"))
    );
    let (path, question) = asked.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        (path.as_str(), &question["model"]),
        ("/v1/responses", &json!("test-fast"))
    );
    assert!(
        !question.to_string().contains("Secret"),
        "only our own accounts"
    );
    let saved = "SELECT count(*) FROM entries e JOIN transactions t ON t.id = e.entryable_id
        JOIN categories c ON c.id = t.category_id JOIN accounts a ON a.id = e.account_id
        WHERE e.amount = 250000000 AND e.currency = 'IDR' AND e.name = 'Lunch' AND c.name = 'Food'
          AND hex(a.id) LIKE '%17' AND e.date >= date('now', '-1 day')";
    assert_eq!(server.value(saved), 1);
    assert_eq!(server.value(BALANCE), -25_000);

    // The same message again, also with another number and after a restart.
    telegram.say(101, 1, ADA, "Lunch 25k");
    telegram.read_until(102);
    server.restart();
    telegram.state.lock().unwrap().offset = None;
    telegram.read_until(102);
    telegram.say(102, 1, ADA, "Lunch 25k");
    telegram.read_until(103);
    assert_eq!(server.value(ENTRIES), 1);
    assert!(telegram.is_quiet() && asked.try_recv().is_err());

    // Another one stays when the first is undone.
    telegram.say(103, 2, ADA, "Dinner 30.000");
    assert!(telegram.reply().0.contains("Rp30.000,00"));
    // Somebody else who may use the bot has no message with this number.
    telegram.press(104, 6, "undo 1");
    assert_eq!(telegram.next().1["text"], "It was already deleted");
    telegram.next();
    assert_eq!(server.value(ENTRIES), 2);
    telegram.press(105, ADA, "undo 1");
    let (method, body) = telegram.next();
    assert_eq!(
        (method.as_str(), &body["text"]),
        ("answerCallbackQuery", &json!("Undone"))
    );
    let (method, body) = telegram.next();
    assert_eq!(method, "editMessageText");
    assert!(body["text"].as_str().unwrap().contains("Lunch"));
    assert_eq!(server.value(BALANCE), -30_000);
    telegram.press(106, ADA, "undo 1");
    assert_eq!(telegram.next().1["text"], "It was already deleted");
    assert_eq!(telegram.next().0, "editMessageReplyMarkup");
    assert_eq!(server.value(ENTRIES), 1);
}

#[test]
fn strangers_and_groups_are_ignored() {
    let telegram = Telegram::start();
    let (ai, asked) = fake_ai_server(reads);
    let server = start("telegram-stranger", &telegram, ai);
    telegram.say(1, 1, 666, "Lunch 25k");
    telegram.say(2, 2, 666, "/balance");
    telegram.press(3, 666, "undo 1");
    telegram.push(json!({ "update_id": 4, "message": {
        "message_id": 3, "date": 0, "text": "Lunch 25k",
        "from": { "id": ADA }, "chat": { "id": -9, "type": "group" },
    } }));
    telegram.read_until(5);
    assert!(telegram.is_quiet());
    assert!(asked.try_recv().is_err());
    assert_eq!(server.value(ENTRIES), 0);
}

#[test]
fn what_is_not_clear_is_asked() {
    let telegram = Telegram::start();
    let (ai, _asked) = fake_ai_server(|path, body| {
        let input = body["input"][0]["content"].as_str().unwrap();
        // A wrong digit, a question, an income category for an expense, and a day in the future.
        let mut wrong = json!({
            "amount": "25k", "currency": null, "date": null, "account": null, "category": null,
            "kind": "expense", "name": "Lunch", "question": null,
        });
        if input.contains("Digit") {
            wrong["amount"] = "250k".into();
        } else if input.contains("Question") {
            wrong["question"] = "Cash or Card?".into();
        } else if input.contains("Income") {
            wrong["category"] = "Salary".into();
        } else if input.contains("Future") {
            wrong["date"] = "2999-01-01".into();
        } else {
            return reads(path, body);
        }
        answer(&wrong)
    });
    let server = start("telegram-unclear", &telegram, ai);
    for (number, (text, reply)) in (1..).zip([
        ("Lunch", "How much was it?"),
        ("Lunch 0", "How much was it?"),
        ("Lunch -5k", "How much was it?"),
        ("Lunch 1.500k", "How much was it?"),
        ("Lunch $5", "The account Cash is in IDR"),
        ("Digit 25k", "How much was it?"),
        ("Question 25k", "Cash or Card?"),
        ("Income 25k", "Which category?"),
        ("Future 25k", "Which day was it?"),
    ]) {
        telegram.say(number, number, ADA, text);
        let (said, body) = telegram.reply();
        assert!(
            said.contains(reply) && said.contains("Nothing was saved"),
            "{text}: {said}"
        );
        assert!(body.get("reply_markup").is_none(), "nothing to undo");
    }
    assert_eq!(server.value(ENTRIES), 0);

    telegram.say(20, 20, ADA, "/help");
    assert!(telegram.reply().0.contains("lunch 25k"));
    telegram.say(21, 21, ADA, "/balance@my_bot");
    let balances = telegram.reply().0;
    assert!(balances.contains("Card (debt): $100.00") && balances.contains("Net worth: "));
    assert!(!balances.contains("Secret"), "{balances}");
}

#[test]
fn the_fallback_model_is_asked_once() {
    let telegram = Telegram::start();
    let (ai, asked) = fake_ai_server(|path, body| {
        let is_down = body.to_string().contains("Down");
        match body["model"].as_str().unwrap() {
            "test-fallback" if !is_down => reads(path, body),
            // An account that does not exist is of no use either.
            _ if body.to_string().contains("Invented") => answer(&json!({
                "amount": "25k", "currency": null, "date": null, "account": "Safe", "category": null,
                "kind": "expense", "name": "Lunch", "question": null,
            })),
            _ => busy(),
        }
    });
    let server = start("telegram-fallback", &telegram, ai);
    let models = || -> Vec<String> {
        asked
            .try_iter()
            .map(|(_, body)| body["model"].as_str().unwrap().to_owned())
            .collect()
    };
    for (number, text) in [(1, "Lunch 25k"), (2, "Invented 25k")] {
        telegram.say(number, number, ADA, text);
        assert!(telegram.reply().0.contains("Expense saved"));
        assert_eq!(models(), ["test-fast", "test-fallback"]);
    }
    assert_eq!(server.value(ENTRIES), 2);

    telegram.say(3, 3, ADA, "Down 25k");
    let (text, body) = telegram.reply();
    assert!(text.contains("nothing was saved"), "{text}");
    assert!(body.get("reply_markup").is_none());
    assert_eq!(models(), ["test-fast", "test-fallback"]);
    assert_eq!(server.value(ENTRIES), 2);
}

#[test]
fn an_answer_that_was_not_sent_is_sent_again() {
    let telegram = Telegram::start();
    let (ai, asked) = fake_ai_server(reads);
    let server = start("telegram-again", &telegram, ai);
    telegram.state.lock().unwrap().refuse = 2;
    telegram.say(1, 1, ADA, "Lunch 25k");
    assert!(telegram.reply().0.contains("Expense saved"));
    assert!(telegram.is_quiet());
    assert_eq!(server.value(ENTRIES), 1);
    assert_eq!(asked.try_iter().count(), 1);
}

#[test]
fn the_app_works_without_telegram() {
    // Nothing listens there, and the second token is not one.
    for (name, token) in [("telegram-down", TOKEN), ("telegram-wrong", "nonsense")] {
        let env = vec![
            ("TELEGRAM_BOT_TOKEN", token.to_owned()),
            ("TELEGRAM_ALLOWED_IDS", "5".into()),
            ("TELEGRAM_API_URL", "http://127.0.0.1:1".into()),
        ];
        let server = Server::start_with(name, PEOPLE, env);
        assert_eq!(server.signed_in("admin@one.test").get("/").status, 200);
    }
}
