//! Bank connections, against a fake Plaid that answers like the recorded answers of the real one.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ring::digest;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};

use super::ai::wait;
use super::{PEOPLE, Server};

/// The paths that answer differently than recorded, with their status and body.
type Changes = Arc<Mutex<Vec<(&'static str, u16, String)>>>;

fn recorded(path: &str) -> String {
    let name = path.trim_start_matches('/').replace('/', "_");
    if name == "item_remove" {
        return "{}".to_owned();
    }
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/plaid");
    std::fs::read_to_string(format!("{folder}/{name}.json"))
        .unwrap_or_else(|_| panic!("nothing is recorded for {path}"))
}

fn fake_plaid() -> (String, Receiver<(String, Value)>, Changes) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (sender, asked) = channel();
    let changes = Changes::default();
    let own = changes.clone();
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
                    "plaid-secret" => value.clone_into(&mut key),
                    _ => {}
                }
            }
            assert_eq!(key, "test-secret");
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            let path = first.split(' ').nth(1).unwrap().to_owned();
            let changed = own
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find_map(|(known, status, text)| {
                    (*known == path).then(|| (*status, text.clone()))
                });
            let (status, text) = changed.unwrap_or_else(|| (200, recorded(&path)));
            let _ = sender.send((path, body));
            let _ = write!(
                connection,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (address, asked, changes)
}

fn start(name: &str) -> (Server, Receiver<(String, Value)>, Changes) {
    let (address, asked, changes) = fake_plaid();
    let env = vec![
        ("PLAID_CLIENT_ID", "test-client".to_owned()),
        ("PLAID_SECRET", "test-secret".to_owned()),
        ("PLAID_URL", address),
    ];
    (Server::start_with(name, PEOPLE, env), asked, changes)
}

const FAMILY: &str = "unhex(printf('%032x', 1))";

fn account(server: &Server, name: &str, column: &str) -> i64 {
    server.value(&format!(
        "SELECT {column} FROM accounts WHERE name = '{name}' AND family_id = {FAMILY}"
    ))
}

fn has(server: &Server, sql: &str) -> bool {
    server.value(&format!("SELECT EXISTS ({sql})")) == 1
}

/// Until the connection was synced as often as this.
fn synced(server: &Server, times: i64) {
    let sql =
        "SELECT count(*) FROM syncs WHERE syncable_type = 'PlaidItem' AND status = 'completed'";
    wait(|| (server.value(sql) >= times).then_some(()));
    wait(|| {
        (server.value("SELECT count(*) FROM app_jobs WHERE kind LIKE 'plaid%'") == 0).then_some(())
    });
}

#[test]
fn a_bank_is_connected_imported_synced_again_and_removed() {
    let (server, asked, changes) = start("plaid");
    let mut admin = server.signed_in("admin@one.test");

    // Connecting is offered for the kinds that a bank has.
    let page = admin.get("/depositories/new?step=method_select");
    assert!(
        page.body.contains("/plaid_items/new?region=us"),
        "{}",
        page.body
    );
    assert!(
        !admin
            .get("/vehicles/new?step=method_select")
            .body
            .contains("plaid_items")
    );
    let page = admin.get("/plaid_items/new?region=us&accountable_type=Depository");
    assert_eq!(page.status, 200);
    assert!(
        page.body
            .contains("data-plaid-link-token-value=\"link-sandbox-recorded\"")
    );
    let (path, body) = asked.recv().unwrap();
    assert_eq!(path, "/link/token/create");
    assert_eq!(body["products"], json!(["transactions"]));
    assert_eq!(body["country_codes"], json!(["US", "CA"]));
    assert_eq!(body["webhook"], "http://maybe.test/webhooks/plaid");
    assert_eq!(body["redirect_uri"], "http://maybe.test/accounts");

    // What the window of Plaid gives back.
    let page = admin.post(
        "/plaid_items",
        &[
            ("plaid_item[public_token]", "public-sandbox-recorded"),
            ("plaid_item[region]", "us"),
            ("plaid_item[name]", "First Platypus Bank"),
        ],
    );
    assert_eq!(page.location, "/accounts", "{}", page.body);
    synced(&server, 1);

    // The token is not readable in the database.
    assert!(has(
        &server,
        "SELECT 1 FROM plaid_items WHERE access_token LIKE 'enc:v1:%'"
    ));
    assert!(!has(
        &server,
        "SELECT 1 FROM plaid_items WHERE access_token LIKE '%sandbox%'"
    ));
    assert!(has(
        &server,
        "SELECT 1 FROM plaid_items WHERE next_cursor = 'cursor-1' AND status = 'good'
        AND institution_url = 'https://platypus.example.com'"
    ));

    // Balances are in ten-thousandths. The cash of the brokerage is what its shares leave: 10,000 - 2,000 - 5,000.
    for (name, kind, balance, cash) in [
        ("Test Brokerage Account", "Investment", 10_000, 3_000),
        ("Test Credit Card Account", "CreditCard", 1_000, 1_000),
        ("Test Depository Account", "Depository", 10_000, 10_000),
        ("Test Student Loan Account", "Loan", 15_000, 15_000),
    ] {
        assert!(
            has(
                &server,
                &format!(
                    "SELECT 1 FROM accounts WHERE name = '{name}' AND accountable_type = '{kind}' AND status = 'active'"
                )
            ),
            "{name}"
        );
        assert_eq!(
            account(&server, name, "balance"),
            balance * 10_000,
            "{name}"
        );
        assert_eq!(
            account(&server, name, "cash_balance"),
            cash * 10_000,
            "{name}"
        );
    }
    assert!(has(
        &server,
        "SELECT 1 FROM accounts WHERE subtype = 'checking'"
    ));
    assert_eq!(
        server.value("SELECT count(*) FROM valuations WHERE kind = 'current_anchor'"),
        4
    );

    // Transactions with the merchant and the category that Plaid says.
    assert!(has(
        &server,
        "SELECT 1 FROM entries e JOIN transactions t ON t.id = e.entryable_id
        JOIN merchants m ON m.id = t.merchant_id JOIN categories c ON c.id = t.category_id
        WHERE e.plaid_id = 'tx-coffee' AND e.name = 'Coffee Corner' AND e.amount = 45000
        AND m.type = 'ProviderMerchant' AND m.source = 'plaid' AND c.name = 'Food & Drink'"
    ));
    assert!(has(
        &server,
        "SELECT 1 FROM entries WHERE plaid_id = 'tx-salary' AND name = 'PAYROLL'"
    ));
    assert!(has(
        &server,
        "SELECT 1 FROM entries WHERE plaid_id = 'tx-card'"
    ));

    // Money that moves in the brokerage, and shares that are bought. Cash is not a security.
    assert_eq!(server.value("SELECT count(*) FROM trades"), 2);
    assert!(has(
        &server,
        "SELECT 1 FROM trades t JOIN securities s ON s.id = t.security_id
        WHERE s.ticker = 'AAPL' AND s.offline = 1 AND t.qty = 200000 AND t.price = 1000000"
    ));
    assert!(!has(
        &server,
        "SELECT 1 FROM securities WHERE ticker LIKE 'CUR:%'"
    ));
    assert!(has(&server, "SELECT 1 FROM holdings h JOIN securities s ON s.id = h.security_id
        WHERE s.ticker = 'AAPL' AND h.date = '2025-05-08' AND h.qty = 200000 AND h.amount = 20000000"));

    // Cards and loans.
    assert!(has(
        &server,
        "SELECT 1 FROM credit_cards WHERE minimum_payment = 5000 AND apr = 1250"
    ));
    assert!(has(
        &server,
        "SELECT 1 FROM loans WHERE rate_type = 'fixed' AND interest_rate = 5250
        AND initial_balance = 150000000 AND term_months = 158"
    ));

    let page = admin.get("/accounts");
    assert!(page.body.contains("First Platypus Bank"), "{}", page.body);
    assert!(page.body.contains("Last synced"));

    // A name of a person stays. The next sync asks from where the last one ended.
    server.execute(
        "UPDATE accounts SET name = 'My checking', locked_attributes = '{\"name\": \"2026\"}'
        WHERE name = 'Test Depository Account'",
    );
    let later = recorded("/transactions/sync_later");
    changes
        .lock()
        .unwrap()
        .push(("/transactions/sync", 200, later));
    while asked.try_recv().is_ok() {}
    let id = server.value("SELECT count(*) FROM plaid_items");
    assert_eq!(id, 1);
    let item = item_id(&server);
    admin.post(&format!("/plaid_items/{item}/sync"), &[]);
    synced(&server, 2);
    let cursor = std::iter::from_fn(|| asked.try_recv().ok())
        .find(|(path, _)| path == "/transactions/sync")
        .unwrap()
        .1["cursor"]
        .clone();
    assert_eq!(cursor, "cursor-1");
    assert_eq!(
        server.value("SELECT amount FROM entries WHERE plaid_id = 'tx-coffee'"),
        52_500
    );
    assert!(!has(
        &server,
        "SELECT 1 FROM entries WHERE plaid_id = 'tx-salary'"
    ));
    assert!(has(
        &server,
        "SELECT 1 FROM accounts WHERE name = 'My checking'"
    ));
    assert_eq!(server.value("SELECT count(*) FROM accounts"), 4);

    // The bank wants a new sign-in.
    let refused =
        r#"{"error_code":"ITEM_LOGIN_REQUIRED","error_message":"the login is no longer valid"}"#;
    changes
        .lock()
        .unwrap()
        .push(("/item/get", 400, refused.to_owned()));
    admin.post(&format!("/plaid_items/{item}/sync"), &[]);
    synced(&server, 3);
    assert!(has(
        &server,
        "SELECT 1 FROM plaid_items WHERE status = 'requires_update'"
    ));
    assert!(
        admin
            .get("/accounts")
            .body
            .contains(&format!("/plaid_items/{item}/edit"))
    );
    while asked.try_recv().is_ok() {}
    let page = admin.get(&format!("/plaid_items/{item}/edit"));
    assert!(page.body.contains("link-sandbox-recorded"), "{}", page.body);
    assert_eq!(
        asked.recv().unwrap().1["access_token"],
        "access-sandbox-recorded"
    );

    // Another household sees nothing of it.
    let mut other = server.signed_in("admin@two.test");
    for path in ["sync", ""] {
        let path = format!("/plaid_items/{item}/{path}");
        let form: &[_] = if path.ends_with('/') {
            &[("_method", "delete")]
        } else {
            &[]
        };
        assert_eq!(other.post(path.trim_end_matches('/'), form).status, 404);
    }
    assert_eq!(other.get(&format!("/plaid_items/{item}/edit")).status, 404);

    admin.post(&format!("/plaid_items/{item}"), &[("_method", "delete")]);
    wait(|| (server.value("SELECT count(*) FROM plaid_items") == 0).then_some(()));
    assert_eq!(server.value("SELECT count(*) FROM accounts"), 0);
    assert_eq!(server.value("SELECT count(*) FROM plaid_accounts"), 0);
    assert!(
        std::iter::from_fn(|| asked.try_recv().ok()).any(|(path, body)| path == "/item/remove"
            && body["access_token"] == "access-sandbox-recorded")
    );
}

fn item_id(server: &Server) -> String {
    let db = app::db::Database::open(&server.file).unwrap();
    let id: app::id::Id = db
        .writer
        .query_row("SELECT id FROM plaid_items", [], |row| row.get(0))
        .unwrap();
    id.to_string()
}

/// Base64 as a JWT has it.
fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let mut three = [0; 3];
        three[..chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes([0, three[0], three[1], three[2]]);
        for at in 0..=chunk.len() {
            text.push(char::from(LETTERS[(bits >> (18 - 6 * at) & 63) as usize]));
        }
    }
    text
}

#[test]
fn only_calls_signed_by_plaid_are_believed() {
    let (server, _asked, changes) = start("plaid_webhooks");
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let point = pair.public_key().as_ref();
    let key = json!({ "key": { "x": base64(&point[1..33]), "y": base64(&point[33..]) } });
    changes
        .lock()
        .unwrap()
        .push(("/webhook_verification_key/get", 200, key.to_string()));
    let sign = |body: &str, issued: u64| {
        let hash = digest::digest(&digest::SHA256, body.as_bytes());
        let hash: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        let head = base64(br#"{"alg":"ES256","kid":"key-1"}"#);
        let claims = json!({ "iat": issued, "request_body_sha256": hash });
        let signed = format!("{head}.{}", base64(claims.to_string().as_bytes()));
        let signature = pair.sign(&rng, signed.as_bytes()).unwrap();
        format!(
            "Plaid-Verification: {signed}.{}\r\n",
            base64(signature.as_ref())
        )
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();

    let mut admin = server.signed_in("admin@one.test");
    admin.post(
        "/plaid_items",
        &[("plaid_item[public_token]", "public-sandbox-recorded")],
    );
    synced(&server, 1);

    // Plaid has no cookie and comes from nowhere.
    let mut plaid = server.browser();
    let mut call = |headers: &str, body: &str| {
        let path = "/webhooks/plaid";
        plaid.send_as("POST", path, headers, "application/json", body)
    };
    let news = r#"{"webhook_type":"TRANSACTIONS","webhook_code":"SYNC_UPDATES_AVAILABLE","item_id":"ITEM"}"#;
    let item_id = serde_json::from_str::<Value>(&recorded("/item/public_token/exchange")).unwrap();
    let news = news.replace("ITEM", item_id["item_id"].as_str().unwrap());

    for (headers, body) in [
        (String::new(), news.clone()),
        (sign(&news, now), news.replace("SYNC", "sync")),
        (sign(&news, now - 600), news.clone()),
    ] {
        let page = call(&headers, &body);
        assert_eq!(page.status, 400, "{}", page.body);
    }
    assert_eq!(
        server.value("SELECT count(*) FROM syncs WHERE syncable_type = 'PlaidItem'"),
        1
    );

    assert_eq!(call(&sign(&news, now), &news).status, 200);
    synced(&server, 2);

    let broken = news
        .replace("TRANSACTIONS", "ITEM")
        .replace("SYNC_UPDATES_AVAILABLE", "ERROR")
        .replace('}', r#","error":{"error_code":"ITEM_LOGIN_REQUIRED"}}"#);
    assert_eq!(call(&sign(&broken, now), &broken).status, 200);
    assert!(has(
        &server,
        "SELECT 1 FROM plaid_items WHERE status = 'requires_update'"
    ));
}
