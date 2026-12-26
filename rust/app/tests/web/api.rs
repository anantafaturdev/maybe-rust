//! The public API, with keys.

use std::time::{Duration, Instant};

use app::db::Database;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{ACCOUNTS, PEOPLE, Page, Server, TRANSACTIONS};

const NONE: &str = "00000000-0000-0000-0000-000000000000";

fn id(number: u32) -> String {
    format!("00000000-0000-0000-0000-{number:012x}")
}

/// A key called `name` of a person, with a scope.
pub(super) fn key_of(name: &str, user: u32, scope: &str) -> String {
    let hash: String = Sha256::digest(name.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        "INSERT INTO api_keys (user_id, name, scopes, display_key, source, created_at, updated_at) VALUES
         (unhex(printf('%032x', {user})), '{name}', json_array('{scope}'), 'sha256:{hash}', 'web',
          '2026-01-01 10:00:00.000000', '');"
    )
}

pub(super) fn keys() -> String {
    [
        key_of("write-key", 10, "read_write"),
        key_of("read-key", 11, "read"),
        key_of("other-key", 12, "read_write"),
    ]
    .concat()
}

fn start(name: &str) -> Server {
    let sql = format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{}", keys());
    Server::start(name, &sql)
}

/// A request like a program sends it: without cookies, with a key, and with JSON.
pub(super) fn call(server: &Server, method: &str, path: &str, key: &str, body: &Value) -> Page {
    let headers = match key {
        "" => String::new(),
        key => format!("X-Api-Key: {key}\r\n"),
    };
    let body = match body {
        Value::Null => String::new(),
        body => body.to_string(),
    };
    let path = format!("/api/v1{path}");
    server
        .browser()
        .send_as(method, &path, &headers, "application/json", &body)
}

pub(super) fn json_of(page: &Page) -> Value {
    serde_json::from_str(&page.body).unwrap_or_else(|_| panic!("{} {}", page.status, page.body))
}

fn get(server: &Server, path: &str, key: &str) -> (u16, Value) {
    let page = call(server, "GET", path, key, &Value::Null);
    (page.status, json_of(&page))
}

pub(super) fn header<'a>(page: &'a Page, wanted: &str) -> Option<&'a str> {
    let mut lines = page
        .headers
        .lines()
        .filter_map(|line| line.split_once(": "));
    lines.find_map(|(name, value)| (name == wanted).then_some(value))
}

#[test]
fn only_a_known_key_gets_in() {
    let server = start("api-keys");
    for key in ["", "wrong"] {
        let (status, body) = get(&server, "/accounts", key);
        assert_eq!((status, &body["error"]), (401, &json!("unauthorized")));
    }
    let (status, body) = get(&server, "/accounts", "other-key");
    assert_eq!(status, 200);
    assert_eq!(body["accounts"][0]["name"], "Secret");
    assert_eq!(body["pagination"]["total_count"], 1);
    assert_eq!(
        server.value("SELECT count(*) FROM api_keys WHERE last_used_at IS NOT NULL"),
        1
    );
    assert_eq!(get(&server, "/nothing", "other-key").0, 404);
    server.execute("UPDATE api_keys SET revoked_at = '2026'");
    assert_eq!(get(&server, "/accounts", "other-key").0, 401);
}

/// Somebody else who saves for a long time, such as an import, does not hold up those who only read.
#[test]
fn reading_does_not_wait_for_saving() {
    let server = start("api-busy");
    let used = "SELECT count(*) FROM api_keys WHERE last_used_at > '2026-06'";
    assert_eq!(get(&server, "/accounts", "read-key").0, 200);
    assert_eq!(server.value(used), 1);
    let mut admin = server.signed_in("admin@one.test");

    let database = Database::open(&server.file).unwrap();
    database.writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    // More of them than read at the same time, and fewer than there are threads.
    let waiting: Vec<_> = (0..5)
        .map(|number| {
            let mut admin = admin.clone();
            std::thread::spawn(move || admin.post("/tags", &[("tag[name]", &format!("T{number}"))]))
        })
        .collect();
    std::thread::sleep(Duration::from_millis(300));
    let start = Instant::now();
    assert_eq!(get(&server, "/accounts", "read-key").0, 200);
    assert_eq!(server.browser().get("/sessions/new").status, 200);
    assert_eq!(admin.get("/settings/security").status, 200);
    let time = start.elapsed();
    assert!(time < Duration::from_secs(1), "{time:?}");
    database.writer.execute_batch("ROLLBACK").unwrap();
    for thread in waiting {
        assert_eq!(thread.join().unwrap().status, 303);
    }
    assert_eq!(server.value("SELECT count(*) FROM tags"), 5);

    // Within the same minute the use of a key is only noted once.
    let recent =
        "UPDATE api_keys SET last_used_at = strftime('%F %H:%M:%f000', 'now', '-30 seconds')";
    let old = "UPDATE api_keys SET last_used_at = strftime('%F %H:%M:%f000', 'now', '-90 seconds')";
    let just_now = "SELECT count(*) FROM api_keys WHERE last_used_at > strftime('%F %T', 'now', '-20 seconds')";
    for (before, noted) in [(recent, 0), (old, 1)] {
        server.execute(before);
        assert_eq!(get(&server, "/accounts", "read-key").0, 200);
        assert_eq!(server.value(just_now), noted);
    }
}

/// The sign-in of the mobile app and OAuth were dropped: only keys count.
#[test]
fn there_is_no_sign_in_for_programs_but_keys() {
    let server = start("api-no-sign-in");
    let headers = "Authorization: Bearer read-key\r\n";
    let page = server
        .browser()
        .send_as("GET", "/api/v1/accounts", headers, "application/json", "");
    assert_eq!(page.status, 401);
    let body = json!({});
    assert_eq!(
        call(&server, "POST", "/auth/login", "read-key", &body).status,
        404
    );
    let mut admin = server.signed_in("admin@one.test");
    assert_eq!(admin.get("/oauth/applications").status, 404);
}

#[test]
fn a_read_only_key_cannot_write() {
    let server = start("api-scope");
    assert_eq!(get(&server, "/transactions", "read-key").0, 200);
    let new = json!({ "transaction": { "account_id": id(20), "name": "x", "date": "2026-01-03" } });
    for (method, path) in [
        ("POST", "/transactions".to_owned()),
        ("PATCH", format!("/transactions/{}", id(32))),
        ("DELETE", format!("/transactions/{}", id(32))),
    ] {
        let page = call(&server, method, &path, "read-key", &new);
        assert_eq!(page.status, 403, "{method}");
        assert_eq!(json_of(&page)["error"], "insufficient_scope");
    }
    assert_eq!(server.value("SELECT count(*) FROM entries"), 5);
}

#[test]
fn a_transaction_is_created_changed_and_deleted() {
    let server = start("api-change");
    let new = json!({ "transaction": {
        "account_id": id(20), "description": "Bread", "date": "2026-01-03", "amount": 12.34,
        "nature": "expense", "notes": "hi", "category_id": id(51),
    } });
    // Programs may send an Origin, and have no cookies that another site could abuse.
    let headers = "X-Api-Key: write-key\r\nOrigin: http://elsewhere.test\r\n";
    let page = server.browser().send_as(
        "POST",
        "/api/v1/transactions",
        headers,
        "application/json",
        &new.to_string(),
    );
    assert_eq!(page.status, 201, "{}", page.body);
    let made = json_of(&page);
    assert_eq!(
        (&made["name"], &made["amount"], &made["classification"]),
        (&json!("Bread"), &json!("$12.34"), &json!("expense"))
    );
    // The category belongs to the other household.
    assert_eq!(made["category"], Value::Null);
    let balance = "SELECT balance FROM balances WHERE account_id = unhex(printf('%032x', 20))
                   AND date = '2026-01-03'";
    let before = server.value(balance);

    let path = format!("/transactions/{}", made["id"].as_str().unwrap());
    let change = json!({ "transaction": { "name": "Renamed", "amount": 20, "nature": "income" } });
    let page = call(&server, "PATCH", &path, "write-key", &change);
    let changed = json_of(&page);
    assert_eq!(
        (
            &changed["name"],
            &changed["classification"],
            &changed["notes"]
        ),
        (&json!("Renamed"), &json!("income"), &json!("hi"))
    );
    assert_eq!(server.value(balance) - before, 323_400);

    // Another household.
    let (status, body) = get(&server, &path, "other-key");
    assert_eq!((status, &body["error"]), (404, &json!("not_found")));
    let page = call(&server, "DELETE", &path, "other-key", &Value::Null);
    assert_eq!(page.status, 404);
    let page = call(&server, "DELETE", &path, "write-key", &Value::Null);
    assert_eq!(page.status, 200);
    assert_eq!(
        json_of(&page)["message"],
        "Transaction deleted successfully"
    );
    assert_eq!(get(&server, &path, "write-key").0, 404);
}

#[test]
fn what_cannot_be_saved_is_refused() {
    let server = start("api-refused");
    let post = |body: Value| {
        let page = call(&server, "POST", "/transactions", "write-key", &body);
        (page.status, json_of(&page))
    };
    let (status, body) = post(json!({ "transaction": { "name": "No account" } }));
    assert_eq!((status, &body["error"]), (422, &json!("validation_failed")));
    let (status, body) = post(json!({ "transaction": { "account_id": id(20) } }));
    assert_eq!(status, 422);
    assert_eq!(
        body["errors"],
        json!(["Date can't be blank", "Name can't be blank"])
    );
    for account in [id(22), NONE.to_owned()] {
        let new =
            json!({ "transaction": { "account_id": account, "name": "x", "date": "2026-01-03" } });
        assert_eq!(post(new).0, 404);
    }
    assert_eq!(post(json!({})).0, 400);
    let page = server.browser().send_as(
        "POST",
        "/api/v1/transactions",
        "X-Api-Key: write-key\r\n",
        "application/json",
        "{not json",
    );
    assert_eq!(page.status, 400);
    assert_eq!(server.value("SELECT count(*) FROM entries"), 5);
}

#[test]
fn the_rate_limit_is_counted_and_shown() {
    let server = start("api-limit");
    let left = |key: &str| {
        let page = call(&server, "GET", "/accounts", key, &Value::Null);
        assert_eq!(header(&page, "x-ratelimit-limit"), Some("10000"));
        assert!(header(&page, "x-ratelimit-reset").is_some());
        header(&page, "x-ratelimit-remaining")
            .unwrap()
            .parse::<u32>()
            .unwrap()
    };
    assert_eq!((left("write-key"), left("write-key")), (9999, 9998));
    assert_eq!(left("other-key"), 9999);
    let (status, usage) = get(&server, "/usage", "write-key");
    assert_eq!(status, 200);
    assert_eq!(usage["api_key"]["name"], "write-key");
    assert_eq!(usage["api_key"]["scopes"], json!(["read_write"]));
    assert_eq!(usage["api_key"]["created_at"], "2026-01-01T10:00:00.000Z");
    assert_eq!(usage["rate_limit"]["current_count"], 3);
    assert_eq!(usage["rate_limit"]["remaining"], 9997);
}
