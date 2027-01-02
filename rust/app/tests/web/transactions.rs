//! The list of transactions and its forms.

use app::db::Database;
use app::model::period::today;

use super::{ACCOUNTS, ADMIN_ID, Browser, PEOPLE, Page, Server, TRANSACTIONS, path};

const STREAM: &str =
    "Accept: text/vnd.turbo-stream.html, text/html\r\nOrigin: http://maybe.test\r\n";
const FRAME: &str = "Turbo-Frame: modal\r\n";

/// More for the first household: a merchant, an income category, and a merchant that came from a bank.
const LABELS: &str = "
    INSERT INTO merchants (id, family_id, name, type, created_at, updated_at) VALUES
      (unhex(printf('%032x', 63)), unhex(printf('%032x', 1)), 'Corner Shop', 'FamilyMerchant', '', ''),
      (unhex(printf('%032x', 64)), unhex(printf('%032x', 2)), 'Their Shop', 'FamilyMerchant', '', '');
    INSERT INTO categories (id, family_id, name, classification, created_at, updated_at)
    VALUES (unhex(printf('%032x', 52)), unhex(printf('%032x', 1)), 'Salary', 'income', '', '');";

fn start(name: &str, more: &str) -> Server {
    Server::start(
        name,
        &format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}{LABELS}{more}"),
    )
}

fn id(number: u32) -> String {
    path("", number, "")[1..].to_owned()
}

fn send(browser: &mut Browser, path: &str, headers: &str, form: &[(&str, &str)]) -> Page {
    let mut body = form_urlencoded::Serializer::new(String::new());
    let body = body.extend_pairs(form).finish();
    browser.send("POST", path, &format!("{STREAM}{headers}"), &body)
}

/// The names in the list, from top to bottom.
fn names(page: &str) -> Vec<&str> {
    let rows = page
        .split("data-turbo-frame=\"drawer\" data-turbo-prefetch=\"false\" href=\"/trans")
        .skip(1);
    let name = |row: &str| row.split_once('>').unwrap().1.len();
    rows.map(|row| {
        let text = &row[row.len() - name(row)..];
        text.split('<').next().unwrap()
    })
    .collect()
}

#[test]
fn the_list_has_filters_and_remembers_them() {
    let server = start("list", "");
    let mut browser = server.signed_in("admin@one.test");
    let page = browser.get("/transactions").body;
    // Both halves of the transfer are one row.
    assert_eq!(
        names(&page),
        ["Paid", "Lunch &#60;b&#62;", "Refund"],
        "{page}"
    );
    // The totals are about this month, the list is not.
    assert!(page.contains(r#"id="total-transactions">0<"#));
    assert!(page.contains("Total transactions this month"));
    let since = browser.get("/transactions?q[start_date]=2026-01-01").body;
    assert!(since.contains(r#"id="total-transactions">4<"#));
    assert!(!since.contains("this month"));
    assert!(
        since.contains(r#"id="total-income">$7.00<"#)
            && since.contains(r#"id="total-expense">$7.00<"#)
    );
    assert!(page.contains("+/- $50.00") && !page.contains("Secret"));

    // Transfers are not in the total of a day.
    assert!(page.contains(r#"-totals">$0.00<"#));

    for (query, found) in [
        ("q[search]=lunch", vec!["Lunch &#60;b&#62;"]),
        ("q[search]=%25", vec![]),
        ("q[search]=7", vec!["Lunch &#60;b&#62;", "Refund"]),
        ("q[types][]=income", vec!["Refund"]),
        ("q[types][]=transfer", vec!["Paid"]),
        (
            "q[types][]=income&q[types][]=expense",
            vec!["Lunch &#60;b&#62;", "Refund"],
        ),
        ("q[accounts][]=Card&q[types][]=transfer", vec!["Received"]),
        ("q[start_date]=2026-01-03", vec![]),
        (
            "q[end_date]=2026-01-02&q[amount]=7&q[amount_operator]=greater",
            vec!["Paid"],
        ),
        (
            "q[amount]=7&q[amount_operator]=equal",
            vec!["Lunch &#60;b&#62;", "Refund"],
        ),
        (
            "q[categories][]=Uncategorized",
            vec!["Lunch &#60;b&#62;", "Refund"],
        ),
        ("q[categories][]=Debt", vec![]),
        ("q[merchants][]=Corner+Shop", vec![]),
        ("q[account_ids][]=nonsense", vec![]),
    ] {
        let page = browser.get(&format!("/transactions?{query}"));
        assert_eq!((page.status, names(&page.body)), (200, found), "{query}");
    }

    // The next visit has the same filters, and a message is not lost on the way there.
    browser.get("/transactions?q[search]=lunch&q[types][]=expense&per_page=10");
    let page = browser.get("/transactions");
    let saved = "/transactions?q%5Bsearch%5D=lunch&q%5Btypes%5D%5B%5D=expense&per_page=10";
    assert_eq!((page.status, page.location.as_str()), (303, saved));
    browser.post(&path("/transactions", 33, ""), &[("_method", "delete")]);
    let page = browser.get("/transactions");
    assert!(browser.get(&page.location).body.contains("Entry deleted"));
    // Somebody else who is signed in has their own, and clearing them is remembered too.
    let mut other = server.signed_in("member@one.test");
    assert_eq!(other.get("/transactions").status, 200);
    browser.get("/transactions?clear_filters=true");
    assert_eq!(browser.get("/transactions").status, 200);
}

#[test]
fn the_form_starts_with_the_last_account_and_suggests_categories() {
    let server = start("suggest", "");
    let mut browser = server.signed_in("member@one.test");
    let (account, category) = (id(20), id(50));
    let chosen = format!("<option value=\"{account}\" selected>");
    let new = |browser: &mut Browser| browser.send("GET", "/transactions/new", FRAME, "").body;
    let suggested = |browser: &mut Browser, query: &str| {
        let page = browser.get(&format!("/transactions/suggestion?{query}"));
        assert_eq!(page.status, 200);
        page.body
    };
    assert!(!new(&mut browser).contains(&chosen));
    let none = r#"{"category":null}"#;
    assert_eq!(suggested(&mut browser, "nature=outflow&name=coffee"), none);

    let form = [
        ("entry[nature]", "outflow"),
        ("entry[name]", "Coffee"),
        ("entry[account_id]", account.as_str()),
        ("entry[amount]", "28.000"),
        ("entry[date]", "2026-01-05"),
        ("entry[category_id]", category.as_str()),
    ];
    let answer = browser.post("/transactions", &form);
    assert_eq!(answer.status, 303);
    // The browser deletes the message when it shows it, so nothing else takes it away.
    let cookie = answer
        .headers
        .lines()
        .find(|line| line.starts_with("set-cookie: flash="));
    let cookie = cookie.unwrap();
    assert!(
        cookie.contains("Max-Age=60") && !cookie.contains("HttpOnly"),
        "{cookie}"
    );
    suggested(&mut browser, "nature=outflow&name=coffee");
    assert!(
        browser
            .get("/transactions")
            .body
            .contains("Transaction created")
    );

    assert!(new(&mut browser).contains(&chosen));
    let found = format!(r#"{{"category":"{category}"}}"#);
    assert_eq!(
        suggested(&mut browser, "nature=outflow&name=+COFFEE"),
        found
    );
    // An expense says nothing about income, and another household sees nothing.
    assert_eq!(suggested(&mut browser, "nature=inflow&name=coffee"), none);
    assert_eq!(suggested(&mut browser, "nature=outflow&name="), none);
    let mut other = server.signed_in("admin@two.test");
    assert_eq!(suggested(&mut other, "nature=outflow&name=coffee"), none);
    assert!(!new(&mut other).contains(&account));
    // Pages have no cents for whole rupiah.
    let page = browser.get("/transactions").body;
    assert!(page.contains("-Rp28.000<") && page.contains("Mon, Jan 5"));
}

#[test]
fn only_amounts_with_a_missing_rate_are_warned_about() {
    let server = start(
        "list-rates",
        "UPDATE entries SET currency = 'IDR' WHERE name = 'Lunch <b>';",
    );
    let mut browser = server.signed_in("admin@one.test");
    let since = "/transactions?q[start_date]=2026-01-01";
    assert!(browser.get(since).body.contains("missing-rates"));
    let page = browser.get(&format!("{since}&q[types][]=income")).body;
    assert!(!page.contains("missing-rates"));
}

#[test]
fn new_transactions() {
    let server = start("new", "");
    let mut browser = server.signed_in("member@one.test");
    let page = browser.send("GET", "/transactions/new?nature=inflow", FRAME, "");
    let page = page.body;
    assert!(page.contains("Salary") && !page.contains(">Debt<") && !page.contains("Theirs"));
    assert!(
        !page.contains("mousedown->DS--dialog#clickOutside"),
        "stays open"
    );

    let (account, category) = (id(20), id(50));
    let form = |amount, date, account| {
        [
            ("entry[nature]", "outflow"),
            ("entry[name]", " Coffee "),
            ("entry[account_id]", account),
            ("entry[amount]", amount),
            ("entry[date]", date),
            ("entry[category_id]", category.as_str()),
            ("entry[notes]", ""),
        ]
    };
    let foreign = id(22);
    for (amount, date, account, problem) in [
        ("x", "2026-01-05", account.as_str(), "Enter an amount"),
        ("5", "2999-01-01", &account, "Enter a date"),
        ("5", "1900-01-01", &account, "Enter a date"),
        ("5", "", &account, "Enter a date"),
        ("5", "2026-01-05", &foreign, "Choose an account"),
    ] {
        let page = send(
            &mut browser,
            "/transactions",
            FRAME,
            &form(amount, date, account),
        );
        assert_eq!(page.status, 422);
        assert!(
            page.body.contains(problem) && page.body.contains(" Coffee "),
            "{problem}"
        );
    }
    assert_eq!(server.value("SELECT count(*) FROM entries"), 5);

    let referer = format!("{FRAME}Referer: http://maybe.test/transactions?a=1&b=2\r\n");
    let page = send(
        &mut browser,
        "/transactions",
        &referer,
        &form("Rp 1.250.000,50", "2026-01-05", &account),
    );
    assert_eq!(
        page.body,
        r#"<turbo-stream action="redirect" target="/transactions?a=1&amp;b=2"></turbo-stream>"#
    );
    assert!(
        browser
            .get("/transactions")
            .body
            .contains("Transaction created")
    );
    let new = "FROM entries e JOIN transactions t ON t.id = e.entryable_id WHERE e.name = 'Coffee' AND currency = 'IDR'
               AND notes IS NULL AND e.date = '2026-01-05' AND t.kind = 'standard' AND t.category_id IS NOT NULL";
    assert_eq!(
        server.value(&format!("SELECT amount {new}")),
        12_500_005_000
    );
    // Without scripts it is a normal form.
    let mut income = form("24.400", "2026-01-06", &account);
    income[0].1 = "inflow";
    assert_eq!(
        browser.post("/transactions", &income).location,
        "/transactions"
    );
    assert_eq!(
        server.value("SELECT amount FROM entries WHERE date = '2026-01-06'"),
        -244_000_000
    );
}

#[test]
fn details_are_changed_one_by_one() {
    let server = start("details", "");
    let mut browser = server.signed_in("member@one.test");
    let lunch = path("/transactions", 32, "");
    let locked = |table: &str| {
        format!(
            "SELECT count(*) FROM {table}, json_each(locked_attributes) WHERE {table}.id = unhex(printf('%032x', 32))"
        )
    };
    // The whole form is sent, but only what is different counts as a decision.
    let overview = [
        ("_method", "patch"),
        ("entry[name]", "Dinner"),
        ("entry[date]", "2026-01-02"),
        ("entry[nature]", "outflow"),
        ("entry[amount]", "7.00"),
        ("entry[currency]", "USD"),
        ("entry[category_id]", ""),
    ];
    let page = send(&mut browser, &lunch, "", &overview);
    assert!(page.body.contains("header_entry_") && page.body.contains(">Dinner<"));
    assert!(!page.body.contains("reload_on_close") && page.body.contains("draggable"));
    assert_eq!(server.value(&locked("entries")), 1);
    assert_eq!(server.value(&locked("transactions")), 0);

    let mut money = overview;
    (money[3].1, money[4].1) = ("inflow", "9.5");
    let referer = format!(
        "Referer: http://maybe.test{}\r\n",
        path("/accounts", 20, "")
    );
    let page = send(&mut browser, &lunch, &referer, &money);
    assert!(page.body.contains("$9.50") && page.body.contains("reload_on_close"));
    assert!(!page.body.contains("draggable"), "the row of an account");
    assert_eq!(
        server.value("SELECT amount FROM entries WHERE name = 'Dinner'"),
        -95_000
    );
    let inflows = "SELECT cash_inflows FROM balances WHERE account_id = unhex(printf('%032x', 20)) AND date = '2026-01-02'";
    assert_eq!(server.value(inflows), 95_000);

    for (field, value, problem) in [
        ("entry[name]", " ", "Enter a name"),
        ("entry[amount]", "", "Enter an amount"),
        ("entry[date]", "2999-01-01", "Enter a date"),
        ("entry[currency]", "XXX", "Choose a currency"),
    ] {
        let page = send(
            &mut browser,
            &lunch,
            "Turbo-Frame: drawer\r\n",
            &[("_method", "patch"), (field, value)],
        );
        assert_eq!(page.status, 422, "{field}");
        assert!(
            page.body.contains(problem) && page.body.contains("Dinner"),
            "{field}"
        );
    }

    let (shop, foreign_shop, foreign_category) = (id(63), id(64), id(51));
    let mut change = |form: &[(&str, &str)]| {
        let form: Vec<_> = [("_method", "patch")].iter().chain(form).copied().collect();
        assert_eq!(send(&mut browser, &lunch, "", &form).status, 200);
    };
    let merchant = "SELECT count(*) FROM transactions WHERE merchant_id IS NOT NULL";
    change(&[
        ("entry[merchant_id]", &foreign_shop),
        ("entry[category_id]", &foreign_category),
    ]);
    assert_eq!(server.value(merchant), 0);
    assert_eq!(
        server.value("SELECT count(*) FROM transactions WHERE category_id IS NOT NULL"),
        0
    );
    change(&[
        ("entry[merchant_id]", &shop),
        ("entry[one_time]", "0"),
        ("entry[one_time]", "1"),
    ]);
    assert_eq!(server.value(merchant), 1);
    assert_eq!(
        server.value("SELECT count(*) FROM transactions WHERE kind = 'one_time'"),
        1
    );
    change(&[
        ("entry[merchant_id]", ""),
        ("entry[one_time]", "0"),
        ("entry[excluded]", "1"),
    ]);
    assert_eq!(server.value(merchant), 0);
    assert_eq!(
        server.value("SELECT count(*) FROM entries WHERE excluded = 1"),
        1
    );
    assert_eq!(
        server.value("SELECT count(*) FROM transactions WHERE kind = 'one_time'"),
        0
    );
}

#[test]
fn halves_of_transfers_and_linked_transactions_keep_their_amounts() {
    let server = start(
        "fixed",
        "UPDATE entries SET plaid_id = 'x' WHERE name = 'Lunch <b>';",
    );
    let mut browser = server.signed_in("admin@one.test");
    let category = id(50);
    let form = [
        ("_method", "patch"),
        ("entry[amount]", "1"),
        ("entry[date]", "2026-01-09"),
        ("entry[category_id]", &category),
    ];
    // The linked one first: the new date of the other one makes it part of a transfer.
    for number in [32, 30] {
        assert_eq!(
            send(&mut browser, &path("/transactions", number, ""), "", &form).status,
            200
        );
    }
    assert_eq!(
        server.value("SELECT sum(amount) FROM entries WHERE amount > 0"),
        570_000
    );
    assert_eq!(
        server.value("SELECT count(*) FROM entries WHERE date = '2026-01-09' AND name = 'Paid'"),
        1
    );
    assert_eq!(
        server.value("SELECT count(*) FROM entries WHERE date = '2026-01-09'"),
        1
    );
    assert_eq!(
        server.value("SELECT count(*) FROM transactions WHERE category_id IS NOT NULL"),
        1
    );
}

#[test]
fn a_rule_is_offered_until_somebody_declines() {
    let server = start("offer", "");
    let mut browser = server.signed_in("admin@one.test");
    let (debt, salary) = (id(50), id(52));
    let lunch = path("/transactions", 32, "");
    let menu = browser.get(&format!("{lunch}/category")).body;
    assert!(menu.contains("Debt") && !menu.contains("Theirs") && !menu.contains("Clear category"));
    let mut choose = |category: &str| {
        let form = [("_method", "patch"), ("entry[category_id]", category)];
        send(&mut browser, &lunch, "", &form)
            .body
            .contains("You can create a rule")
    };
    assert!(choose(&debt));
    assert!(!choose(&debt), "nothing changed");
    assert!(!choose(""), "no category");
    let rule = format!(
        "INSERT INTO rules (id, family_id, resource_type, created_at, updated_at)
         VALUES (unhex(printf('%032x', 70)), unhex(printf('%032x', 1)), 'transaction', '', '');
         INSERT INTO rule_actions (rule_id, action_type, value, created_at, updated_at)
         VALUES (unhex(printf('%032x', 70)), 'set_transaction_category', '{debt}', '', '');"
    );
    app::db::Database::open(&server.file)
        .unwrap()
        .writer
        .execute_batch(&rule)
        .unwrap();
    assert!(!choose(&debt), "there is a rule");
    assert!(choose(&salary));
    let mut browser = server.signed_in("admin@one.test");
    let answer = format!("/users/{ADMIN_ID}/rule_prompt_settings");
    let page = send(&mut browser, &answer, "", &[("_method", "patch")]);
    assert!(page.body.contains(r#"<div id="cta"></div>"#));
    assert_eq!(
        server.value("SELECT rule_prompts_disabled FROM users WHERE email = 'admin@one.test'"),
        0
    );
    let form = [("_method", "patch"), ("entry[category_id]", "")];
    send(&mut browser, &lunch, "", &form);
    let form = [
        ("_method", "patch"),
        ("entry[category_id]", salary.as_str()),
    ];
    assert!(
        !send(&mut browser, &lunch, "", &form)
            .body
            .contains("You can create a rule")
    );
}

#[test]
fn many_are_changed_and_deleted_at_once() {
    let server = start("bulk", "");
    let mut browser = server.signed_in("admin@one.test");
    let (lunch, refund, secret, category) = (id(32), id(33), id(34), id(50));
    let entries = "bulk_update[entry_ids][]";
    let update = [
        (entries, lunch.as_str()),
        (entries, &refund),
        (entries, &secret),
        ("bulk_update[date]", ""),
        ("bulk_update[category_id]", &category),
        ("bulk_update[merchant_id]", ""),
        ("bulk_update[notes]", "Together"),
    ];
    assert!(
        browser
            .get("/transactions/bulk_update/new")
            .body
            .contains("Corner Shop")
    );
    assert_eq!(
        browser.post("/transactions/bulk_update", &update).location,
        "/transactions"
    );
    assert!(
        browser
            .get("/transactions")
            .body
            .contains("2 transactions updated")
    );
    assert_eq!(
        server
            .value("SELECT count(*) FROM entries WHERE notes = 'Together' AND date = '2026-01-02'"),
        2
    );

    // A table that points to an entry, and does not say what happens when that is deleted.
    let database = || app::db::Database::open(&server.file).unwrap();
    let block = "CREATE TABLE later (entry_id BLOB REFERENCES entries (id));
                 INSERT INTO later VALUES (unhex(printf('%032x', 33)));";
    database().writer.execute_batch(block).unwrap();
    let entries = "bulk_delete[entry_ids][]";
    let delete = [
        (entries, lunch.as_str()),
        (entries, &refund),
        (entries, &secret),
    ];
    let count = "SELECT count(*) FROM entries";
    browser.post("/transactions/bulk_deletion", &delete);
    let text = "Cannot delete this because other data still uses it. Nothing was deleted.";
    assert!(browser.get("/transactions").body.contains(text));
    browser.post(&path("/transactions", 33, ""), &[("_method", "delete")]);
    assert!(browser.get("/transactions").body.contains(text));
    assert_eq!(server.value(count), 5);

    database()
        .writer
        .execute_batch("DROP TABLE later;")
        .unwrap();
    browser.post("/transactions/bulk_deletion", &delete);
    assert!(
        browser
            .get("/transactions")
            .body
            .contains("2 transactions deleted")
    );
    assert_eq!(server.value(count), 3);

    // Without its other half, the money counts again.
    browser.post(&path("/transactions", 30, ""), &[("_method", "delete")]);
    assert_eq!(server.value("SELECT count(*) FROM transfers"), 0);
    assert_eq!(
        server.value("SELECT count(*) FROM transactions WHERE kind = 'standard'"),
        2
    );
}

#[test]
fn the_order_within_a_day_is_saved() {
    let server = start("order", "");
    let mut browser = server.signed_in("admin@one.test");
    let ids = [33, 34, 32, 30].map(id);
    let mut form = vec![("date", "2026-01-02")];
    form.extend(ids.iter().map(|id| ("entry_ids[]", id.as_str())));
    assert_eq!(browser.post("/transactions/reorder", &form).status, 200);
    let page = browser.get("/transactions").body;
    assert_eq!(names(&page), ["Refund", "Lunch &#60;b&#62;", "Paid"]);
    let moved = "SELECT count(*) FROM entries WHERE manual_position IS NOT NULL";
    assert_eq!(server.value(moved), 3, "nothing of the other household");
    form[0].1 = "2026-01-03";
    form.swap(1, 4);
    assert_eq!(browser.post("/transactions/reorder", &form).status, 200);
    assert_eq!(
        names(&browser.get("/transactions").body)[0],
        "Refund",
        "another day"
    );
    form[0].1 = "x";
    assert_eq!(browser.post("/transactions/reorder", &form).status, 422);
}

#[test]
fn new_transfers() {
    let server = start("transfer-new", "");
    let mut browser = server.signed_in("admin@one.test");
    let (bank, card, secret) = (id(20), id(21), id(22));
    let form = |from, to, amount| {
        [
            ("transfer[from_account_id]", from),
            ("transfer[to_account_id]", to),
            ("transfer[amount]", amount),
            ("transfer[date]", "2026-01-07"),
        ]
    };
    assert!(browser.get("/transfers/new").body.contains("Add transfer"));
    for (from, to, amount, problem) in [
        (
            bank.as_str(),
            bank.as_str(),
            "5",
            "Must be from different accounts",
        ),
        (&bank, &secret, "5", "Choose two accounts"),
        (&bank, &card, "0", "Enter an amount above zero"),
    ] {
        let page = send(&mut browser, "/transfers", FRAME, &form(from, to, amount));
        assert_eq!(page.status, 422);
        assert!(page.body.contains(problem), "{problem}");
    }
    let page = send(
        &mut browser,
        "/transfers",
        FRAME,
        &form(&bank, &card, "12.50"),
    );
    assert!(
        page.body
            .contains(r#"action="redirect" target="/transactions""#)
    );
    let new = "SELECT sum(amount * (amount > 0)) - sum(amount * (amount < 0)) FROM entries WHERE date = '2026-01-07'";
    assert_eq!(server.value(new), 250_000);
}

#[test]
fn another_transfer_is_added_and_often_used_accounts_are_offered() {
    let server = start("transfer-another", "");
    let mut browser = server.signed_in("admin@one.test");
    let (bank, card) = (id(20), id(21));
    let today = today(None).to_string();
    let form = |more: &[(&'static str, &'static str)]| {
        let mut form = vec![
            ("transfer[from_account_id]", bank.as_str()),
            ("transfer[to_account_id]", card.as_str()),
            ("transfer[amount]", "12.50"),
            ("transfer[date]", today.as_str()),
        ];
        form.extend(more);
        form
    };
    let chosen = format!(r#"<option value="{bank}" selected>"#);
    let first = browser.get("/transfers/new").body;
    assert!(!first.contains(" selected>") && !first.contains("Last used"));
    let more = [("another", "1"), ("transfer[notes]", "For <b>")];
    let answer = send(&mut browser, "/transfers", FRAME, &form(&more)).body;
    assert!(
        answer.starts_with(r#"<turbo-stream action="replace""#),
        "{answer}"
    );
    assert!(
        answer.contains(
            "Added It&#39;s &#60;mine&#62; → Card</span><span class=\"shrink-0\">$12.50<"
        ),
        "{answer}"
    );
    assert_eq!(
        server.value("SELECT count(*) FROM transfers WHERE notes = 'For <b>'"),
        1
    );
    // The next one only keeps its day and where the money comes from.
    assert!(answer.contains(r#"id="transfer_amount" value="""#) && !answer.contains("For "));
    assert!(answer.contains(&format!(r#"value="{today}""#)));
    assert!(answer.contains(&chosen));
    assert_eq!(answer.matches(" selected>").count(), 1);
    assert!(!answer.contains("Often used"));

    let answer = send(&mut browser, "/transfers", FRAME, &form(&[])).body;
    assert!(answer.contains(r#"action="redirect""#));
    let page = browser.get("/transfers/new").body;
    assert!(page.contains("Often used") && page.contains("Last used") && page.contains(&chosen));
    assert!(page.contains(&format!(
        r#"from-param="{bank}" data-transfer-form-to-param="{card}""#
    )));
    // An expense does not start with the account of a transfer, and others see nothing.
    assert!(
        !browser
            .get("/transactions/new")
            .body
            .contains(&format!("<option value=\"{bank}\" selected>"))
    );
    let other = server
        .signed_in("admin@two.test")
        .get("/transfers/new")
        .body;
    assert!(!other.contains("Often used") && !other.contains(&bank));
}

#[test]
fn a_transfer_without_an_exchange_rate_is_not_saved() {
    let server = start(
        "transfer-rate",
        "UPDATE accounts SET currency = 'EUR' WHERE name = 'Card';
         INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
         VALUES ('USD', 'EUR', '2026-01-08', '0.5', '', '');",
    );
    let mut browser = server.signed_in("admin@one.test");
    let rows = "SELECT (SELECT count(*) FROM entries) * 1000 + (SELECT count(*) FROM transfers)";
    let before = server.value(rows);
    let (bank, card) = (id(20), id(21));
    let form = |date| {
        [
            ("transfer[from_account_id]", bank.as_str()),
            ("transfer[to_account_id]", card.as_str()),
            ("transfer[amount]", "10"),
            ("transfer[date]", date),
        ]
    };
    let page = send(&mut browser, "/transfers", FRAME, &form("2026-01-07"));
    assert_eq!(page.status, 422);
    assert!(
        page.body
            .contains("There is no exchange rate from USD to EUR for that day")
    );
    assert!(page.body.contains(r#"id="transfer_amount" value="10""#));
    assert_eq!(server.value(rows), before);

    send(&mut browser, "/transfers", FRAME, &form("2026-01-08"));
    let arrived = "SELECT amount FROM entries WHERE date = '2026-01-08' AND currency = 'EUR'";
    assert_eq!(server.value(arrived), -50_000);
}

#[test]
fn transactions_of_others_do_not_exist() {
    let server = start("others", "");
    let mut stranger = server.signed_in("admin@two.test");
    let lunch = path("/transactions", 32, "");
    for end in ["", "/category", "/transfer_match/new"] {
        assert_eq!(stranger.get(&format!("{lunch}{end}")).status, 404, "{end}");
    }
    for form in [
        vec![("_method", "patch"), ("entry[name]", "Mine")],
        vec![("_method", "delete")],
    ] {
        assert_eq!(stranger.post(&lunch, &form).status, 404);
    }
    for (path, field) in [
        ("/transactions/bulk_update", "bulk_update[entry_ids][]"),
        ("/transactions/bulk_deletion", "bulk_delete[entry_ids][]"),
    ] {
        stranger.post(path, &[(field, &id(32)), ("bulk_update[notes]", "Mine")]);
        assert!(
            stranger
                .get("/transactions")
                .body
                .contains("0 transactions")
        );
    }
    assert_eq!(
        server.value("SELECT count(*) FROM entries WHERE name = 'Lunch <b>' AND notes IS NULL"),
        1
    );
    assert_eq!(stranger.get("/transactions/nonsense").status, 404);
}

/// Rules of the Rails app can set tags, and this app has none. The other actions of such a rule still work.
#[test]
fn a_rule_that_sets_a_tag_does_not_stop_the_others() {
    let server = start(
        "rule-tags",
        "INSERT INTO rules (id, family_id, resource_type, name, active, created_at, updated_at)
         VALUES (unhex(printf('%032x', 70)), unhex(printf('%032x', 1)), 'transaction', 'Old', 1, '', '');
         INSERT INTO rule_conditions (rule_id, condition_type, operator, value, created_at, updated_at)
         VALUES (unhex(printf('%032x', 70)), 'transaction_name', 'like', 'Lunch', '', '');
         INSERT INTO rule_actions (rule_id, action_type, value, created_at, updated_at) VALUES
           (unhex(printf('%032x', 70)), 'set_transaction_tags', 'x', '', ''),
           (unhex(printf('%032x', 70)), 'set_transaction_name', 'Eaten', '', '');",
    );
    let mut browser = server.signed_in("admin@one.test");
    assert!(browser.get("/rules").body.contains("Set transaction name"));
    let apply = path("/rules", 70, "/apply");
    assert_eq!(browser.post(&apply, &[]).status, 303);
    assert_eq!(
        server.value("SELECT count(*) FROM entries WHERE name = 'Eaten'"),
        1
    );
    assert_eq!(browser.get("/tags").status, 404);
}

/// Every row that belongs to transactions, to compare them.
fn everything(server: &Server) -> Vec<String> {
    let db = Database::open(&server.file).unwrap();
    let tables = [
        "entries",
        "transactions",
        "transfers",
        "rejected_transfers",
        "taggings",
    ];
    let mut found = Vec::new();
    for table in tables {
        let mut statement = db
            .writer
            .prepare(&format!("SELECT * FROM {table} ORDER BY id"))
            .unwrap();
        let columns = statement.column_count();
        let mut rows = statement.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let values = (0..columns).map(|place| format!("{:?}", row.get_ref(place).unwrap()));
            found.push(format!("{table} {}", values.collect::<Vec<_>>().join(" ")));
        }
    }
    found
}

fn assert_same(now: &[String], before: &[String]) {
    for (now, before) in now.iter().zip(before) {
        assert_eq!(now, before);
    }
    assert_eq!(now.len(), before.len());
}

fn undo_path(page: &str) -> String {
    let path = page.split("action=\"/deleted/").nth(1).expect(page);
    format!("/deleted/{}", path.split('"').next().unwrap())
}

#[test]
fn what_was_deleted_comes_back_once() {
    let tagged = "INSERT INTO tags (id, name, family_id, created_at, updated_at)
          VALUES (unhex(printf('%032x', 70)), 'Trip', unhex(printf('%032x', 1)), '', '');
        INSERT INTO taggings (id, tag_id, taggable_type, taggable_id, created_at, updated_at)
          SELECT unhex(printf('%032x', 100 + n.value)), unhex(printf('%032x', 70)), 'Transaction',
            unhex(printf('%032x', n.value)), '', '' FROM json_each('[30, 32, 33]') n;
        UPDATE transactions SET category_id = unhex(printf('%032x', 50)) WHERE id = unhex(printf('%032x', 32));
        -- Otherwise it is found to be the other half of the lunch.
        UPDATE entries SET amount = -60000 WHERE id = unhex(printf('%032x', 33));";
    let server = start("undo", tagged);
    let mut browser = server.signed_in("admin@one.test");
    let page = browser.get("/transactions").body;
    let paths: Vec<String> = page
        .split("data-entry-id=\"")
        .skip(1)
        .map(|row| row.split('"').next().unwrap().to_owned())
        .collect();
    let count = server.value("SELECT count(*) FROM entries");
    let before = everything(&server);
    let deletion = [("_method", "delete")];

    // One transaction.
    let path = format!("/transactions/{}", paths[1]);
    assert_eq!(browser.post(&path, &deletion).status, 303);
    assert_eq!(server.value("SELECT count(*) FROM entries"), count - 1);
    let page = browser.get("/transactions").body;
    assert!(page.contains("Entry deleted"));
    let undo = undo_path(&page);
    // Not for another household, which also does not take it away.
    let mut other = server.signed_in("admin@two.test");
    other.post(&undo, &[]);
    assert_eq!(server.value("SELECT count(*) FROM entries"), count - 1);
    assert_eq!(browser.post(&undo, &[]).status, 303);
    assert!(
        browser
            .get("/transactions")
            .body
            .contains("1 transaction restored")
    );
    assert_same(&everything(&server), &before);
    browser.post(&undo, &[]);
    assert!(
        browser
            .get("/transactions")
            .body
            .contains("This cannot be undone anymore")
    );
    assert_same(&everything(&server), &before);

    // Both halves of a transfer at once, and everything else.
    let all: Vec<String> = {
        let found = server.value("SELECT count(*) FROM entries e JOIN accounts a ON a.id = e.account_id WHERE hex(a.family_id) LIKE '%01' AND e.entryable_type = 'Transaction'");
        assert!(found > 3);
        (0..200).map(id).collect()
    };
    let form: Vec<(&str, &str)> = all
        .iter()
        .map(|id| ("bulk_delete[entry_ids][]", id.as_str()))
        .collect();
    assert_eq!(
        browser.post("/transactions/bulk_deletion", &form).status,
        303
    );
    assert_eq!(server.value("SELECT count(*) FROM transfers f JOIN transactions t ON t.id = f.inflow_transaction_id JOIN entries e ON e.entryable_id = t.id JOIN accounts a ON a.id = e.account_id WHERE hex(a.family_id) LIKE '%01'"), 0);
    let undo = undo_path(&browser.get("/transactions").body);
    browser.post(&undo, &[]);
    assert_same(&everything(&server), &before);

    // A category that is gone in the meantime, and too late.
    browser.post(&path, &deletion);
    let undo = undo_path(&browser.get("/transactions").body);
    server.execute("DELETE FROM categories");
    browser.post(&undo, &[]);
    assert_eq!(server.value("SELECT count(*) FROM entries"), count);
    browser.post(&path, &deletion);
    let undo = undo_path(&browser.get("/transactions").body);
    server.execute("UPDATE app_deleted SET at = at - 3601");
    browser.post(&undo, &[]);
    assert_eq!(server.value("SELECT count(*) FROM entries"), count - 1);
    assert_eq!(server.value("SELECT count(*) FROM app_deleted"), 0);
}

#[test]
fn what_was_changed_in_the_drawer_is_undone_at_once() {
    // Otherwise it is found to be the other half of the lunch.
    let apart = "UPDATE entries SET amount = -60000 WHERE id = unhex(printf('%032x', 33));";
    let server = start("undo-change", apart);
    let mut browser = server.signed_in("admin@one.test");
    let page = browser.get("/transactions").body;
    let entry = page.split("data-entry-id=\"").nth(2).expect(&page);
    let path = format!("/transactions/{}", entry.split('"').next().unwrap());
    let before = everything(&server);
    let change = |browser: &mut Browser, opening: &str, field: &str, value: &str| {
        let fields = [("_method", "patch"), ("opening", opening), (field, value)];
        assert_eq!(browser.post(&path, &fields).status, 303);
        browser.get("/transactions").body
    };

    // Saving what is there already offers nothing.
    let page = change(&mut browser, "a", "entry[excluded]", "0");
    assert!(!page.contains("action=\"/deleted/"), "{page}");

    // Two changes in one drawer are undone together.
    change(&mut browser, "a", "entry[name]", "Oops");
    let page = change(&mut browser, "a", "entry[amount]", "123");
    let undo = undo_path(&page);
    browser.post(&undo, &[]);
    assert!(browser.get("/transactions").body.contains("Change undone"));
    assert_same(&everything(&server), &before);

    // Not over what was changed afterwards, but other fields do not matter.
    let first = undo_path(&change(&mut browser, "b", "entry[name]", "One"));
    let second = undo_path(&change(&mut browser, "c", "entry[name]", "Two"));
    browser.post(&first, &[]);
    let page = browser.get("/transactions").body;
    assert!(page.contains("This cannot be undone anymore"), "{page}");
    assert!(page.contains("Two"));
    browser.post(&second, &[]);
    assert!(browser.get("/transactions").body.contains("One"));
}

#[test]
fn another_one_is_added_and_often_added_ones_are_offered() {
    let server = start("another", "");
    let mut browser = server.signed_in("admin@one.test");
    let account = id(20);
    let form = |another: bool| {
        let mut form = vec![
            ("entry[nature]", "outflow"),
            ("entry[name]", "Coffee <b>"),
            ("entry[account_id]", account.as_str()),
            ("entry[amount]", "28.000"),
        ];
        form.extend(another.then_some(("another", "1")));
        form
    };
    let today = today(None).to_string();
    let mut first = form(true);
    first.push(("entry[date]", &today));
    let answer = send(&mut browser, "/transactions", FRAME, &first).body;
    assert!(
        answer.starts_with(
            r#"<turbo-stream action="replace" targets="turbo-frame#modal:has(dialog)">"#
        ),
        "{answer}"
    );
    assert!(
        answer.contains("Added Coffee &#60;b&#62;, Rp28.000"),
        "{answer}"
    );
    // The next one starts empty, on the same day and in the same account.
    assert!(
        answer.contains(r#"id="entry_amount" value="""#)
            && answer.contains(r#"id="entry_name" value="""#)
    );
    assert!(answer.contains(&format!(r#"value="{today}""#)));
    assert!(answer.contains(&format!(r#"<option value="{account}" selected>"#)));
    assert!(!answer.contains("Often added"));

    let mut second = form(false);
    second.push(("entry[date]", &today));
    let answer = send(&mut browser, "/transactions", FRAME, &second).body;
    assert!(answer.contains(r#"action="redirect""#));
    let page = browser.get("/transactions/new").body;
    assert!(
        page.contains("Often added") && page.contains(r#"name-param="=Coffee &#60;b&#62;""#),
        "{page}"
    );
    assert!(page.contains(r#"amount-param="=28.000""#));
    // Not for income, and not for others.
    assert!(
        !browser
            .get("/transactions/new?nature=inflow")
            .body
            .contains("Often added")
    );
    assert!(
        !server
            .signed_in("admin@two.test")
            .get("/transactions/new")
            .body
            .contains("Often added")
    );
    assert!(
        browser
            .get("/manifest")
            .body
            .contains(r#""url":"/transactions/new""#)
    );
}
