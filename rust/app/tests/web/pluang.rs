//! ETF accounts that follow Pluang, with a fake of its server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Browser, PEOPLE, Server};

#[derive(Default)]
struct Pluang {
    /// How many refresh tokens were given out. Only the newest one works.
    issued: u32,
    /// Everybody is signed out.
    is_over: bool,
    /// The tools that were called.
    called: Vec<String>,
}

fn row(action: &str, date: &str, shares: &str, total: &str) -> Value {
    json!({
        "date": date, "category": "globalStock", "assetSymbol": "VGT", "action": action, "status": "Filled",
        "assetQuantity": format!("{shares} VGT"), "totalAmount": total, "currency": "USD", "fxRate": "Rp16,000",
    })
}

fn result(data: Value) -> Value {
    let text = json!({ "success": true, "data": data }).to_string();
    json!({ "content": [{ "type": "text", "text": text }] })
}

fn answer(pluang: &mut Pluang, path: &str, body: &str) -> (u16, String) {
    let form: Vec<_> = form_urlencoded::parse(body.as_bytes()).collect();
    let value = |name: &str| {
        form.iter()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v.to_string())
    };
    match path {
        "/register" => {
            assert!(!body.contains("trade:write"), "only reading is asked for");
            (
                201,
                json!({ "client_id": "client-1", "client_secret": "hidden-secret" }).to_string(),
            )
        }
        "/token" => {
            let newest = format!("token-of-pluang-{}", pluang.issued);
            let is_known = match value("grant_type").as_deref() {
                Some("authorization_code") => value("code").as_deref() == Some("good-code"),
                _ => value("refresh_token") == Some(newest),
            };
            if !is_known || pluang.is_over {
                return (400, json!({ "error": "invalid_grant" }).to_string());
            }
            pluang.issued += 1;
            let refresh = format!("token-of-pluang-{}", pluang.issued);
            (
                200,
                json!({ "access_token": "access", "refresh_token": refresh }).to_string(),
            )
        }
        "/mcp" => {
            let asked: Value = serde_json::from_str(body).unwrap();
            let tool = asked["params"]["name"].as_str().unwrap_or("");
            if !tool.is_empty() {
                pluang.called.push(tool.to_owned());
            }
            let filter = &asked["params"]["arguments"];
            let history = [
                row(
                    "Dividends Received",
                    "2025-03-01T10:00:00.000Z",
                    "3",
                    "+$0.16",
                ),
                row("Buy", "2025-02-10T10:00:00.000Z", "2", "-$200"),
                row("Buy", "2025-01-10T10:00:00.000Z", "1", "-$100"),
            ];
            let found = match tool {
                "generate_new_session_id" => result(json!({ "chatSessionId": "session" })),
                "portfolio_get_holdings" => result(json!({ "assetCategories": [{
                    "assetCategory": "global_equity", "totalCount": 1, "assetCategoryData": [{
                        "tileInfo": { "symbol": "VGT" },
                        "display": { "valueAndProfit": { "totalQuantity": 3.000000001 } },
                    }],
                }] })),
                "portfolio_get_transaction_history" if filter["transaction_type"] == "sell" => {
                    result(Value::Null)
                }
                "portfolio_get_transaction_history" => result(json!(history)),
                _ => json!({}),
            };
            let answer = json!({ "jsonrpc": "2.0", "id": 1, "result": found });
            // As a stream, which they use too.
            (200, format!("event: message\ndata: {answer}\n\n"))
        }
        _ => (200, "{}".into()),
    }
}

fn fake_pluang() -> (String, Arc<Mutex<Pluang>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(Mutex::new(Pluang::default()));
    let shared = state.clone();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let mut reader = BufReader::new(connection.try_clone().unwrap());
            let mut head = String::new();
            while reader.read_line(&mut head).unwrap() > 2 {}
            let length = head.lines().find_map(|line| {
                let (key, value) = line.split_once(": ")?;
                key.eq_ignore_ascii_case("content-length")
                    .then(|| value.parse().ok())?
            });
            let mut body = vec![0; length.unwrap_or(0)];
            reader.read_exact(&mut body).unwrap();
            let path = head.split(' ').nth(1).unwrap();
            let body = String::from_utf8(body).unwrap();
            let (status, answer) = answer(&mut shared.lock().unwrap(), path, &body);
            let length = answer.len();
            let head = format!(
                "HTTP/1.1 {status} OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
            );
            let _ = connection.write_all(format!("{head}{answer}").as_bytes());
        }
    });
    (url, state)
}

fn wait_for(server: &Server, what: &str, sql: &str, wanted: i64) {
    let start = Instant::now();
    while server.value(sql) != wanted {
        let found = server.value(sql);
        assert!(start.elapsed() < Duration::from_secs(30), "{what}: {found}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

const JOBS: &str = "SELECT count(*) FROM app_jobs WHERE status <> 'failed'";
const SHARES: &str = "SELECT shares FROM etfs";

fn sign_in(server: &Server, browser: &mut Browser, account: &str) {
    browser.post(&format!("{account}/pluang/connect"), &[]);
    let page = browser.get(&format!("{account}?tab=pluang")).body;
    let (_, state) = page.split_once("state=").unwrap();
    let state = state.split('&').next().unwrap();
    let finish = format!("{account}/pluang/finish");
    // The address of another sign-in does nothing.
    let other = "http://localhost:8765/callback?code=good-code&state=other";
    browser.post(&finish, &[("pluang[address]", other)]);
    assert_eq!(
        server.value("SELECT count(*) FROM app_pluang WHERE is_signed_out = 0"),
        0
    );
    let address = format!("http://localhost:8765/callback?code=good-code&state={state}");
    browser.post(&finish, &[("pluang[address]", &address)]);
    wait_for(server, "Pluang is read", JOBS, 0);
}

#[test]
fn an_etf_account_follows_pluang() {
    let (url, pluang) = fake_pluang();
    let server = Server::start_with("pluang", PEOPLE, vec![("PLUANG_MCP_URL", url)]);
    let mut browser = server.signed_in("admin@one.test");
    let attribute = |name| format!("account[accountable_attributes][{name}]");
    let (symbol, shares) = (attribute("symbol"), attribute("shares"));
    let form = [
        ("account[name]", "Fund"),
        (symbol.as_str(), "VGT"),
        (shares.as_str(), "5"),
    ];
    let account = browser.post("/etfs", &form).location;
    let tab = format!("{account}?tab=pluang");
    assert!(browser.get(&tab).body.contains("Connect Pluang"));

    sign_in(&server, &mut browser, &account);
    let page = browser.get(&tab).body;
    for text in ["Use the shares at Pluang?", "Bought", "+2", "Rp4.800.000"] {
        assert!(page.contains(text), "{text}");
    }
    for secret in ["token-of-pluang-", "hidden-secret"] {
        assert!(!page.contains(secret), "{secret}");
    }
    // Nothing is known about its cost until it follows.
    assert!(!browser.get("/").body.contains("id=\"investments\""));
    // Nothing changes until somebody says so.
    assert_eq!(server.value(SHARES), 5_000_000);

    browser.post(&format!("{account}/pluang/use"), &[]);
    wait_for(&server, "the value follows", JOBS, 0);
    assert_eq!(server.value(SHARES), 3_000_000);
    let on = |day: &str| {
        server.value(&format!(
            "SELECT balance / 10000 FROM balances WHERE date = '{day}'"
        ))
    };
    // A share cost 16,000 dollars of 16,000 rupiah on every day.
    assert_eq!(
        (on("2025-01-05"), on("2025-01-10"), on("2025-03-05")),
        (0, 256_000_000, 768_000_000)
    );
    assert!(
        browser
            .get(&format!("{account}?chart_view=profit"))
            .body
            .contains("vs. what it cost")
    );

    // Paid 4.8 million, and 3 shares of 300.50 dollars are worth 14,424,000 now.
    for path in [
        format!("{account}/sparkline"),
        "/accountable_sparklines/etf".into(),
    ] {
        let small = browser.get(&path).body;
        assert!(small.contains("200.5%"), "{small}");
    }

    let home = browser.get("/").body;
    let (_, card) = home.split_once("id=\"investments\"").expect("the card");
    let card = card.split("</section>").next().unwrap();
    for text in ["ETF", "200.5%", "Cost Rp4.800.000", "Value Rp14.424.000"] {
        assert!(card.contains(text), "{text}: {card}");
    }

    let page = browser.get(&tab).body;
    assert!(page.contains("Transactions checked ") && page.contains("Price updated "));

    // The next reading has the next token, and the same trades are not kept twice.
    browser.post(&format!("{account}/pluang/read"), &[]);
    wait_for(&server, "Pluang is read again", JOBS, 0);
    assert_eq!(server.value("SELECT count(*) FROM app_pluang_trades"), 2);
    let called = pluang.lock().unwrap().called.clone();
    assert!(
        called
            .iter()
            .all(|tool| tool == "generate_new_session_id" || tool.starts_with("portfolio_get_"))
    );

    let mut stranger = server.signed_in("admin@two.test");
    for path in [
        "pluang/connect",
        "pluang/finish",
        "pluang/read",
        "pluang/use",
    ] {
        let page = stranger.post(&format!("{account}/{path}"), &[]);
        assert_eq!(page.status, 404, "{path}");
    }

    pluang.lock().unwrap().is_over = true;
    browser.post(&format!("{account}/pluang/read"), &[]);
    wait_for(
        &server,
        "signed out",
        "SELECT is_signed_out FROM app_pluang",
        1,
    );
    let page = browser.get(&tab).body;
    assert!(page.contains("Sign in again") && page.contains("Sign in to Pluang again"));
    assert_eq!(server.value(SHARES), 3_000_000, "the shares stay");

    browser.post(&format!("{account}/pluang"), &[("_method", "delete")]);
    for table in ["app_pluang", "app_pluang_trades", "app_pluang_accounts"] {
        assert_eq!(
            server.value(&format!("SELECT count(*) FROM {table}")),
            0,
            "{table}"
        );
    }
    // The past is again what was typed at the start.
    assert!(server.value("SELECT balance / 10000 FROM balances WHERE date = '2025-01-05'") > 0);
}
