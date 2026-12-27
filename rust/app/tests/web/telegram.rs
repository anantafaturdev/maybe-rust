//! The Telegram bot, against a fake Telegram and a fake AI service.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::ai::{Answer, fake_ai_server, settings, wait};
use super::chats::stream;
use super::{ACCOUNTS, PEOPLE, Server, TRANSACTIONS};

pub const TOKEN: &str = "77:test-secret";
pub const ADA: i64 = 5;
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

pub struct Telegram {
    pub address: String,
    state: Arc<Mutex<State>>,
    /// What the bot sent, with the name of the method.
    calls: Receiver<(String, Value)>,
}

impl Telegram {
    pub fn start() -> Self {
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
                // Cut off when a test stops the server.
                let Ok(body) = serde_json::from_slice::<Value>(&body) else {
                    continue;
                };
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
    pub fn reply(&self) -> (String, Value) {
        let (method, body) = self.next();
        assert_eq!(method, "sendMessage");
        (body["text"].as_str().unwrap().to_owned(), body)
    }

    fn read_until(&self, offset: i64) {
        wait(|| (self.state.lock().unwrap().offset == Some(offset)).then_some(()));
    }

    pub fn is_quiet(&self) -> bool {
        self.calls.recv_timeout(Duration::from_millis(500)).is_err()
    }
}

fn says(text: &str) -> Answer {
    stream(json!({ "content": text }), "stop")
}

fn calls(name: &str, arguments: &Value) -> Answer {
    let function = json!({ "name": name, "arguments": arguments.to_string() });
    let call = json!({ "index": 0, "id": "c1", "type": "function", "function": function });
    stream(json!({ "tool_calls": [call] }), "tool_calls")
}

fn busy() -> Answer {
    let body = r#"{"error":{"message":"Too many requests"}}"#;
    (429, "application/json", body.to_owned())
}

/// Who said the last thing to the model, and what. For a function, its result.
fn last(body: &Value) -> (&str, &str) {
    let message = body["messages"].as_array().unwrap().last().unwrap();
    let text = |name: &str| message[name].as_str().unwrap();
    (text("role"), text("content"))
}

/// Understands "NAME AMOUNT", and takes everything for food.
fn saves(_: &str, body: &Value) -> Answer {
    match last(body) {
        ("user", text) => {
            let (name, amount) = text.split_once(' ').unwrap_or((text, ""));
            let expense =
                json!({ "amount": amount, "category": "Food", "kind": "expense", "name": name });
            calls("create_transaction", &expense)
        }
        (_, result) if result.contains("\"error\"") => says(result),
        _ => says("OK"),
    }
}

/// Finds Lunch, and then does with it what the message says: the name of a function and its other arguments.
fn does(_: &str, body: &Value) -> Answer {
    let (role, text) = last(body);
    let result: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    if role == "user" {
        return calls(
            "get_transactions",
            &json!({ "page": 1, "order": "desc", "search": "Lunch" }),
        );
    }
    let Some(id) = result["transactions"][0]["id"].as_str() else {
        return says(if result["error"].is_null() {
            "I have deleted it."
        } else {
            text
        });
    };
    let messages = body["messages"].as_array().unwrap();
    let asked = messages.iter().rev().find(|one| one["role"] == "user");
    let asked = asked.unwrap()["content"].as_str().unwrap();
    // "15k {...}": the amount has to be in the message.
    let (function, arguments) = asked.split_once(' ').unwrap();
    let mut arguments: Value = serde_json::from_str(arguments).unwrap();
    arguments["id"] = id.into();
    calls(function, &arguments)
}

fn start_with(name: &str, telegram: &Telegram, ai: String, more: &str) -> Server {
    let mut env = settings(ai);
    env.extend([
        ("OPENAI_FALLBACK_MODEL", "test-fallback".into()),
        ("TELEGRAM_BOT_TOKEN", TOKEN.into()),
        ("TELEGRAM_ALLOWED_IDS", format!("{ADA}, 6")),
        ("TELEGRAM_API_URL", telegram.address.clone()),
    ]);
    Server::start_with(name, &format!("{PEOPLE}{ACCOUNTS}{CASH}{more}"), env)
}

fn start(name: &str, telegram: &Telegram, ai: String) -> Server {
    start_with(name, telegram, ai, "")
}

/// What the buttons under a message send.
pub fn buttons(body: &Value) -> Vec<String> {
    let row = body["reply_markup"]["inline_keyboard"][0].as_array();
    let row = row.into_iter().flatten();
    row.map(|button| button["callback_data"].as_str().unwrap().to_owned())
        .collect()
}

impl Telegram {
    /// Presses a button. Returns the short notice, and what the message says afterwards.
    pub fn pressed(&self, update: i64, data: &str) -> (String, String) {
        self.press(update, ADA, data);
        let (method, body) = self.next();
        assert_eq!(method, "answerCallbackQuery");
        let notice = body["text"].as_str().unwrap().to_owned();
        let text = self.next().1["text"].as_str().unwrap_or("").to_owned();
        (notice, text)
    }
}

#[test]
fn questions_are_answered_in_a_conversation() {
    let telegram = Telegram::start();
    let (ai, asked) = fake_ai_server(|_, body| match last(body) {
        ("user", "How much today?") => calls(
            "get_transactions",
            &json!({ "page": 1, "order": "desc", "start_date": "2026-01-01", "end_date": "2026-01-31" }),
        ),
        ("user", "Wrong range?") => calls(
            "get_transactions",
            &json!({ "page": 1, "order": "desc", "start_date": "yesterday" }),
        ),
        ("user", text) => says(&format!("You asked: {text}")),
        (_, result) => says(result),
    });
    let mut many = String::new();
    for number in 100..160 {
        many += &format!(
            "INSERT INTO transactions (id, kind, created_at, updated_at) VALUES (unhex(printf('%032x', {number})), 'standard', '', '');
             INSERT INTO entries (account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
             VALUES (unhex(printf('%032x', 20)), 'Transaction', unhex(printf('%032x', {number})), 10100, 'USD', '2026-01-03', 'Bus', '', '');"
        );
    }
    let more = format!("{TRANSACTIONS}{many}");
    let server = start_with("telegram-question", &telegram, ai, &more);
    telegram.say(1, 1, ADA, "How much today?");
    let (text, body) = telegram.reply();
    // 60 times 1.01, added up by the app and not rounded. The others are transfers.
    for part in [
        r#""total_expenses":"$60.60""#,
        r#""total_results":64"#,
        r#""is_complete":false"#,
        "TRUNCATED: this lists only number 1 to 50 of 64",
        r#""name":"Bus""#,
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
    assert!(!text.contains("Secret") && buttons(&body).is_empty());
    let (path, first) = asked.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(path, "/v1/chat/completions");
    assert_eq!(first["model"], "test-model");
    assert_eq!(first["tools"].as_array().unwrap().len(), 7);
    assert!(
        !first.to_string().contains("Secret"),
        "only our own accounts"
    );
    asked.recv_timeout(Duration::from_secs(5)).unwrap();

    // A follow-up comes with what was said before, and all of it is in the chat of the app.
    telegram.say(2, 2, ADA, "And last month?");
    let text = telegram.reply().0;
    assert_eq!(
        text,
        "You asked: And last month?\n\nNothing was saved, changed or deleted."
    );
    let (_, second) = asked.recv_timeout(Duration::from_secs(5)).unwrap();
    let messages = second["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[1]["content"], "How much today?");
    assert_eq!(server.value("SELECT count(*) FROM chats"), 1);
    assert_eq!(server.value("SELECT count(*) FROM messages"), 4);
    assert_eq!(server.value("SELECT count(*) FROM tool_calls"), 1);
    let page = server.signed_in("admin@one.test").get("/chats").body;
    assert!(page.contains("How much today?"));

    // Nothing else is shown instead of a range that cannot be read.
    telegram.say(3, 3, ADA, "Wrong range?");
    assert!(
        telegram
            .reply()
            .0
            .contains("yesterday is not a possible value")
    );
    asked.try_iter().count();

    telegram.say(4, 4, ADA, "/new");
    telegram.reply();
    telegram.say(5, 5, ADA, "Hello");
    telegram.reply();
    let (_, fresh) = asked.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(fresh["messages"].as_array().unwrap().len(), 2);
    assert_eq!(server.value("SELECT count(*) FROM chats"), 2);

    // The chat of the web pages cannot change anything.
    server.execute("UPDATE users SET ai_enabled = 1");
    let mut browser = server.signed_in("admin@one.test");
    browser.post("/chats", &[("chat[content]", "Hello")]);
    let (_, web) = asked.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(web["tools"].as_array().unwrap().len(), 4);
}

#[test]
fn an_expense_is_added_once_and_undone_once() {
    let telegram = Telegram::start();
    let (ai, asked) = fake_ai_server(saves);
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
    assert_eq!(buttons(&body), ["revert 1"]);
    let saved = "SELECT count(*) FROM entries e JOIN transactions t ON t.id = e.entryable_id
        JOIN categories c ON c.id = t.category_id JOIN accounts a ON a.id = e.account_id
        WHERE e.amount = 250000000 AND e.currency = 'IDR' AND e.name = 'Lunch' AND c.name = 'Food'
          AND hex(a.id) LIKE '%17' AND e.date >= date('now', '-1 day')";
    assert_eq!(server.value(saved), 1);
    assert_eq!(server.value(BALANCE), -25_000);
    telegram.read_until(101);
    assert_eq!(asked.try_iter().count(), 2);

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
    telegram.say(104, 3, ADA, "/today");
    let today = telegram.reply().0;
    assert!(
        today.contains("• Lunch: Rp25.000,00 (Cash, Food)") && today.contains("• Dinner: "),
        "{today}"
    );
    // Somebody else who may use the bot does not have this button.
    telegram.press(105, 6, "revert 1");
    assert!(
        telegram.next().1["text"]
            .as_str()
            .unwrap()
            .contains("do not know")
    );
    telegram.next();
    assert_eq!(server.value(ENTRIES), 2);
    let (notice, text) = telegram.pressed(106, "revert 1");
    assert_eq!(notice, "Undone");
    assert!(text.contains("Lunch"));
    assert_eq!(server.value(BALANCE), -30_000);
    assert_eq!(telegram.pressed(107, "revert 1").0, "This is done already");
    assert_eq!(server.value(ENTRIES), 1);
    let told = "SELECT count(*) FROM messages WHERE content LIKE 'Expense saved%Undone: Lunch%'";
    assert_eq!(server.value(told), 1);

    // A button from before there were conversations.
    server.execute(
        "INSERT INTO app_telegram_messages (bot_id, chat_id, message_id, entry_id, created_at)
         SELECT 77, 5, 50, id, 0 FROM entries",
    );
    assert_eq!(telegram.pressed(108, "undo 50").0, "Undone");
    assert_eq!(server.value(ENTRIES), 0);
}

#[test]
fn one_amount_is_saved_only_once() {
    let telegram = Telegram::start();
    // Never stops saving.
    let (ai, _asked) = fake_ai_server(|_, body| match body.get("tools") {
        Some(_) => calls(
            "create_transaction",
            &json!({ "amount": "25k", "kind": "expense",
                     "name": format!("Lunch {}", body["messages"].as_array().unwrap().len()) }),
        ),
        None => says("I saved Lunch six times."),
    });
    let server = start("telegram-once", &telegram, ai);
    telegram.say(1, 1, ADA, "Lunch 25k, dinner 25k");
    assert!(telegram.reply().0.contains("Expense saved"));
    assert!(telegram.reply().0.contains("Expense saved"));
    assert!(telegram.is_quiet(), "the words of the model are left out");
    assert_eq!(server.value(ENTRIES), 2);
}

#[test]
fn changes_wait_until_they_are_confirmed() {
    let telegram = Telegram::start();
    let (ai, _asked) = fake_ai_server(does);
    let more = "
        INSERT INTO accounts (id, family_id, name, accountable_type, balance, currency, created_at, updated_at) VALUES
          (unhex(printf('%032x', 25)), unhex(printf('%032x', 1)), 'Bank', 'Depository', 0, 'IDR', '', '');
        INSERT INTO transactions (id, kind, created_at, updated_at) VALUES (unhex(printf('%032x', 60)), 'standard', '', '');
        INSERT INTO entries (id, account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
        VALUES (unhex(printf('%032x', 60)), unhex(printf('%032x', 23)), 'Transaction', unhex(printf('%032x', 60)),
                250000000, 'IDR', '2026-06-01', 'Lunch', '', '');";
    let server = start_with("telegram-change", &telegram, ai, more);
    let state = "SELECT count(*) FROM entries e JOIN accounts a ON a.id = e.account_id
        WHERE a.name = 'Bank' AND e.amount = -300000000 AND e.date = '2026-06-02' AND e.name = 'Lunch refund'";
    let bank = "SELECT balance / 10000 FROM accounts WHERE name = 'Bank'";
    let all = r#"update_transaction {"amount":"30k","kind":"income","date":"2026-06-02","name":"Lunch refund","account":"Bank","category":"Salary"}"#;

    telegram.say(1, 1, ADA, all);
    let (text, body) = telegram.reply();
    for part in [
        "Change this transaction?",
        "Type: Expense → Income",
        "Account: Cash → Bank",
        "Category: Uncategorized → Salary",
        "Amount: Rp25.000,00 → Rp30.000,00",
        "Date: Mon, 01 Jun 2026 → Tue, 02 Jun 2026",
        "Name: Lunch → Lunch refund",
        "Nothing is changed until",
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
    assert_eq!(buttons(&body), ["confirm 1", "cancel 1"]);
    assert_eq!(server.value(state), 0);
    // Cancelled, and then it cannot be confirmed.
    assert_eq!(telegram.pressed(2, "cancel 1").0, "Cancelled");
    assert_eq!(telegram.pressed(3, "confirm 1").0, "This is done already");
    assert_eq!(server.value(state), 0);

    // Confirmed twice. Both accounts are calculated again.
    telegram.say(4, 4, ADA, all);
    telegram.reply();
    let (notice, text) = telegram.pressed(5, "confirm 2");
    assert_eq!(notice, "Done");
    assert!(
        text.starts_with("Changed\n") && text.contains("Account: Bank"),
        "{text}"
    );
    assert_eq!(server.value(state), 1);
    assert_eq!((server.value(bank), server.value(BALANCE)), (30_000, 0));
    let (notice, again) = telegram.pressed(6, "confirm 2");
    assert_eq!((notice.as_str(), again), ("This is done already", text));
    assert_eq!(server.value(bank), 30_000);

    // Changed on the web meanwhile, too late, and an amount that the person did not write.
    telegram.say(7, 7, ADA, r#"update_transaction {"name":"Other"}"#);
    telegram.reply();
    server.execute("UPDATE entries SET notes = 'New'");
    let (notice, text) = telegram.pressed(8, "confirm 3");
    assert_eq!(notice, "Nothing was changed");
    assert!(text.contains("changed in the meantime"), "{text}");
    telegram.say(9, 9, ADA, "delete_transaction {}");
    telegram.reply();
    telegram.read_until(10);
    server.execute("UPDATE app_telegram_actions SET at = at - 1000 WHERE id = 4");
    assert!(
        telegram
            .pressed(10, "confirm 4")
            .1
            .contains("not confirmed in time")
    );
    assert_eq!(server.value(state), 1);
    telegram.say(11, 11, ADA, r#"update_transaction {"name":"Lunch refund"}"#);
    let (text, body) = telegram.reply();
    assert!(text.contains("Nothing would be different") && buttons(&body).is_empty());

    // Deleted, once.
    telegram.say(12, 12, ADA, "delete_transaction {}");
    let (text, body) = telegram.reply();
    assert!(text.contains("Delete this transaction?") && text.contains("Rp30.000,00"));
    assert_eq!(buttons(&body), ["confirm 5", "cancel 5"]);
    assert_eq!(server.value(ENTRIES), 1);
    assert!(telegram.pressed(13, "confirm 5").1.starts_with("Deleted\n"));
    assert_eq!((server.value(ENTRIES), server.value(bank)), (0, 0));
    assert_eq!(telegram.pressed(14, "confirm 5").0, "This is done already");
    let claims = "SELECT count(*) FROM messages WHERE content LIKE '%I have deleted%'";
    assert_eq!(server.value(claims), 0);
}

#[test]
fn transfers_and_valuations_are_left_alone() {
    let telegram = Telegram::start();
    let (ai, _asked) = fake_ai_server(|_, body| match last(body) {
        ("user", text) => {
            let (function, id) = text.split_once(' ').unwrap();
            let id = format!("00000000-0000-0000-0000-{id:0>12}");
            calls(function, &json!({ "id": id, "name": "Other" }))
        }
        (_, result) => says(result),
    });
    let more = format!(
        "{TRANSACTIONS}
        INSERT INTO valuations (id, kind, created_at, updated_at) VALUES (unhex(printf('%032x', 61)), 'reconciliation', '', '');
        INSERT INTO entries (id, account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
        VALUES (unhex(printf('%032x', 61)), unhex(printf('%032x', 20)), 'Valuation', unhex(printf('%032x', 61)),
                100, 'USD', '2026-01-04', 'Balance', '', '');"
    );
    let server = start_with("telegram-transfer", &telegram, ai, &more);
    // Half of a transfer, a valuation, and a transaction of another household.
    for (number, (text, reply)) in (1..).zip([
        ("update_transaction 1e", "only in the web app"),
        ("delete_transaction 1f", "only in the web app"),
        ("delete_transaction 3d", "only in the web app"),
        ("delete_transaction 22", "no transaction with this id"),
    ]) {
        telegram.say(number, number, ADA, text);
        let (said, body) = telegram.reply();
        assert!(said.contains(reply), "{text}: {said}");
        assert!(buttons(&body).is_empty());
    }
    assert_eq!(server.value("SELECT count(*) FROM app_telegram_actions"), 0);
}

#[test]
fn the_model_cannot_claim_what_did_not_happen() {
    let telegram = Telegram::start();
    let (ai, asked) = fake_ai_server(|_, body| match last(body) {
        // Corrects itself when it is told.
        ("user", text) if text.contains("From the app") && body.to_string().contains("Better") => {
            calls(
                "create_transaction",
                &json!({ "amount": "25k", "kind": "expense", "name": "Better" }),
            )
        }
        ("user", _) => says("✅ Saved lunch for Rp25.000.\nAnything else?"),
        _ => says("I have saved it."),
    });
    let server = start("telegram-claim", &telegram, ai);
    telegram.say(1, 1, ADA, "Lunch 25k");
    assert_eq!(
        telegram.reply().0,
        "Anything else?\n\nNothing was saved, changed or deleted."
    );
    assert_eq!(server.value(ENTRIES), 0);
    let claims = "SELECT count(*) FROM messages WHERE content LIKE '%Saved lunch%'";
    assert_eq!(server.value(claims), 0);
    assert_eq!(asked.try_iter().count(), 2);

    telegram.say(2, 2, ADA, "Better 25k");
    let (text, body) = telegram.reply();
    assert!(text.contains("Expense saved") && buttons(&body) == ["revert 1"]);
    assert!(telegram.is_quiet());
    assert_eq!(server.value(ENTRIES), 1);
}

#[test]
fn strangers_and_groups_are_ignored() {
    let telegram = Telegram::start();
    let (ai, asked) = fake_ai_server(saves);
    let server = start("telegram-stranger", &telegram, ai);
    telegram.say(1, 1, 666, "Lunch 25k");
    telegram.say(2, 2, 666, "/today");
    telegram.press(3, 666, "confirm 1");
    telegram.push(json!({ "update_id": 4, "message": {
        "message_id": 3, "date": 0, "text": "Lunch 25k",
        "from": { "id": ADA }, "chat": { "id": -9, "type": "group" },
    } }));
    telegram.read_until(5);
    assert!(telegram.is_quiet());
    assert!(asked.try_recv().is_err());
    assert_eq!(server.value(ENTRIES), 0);
    assert_eq!(server.value("SELECT count(*) FROM chats"), 0);
}

#[test]
fn what_is_not_clear_is_not_saved() {
    let telegram = Telegram::start();
    let (ai, _asked) = fake_ai_server(|path, body| {
        let (role, text) = last(body);
        // A wrong digit, an income category for an expense, and a day in the future.
        let mut wrong = json!({ "amount": "25k", "kind": "expense", "name": "Lunch" });
        if role != "user" {
            return saves(path, body);
        } else if text.contains("Digit") {
            wrong["amount"] = "250k".into();
        } else if text.contains("Income") {
            wrong["category"] = "Salary".into();
        } else if text.contains("Future") {
            wrong["date"] = "2999-01-01".into();
        } else if text.contains("Safe") {
            wrong["account"] = "Safe".into();
        } else {
            return saves(path, body);
        }
        calls("create_transaction", &wrong)
    });
    let server = start("telegram-unclear", &telegram, ai);
    for (number, (text, reply)) in (1..).zip([
        ("Lunch", "How much was it?"),
        ("Lunch 0", "How much was it?"),
        ("Lunch -5k", "How much was it?"),
        ("Lunch 1.500k", "How much was it?"),
        ("Lunch $5", "This account is in IDR"),
        ("Digit 25k", "How much was it?"),
        ("Income 25k", "Which category?"),
        ("Future 25k", "Which day was it?"),
        ("Safe 25k", "Which account?"),
    ]) {
        telegram.say(number, number, ADA, text);
        let (said, body) = telegram.reply();
        assert!(
            said.contains(reply) && said.contains("Nothing was saved"),
            "{text}: {said}"
        );
        assert!(buttons(&body).is_empty(), "nothing to undo");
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
        let is_down = last(body).1.contains("Down");
        match body["model"].as_str().unwrap() {
            "test-fallback" if !is_down => saves(path, body),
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
    telegram.say(1, 1, ADA, "Lunch 25k");
    assert!(telegram.reply().0.contains("Expense saved"));
    assert_eq!(models(), ["test-model", "test-fallback", "test-fallback"]);
    assert_eq!(server.value(ENTRIES), 1);

    telegram.say(2, 2, ADA, "Down 25k");
    let (text, body) = telegram.reply();
    assert!(text.contains("Nothing was saved"), "{text}");
    assert!(buttons(&body).is_empty());
    assert_eq!(models(), ["test-model", "test-fallback"]);
    assert_eq!(server.value(ENTRIES), 1);

    // These do not need it.
    telegram.say(3, 3, ADA, "/today");
    assert!(telegram.reply().0.contains("Expenses: "));
    assert!(models().is_empty());
}

#[test]
fn an_answer_that_was_not_sent_is_sent_again() {
    let telegram = Telegram::start();
    let (ai, asked) = fake_ai_server(saves);
    let server = start("telegram-again", &telegram, ai);
    telegram.state.lock().unwrap().refuse = 2;
    telegram.say(1, 1, ADA, "Lunch 25k");
    assert!(telegram.reply().0.contains("Expense saved"));
    assert!(telegram.is_quiet());
    assert_eq!(server.value(ENTRIES), 1);
    assert_eq!(asked.try_iter().count(), 2);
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
