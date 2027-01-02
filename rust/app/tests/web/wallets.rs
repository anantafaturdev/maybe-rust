//! Bitcoin accounts that follow wallets, with a block explorer that knows two of them.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use app::bitcoin::{Key, Script};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use super::{Browser, PEOPLE, Server};

/// The examples of BIP 84 and BIP 86.
const FIRST: &str = "zpub6rFR7y4Q2AijBEqTUquhVz398htDFrtymD9xYYfG1m4wAcvPhXNfE3EfH1r1ADqtfSdVCToUG868RvUUkgDKf31mGDtKsAYz2oz2AGutZYs";
const SECOND: &str = "xpub6BgBgsespWvERF3LHQu6CnqdvfEvtMcQjYrcRzx53QJjSxarj2afYWcLteoGVky7D3UKDP9QyrLprQ3VCECoY49yfdDEHGCtMMj92pReUsQ";
/// At noon, 300 days ago, because the app only keeps the last two years of a new account. The coins come on the days
/// after it, for 1.6 billion rupiah each, which is also the price of today.
static BOUGHT: LazyLock<i64> = LazyLock::new(|| {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let today = i64::try_from(now.as_secs()).unwrap() / 86_400;
    (today - 300) * 86_400 + 43_200
});
const PATCH: (&str, &str) = ("_method", "patch");
const DELETE: (&str, &str) = ("_method", "delete");

type Chain = Arc<Mutex<Vec<Value>>>;
type OkxState = Arc<Mutex<(String, Vec<String>)>>;

fn address(key: &str, chain: u32, number: u32, script: Script) -> String {
    let chain = Key::parse(key).unwrap().chain(chain).unwrap();
    chain.address(number, script).unwrap()
}

/// Such as 2026-03-01, this many days after `BOUGHT`.
fn day(after: i64) -> String {
    let time = Timestamp::from_second(*BOUGHT + after * 86_400).unwrap();
    TimeZone::UTC.to_datetime(time).date().to_string()
}

fn txid(number: u32) -> String {
    format!("{number:064x}")
}

fn transaction(number: u32, from: &[(&str, i64)], to: &[(&str, i64)]) -> Value {
    let output =
        |(address, value): &(&str, i64)| json!({ "scriptpubkey_address": address, "value": value });
    let sum = |list: &[(&str, i64)]| list.iter().map(|(_, value)| value).sum::<i64>();
    json!({
        "txid": txid(number),
        "fee": sum(from) - sum(to),
        "status": { "confirmed": true, "block_time": *BOUGHT + i64::from(number) * 86_400 },
        "vin": from.iter().map(|one| json!({ "prevout": output(one) })).collect::<Vec<_>>(),
        "vout": to.iter().map(output).collect::<Vec<_>>(),
    })
}

/// Returns its address, and what it was asked for.
fn fake_explorer(chain: Chain) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let (mut connection, chain, log) = (connection.unwrap(), chain.clone(), log.clone());
            // Each on its own, because the app keeps connections open.
            std::thread::spawn(move || {
                let mut lines = BufReader::new(connection.try_clone().unwrap()).lines();
                while let Some(Ok(first)) = lines.next() {
                    lines.by_ref().map_while(Result::ok).find(String::is_empty);
                    let path = first.split(' ').nth(1).unwrap().to_owned();
                    let body = answer(&chain.lock().unwrap(), &path).to_string();
                    log.lock().unwrap().push(path);
                    let length = body.len();
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
                    if connection
                        .write_all(format!("{head}{body}").as_bytes())
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    (url, asked)
}

fn answer(chain: &[Value], path: &str) -> Value {
    let parts: Vec<_> = path.split('/').collect();
    let address = parts[3];
    let is_here = |output: &Value| output["scriptpubkey_address"] == address;
    let list = |one: &Value, name: &str| one[name].as_array().unwrap().clone();
    let received = |one: &Value| {
        list(one, "vout")
            .into_iter()
            .filter(|o| is_here(o))
            .collect::<Vec<_>>()
    };
    let spent = |one: &Value| {
        let inputs = list(one, "vin")
            .into_iter()
            .map(|input| input["prevout"].clone());
        inputs.filter(|o| is_here(o)).collect::<Vec<_>>()
    };
    let own: Vec<_> = chain
        .iter()
        .filter(|one| !received(one).is_empty() || !spent(one).is_empty())
        .collect();
    if parts.contains(&"txs") {
        // The newest first, 25 on a page.
        let mut own: Vec<_> = own.into_iter().rev().cloned().collect();
        if let Some(last) = parts.get(6) {
            let at = own.iter().position(|one| one["txid"] == *last).unwrap();
            own.drain(..=at);
        }
        own.truncate(25);
        return json!(own);
    }
    let sum = |outputs: Vec<Value>| {
        outputs
            .iter()
            .map(|o| o["value"].as_i64().unwrap())
            .sum::<i64>()
    };
    let totals: HashMap<_, _> = HashMap::from([
        ("tx_count", own.len() as i64),
        (
            "funded_txo_sum",
            own.iter().map(|one| sum(received(one))).sum(),
        ),
        ("spent_txo_sum", own.iter().map(|one| sum(spent(one))).sum()),
    ]);
    let nothing = json!({ "tx_count": 0, "funded_txo_sum": 0, "spent_txo_sum": 0 });
    json!({ "chain_stats": totals, "mempool_stats": nothing })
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
const COINS: &str = "SELECT bitcoin_amount FROM cryptos";
const BALANCE: &str = "SELECT balance / 10000 FROM accounts WHERE name = 'Coins'";

/// A server with a Bitcoin account of 0.5 BTC, typed by hand.
fn start(name: &str, chain: &Chain) -> (Server, Browser, String, Arc<Mutex<Vec<String>>>) {
    let (url, asked) = fake_explorer(chain.clone());
    let server = Server::start_with(name, PEOPLE, vec![("BITCOIN_EXPLORER_URL", url)]);
    let mut browser = server.signed_in("admin@one.test");
    let coins = "account[accountable_attributes][bitcoin_amount]";
    let form = [("account[name]", "Coins"), (coins, "0.5")];
    let account = browser.post("/cryptos", &form).location;
    (server, browser, account, asked)
}

fn add(server: &Server, browser: &mut Browser, account: &str, name: &str, key: &str) {
    let form = [("wallet[name]", name), ("wallet[key]", key)];
    let page = browser.post(&format!("{account}/wallets"), &form);
    assert_eq!(page.location, format!("{account}?tab=wallets"));
    wait_for(server, "the wallet is read", JOBS, 0);
}

#[test]
fn an_account_follows_its_wallets() {
    let own = address(FIRST, 0, 0, Script::Segwit);
    let change = address(FIRST, 1, 0, Script::Segwit);
    let other = address(SECOND, 0, 3, Script::Taproot);
    // One bitcoin comes, and 0.6 of it go to the other wallet, for a fee of 0.001.
    let chain = Chain::new(Mutex::new(vec![
        transaction(1, &[("shop", 100_100_000)], &[(&own, 100_000_000)]),
        transaction(
            2,
            &[(&own, 100_000_000)],
            &[(&other, 60_000_000), (&change, 39_900_000)],
        ),
    ]));
    let (server, mut browser, account, asked) = start("wallets", &chain);
    let tab = format!("{account}?tab=wallets");
    assert!(
        browser
            .get(&tab)
            .body
            .contains("Follow your Bitcoin wallets")
    );

    add(&server, &mut browser, &account, "Phone", FIRST);
    let page = browser.get(&tab).body;
    for text in [
        "Phone",
        "0.399 BTC",
        "-0.6 BTC",
        "still yours?",
        "Use the amount of your wallets?",
    ] {
        assert!(page.contains(text), "{text}");
    }
    assert!(!page.contains(FIRST), "only the ends of the key are shown");
    assert!(
        asked
            .lock()
            .unwrap()
            .iter()
            .all(|path| !path.contains("pub"))
    );
    // Nothing changes until somebody says so.
    assert_eq!(server.value(COINS), 50_000_000);
    assert!(!page.contains("Profit or loss</option>"));

    // The coins are in an own wallet that the app does not know.
    let sent = format!("{account}/bitcoin/{}", txid(2));
    assert!(
        browser
            .get(&sent)
            .body
            .contains("Moved to a wallet of mine that is not in this app")
    );
    let page = browser.post(
        &sent,
        &[PATCH, ("event[other]", "own"), ("event[paid]", "")],
    );
    assert_eq!(page.location, tab);
    let page = browser.get(&tab).body;
    assert!(page.contains("0.999 BTC") && page.contains("0.6 BTC of this is in wallets"));
    assert!(!page.contains("still yours?"));

    let page = browser.post(&format!("{account}/wallets/use"), &[]);
    assert_eq!(page.location, tab);
    assert_eq!(server.value(COINS), 99_900_000);
    wait_for(&server, "the value follows", BALANCE, 1_598_400_000);

    // The past is what the wallets held, not what was typed.
    let on = |after: i64| {
        server.value(&format!(
            "SELECT b.balance / 10000 FROM balances b JOIN accounts a ON a.id = b.account_id
             WHERE a.name = 'Coins' AND b.date = '{}'",
            day(after)
        ))
    };
    assert_eq!((on(-9), on(0)), (0, 0));
    assert_eq!(on(1), 1_600_000_000);
    assert_eq!(on(50), 1_598_400_000);

    // Both times are told, because they are not the same.
    browser.post(&format!("{account}/sync"), &[]);
    server.execute(
        "INSERT INTO app_jobs (kind, run_at, created_at) VALUES ('bitcoin_prices', '2000-01-01', '2000-01-01')",
    );
    browser.post(&format!("{account}/sync"), &[]);
    wait_for(
        &server,
        "the price is looked up",
        "SELECT count(*) FROM app_price_times",
        1,
    );
    let page = browser.get(&tab).body;
    assert!(page.contains("Transactions checked ") && page.contains("Price updated "));

    // It costs what was paid, so only the fee is lost.
    let profit = format!("{account}?chart_view=profit");
    let page = browser.get(&profit).body;
    assert!(page.contains("-Rp1.600.000") && page.contains("vs. what it cost"));
    // The little charts in the list show the gain too, not how the value changed.
    let small = browser.get(&format!("{account}/sparkline")).body;
    assert!(small.contains("-0.1%"), "{small}");
    let all = browser.get("/accountable_sparklines/crypto").body;
    assert!(all.contains("-0.1%"), "{all}");
    let home = browser.get("/").body;
    let (_, card) = home.split_once("id=\"investments\"").expect("the card");
    let card = card.split("</section>").next().unwrap();
    assert!(
        card.contains("-Rp1.600.000") && card.contains("Bitcoin") && !card.contains("ETF"),
        "{card}"
    );
    assert!(
        card.contains(&format!("href=\"{account}?tab=wallets\"")),
        "{card}"
    );
    let bought = format!("{account}/bitcoin/{}", txid(1));
    let wrong = browser.post(
        &bought,
        &[PATCH, ("event[other]", "stranger"), ("event[paid]", "-5")],
    );
    assert_eq!(wrong.status, 422);
    browser.post(
        &bought,
        &[
            PATCH,
            ("event[other]", "stranger"),
            ("event[paid]", "799200000"),
        ],
    );
    let page = browser.get(&profit).body;
    assert!(page.contains("100.0%") && page.contains("Rp799.200.000"));

    // With the other wallet nothing is counted twice, and the coins keep their cost.
    add(&server, &mut browser, &account, "Safe", SECOND);
    assert_eq!(server.value(COINS), 99_900_000);
    let page = browser.get(&tab).body;
    assert!(page.contains("Between your wallets") && page.contains("Fee 0.001 BTC"));
    assert!(!page.contains("wallets that are not in the list") && page.contains("Rp799.200.000"));

    // The amount cannot be typed while the wallets decide.
    let coins = "account[accountable_attributes][bitcoin_amount]";
    let edit = account.replace("/accounts/", "/cryptos/");
    assert!(!browser.get(&format!("{edit}/edit")).body.contains(coins));
    browser.post(&edit, &[PATCH, ("account[name]", "Coins"), (coins, "7")]);
    assert_eq!(server.value(COINS), 99_900_000);

    // Everything is sent away.
    chain.lock().unwrap().push(transaction(
        3,
        &[(&other, 60_000_000), (&change, 39_900_000)],
        &[("shop", 99_800_000)],
    ));
    browser.post(&format!("{account}/sync"), &[]);
    wait_for(&server, "the coins are gone", COINS, 0);
    wait_for(&server, "nothing is worth nothing", BALANCE, 0);

    // Without wallets, the amount can be typed again.
    for _ in 0..2 {
        let page = browser.get(&tab).body;
        let (_, rest) = page
            .split_once(&format!("action=\"{account}/wallets/"))
            .unwrap();
        let wallet = rest
            .split(&format!("action=\"{account}/wallets/"))
            .filter_map(|part| part.split('"').next())
            .find(|id| id.len() == 36)
            .unwrap()
            .to_owned();
        browser.post(&format!("{account}/wallets/{wallet}"), &[DELETE]);
    }
    assert_eq!(server.value("SELECT count(*) FROM app_bitcoin_moves"), 0);
    assert_eq!(server.value("SELECT count(*) FROM app_bitcoin_accounts"), 0);
    assert!(browser.get(&format!("{edit}/edit")).body.contains(coins));
    // And the past is again what was typed at the start.
    assert_eq!(on(50), 800_000_000);
}

/// With an account for each wallet, coins and their cost go from one to the other, and count once.
#[test]
fn coins_move_between_accounts() {
    let own = address(FIRST, 0, 0, Script::Segwit);
    let other = address(SECOND, 0, 0, Script::Taproot);
    let chain = Chain::new(Mutex::new(vec![
        transaction(1, &[("shop", 100_100_000)], &[(&own, 100_000_000)]),
        transaction(2, &[(&own, 100_000_000)], &[(&other, 99_000_000)]),
    ]));
    let (server, mut browser, account, _) = start("wallet-accounts", &chain);
    add(&server, &mut browser, &account, "Phone", FIRST);
    let bought = format!("{account}/bitcoin/{}", txid(1));
    let form = [
        PATCH,
        ("event[other]", "stranger"),
        ("event[paid]", "500000000"),
    ];
    browser.post(&bought, &form);
    let sent = format!("{account}/bitcoin/{}", txid(2));
    browser.post(&sent, &[PATCH, ("event[other]", "own")]);
    browser.post(&format!("{account}/wallets/use"), &[]);
    assert_eq!(server.value(COINS), 99_000_000);

    let coins = "account[accountable_attributes][bitcoin_amount]";
    let form = [("account[name]", "Safe"), (coins, "0.99")];
    let safe = browser.post("/cryptos", &form).location;
    add(&server, &mut browser, &safe, "Safe", SECOND);
    browser.post(&format!("{safe}/wallets/use"), &[]);
    let sum = "SELECT sum(bitcoin_amount) FROM cryptos";
    assert_eq!(server.value(sum), 99_000_000, "nothing is there twice");
    let page = browser.get(&format!("{safe}?tab=wallets")).body;
    assert!(page.contains("From your other account") && page.contains("Rp500.000.000"));
    let page = browser.get(&format!("{account}?tab=wallets")).body;
    assert!(page.contains("Moved to your other account"));
    assert_eq!(browser.get(&sent).status, 404, "there is nothing to say");
}

#[test]
fn wallets_belong_to_their_household_and_account() {
    let own = address(FIRST, 0, 0, Script::Segwit);
    // More than two pages, and one address after a gap that is just small enough.
    let far = address(FIRST, 0, 20, Script::Segwit);
    let mut list: Vec<_> = (1..=60)
        .map(|number| transaction(number, &[("shop", 1_100)], &[(&own, 1_000)]))
        .collect();
    list.push(transaction(61, &[("shop", 1_100)], &[(&far, 500)]));
    let chain = Chain::new(Mutex::new(list));
    let (server, mut browser, account, asked) = start("wallet-owners", &chain);

    // Wrong keys, of which a private one is the worst. None is kept or shown again.
    let private = "xprv9s21ZrQH143K3QTDL4LXw2F7HEK3wJUD2nW2nRk4stbPy6cq3jPPqjiChkVvvNKmPGJxWUtg6LnF5kejMRNNU3TGtRBeJgk33yuGBxrMPHi";
    for (key, problem) in [("zpub", "not a complete"), (private, "PRIVATE")] {
        let page = browser.post(&format!("{account}/wallets"), &[("wallet[key]", key)]);
        assert_eq!(page.status, 422);
        assert!(page.body.contains(problem) && !page.body.contains(private));
    }
    // Nothing to follow yet.
    browser.post(&format!("{account}/wallets/use"), &[]);
    assert_eq!(server.value("SELECT count(*) FROM app_bitcoin_accounts"), 0);

    add(&server, &mut browser, &account, "", FIRST);
    let sum = "SELECT sum(amount) FROM app_bitcoin_moves";
    assert_eq!(server.value(sum), 60_500);
    assert_eq!(server.value("SELECT count(*) FROM app_bitcoin_moves"), 61);
    let form = [("wallet[key]", FIRST)];
    let page = browser.post(&format!("{account}/wallets"), &form);
    assert!(page.status == 422 && page.body.contains("there already"));

    // The schedule leaves a wallet alone for a week after it was read. Another account wakes the worker.
    let other = browser.add("/depositories", "Bank", "5");
    let schedule = "INSERT INTO app_jobs (kind, run_at, created_at)
                    VALUES ('bitcoin_wallets', '2000-01-01', '2000-01-01')";
    let count = || asked.lock().unwrap().len();
    let mut run_schedule = || {
        server.execute(schedule);
        browser.post(&format!("{other}/sync"), &[]);
        wait_for(&server, "the schedule runs", JOBS, 0);
        count()
    };
    let before = count();
    assert_eq!(run_schedule(), before);
    server.execute("UPDATE app_bitcoin_wallets SET read_at = read_at - 7 * 86400");
    assert!(run_schedule() > before);

    let mut stranger = server.signed_in("admin@two.test");
    let event = format!("{account}/bitcoin/{}", txid(1));
    assert_eq!(stranger.get(&event).status, 404);
    for path in ["wallets", "wallets/use", "wallets/read"] {
        let page = stranger.post(&format!("{account}/{path}"), &form);
        assert_eq!(page.status, 404, "{path}");
    }
    assert_eq!(
        stranger
            .post(&event, &[PATCH, ("event[other]", "own")])
            .status,
        404
    );

    // Other kinds of accounts have none, and a deleted account leaves nothing behind.
    let cash = browser.add("/depositories", "Cash", "5");
    assert_eq!(browser.get(&format!("{cash}/wallets/new")).status, 404);
    browser.post(
        &event,
        &[PATCH, ("event[other]", "stranger"), ("event[paid]", "5")],
    );
    assert_eq!(server.value("SELECT count(*) FROM app_bitcoin_notes"), 1);
    browser.post(&account, &[DELETE]);
    for table in ["wallets", "moves", "notes"] {
        let left = server.value(&format!("SELECT count(*) FROM app_bitcoin_{table}"));
        assert_eq!(left, 0, "{table}");
    }
}

/// Returns its address and the state that decides about its answers: the permissions of the key, and what was sent.
fn fake_okx(withdrawn: String, first: i64) -> (String, OkxState) {
    use std::io::Read;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(Mutex::new((
        "read_only,withdraw".to_owned(),
        Vec::<String>::new(),
    )));
    let (shared, own_url) = (state.clone(), url.clone());
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let mut reader = BufReader::new(connection.try_clone().unwrap());
            let mut head = String::new();
            while reader.read_line(&mut head).unwrap() > 2 {}
            let field = |name: &str| {
                let line = head.lines().find_map(|line| {
                    let (key, value) = line.split_once(": ")?;
                    key.eq_ignore_ascii_case(name).then(|| value.to_owned())
                });
                line.unwrap_or_default()
            };
            let mut body = vec![0; field("content-length").parse().unwrap_or(0)];
            reader.read_exact(&mut body).unwrap();
            let body = String::from_utf8(body).unwrap();
            let mut words = head.split(' ');
            let (method, path) = (words.next().unwrap(), words.next().unwrap());
            let mut state = shared.lock().unwrap();
            let (at, old) = ((first + 86_400 * 190) * 1000, first * 1000);
            let is_file = path == "/file";
            let answer = if is_file {
                assert_eq!(field("ok-access-key"), "", "the key goes only to the API");
                // An old purchase, and the new one again, as one row instead of two.
                format!(
                    "instType,billId,subType,ts,balChg,px,ccy,instId,ordId,tradeId,fillTime\n\
                     SPOT,1,1,{old},0.01,50000,BTC,BTC-USDT,11,1,{old}\n\
                     SPOT,2,1,{old},-500,50000,USDT,BTC-USDT,11,1,{old}\n\
                     SPOT,3,1,{at},0.01,100000,BTC,BTC-USDT,12,3,{at}\n"
                )
            } else {
                let text = format!("{}{method}{path}{body}", field("ok-access-timestamp"));
                assert_eq!(field("ok-access-sign"), signature(&text), "{path}");
                assert_eq!(field("ok-access-passphrase"), "okx-phrase-9c1e");
                let has_asked = state.1.iter().any(|one| one.starts_with("POST"));
                state.1.push(format!("{method} {path} {body}"));
                let fill = |trade: &str| {
                    json!({ "instId": "BTC-USDT", "side": "buy", "fillSz": "0.005", "fillPx": "100000", "fee": "0",
                            "feeCcy": "BTC", "tradeId": trade, "ordId": "12", "billId": trade, "fillTime": at.to_string() })
                };
                let data = match path.split('?').next().unwrap() {
                    "/api/v5/account/config" => json!([{ "perm": state.0 }]),
                    "/api/v5/trade/fills-history" => json!([fill("3"), fill("2")]),
                    "/api/v5/asset/withdrawal-history" => {
                        json!([{ "ccy": "BTC", "amt": "0.0149", "fee": "0.0001",
                        "feeCcy": "BTC", "state": "2", "txId": withdrawn, "wdId": "1", "ts": (at + 1000).to_string() }])
                    }
                    "/api/v5/asset/bills-history" => {
                        json!([{ "billId": "1", "ccy": "USDT", "type": "1", "balChg": "9", "ts": old.to_string() }])
                    }
                    "/api/v5/asset/balances" => json!([{ "ccy": "BTC", "bal": "0.002" }]),
                    "/api/v5/account/balance" => {
                        json!([{ "details": [{ "ccy": "BTC", "cashBal": "0.003" }] }])
                    }
                    "/api/v5/account/bills-history-archive" if has_asked && method == "GET" => {
                        json!([{ "state": "finished", "fileHref": format!("{own_url}/file") }])
                    }
                    _ => json!([]),
                };
                // This is how they say that a file has to be asked for.
                let is_missing = path.contains("archive") && method == "GET" && !has_asked;
                let code = if is_missing { "51604" } else { "0" };
                json!({ "code": code, "msg": "", "data": data }).to_string()
            };
            let length = answer.len();
            let head =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
            let _ = connection.write_all(format!("{head}{answer}").as_bytes());
        }
    });
    (url, state)
}

fn signature(text: &str) -> String {
    use base64::Engine;
    use hmac::{Hmac, KeyInit, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(b"okx-secret-7f3a").unwrap();
    mac.update(text.as_bytes());
    base64::prelude::BASE64_STANDARD.encode(mac.finalize().into_bytes())
}

/// Coins that were bought at OKX keep what was really paid, also in the wallet that they are sent to.
#[test]
fn an_account_follows_okx() {
    let own = address(FIRST, 0, 0, Script::Segwit);
    let mut sent = transaction(1, &[("okx", 1_500_000)], &[(&own, 1_490_000)]);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let first = i64::try_from(now.unwrap().as_secs()).unwrap() - 86_400 * 200;
    sent["status"]["block_time"] = json!(first + 86_400 * 190 + 600);
    let (explorer, _) = fake_explorer(Chain::new(Mutex::new(vec![sent])));
    let (url, okx) = fake_okx(txid(1), first);
    let env = vec![
        ("BITCOIN_EXPLORER_URL", explorer),
        ("OKX_API_KEY", "key".into()),
        ("OKX_SECRET_KEY", "okx-secret-7f3a".into()),
        ("OKX_PASSPHRASE", "okx-phrase-9c1e".into()),
        ("OKX_API_URL", url),
    ];
    let server = Server::start_with("okx", PEOPLE, env);
    let owner = "SELECT (SELECT hex(family_id) FROM users WHERE email = 'admin@one.test')
        = (SELECT hex(family_id) FROM users ORDER BY role = 'super_admin' DESC, created_at, id LIMIT 1)";
    let (mine, other) = match server.value(owner) {
        1 => ("admin@one.test", "admin@two.test"),
        _ => ("admin@two.test", "admin@one.test"),
    };
    let coins = "account[accountable_attributes][bitcoin_amount]";
    let mut stranger = server.signed_in(other);
    let form = [("account[name]", "Theirs"), (coins, "1")];
    let theirs = stranger.post("/cryptos", &form).location;
    let page = stranger.get(&format!("{theirs}?tab=wallets")).body;
    assert!(!page.contains("Connect OKX"));
    let connect = format!("{theirs}/wallets/okx");
    assert_eq!(stranger.post(&connect, &[]).status, 404);

    let mut browser = server.signed_in(mine);
    let form = [("account[name]", "Exchange"), (coins, "0.005")];
    let account = browser.post("/cryptos", &form).location;
    let tab = format!("{account}?tab=wallets");
    assert!(browser.get(&tab).body.contains("Connect OKX"));
    browser.post(&format!("{account}/wallets/okx"), &[]);
    let problem =
        "SELECT count(*) FROM app_bitcoin_wallets WHERE problem LIKE '%can trade or withdraw%'";
    wait_for(&server, "a key that can do more is refused", problem, 1);
    assert_eq!(
        okx.lock().unwrap().1.len(),
        1,
        "nothing else is asked with it"
    );
    let page = browser.get(&tab).body;
    assert!(page.contains("can trade or withdraw") && !page.contains("Connect OKX"));

    // The old purchase is only in a file that is not there yet.
    server.execute("DELETE FROM app_jobs");
    okx.lock().unwrap().0 = "read_only".into();
    browser.post(&format!("{account}/wallets/read"), &[]);
    wait_for(&server, "OKX is read", JOBS, 0);
    let page = browser.get(&tab).body;
    for text in [
        "Bought at OKX",
        "Not explained by OKX",
        "OKX still prepares",
        "0.005 BTC",
    ] {
        assert!(page.contains(text), "{text}");
    }
    browser.post(&format!("{account}/wallets/read"), &[]);
    wait_for(&server, "the files are read", JOBS, 0);
    let page = browser.get(&tab).body;
    assert!(!page.contains("Not explained by OKX") && !page.contains("OKX still prepares"));
    // 0.01 for 500 dollars and 0.01 for 1000, of which 0.005 are left: 375 dollars.
    assert!(page.contains("Rp6.000.000"), "{page}");
    assert_eq!(server.value("SELECT count(*) FROM app_bitcoin_moves"), 3);

    // The wallet gets the coins with what they cost.
    let form = [("account[name]", "Safe"), (coins, "0.0149")];
    let safe = browser.post("/cryptos", &form).location;
    add(&server, &mut browser, &safe, "Safe", FIRST);
    let page = browser.get(&format!("{safe}?tab=wallets")).body;
    assert!(page.contains("From your other account"));
    // A price of 50% less on average than on that day, so less than 0.0149 * 1.6 billion.
    assert!(
        page.contains("Rp18.000.000") || page.contains("Rp17.880.000"),
        "{page}"
    );

    for text in ["okx-secret-7f3a", "okx-phrase-9c1e"] {
        assert!(!page.contains(text));
    }
    browser.post(&account, &[DELETE]);
    assert_eq!(server.value("SELECT count(*) FROM app_okx_trades"), 0);
    assert_eq!(server.value("SELECT count(*) FROM app_okx_quarters"), 0);
}
