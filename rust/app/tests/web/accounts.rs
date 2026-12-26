//! Accounts, balance updates, trades and holdings.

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
    fn add(&mut self, path: &str, name: &str, balance: &str) -> String {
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
    assert!(page.contains("/loans/new?step=method_select&#38;return_to=%2Faccounts"));
    for (kind, _) in [
        ("depositories", "Cash"),
        ("investments", ""),
        ("cryptos", ""),
        ("etfs", ""),
        ("properties", ""),
        ("vehicles", ""),
        ("other_assets", ""),
        ("credit_cards", ""),
        ("loans", ""),
        ("other_liabilities", ""),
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
            "/loans",
            "account[accountable_attributes][initial_balance]",
            "",
            "Original loan balance can&#39;t be blank",
        ),
        (
            "/loans",
            "account[accountable_attributes][term_months]",
            "-5",
            "Term (months) must be greater than or equal to 0",
        ),
        (
            "/vehicles",
            "account[accountable_attributes][mileage_unit]",
            "x",
            "Unit is not valid",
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
            ("account[accountable_attributes][initial_balance]", "7"),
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

    // A loan starts with what was borrowed.
    let form = [
        ("account[name]", "House"),
        ("account[balance]", "600"),
        ("account[accountable_attributes][initial_balance]", "1200"),
        ("account[accountable_attributes][interest_rate]", "0"),
        ("account[accountable_attributes][rate_type]", "fixed"),
        ("account[accountable_attributes][term_months]", "12"),
    ];
    let loan = browser.post("/loans", &form).location;
    let page = browser.get(&format!("/loans/{}/edit", id(&loan))).body;
    assert!(
        page.contains("value=\"fixed\" selected")
            && !page.contains("value=\"adjustable\" selected")
    );
    assert!(page.contains("value=\"House\"") && page.contains("value=\"1200\""));
    let page = browser.get(&format!("{loan}?tab=overview")).body;
    for text in [
        "Original Principal",
        "$1,200.00",
        "0.000%",
        "$100.00",
        "1 year",
        "Fixed",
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
        browser.get(&format!("/loans/{}/edit", id(&wallet))).status,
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

#[test]
fn a_property_is_a_draft_until_all_steps_are_done() {
    let server = Server::start("property", PEOPLE);
    let mut browser = server.signed_in("admin@one.test");
    let form = [
        ("account[name]", "House"),
        ("account[subtype]", "townhouse"),
        ("account[accountable_attributes][area_value]", "120"),
        ("account[accountable_attributes][area_unit]", "sqm"),
    ];
    assert_eq!(browser.post("/properties", &form[1..]).status, 422);
    let value = browser.post("/properties", &form).location;
    let path = value.strip_suffix("/balances").unwrap().to_owned();
    let draft = "SELECT count(*) FROM accounts WHERE status = 'draft'";
    assert_eq!(server.value(draft), 1);
    assert!(browser.get("/accounts").body.contains("Complete setup"));
    assert_eq!(browser.get(&value).status, 200);

    let page = browser.post(
        &format!("{path}/update_balances"),
        &[PATCH, ("account[balance]", "x")],
    );
    assert_eq!(page.status, 422);
    let page = browser.post(
        &format!("{path}/update_balances"),
        &[PATCH, ("account[balance]", "5000")],
    );
    assert_eq!(page.location, format!("{path}/address"));
    let address = |code| {
        [
            PATCH,
            ("property[address_attributes][line1]", "1 Main <Street>"),
            ("property[address_attributes][postal_code]", code),
        ]
    };
    let to = format!("{path}/update_address");
    assert_eq!(browser.post(&to, &address("ABC")).status, 422);
    assert_eq!(server.value(draft), 1);
    let account = browser.post(&to, &address("12345")).location;
    assert_eq!(account, format!("/accounts/{}", id(&path)));
    assert_eq!(server.value(draft), 0);
    let page = browser.get(&format!("{account}?tab=overview")).body;
    for text in [
        "1 Main &#60;Street&#62;, 12345",
        "120 sqm",
        "$5,000.00",
        "Property account created",
    ] {
        assert!(page.contains(text), "{text}");
    }

    // Afterwards every step is saved on its own.
    let page = browser.post(
        &format!("{path}/update_balances"),
        &[PATCH, ("account[balance]", "6000")],
    );
    assert!(page.status == 200 && page.body.contains("Balance updated successfully."));
    let page = browser.post(
        &path,
        &[
            PATCH,
            ("account[name]", "Home"),
            ("account[subtype]", "condominium"),
        ],
    );
    assert!(page.status == 200 && page.body.contains("Property details updated successfully."));
    assert!(
        page.body.contains("value=\"120\""),
        "what was not sent stays"
    );
    assert!(
        browser
            .get(&format!("{path}/edit"))
            .body
            .contains("value=\"Home\"")
    );
    assert_eq!(server.value("SELECT count(*) FROM addresses"), 1);
    assert_eq!(
        server.value("SELECT balance FROM accounts WHERE name = 'Home'"),
        60_000_000
    );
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

#[test]
fn trades_and_holdings() {
    let server = Server::start("trades", PEOPLE);
    let mut browser = server.signed_in("admin@one.test");
    let bank = browser.add("/depositories", "Bank", "5000");
    let broker = browser.add("/investments", "Broker", "10000");
    let path = format!("/trades?account_id={}", id(&broker));
    let today = day(0);
    let trade = |browser: &mut Browser, fields: &[(&str, &str)]| {
        let mut form = vec![("model[date]", today.as_str()), ("model[currency]", "USD")];
        form.extend(fields);
        browser.post(&path, &form)
    };
    let shares = |kind, count, price| {
        [
            ("model[type]", kind),
            ("model[manual_ticker]", " acme "),
            ("model[qty]", count),
            ("model[price]", price),
        ]
    };

    let entries = "SELECT count(*) FROM entries WHERE entryable_type <> 'Valuation'";
    let other = |id| {
        [
            ("model[type]", "deposit"),
            ("model[amount]", "5"),
            ("model[transfer_account_id]", id),
        ]
    };
    for (form, problem) in [
        (
            shares("buy", "0", "1").to_vec(),
            "Quantity must be greater than 0",
        ),
        (
            shares("buy", "-1", "1").to_vec(),
            "Quantity must be greater than 0",
        ),
        (shares("sell", "1", "x").to_vec(), "Price is not a number"),
        (
            vec![("model[type]", "buy"), ("model[qty]", "1")],
            "Ticker symbol can&#39;t be blank",
        ),
        (
            vec![("model[type]", "interest"), ("model[amount]", "0")],
            "Amount must be greater than 0",
        ),
        (vec![("model[type]", "gift")], "Type is not valid"),
        (
            vec![
                ("model[type]", "interest"),
                ("model[amount]", "1"),
                ("model[currency]", "?"),
            ],
            "Currency is not valid",
        ),
        (other(id(&broker)).to_vec(), "Transfer account is not valid"),
        (other("nonsense").to_vec(), "Transfer account is not valid"),
    ] {
        let page = trade(&mut browser, &form);
        assert_eq!(page.status, 422, "{problem}");
        assert!(page.body.contains(problem), "{problem}");
    }
    assert_eq!(server.value(entries), 0);

    assert_eq!(
        trade(&mut browser, &shares("buy", "10", "100")).location,
        broker
    );
    trade(&mut browser, &shares("sell", "4", "110"));
    trade(&mut browser, &other(id(&bank)));
    assert_eq!(server.value(entries), 4);
    assert_eq!(server.value("SELECT count(*) FROM transfers"), 1);
    assert_eq!(
        server.value("SELECT balance FROM accounts WHERE name = 'Bank'"),
        49_950_000
    );
    let cash = "SELECT cash_balance FROM accounts WHERE name = 'Broker'";
    // 10,000 - 10 × 100 + 4 × 110 + 5
    assert_eq!(server.value(cash), 94_450_000);

    let list = format!("/holdings?account_id={}", id(&broker));
    let page = browser
        .send("GET", &list, "Turbo-Frame: holdings_account_x\r\n", "")
        .body;
    assert!(page.contains("6.0 shares") && page.contains("ACME") && page.contains("$9,445.00"));
    let holding = link(&page, "/holdings/");
    let page = browser.get(&holding).body;
    assert!(
        page.contains("10.0 shares of ACME at $100.00")
            && page.contains("-4.0 shares of ACME at $110.00")
    );

    // The drawer of a trade saves each part by itself.
    let page = browser.get(&broker).body;
    let sale = link(&page, "/trades/");
    assert!(browser.get(&sale).body.contains("Sell"));
    let accept = "Accept: text/vnd.turbo-stream.html\r\n";
    let form = format!(
        "_method=patch&entry[date]={today}&entry[nature]=inflow&entry[entryable_attributes][qty]=5&entry[entryable_attributes][price]=110"
    );
    let page = browser.send("POST", &sale, accept, &form);
    assert!(page.body.contains("turbo-stream") && page.body.contains("-$550.00"));
    assert_eq!(server.value(cash), 95_550_000);
    let page = browser.send("POST", &sale, accept, &form.replace("=5&", "=0&"));
    assert!(page.status == 422 && page.body.contains("Quantity must be greater than 0"));
    browser.send("POST", &sale, accept, "_method=patch&entry[notes]=Why");
    browser.send(
        "POST",
        &sale,
        accept,
        "_method=patch&entry[excluded]=0&entry[excluded]=1",
    );
    let kept = "SELECT count(*) FROM entries e JOIN trades t ON t.id = e.entryable_id
        WHERE t.qty = -50000 AND e.notes = 'Why' AND e.excluded = 1";
    assert_eq!(server.value(kept), 1);

    browser.post(&sale, &[DELETE]);
    assert_eq!(server.value(cash), 90_050_000);
    let page = browser.get(&list).body;
    browser.post(&link(&page, "/holdings/"), &[DELETE]);
    assert_eq!(server.value("SELECT count(*) FROM trades"), 0);
    assert_eq!(server.value("SELECT count(*) FROM holdings"), 0);
    assert_eq!(server.value(cash), 100_050_000);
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
    assert!(
        page.contains("First Bank") && page.contains("Other accounts") && !page.contains("Secret")
    );
    let (linked, card) = (path("/accounts", 20, ""), path("/accounts", 21, ""));

    // A bank decides about its accounts.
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
fn accounts_of_another_household_do_not_exist() {
    let server = Server::start("strangers", PEOPLE);
    let mut owner = server.signed_in("admin@one.test");
    let bank = owner.add("/depositories", "Bank", "5000");
    let broker = owner.add("/investments", "Broker", "10000");
    let house = owner
        .post(
            "/properties",
            &[
                ("account[name]", "House"),
                ("account[subtype]", "townhouse"),
            ],
        )
        .location;
    let house = house.strip_suffix("/balances").unwrap();
    let today = day(0);
    let form = [
        ("model[date]", today.as_str()),
        ("model[currency]", "USD"),
        ("model[type]", "buy"),
        ("model[manual_ticker]", "ACME"),
        ("model[qty]", "1"),
        ("model[price]", "1"),
        ("model[amount]", "1"),
        ("entry[date]", today.as_str()),
        ("entry[amount]", "1"),
        ("entry[account_id]", id(&bank)),
        ("account[name]", "Stolen"),
        ("account[balance]", "1"),
        ("account[subtype]", "townhouse"),
    ];
    let trades = format!("/trades?account_id={}", id(&broker));
    assert_eq!(owner.post(&trades, &form).status, 303);
    let trade = link(&owner.get(&broker).body, "/trades/");
    let holdings = format!("/holdings?account_id={}", id(&broker));
    let holding = link(&owner.get(&holdings).body, "/holdings/");
    let valuation = link(&owner.get(&bank).body, "/valuations/");
    let edit = format!("/depositories/{}", id(&bank));

    let mut stranger = server.signed_in("admin@two.test");
    let pages = [
        bank.clone(),
        format!("{edit}/edit"),
        format!("{house}/edit"),
        format!("{house}/balances"),
        format!("{house}/address"),
        format!("/valuations/new?account_id={}", id(&bank)),
        format!("/trades/new?account_id={}", id(&broker)),
        trade.clone(),
        holdings,
        holding.clone(),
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
        ("patch", house.to_owned()),
        ("patch", format!("{house}/update_balances")),
        ("patch", format!("{house}/update_address")),
        ("post", "/valuations/confirm_create".into()),
        ("post", "/valuations".into()),
        ("post", format!("{valuation}/confirm_update")),
        ("patch", valuation.clone()),
        ("delete", valuation),
        ("post", trades),
        ("patch", trade.clone()),
        ("delete", trade),
        ("delete", holding),
    ] {
        let mut form = form.to_vec();
        form.push(("_method", method));
        assert_eq!(stranger.post(&path, &form).status, 404, "{method} {path}");
    }
    assert_eq!(server.value(count), before);

    // Money cannot be moved from or to it either.
    let own = stranger.add("/investments", "Own", "5");
    let mut form = form.to_vec();
    form.extend([
        ("model[type]", "deposit"),
        ("model[transfer_account_id]", id(&bank)),
    ]);
    let page = stranger.post(&format!("/trades?account_id={}", id(&own)), &form);
    assert!(page.status == 422 && page.body.contains("Transfer account is not valid"));
}
