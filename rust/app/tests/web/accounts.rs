//! Accounts and balance updates.

use super::*;

const PATCH: (&str, &str) = ("_method", "patch");
const DELETE: (&str, &str) = ("_method", "delete");

/// Today, as the database writes it. The households have no time zone, so it is that of UTC.
fn day(offset: i64) -> String {
    let now = app::clock::unix(app::clock::now());
    let now = jiff::Timestamp::from_second(i64::try_from(now).unwrap()).unwrap();
    let date = jiff::tz::TimeZone::UTC.to_datetime(now).date();
    let days = jiff::Span::new().days(offset);
    date.checked_add(days).unwrap().to_string()
}

impl Browser {
    /// Adds an account and returns its address.
    pub fn add(&mut self, path: &str, name: &str, balance: &str) -> String {
        let form = [("account[name]", name), ("account[balance]", balance)];
        let page = self.post(path, &form);
        assert_eq!(page.status, 303, "{}", page.body);
        page.location
    }
}

fn id(path: &str) -> &str {
    path.rsplit('/').next().unwrap()
}

/// The first address in a page with this start and an id after it.
fn link(page: &str, start: &str) -> String {
    let quoted = format!("\"{start}");
    let rest = page.split(&quoted).skip(1);
    let mut ids = rest.filter_map(|rest| rest.split('"').next());
    let id = ids
        .find(|id| id.len() == 36)
        .unwrap_or_else(|| panic!("no {start}"));
    format!("{start}{id}")
}

#[test]
fn forms_for_accounts() {
    let server = Server::start("accounts", PEOPLE);
    let mut browser = server.signed_in("admin@one.test");
    let page = browser
        .get("/accounts/new?classification=liability&return_to=%2Faccounts")
        .body;
    assert!(page.contains("Credit Card") && !page.contains("Vehicle"));
    assert!(page.contains("/credit_cards/new?step=method_select&#38;return_to=%2Faccounts"));
    assert!(!page.contains("Loan") && !page.contains("Other"));
    for kind in [
        "depositories",
        "investments",
        "cryptos",
        "etfs",
        "credit_cards",
    ] {
        let path = format!("/{kind}/new");
        let page = browser.get(&path);
        assert!(page.status == 200 && page.body.contains("<html"), "{path}");
        let part = browser.send("GET", &path, "Turbo-Frame: modal\r\n", "");
        assert!(
            part.body.contains("account[name]") && !part.body.contains("<html"),
            "{path}"
        );
    }

    // Mistakes are explained, and nothing is saved.
    let count = "SELECT count(*) FROM accounts";
    for (path, field, value, problem) in [
        (
            "/depositories",
            "account[name]",
            " ",
            "Name can&#39;t be blank",
        ),
        (
            "/depositories",
            "account[balance]",
            "x",
            "Balance is not a number",
        ),
        (
            "/depositories",
            "account[currency]",
            "XXX",
            "Currency is not valid",
        ),
        (
            "/depositories",
            "account[subtype]",
            "x",
            "Subtype is not valid",
        ),
        (
            "/credit_cards",
            "account[accountable_attributes][available_credit]",
            "-5",
            "Credit limit must be greater than or equal to 0",
        ),
        (
            "/credit_cards",
            "account[accountable_attributes][expiration_date]",
            "13/31",
            "Expiration date is not valid",
        ),
        (
            "/cryptos",
            "account[accountable_attributes][bitcoin_amount]",
            "a",
            "Amount (BTC) is not valid",
        ),
        (
            "/etfs",
            "account[accountable_attributes][symbol]",
            "",
            "Ticker can&#39;t be blank",
        ),
    ] {
        let form = [
            ("account[name]", "Typed <name>"),
            ("account[balance]", "5"),
            ("account[accountable_attributes][bitcoin_amount]", "1"),
            ("account[accountable_attributes][shares]", "1"),
            (field, value),
        ];
        let page = browser.post(path, &form);
        assert_eq!(page.status, 422, "{path} {value}");
        assert!(page.body.contains(problem), "{problem}");
        if field != "account[name]" {
            assert!(
                page.body.contains("Typed &#60;name&#62;"),
                "{path} {value}: keeps what was typed"
            );
        }
    }
    assert_eq!(server.value(count), 0);

    // The page to return to is never on another site.
    for (to, wanted) in [
        ("/accounts", "/accounts"),
        ("//evil.test", "/accounts/"),
        ("https://evil.test", "/accounts/"),
    ] {
        let form = [
            ("account[name]", "Cash"),
            ("account[balance]", "12.34"),
            ("account[currency]", "EUR"),
            ("account[subtype]", "savings"),
            ("account[return_to]", to),
        ];
        let page = browser.post("/depositories", &form);
        assert!(page.location.starts_with(wanted), "{to}: {}", page.location);
        assert_eq!(page.location == wanted, to == wanted, "{to}");
    }
    assert!(
        browser
            .get("/accounts")
            .body
            .contains("Depository account created")
    );
    assert_eq!(
        server.value("SELECT count(*) FROM accounts WHERE balance = 123400 AND currency = 'EUR' AND subtype = 'savings'"),
        3
    );

    let form = [
        ("account[name]", "Card"),
        ("account[balance]", "600"),
        ("account[accountable_attributes][available_credit]", "1200"),
        ("account[accountable_attributes][expiration_date]", "2/31"),
    ];
    let card = browser.post("/credit_cards", &form).location;
    let page = browser.get(&format!("/credit_cards/{}/edit", id(&card)));
    assert!(page.body.contains("value=\"Card\"") && page.body.contains("value=\"1200\""));
    assert!(page.body.contains("value=\"02/31\""));
    let page = browser.get(&format!("{card}?tab=overview")).body;
    for text in [
        "Total Spent",
        "$600.00",
        "Credit Limit",
        "$1,200.00",
        "02/31",
    ] {
        assert!(page.contains(text), "{text}");
    }

    // Only the name is new. The balance is not touched, although the form sends it.
    let wallet = browser.add("/depositories", "Wallet", "100");
    let edit = format!("/depositories/{}", id(&wallet));
    assert!(
        browser
            .get(&format!("{edit}/edit"))
            .body
            .contains("value=\"Wallet\"")
    );
    assert!(
        browser
            .get(&format!("{edit}/edit"))
            .body
            .contains("value=\"100.00\"")
    );
    let entries = "SELECT sum(amount) FROM entries e JOIN accounts a ON a.id = e.account_id WHERE a.name = 'Purse'";
    let form = [
        PATCH,
        ("account[name]", "Purse"),
        ("account[balance]", "100.00"),
    ];
    assert_eq!(browser.post(&edit, &form).location, wallet);
    assert!(
        browser
            .get(&wallet)
            .body
            .contains("Depository account updated")
    );
    assert_eq!(server.value(entries), 1_000_000);
    let form = [
        PATCH,
        ("account[name]", "Purse"),
        ("account[balance]", "150"),
    ];
    browser.post(&edit, &form);
    assert_eq!(
        server.value(entries),
        1_500_000,
        "the opening balance fits to the new one"
    );
    assert_eq!(
        server.value("SELECT balance FROM accounts WHERE name = 'Purse'"),
        1_500_000
    );
    // The form of another kind does not work.
    assert_eq!(
        browser
            .get(&format!("/credit_cards/{}/edit", id(&wallet)))
            .status,
        404
    );
}

#[test]
fn values_that_follow_from_prices() {
    let server = Server::start("prices", PEOPLE);
    let mut browser = server.signed_in("admin@one.test");
    let coins = "account[accountable_attributes][bitcoin_amount]";
    let page = browser.post("/cryptos", &[("account[name]", "Coins"), (coins, "0,0125")]);
    let coin_page = page.location;
    let balance = "SELECT balance FROM accounts WHERE name = 'Coins' AND currency = 'IDR'";
    assert_eq!(server.value(balance), 20_000_000 * 10_000);
    let edit = format!("/cryptos/{}", id(&coin_page));
    assert!(browser.get(&format!("{edit}/edit")).body.contains("0.0125"));
    browser.post(
        &edit,
        &[PATCH, ("account[name]", "Coins"), (coins, "0.025")],
    );
    assert_eq!(server.value(balance), 40_000_000 * 10_000);

    let (symbol, shares) = (
        "account[accountable_attributes][symbol]",
        "account[accountable_attributes][shares]",
    );
    let form = |symbol_text: &'static str, count| {
        [
            ("account[name]", "Fund"),
            (symbol, symbol_text),
            (shares, count),
        ]
    };
    let page = browser.post("/etfs", &form("down", "1"));
    assert_eq!(page.status, 422);
    assert!(page.body.contains("Price API returned HTTP 503 for DOWN"));
    assert_eq!(server.value("SELECT count(*) FROM etfs"), 0);
    let fund = browser.post("/etfs", &form("vti", "2.5")).location;
    let balance = "SELECT balance FROM accounts WHERE name = 'Fund'";
    assert_eq!(server.value(balance), 12_020_000 * 10_000);

    // Without a price, the shares are saved, and the value stays.
    let edit = format!("/etfs/{}", id(&fund));
    let page = browser.post(&edit, &[PATCH, (symbol, "DOWN"), (shares, "3")]);
    assert_eq!(page.location, fund);
    let page = browser.get(&fund).body;
    assert!(
        page.contains(
            "Saved shares, but the value could not be updated: Price API returned HTTP 503"
        )
    );
    assert_eq!(server.value("SELECT shares FROM etfs"), 3_000_000);
    assert_eq!(server.value(balance), 12_020_000 * 10_000);
}

/// Accounts of the kinds that were dropped can be in a database of the Rails app.
#[test]
fn accounts_of_dropped_kinds_count_but_cannot_be_added_or_changed() {
    let sql = "
        INSERT INTO properties (id, created_at, updated_at) VALUES (unhex(printf('%032x', 1)), '', '');
        INSERT INTO loans (id, created_at, updated_at) VALUES (unhex(printf('%032x', 2)), '', '');
        INSERT INTO accounts (id, family_id, name, accountable_type, accountable_id, status, balance, currency, created_at, updated_at)
        VALUES (unhex(printf('%032x', 25)), unhex(printf('%032x', 1)), 'House', 'Property', unhex(printf('%032x', 1)), 'active', 5000000, 'USD', '', ''),
               (unhex(printf('%032x', 26)), unhex(printf('%032x', 1)), 'Mortgage', 'Loan', unhex(printf('%032x', 2)), 'active', 2000000, 'USD', '', ''),
               (unhex(printf('%032x', 27)), unhex(printf('%032x', 1)), 'Half done', 'Property', NULL, 'draft', 0, 'USD', '', '');
        INSERT INTO valuations (id, kind, created_at, updated_at) VALUES
               (unhex(printf('%032x', 1)), 'opening_anchor', '', ''), (unhex(printf('%032x', 2)), 'opening_anchor', '', '');
        INSERT INTO entries (account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
        VALUES (unhex(printf('%032x', 25)), 'Valuation', unhex(printf('%032x', 1)), 5000000, 'USD', '2026-01-02', 'Start', '', ''),
               (unhex(printf('%032x', 26)), 'Valuation', unhex(printf('%032x', 2)), 2000000, 'USD', '2026-01-02', 'Start', '', '');";
    let server = Server::start("dropped-kinds", &format!("{PEOPLE}{sql}"));
    let mut browser = server.signed_in("admin@one.test");
    let page = browser.get("/").body;
    assert!(page.contains("House") && page.contains("$300.00"));
    let page = browser.get("/accounts").body;
    assert!(page.contains("House") && page.contains("Mortgage") && page.contains("Half done"));
    assert!(!page.contains("/edit\""));
    let house = path("/accounts", 25, "");
    let page = browser.get(&house);
    assert_eq!(page.status, 200);
    assert!(page.body.contains("Delete account") && !page.body.contains("/edit\""));
    for kind in [
        "properties",
        "vehicles",
        "loans",
        "other_assets",
        "other_liabilities",
    ] {
        for path in [
            format!("/{kind}/new"),
            format!("/{kind}/{}/edit", id(&house)),
        ] {
            assert_eq!(browser.get(&path).status, 404, "{path}");
        }
        let form = [("account[name]", "New"), ("account[balance]", "1")];
        assert_eq!(browser.post(&format!("/{kind}"), &form).status, 404);
    }
    browser.post(&house, &[DELETE]);
    assert_eq!(server.value("SELECT count(*) FROM properties"), 0);
}

#[test]
fn balance_updates() {
    let server = Server::start("valuations", PEOPLE);
    let mut browser = server.signed_in("admin@one.test");
    let account = browser.add("/depositories", "Wallet", "100");
    let count = "SELECT count(*) FROM valuations WHERE kind = 'reconciliation'";
    let balance = "SELECT balance FROM accounts";
    let form = |date, amount| {
        [
            ("entry[account_id]", id(&account).to_owned()),
            ("entry[date]", date),
            ("entry[amount]", String::from(amount)),
        ]
    };
    let send = |browser: &mut Browser, path: &str, form: &[(&str, String)]| {
        let form: Vec<_> = form
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        browser.post(path, &form)
    };

    let page = browser.get(&format!("/valuations/new?account_id={}", id(&account)));
    assert!(page.body.contains(&day(0)));
    let page = send(
        &mut browser,
        "/valuations/confirm_create",
        &form(day(-3), "250.75"),
    );
    assert!(page.status == 200 && page.body.contains("$250.75"));
    assert_eq!(server.value(count), 0, "only a preview");
    for (date, amount, problem) in [
        ("x".into(), "1", "Date is not valid"),
        (day(0), "", "Amount is not a number"),
        ("1980-01-01".into(), "1", "within the last 30 years"),
    ] {
        for path in ["/valuations/confirm_create", "/valuations"] {
            let page = send(&mut browser, path, &form(date.clone(), amount));
            assert!(
                page.status == 422 && page.body.contains(problem),
                "{problem}"
            );
        }
    }
    assert_eq!(server.value(count), 0);

    // A second one on the same day replaces the first.
    for amount in ["200", "250.75"] {
        let page = send(&mut browser, "/valuations", &form(day(-3), amount));
        assert_eq!(page.location, account);
    }
    send(&mut browser, "/valuations", &form(day(-1), "300"));
    assert_eq!((server.value(count), server.value(balance)), (2, 3_000_000));

    let page = browser.get(&account).body;
    assert!(page.contains("Manual balance update") && page.contains("Adjustments"));
    // The newest is the first.
    let entry = link(&page, "/valuations/");
    let entry = entry.as_str();
    assert!(browser.get(entry).body.contains("$300.00"));
    let taken = form(day(-3), "1");
    let page = send(&mut browser, &format!("{entry}/confirm_update"), &taken);
    assert!(page.status == 422 && page.body.contains("already a balance update on this date"));
    let mut taken = taken.to_vec();
    taken.push(("_method", "patch".into()));
    assert_eq!(send(&mut browser, entry, &taken).status, 422);

    let mut new = form(day(-2), "310").to_vec();
    let page = send(&mut browser, &format!("{entry}/confirm_update"), &new);
    assert!(page.body.contains("$310.00") && page.body.contains(&format!("action=\"{entry}\"")));
    new.push(("_method", "patch".into()));
    assert_eq!(send(&mut browser, entry, &new).location, account);
    assert_eq!((server.value(count), server.value(balance)), (2, 3_100_000));

    // Notes are saved while somebody types.
    let accept = "Accept: text/vnd.turbo-stream.html\r\n";
    let page = browser.send("POST", entry, accept, "_method=patch&entry[notes]=Counted");
    assert_eq!((page.status, page.body.as_str()), (200, ""));
    assert!(browser.get(entry).body.contains("Counted</textarea>"));
    assert_eq!(server.value(balance), 3_100_000);

    browser.post(entry, &[DELETE]);
    assert_eq!((server.value(count), server.value(balance)), (1, 2_507_500));
    assert_eq!(browser.get(entry).status, 404);
}

/// Purchases and sales can be in data from the Rails app. They are shown and counted, but not changed in the app.
#[test]
fn imported_trades_are_only_shown() {
    let trade = "
        INSERT INTO accounts (id, family_id, name, accountable_type, balance, cash_balance, currency, created_at, updated_at)
        VALUES (unhex(printf('%032x', 25)), unhex(printf('%032x', 1)), 'Broker', 'Investment', 0, 0, 'USD', '', '');
        INSERT INTO securities (id, ticker, offline, created_at, updated_at)
        VALUES (unhex(printf('%032x', 1)), 'ACME', 1, '', '');
        INSERT INTO trades (id, security_id, qty, price, currency, created_at, updated_at)
        VALUES (unhex(printf('%032x', 1)), unhex(printf('%032x', 1)), 20000, 30000, 'USD', '', '');
        INSERT INTO entries (account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
        VALUES (unhex(printf('%032x', 25)), 'Trade', unhex(printf('%032x', 1)), 60000, 'USD', '2026-01-02', 'Buy ACME', '', '');";
    let server = Server::start("trades", &format!("{PEOPLE}{trade}"));
    let mut browser = server.signed_in("admin@one.test");
    let broker = path("/accounts", 25, "");
    let page = browser.get(&format!("{broker}?tab=holdings"));
    assert_eq!(page.status, 200);
    assert!(page.body.contains("Buy ACME") && page.body.contains("/transactions/new?account_id="));
    assert!(!page.body.contains("/trades") && !page.body.contains("\"/holdings"));
    // Two shares for three dollars each.
    let holding = "SELECT amount FROM holdings ORDER BY date DESC LIMIT 1";
    assert_eq!(server.value(holding), 60_000);
    for gone in ["/trades/new", "/holdings"] {
        let page = browser.get(&format!("{gone}?account_id={}", id(&broker)));
        assert_eq!(page.status, 404, "{gone}");
    }
}

#[test]
fn the_list_of_accounts() {
    let linked = "
        INSERT INTO plaid_items (id, family_id, access_token, plaid_id, name, created_at, updated_at)
        VALUES (unhex(printf('%032x', 60)), unhex(printf('%032x', 1)), 'token', 'item', 'First Bank', '', '');
        INSERT INTO plaid_accounts (id, plaid_item_id, plaid_id, plaid_type, currency, name, created_at, updated_at)
        VALUES (unhex(printf('%032x', 61)), unhex(printf('%032x', 60)), 'a', 'depository', 'USD', 'Linked', '', '');
        UPDATE accounts SET plaid_account_id = unhex(printf('%032x', 61)) WHERE id = unhex(printf('%032x', 20));";
    let sql = format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{linked}");
    let server = Server::start("account-list", &sql);
    let mut browser = server.signed_in("member@one.test");
    let page = browser.get("/accounts").body;
    assert!(page.contains("Other accounts") && !page.contains("Secret"));
    let (linked, card) = (path("/accounts", 20, ""), path("/accounts", 21, ""));

    // An account that was linked to a bank, in imported data.
    let page = browser.get(&linked).body;
    assert!(
        page.contains("Lunch &#60;b&#62;")
            && !page.contains("New balance")
            && !page.contains("Delete account")
    );
    browser.post(&linked, &[DELETE]);
    assert!(
        browser
            .get("/accounts")
            .body
            .contains("Cannot delete a linked account")
    );

    // A search also finds amounts, and the frame gets only the list.
    let page = browser.get(&format!("{card}?q%5Bsearch%5D=refund")).body;
    assert!(page.contains("Refund") && !page.contains("Received"));
    let page = browser
        .get(&format!("{card}?q%5Bsearch%5D=50&page=99"))
        .body;
    assert!(page.contains("Received") && !page.contains(">Refund<"));
    let frame = format!("Turbo-Frame: entries_account_{}\r\n", id(&card));
    let part = browser.send("GET", &card, &frame, "").body;
    assert!(part.contains("Refund") && !part.contains("<html"));

    let status = "SELECT count(*) FROM accounts WHERE status = 'disabled'";
    for disabled in [1, 0] {
        browser.post(&format!("{card}/toggle_active"), &[PATCH]);
        assert_eq!(server.value(status), disabled);
    }
    assert_eq!(
        browser.post("/accounts/sync_all", &[]).location,
        "/accounts"
    );
    assert_eq!(browser.post(&format!("{card}/sync"), &[]).location, card);

    // Nothing of the account is left, but the other half of its transfer is.
    browser.post(&card, &[DELETE]);
    assert!(browser.get("/accounts").body.contains("Account deleted"));
    assert_eq!(browser.get(&card).status, 404);
    for (table, left) in [
        ("accounts", 2),
        ("entries", 3),
        ("transactions", 3),
        ("transfers", 0),
    ] {
        assert_eq!(
            server.value(&format!("SELECT count(*) FROM {table}")),
            left,
            "{table}"
        );
    }
    let orphans = "SELECT count(*) FROM balances WHERE account_id NOT IN (SELECT id FROM accounts)";
    assert_eq!(server.value(orphans), 0);

    assert!(
        browser
            .get("/currencies/JPY.json")
            .body
            .contains(r#""step":1"#)
    );
    assert_eq!(browser.get("/currencies/XXX.json").status, 404);
}

#[test]
fn activity_has_thirty_entries_on_a_page() {
    let many = "
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 35)
        INSERT INTO transactions (id, kind, created_at, updated_at)
        SELECT unhex(printf('%032x', 100 + i)), 'standard', '', '' FROM n;
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 35)
        INSERT INTO entries (id, account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
        SELECT unhex(printf('%032x', 100 + i)), unhex(printf('%032x', 20)), 'Transaction',
          unhex(printf('%032x', 100 + i)), 100, 'USD', '2026-01-02', printf('Entry %02d', i), '', '' FROM n;";
    let sql = format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{many}");
    let server = Server::start("activity-pages", &sql);
    let mut browser = server.signed_in("member@one.test");
    let account = path("/accounts", 20, "");
    let entries = |page: &str| page.matches("data-entry-id=").count();

    let first = browser.get(&account).body;
    assert_eq!(entries(&first), 30);
    assert!(
        first.contains("<option value=\"30\" selected>30</option>")
            && first.contains("page=2&#38;per_page=30")
    );
    let second = browser.get(&format!("{account}?page=2")).body;
    assert_eq!(entries(&second), 7);
    let chosen = browser.get(&format!("{account}?per_page=10")).body;
    assert_eq!(entries(&chosen), 10);
}

#[test]
fn accounts_of_another_household_do_not_exist() {
    let server = Server::start("strangers", PEOPLE);
    let mut owner = server.signed_in("admin@one.test");
    let bank = owner.add("/depositories", "Bank", "5000");
    let today = day(0);
    let form = [
        ("entry[date]", today.as_str()),
        ("entry[amount]", "1"),
        ("entry[account_id]", id(&bank)),
        ("account[name]", "Stolen"),
        ("account[balance]", "1"),
    ];
    let valuation = link(&owner.get(&bank).body, "/valuations/");
    let edit = format!("/depositories/{}", id(&bank));

    let mut stranger = server.signed_in("admin@two.test");
    let pages = [
        bank.clone(),
        format!("{edit}/edit"),
        format!("/valuations/new?account_id={}", id(&bank)),
        valuation.clone(),
    ];
    for path in &pages {
        assert_eq!(owner.get(path).status, 200, "{path}");
        assert_eq!(stranger.get(path).status, 404, "{path}");
    }
    let count = "SELECT (SELECT count(*) FROM entries) * 1000000 + (SELECT count(*) FROM accounts) * 1000
        + (SELECT count(*) FROM accounts WHERE name = 'Stolen' OR status = 'disabled') + (SELECT sum(amount) FROM entries) * 100000000";
    let before = server.value(count);
    for (method, path) in [
        ("post", format!("{bank}/sync")),
        ("patch", format!("{bank}/toggle_active")),
        ("delete", bank.clone()),
        ("patch", edit),
        ("post", "/valuations/confirm_create".into()),
        ("post", "/valuations".into()),
        ("post", format!("{valuation}/confirm_update")),
        ("patch", valuation.clone()),
        ("delete", valuation),
    ] {
        let mut form = form.to_vec();
        form.push(("_method", method));
        assert_eq!(stranger.post(&path, &form).status, 404, "{method} {path}");
    }
    assert_eq!(server.value(count), before);
}
