//! Everything that asks the AI service, against a fake one that answers like the recorded answers of the real one.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{ACCOUNTS, PEOPLE, Server, TRANSACTIONS, path};

/// A recorded answer of the Responses API. Its text is replaced, because the ids differ in every question.
const RECORDED: &str = include_str!("../data/openai/auto_categorize.json");

/// The status, the kind of content and the text of an answer.
pub type Answer = (u16, &'static str, String);

/// Passes every question on, and answers it with what `answer` makes of it.
pub fn fake_ai_server(
    answer: impl Fn(&str, &Value) -> Answer + Send + 'static,
) -> (String, Receiver<(String, Value)>) {
    fake_ai_server_with_key("test-key", answer)
}

/// The same, for a service with its own key.
pub fn fake_ai_server_with_key(
    expected_key: &'static str,
    answer: impl Fn(&str, &Value) -> Answer + Send + 'static,
) -> (String, Receiver<(String, Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (sender, asked) = channel();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let mut reader = BufReader::new(connection.try_clone().unwrap());
            let (mut first, mut length, mut key) = (String::new(), 0, String::new());
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let Some((name, value)) = line.trim_end().split_once(": ") else {
                    break;
                };
                match name.to_ascii_lowercase().as_str() {
                    "content-length" => length = value.parse().unwrap(),
                    "authorization" => value.clone_into(&mut key),
                    _ => {}
                }
            }
            assert_eq!(key, format!("Bearer {expected_key}"));
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            let path = first.split(' ').nth(1).unwrap().to_owned();
            let (status, kind, text) = answer(&path, &body);
            let _ = sender.send((path, body));
            let _ = write!(
                connection,
                "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (address, asked)
}

pub fn settings(address: String) -> Vec<(&'static str, String)> {
    vec![
        ("OPENAI_ACCESS_TOKEN", "test-key".into()),
        ("OPENAI_BASE_URL", address),
        ("OPENAI_MODEL", "test-model".into()),
        ("OPENAI_FAST_MODEL", "test-fast".into()),
    ]
}

/// What `check` says, once it does.
pub fn wait<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "nothing happened"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The transactions of a question, with their ids.
fn transactions(body: &Value) -> Vec<(String, String)> {
    let input = body["input"][0]["content"].as_str().unwrap();
    let json = input.rsplit("```json\n").next().unwrap();
    let list: Vec<Value> = serde_json::from_str(json.split("\n```").next().unwrap()).unwrap();
    let text = |one: &Value, name: &str| one[name].as_str().unwrap().to_owned();
    list.iter()
        .map(|one| (text(one, "id"), text(one, "description")))
        .collect()
}

/// Categories: "Rent" for what is called "Paid". Merchants: a diner for lunch.
fn categories_and_merchants(_: &str, body: &Value) -> Answer {
    let is_categories = body["text"]["format"]["name"]
        .as_str()
        .unwrap()
        .contains("categorize");
    let found: Vec<Value> = transactions(body)
        .into_iter()
        .map(|(id, name)| {
            if is_categories {
                let category = if name == "Paid" { "Rent" } else { "null" };
                json!({ "transaction_id": id, "category_name": category })
            } else {
                let is_lunch = name.starts_with("Lunch");
                json!({
                    "transaction_id": id,
                    "business_name": is_lunch.then_some("Diner"),
                    "business_url": is_lunch.then_some("diner.example.com"),
                })
            }
        })
        .collect();
    let list = if is_categories {
        "categorizations"
    } else {
        "merchants"
    };
    let mut answer: Value = serde_json::from_str(RECORDED).unwrap();
    answer["output"][0]["content"][0]["text"] = json!({ list: found }).to_string().into();
    (200, "application/json", answer.to_string())
}

const RULE: &str = "
    INSERT INTO rules (id, family_id, resource_type, active, created_at, updated_at)
    VALUES (unhex(printf('%032x', 70)), unhex(printf('%032x', 1)), 'transaction', 0, '', '');
    INSERT INTO rule_actions (rule_id, action_type, created_at, updated_at) VALUES
      (unhex(printf('%032x', 70)), 'auto_categorize', '1', ''),
      (unhex(printf('%032x', 70)), 'auto_detect_merchants', '2', '');
    UPDATE transactions SET locked_attributes = '{\"category_id\":\"2026\"}' WHERE id = unhex(printf('%032x', 33));";

#[test]
fn a_rule_asks_for_categories_and_merchants_once() {
    let (address, asked) = fake_ai_server(categories_and_merchants);
    let server = Server::start_with(
        "enrich",
        &format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{RULE}"),
        settings(address),
    );
    let mut browser = server.signed_in("admin@one.test");
    assert!(
        browser
            .get("/rules/new?resource_type=transaction")
            .body
            .contains("Auto-categorize transactions with AI"),
        "offered when there is an AI"
    );
    let page = browser.post(&path("/rules", 70, "/apply"), &[]);
    assert_eq!(page.status, 303, "{}", page.body);

    let (first_path, first) = asked.recv_timeout(Duration::from_secs(10)).unwrap();
    let (_, second) = asked.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(first_path, "/v1/responses");
    assert_eq!(first["model"], "test-fast");
    let mut names: Vec<String> = transactions(&first).into_iter().map(|(_, n)| n).collect();
    names.sort();
    // Not the one that somebody decided about, and nothing of the other household.
    assert_eq!(names, ["Lunch <b>", "Paid", "Received"]);
    assert_eq!(transactions(&second).len(), 4);

    let count = |sql: &str| server.value(sql);
    wait(|| {
        (count("SELECT count(*) FROM transactions WHERE merchant_id IS NOT NULL") == 1)
            .then_some(())
    });
    let rent = "SELECT count(*) FROM transactions t JOIN categories c ON c.id = t.category_id WHERE c.name = 'Rent'";
    assert_eq!(count(rent), 1);
    assert_eq!(
        count(
            "SELECT count(*) FROM merchants WHERE type = 'ProviderMerchant' AND source = 'ai' AND name = 'Diner' AND family_id IS NULL"
        ),
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM data_enrichments WHERE source = 'ai'"),
        2
    );
    let locked = "SELECT count(*) FROM transactions WHERE json_extract(locked_attributes, '$.category_id') IS NOT NULL";
    assert_eq!(count(locked), 4);

    // Everything was answered, so nothing is asked again.
    browser.post(&path("/rules", 70, "/apply"), &[]);
    wait(|| (count("SELECT count(*) FROM app_jobs") == 0).then_some(()));
    assert!(asked.recv_timeout(Duration::from_millis(500)).is_err());
}

#[test]
fn a_failing_ai_leaves_everything_as_it_was() {
    let (address, asked) = fake_ai_server(|_, _| {
        let body = r#"{"error":{"message":"The AI service is unavailable"}}"#;
        (503, "application/json", body.to_owned())
    });
    let server = Server::start_with(
        "enrich-fails",
        &format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{RULE}"),
        settings(address),
    );
    let mut browser = server.signed_in("admin@one.test");
    browser.post(&path("/rules", 70, "/apply"), &[]);
    asked.recv_timeout(Duration::from_secs(10)).unwrap();
    asked.recv_timeout(Duration::from_secs(10)).unwrap();
    wait(|| (server.value("SELECT count(*) FROM app_jobs") == 0).then_some(()));
    let locked = "SELECT count(*) FROM transactions WHERE locked_attributes LIKE '%merchant_id%'";
    assert_eq!(server.value(locked), 0, "so it is asked again another time");
}

#[test]
fn the_fallback_model_sets_categories_when_the_first_is_busy() {
    let (address, asked) = fake_ai_server(|path, body| {
        if body["model"] == "test-fallback" {
            return categories_and_merchants(path, body);
        }
        let body = r#"{"error":{"message":"Too many requests"}}"#;
        (429, "application/json", body.to_owned())
    });
    let mut env = settings(address);
    env.push(("OPENAI_FALLBACK_MODEL", "test-fallback".into()));
    let sql = format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{RULE}");
    let server = Server::start_with("enrich-fallback", &sql, env);
    let mut browser = server.signed_in("admin@one.test");
    browser.post(&path("/rules", 70, "/apply"), &[]);
    let found = "SELECT count(*) FROM transactions WHERE merchant_id IS NOT NULL";
    wait(|| (server.value(found) == 1).then_some(()));
    let models: Vec<Value> = asked
        .try_iter()
        .map(|(_, body)| body["model"].clone())
        .collect();
    assert_eq!(
        models,
        ["test-fast", "test-fallback", "test-fast", "test-fallback"]
    );
}

#[test]
fn the_fallback_model_can_be_at_another_service() {
    let (address, asked) = fake_ai_server(|_, _| {
        let body = r#"{"error":{"message":"Too many requests"}}"#;
        (429, "application/json", body.to_owned())
    });
    let (fallback, fallback_asked) =
        fake_ai_server_with_key("fallback-key", categories_and_merchants);
    let mut env = settings(address);
    env.extend([
        ("OPENAI_FALLBACK_MODEL", "test-fallback".into()),
        ("OPENAI_FALLBACK_BASE_URL", fallback),
        ("OPENAI_FALLBACK_ACCESS_TOKEN", "fallback-key".into()),
    ]);
    let sql = format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{RULE}");
    let server = Server::start_with("enrich-fallback-service", &sql, env);
    let mut browser = server.signed_in("admin@one.test");
    browser.post(&path("/rules", 70, "/apply"), &[]);
    let found = "SELECT count(*) FROM transactions WHERE merchant_id IS NOT NULL";
    wait(|| (server.value(found) == 1).then_some(()));
    let primary: Vec<Value> = asked
        .try_iter()
        .map(|(_, body)| body["model"].clone())
        .collect();
    assert_eq!(primary, [json!("test-fast"), json!("test-fast")]);
    let fallback: Vec<Value> = fallback_asked
        .try_iter()
        .map(|(_, body)| body["model"].clone())
        .collect();
    assert_eq!(fallback, [json!("test-fallback"), json!("test-fallback")]);
}

/// Eight coffees today, which make a habit worth a card.
fn coffees() -> String {
    let one = |id: u32| {
        format!(
            "INSERT INTO transactions (id, kind, created_at, updated_at)
             VALUES (unhex(printf('%032x', {id})), 'standard', '', '');
             INSERT INTO entries (id, account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
             VALUES (unhex(printf('%032x', {id})), unhex(printf('%032x', 20)), 'Transaction', unhex(printf('%032x', {id})),
               30000, 'USD', date('now'), 'Coffee', '', '');"
        )
    };
    (200..208).map(one).collect()
}

fn sentence(text: &str) -> Answer {
    let written = json!({ "sentence": text }).to_string();
    let message =
        json!({ "type": "message", "content": [{ "type": "output_text", "text": written }] });
    let answer = json!({ "output": [message] });
    (200, "application/json", answer.to_string())
}

fn insight_of(name: &str, written: &'static str) -> (Server, Receiver<(String, Value)>) {
    let (address, asked) = fake_ai_server(move |_, _| sentence(written));
    let sql = format!(
        "{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{}UPDATE users SET ai_enabled = 1;",
        coffees()
    );
    (Server::start_with(name, &sql, settings(address)), asked)
}

#[test]
fn a_card_tells_one_thing_about_this_month() {
    let written = "Coffee again: 8 times this month, $24.00 altogether.";
    let (server, asked) = insight_of("insight", written);
    let mut browser = server.signed_in("admin@one.test");
    let page = browser.get("/transactions").body;
    assert!(page.contains(r#"src="/transactions/insight""#));
    assert!(page.contains(r#"<span id="total-transactions">8</span> transactions this month"#));
    let frame = "Turbo-Frame: insight\r\n";
    let card = browser.send("GET", "/transactions/insight", frame, "").body;
    assert!(
        card.contains("Coffee again: 8 times this month, <b>$24.00</b> altogether."),
        "{card}"
    );
    assert!(card.contains("Ask more"));
    let (path, question) = asked.try_recv().unwrap();
    assert_eq!(path, "/v1/responses");
    assert_eq!(question["model"], "test-fast");
    // The same facts are not asked about again.
    browser.send("GET", "/transactions/insight", frame, "");
    assert!(asked.try_recv().is_err());

    // With a filter the count is back, and so it is without consent.
    let filtered = browser.get("/transactions?q[search]=Coffee").body;
    assert!(!filtered.contains("/transactions/insight"));
    server.execute("UPDATE users SET ai_enabled = 0");
    let page = browser.get("/transactions?clear_filters=true").body;
    assert!(!page.contains("/transactions/insight"));
    let answer = browser.send("GET", "/transactions/insight", frame, "");
    assert_eq!(answer.location, "/transactions");
    assert!(asked.try_recv().is_err());
}

#[test]
fn a_card_does_not_show_numbers_that_the_ai_made_up() {
    let (server, _asked) = insight_of("insight-wrong", "You spent $99.00 on coffee.");
    let mut browser = server.signed_in("admin@one.test");
    let card = browser
        .send(
            "GET",
            "/transactions/insight",
            "Turbo-Frame: insight\r\n",
            "",
        )
        .body;
    assert!(
        card.contains("You paid Coffee 8 times this month, <b>$24.00</b> in total."),
        "{card}"
    );
    assert!(!card.contains("$99.00"));
}
