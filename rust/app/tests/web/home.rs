//! The month and the lists on the home page, and where its cashflow chart leads.

use app::model::budget::month_name;
use app::model::period::{Period, today};
use serde_json::Value;

use super::{ACCOUNTS, Browser, PEOPLE, Server, path};

const THIS_MONTH: &str = "date('now', 'start of month')";
const LAST_MONTH: &str = "date('now', 'start of month', '-1 month')";

fn start(name: &str, sql: &str) -> Server {
    Server::start(name, &format!("{PEOPLE}{ACCOUNTS}{sql}"))
}

/// A transaction in dollars. Its entry has the same id, and those with a larger one are newer. `date` is SQL.
fn spend(id: u32, account: u32, dollars: i64, date: &str, name: &str) -> String {
    format!(
        "INSERT INTO transactions (id, kind, created_at, updated_at)
         VALUES (unhex(printf('%032x', {id})), 'standard', '', '');
         INSERT INTO entries (id, account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
         VALUES (unhex(printf('%032x', {id})), unhex(printf('%032x', {account})), 'Transaction',
           unhex(printf('%032x', {id})), {dollars}0000, 'USD', {date}, '{name}', printf('%06d', {id}), '');"
    )
}

fn set(id: u32, table: &str, change: &str) -> String {
    format!("UPDATE {table} SET {change} WHERE id = unhex(printf('%032x', {id}));")
}

fn category(id: u32, name: &str, more: &str) -> String {
    format!(
        "INSERT INTO categories (id, family_id, name, created_at, updated_at)
         VALUES (unhex(printf('%032x', {id})), unhex(printf('%032x', 1)), '{name}', '', '');{more}"
    )
}

fn in_category(transaction: u32, category: u32) -> String {
    let change = format!("category_id = unhex(printf('%032x', {category}))");
    set(transaction, "transactions", &change)
}

/// The text of a card, with spaces between the elements. Empty if it is not on the page.
fn card(page: &str, id: &str) -> String {
    let html = card_html(page, id);
    // The first part is the rest of its own tag.
    let texts = html.split('>').skip(1);
    let texts = texts.filter_map(|part| part.split('<').next());
    let words = texts.flat_map(str::split_whitespace);
    words.collect::<Vec<_>>().join(" ")
}

/// The cards are the only elements there with an id.
fn card_html<'a>(page: &'a str, id: &str) -> &'a str {
    let start = page.split_once(&format!("id=\"{id}\""));
    start.map_or("", |(_, rest)| rest.split(" id=\"").next().unwrap())
}

fn home(browser: &mut Browser) -> String {
    let page = browser.get("/");
    assert_eq!(page.status, 200);
    page.body
}

#[test]
fn spending_is_compared_with_the_same_day_of_last_month() {
    let last_day = "date('now', 'start of month', '-1 day')";
    let sql = [
        spend(100, 20, 20, THIS_MONTH, "Lunch"),
        spend(101, 21, 50, LAST_MONTH, "Dinner"),
        spend(102, 20, 1000, last_day, "Late"),
        // Nothing of this counts.
        spend(103, 20, 300, THIS_MONTH, "Moved"),
        set(103, "transactions", "kind = 'funds_movement'"),
        spend(104, 20, 310, THIS_MONTH, "Card bill"),
        set(104, "transactions", "kind = 'cc_payment'"),
        spend(105, 20, 320, THIS_MONTH, "Excluded"),
        set(105, "entries", "excluded = 1"),
        spend(106, 20, 330, THIS_MONTH, "Wedding"),
        set(106, "transactions", "kind = 'one_time'"),
        spend(107, 20, -340, THIS_MONTH, "Salary"),
        spend(108, 22, 777, THIS_MONTH, "Secret lunch"),
        spend(109, 22, 888, LAST_MONTH, "Secret dinner"),
        "INSERT INTO accounts (id, family_id, name, accountable_type, balance, currency, status, created_at, updated_at)
         VALUES (unhex(printf('%032x', 23)), unhex(printf('%032x', 1)), 'Closed', 'Depository', 0, 'USD', 'disabled', '', '');"
            .to_owned(),
        spend(110, 23, 350, THIS_MONTH, "Closed account"),
    ];
    let server = start("home-spending", &sql.concat());
    let [_, last] = Period::months_to_date(today(None));
    let day = last.end.strftime("%b %-d");
    // At the end of a long month, all of the last one counts.
    if last.end == last.end.last_of_month() {
        server.execute("DELETE FROM entries WHERE name = 'Late'");
    }
    let mut browser = server.signed_in("admin@one.test");
    let page = home(&mut browser);
    assert_eq!(
        card(&page, "month-spending"),
        format!("Spending this month $20.00 $30.00 less than by {day}")
    );
    assert!(card_html(&page, "month-spending").contains("text-green-600"));
    assert!(!page.contains("Secret") && !page.contains("Closed account"));

    server.execute(&spend(120, 21, 60, "date('now')", "Shoes"));
    let page = home(&mut browser);
    assert_eq!(
        card(&page, "month-spending"),
        format!("Spending this month $80.00 $30.00 more than by {day}")
    );
    assert!(card_html(&page, "month-spending").contains("text-destructive"));

    server.execute(&set(101, "entries", "amount = 800000"));
    let same = format!("Spending this month $80.00 The same as by {day}");
    assert_eq!(card(&home(&mut browser), "month-spending"), same);

    server.execute("DELETE FROM entries WHERE name = 'Dinner'");
    let nothing = format!("Spending this month $80.00 Nothing was spent by {day}");
    assert_eq!(card(&home(&mut browser), "month-spending"), nothing);
}

#[test]
fn what_is_left_of_the_budget() {
    let server = start("home-budget", &spend(100, 20, 20, THIS_MONTH, "Lunch"));
    let mut browser = server.signed_in("admin@one.test");
    let today = today(None);
    let budget = format!("/budgets/{}", month_name(today));
    let rows =
        "SELECT (SELECT count(*) FROM budgets) * 100 + (SELECT count(*) FROM budget_categories)";

    let none = "Budget left There is no budget for this month yet. Make a budget";
    let page = home(&mut browser);
    assert_eq!(card(&page, "month-budget"), none);
    assert!(card_html(&page, "month-budget").contains(&format!("href=\"{budget}/edit\"")));
    // Neither does a link, before somebody clicks on it.
    assert!(page.contains(r#"<section class="@container" data-turbo-prefetch="false">"#));
    assert_eq!(server.value(rows), 0, "the home page makes no budget");

    // Opening a budget makes one, but that is no plan. The home page does not add new categories to it either.
    assert_eq!(browser.get(&budget).status, 200);
    server.execute(&category(60, "New", ""));
    assert_eq!(card(&home(&mut browser), "month-budget"), none);
    assert_eq!(server.value(rows), 101);

    let form = [
        ("_method", "patch"),
        ("budget[budgeted_spending]", "100"),
        ("budget[expected_income]", "200"),
    ];
    assert_eq!(browser.post(&budget, &form).status, 303);
    server.execute(&category(61, "Newer", ""));
    let saved = server.value(rows);
    let days = match today.last_of_month().day() - today.day() {
        0 => "Last day of the month".to_owned(),
        1 => "1 day left".to_owned(),
        days => format!("{days} days left"),
    };
    let page = home(&mut browser);
    assert_eq!(
        card(&page, "month-budget"),
        format!("Budget left $80.00 left of $100.00 {days}")
    );
    let html = card_html(&page, "month-budget");
    assert!(html.contains("width: 20%") && html.contains(&format!("href=\"{budget}\"")));
    assert_eq!(server.value(rows), saved, "nothing is written");
    assert!(browser.get(&budget).body.contains("$80.00"));

    server.execute(&spend(101, 20, 130, THIS_MONTH, "Shoes"));
    let page = home(&mut browser);
    assert_eq!(
        card(&page, "month-budget"),
        format!("Budget left $50.00 over of $100.00 {days}")
    );
    let html = card_html(&page, "month-budget");
    assert!(html.contains("width: 100%") && html.contains("text-destructive"));

    // The other household has none.
    let mut other = server.signed_in("admin@two.test");
    assert_eq!(card(&home(&mut other), "month-budget"), none);
}

#[test]
fn averages_as_budgets() {
    let under = |id, above| {
        let change = format!("parent_id = unhex(printf('%032x', {above}))");
        set(id, "categories", &change)
    };
    let sql = [
        category(60, "Food", ""),
        category(61, "Coffee", ""),
        category(62, "Snacks", ""),
        category(63, "Housing", ""),
        category(64, "Unused", ""),
        under(61, 60),
        under(62, 60),
        spend(100, 20, 300, LAST_MONTH, "Groceries"),
        in_category(100, 60),
        spend(101, 20, 90, LAST_MONTH, "Latte"),
        in_category(101, 61),
        spend(102, 20, 60, LAST_MONTH, "Chips"),
        in_category(102, 62),
        spend(103, 20, 500, LAST_MONTH, "House"),
        in_category(103, 63),
        spend(
            104,
            20,
            1000,
            "date('now', 'start of month', '-3 months')",
            "House",
        ),
        in_category(104, 63),
        // Too old, and too new.
        spend(
            105,
            20,
            9000,
            "date('now', 'start of month', '-4 months')",
            "House",
        ),
        in_category(105, 63),
        spend(106, 20, 8000, THIS_MONTH, "House"),
        in_category(106, 63),
    ];
    let server = start("home-averages", &sql.concat());
    let mut browser = server.signed_in("admin@one.test");
    let path = format!("/budgets/{}/budget_categories", month_name(today(None)));
    let page = browser.get(&path).body;
    // A category shows what it needs with its subcategories.
    assert!(page.contains("Use $150 for Food") && page.contains("Use $30 for Coffee"));
    assert!(page.contains("Use $500 for Housing"));
    assert!(!page.contains("Use $0"));

    let planned = |name: &str| {
        server.value(&format!(
            "SELECT b.budgeted_spending / 10000 FROM budget_categories b JOIN categories c ON c.id = b.category_id
             WHERE c.name = '{name}'"
        ))
    };
    let all = || ["Food", "Coffee", "Snacks", "Housing", "Unused"].map(planned);
    let id = |name: &str| {
        let form = page
            .split("id=\"form_budget_category_")
            .find(|part| part.contains(&format!(" for {name}\"")));
        form.unwrap().split('"').next().unwrap().to_owned()
    };
    let average = [("_method", "patch"), ("average", "1")];
    // The category above gets as much as its subcategories need, but never less than it had.
    browser.post(&format!("{path}/{}", id("Coffee")), &average);
    assert_eq!(all(), [30, 30, 0, 0, 0]);
    browser.post(&format!("{path}/{}", id("Food")), &average);
    browser.post(&format!("{path}/{}", id("Snacks")), &average);
    assert_eq!(all(), [150, 30, 20, 0, 0]);

    // What has a budget keeps it.
    let typed = [
        ("_method", "patch"),
        ("budget_category[budgeted_spending]", "70"),
    ];
    browser.post(&format!("{path}/{}", id("Food")), &typed);
    assert_eq!(browser.post(&path, &[]).status, 303);
    assert_eq!(all(), [70, 30, 20, 500, 0]);
    server.execute("UPDATE budget_categories SET budgeted_spending = 0");
    browser.post(&format!("{path}/{}", id("Coffee")), &typed);
    browser.post(&path, &[]);
    assert_eq!(all(), [190, 70, 20, 500, 0]);

    // Nobody else can change it.
    let mut other = server.signed_in("admin@two.test");
    other.post(&format!("{path}/{}", id("Housing")), &typed);
    assert_eq!(planned("Housing"), 500);
}

#[test]
fn categories_are_given_on_the_home_page() {
    let sql = [
        category(60, "Food", ""),
        category(61, "Fun", ""),
        category(62, "Pay", ""),
        set(62, "categories", "classification = 'income'"),
        spend(100, 20, 5, THIS_MONTH, "Lunch"),
        spend(101, 20, 6, LAST_MONTH, "LUNCH"),
        in_category(101, 61),
        spend(102, 20, 7, LAST_MONTH, "Dinner"),
        in_category(102, 60),
        spend(103, 20, 8, LAST_MONTH, "Snack"),
        in_category(103, 60),
        spend(104, 22, 8, LAST_MONTH, "Theirs"),
    ];
    let server = start("home-categorize", &sql.concat());
    let mut browser = server.signed_in("admin@one.test");
    let html = card_html(&home(&mut browser), "needs-category").to_owned();
    // What the same name had is the first guess, then what is used most. Income has other categories.
    let place = |name: &str| html.find(&format!("truncate\">{name}</span></button>"));
    assert!(place("Fun") < place("Food") && place("Fun").is_some() && place("Pay").is_none());

    let count = |category: u32| {
        server.value(&format!(
            "SELECT count(*) FROM transactions WHERE category_id = unhex(printf('%032x', {category}))"
        ))
    };
    let fun = path("", 61, "").replace('/', "");
    let answer = browser.post(
        &path("/categorize", 100, ""),
        &[("category_id", &fun), ("skip", "0")],
    );
    assert_eq!(count(61), 2);
    let frame = "Turbo-Frame: needs-category\r\n";
    let page = browser.send("GET", &answer.location, frame, "").body;
    let text = card(&page, "needs-category");
    assert!(
        text.contains("All done.") && text.ends_with("Lunch: Fun Undo"),
        "{text}"
    );
    assert!(!home(&mut browser).contains("needs-category"));

    // Undo.
    let answer = browser.post(&path("/categorize", 100, ""), &[("category_id", "")]);
    assert_eq!(count(61), 1);
    let page = browser.send("GET", &answer.location, frame, "").body;
    assert!(card(&page, "needs-category").starts_with("Needs category · 1 See all Lunch"));

    // Transactions of others, and what is none.
    for id in [104, 999] {
        assert_eq!(
            browser
                .post(&path("/categorize", id, ""), &[("category_id", &fun)])
                .status,
            404
        );
    }
    assert_eq!(count(61), 1);
}

#[test]
fn what_needs_a_category_is_what_the_filter_finds() {
    let mut sql = category(60, "Food", "");
    for (id, name) in (100..).zip(["One", "Two", "Three", "Four", "Five", "<Six>"]) {
        sql += &spend(id, 20, 5, "'2026-01-05'", name);
    }
    sql += &set(100, "entries", "date = '2025-12-31'");
    // These are in the list too, but not movements.
    sql += &set(101, "entries", "excluded = 1");
    sql += &set(102, "transactions", "kind = 'one_time'");
    sql += &set(103, "transactions", "kind = 'loan_payment'");
    sql += &spend(110, 20, 5, "'2026-01-06'", "Moved");
    sql += &set(110, "transactions", "kind = 'funds_movement'");
    sql += &spend(111, 20, 5, "'2026-01-06'", "Known");
    sql += &in_category(111, 60);
    sql += &spend(112, 22, 5, "'2026-01-06'", "Secret lunch");
    let server = start("home-uncategorized", &sql);
    let mut browser = server.signed_in("admin@one.test");
    let page = home(&mut browser);
    let list = "/transactions?q%5Bcategories%5D%5B%5D=Uncategorized";
    let html = card_html(&page, "needs-category");
    assert!(html.contains(&format!("href=\"{list}\"")));
    assert!(html.contains(&path(
        "data-turbo-frame=\"drawer\" href=\"/transactions",
        105,
        "\""
    )));
    let text = card(&page, "needs-category");
    assert!(
        text.starts_with("Needs category · 6 See all &#60;Six&#62; "),
        "{text}"
    );
    assert!(text.contains("Jan 5") && text.contains("-$5.00"));
    // The others are behind it, without what the filter does not find.
    let mut frame = |path: &str| {
        let page = browser.send("GET", path, "Turbo-Frame: needs-category\r\n", "");
        card(&page.body, "needs-category")
    };
    for (skip, name) in (1..).zip(["Five", "Four", "Three", "Two", "One", "&#60;Six&#62;"]) {
        let text = frame(&format!("/categorize?skip={skip}"));
        let start = format!("Needs category · 6 See all {name} ");
        assert!(text.starts_with(&start), "{text}");
    }
    assert_eq!(browser.get("/categorize").location, "/");
    assert!(
        browser
            .get(&format!("{list}&q%5Bstart_date%5D=2025-01-01"))
            .body
            .contains(r#"id="total-transactions">6<"#)
    );

    let mut other = server.signed_in("admin@two.test");
    let text = card(&home(&mut other), "needs-category");
    assert!(text.starts_with("Needs category · 1 See all Secret lunch"));
    // Everything has a category.
    server.execute("UPDATE transactions SET category_id = unhex(printf('%032x', 60))");
    let page = home(&mut browser);
    assert!(!page.contains("needs-category") && page.contains("recent-transactions"));
}

#[test]
fn recent_transactions() {
    let mut sql = category(60, "Food & more", "");
    for (id, name) in (100..).zip(["Old", "One", "Two", "Three", "Four"]) {
        sql += &spend(id, 20, 5, "'2026-01-05'", name);
    }
    sql += &in_category(104, 60);
    sql += &spend(110, 20, 50, "'2026-01-06'", "Paid");
    sql += &spend(111, 21, -50, "'2026-01-06'", "Received");
    sql += "UPDATE transactions SET kind = 'cc_payment' WHERE id IN (unhex(printf('%032x', 110)), unhex(printf('%032x', 111)));
            INSERT INTO transfers (id, inflow_transaction_id, outflow_transaction_id, created_at, updated_at)
            VALUES (unhex(printf('%032x', 40)), unhex(printf('%032x', 111)), unhex(printf('%032x', 110)), '', '');";
    sql += &spend(112, 22, 5, "'2026-01-07'", "Secret lunch");
    let server = start("home-recent", &sql);
    let mut browser = server.signed_in("admin@one.test");
    let page = home(&mut browser);
    let account = "It&#39;s &#60;mine&#62;";
    assert_eq!(
        card(&page, "recent-transactions").split(" Two ").next(),
        // Both halves of the transfer are one row.
        Some(
            format!(
                "Recent transactions See all Paid Payment {account} +/- $50.00 \
                 Four Food &#38; more {account} -$5.00 Three Uncategorized {account} -$5.00"
            )
            .as_str()
        )
    );
    let html = card_html(&page, "recent-transactions");
    assert_eq!(html.matches("data-turbo-frame=\"drawer\"").count(), 5);
    assert!(
        html.contains(&path("/transfers", 40, ""))
            && html.contains(r#"href="/transactions?clear_filters=true""#)
    );
    assert!(!page.contains("Received") && !html.contains(">Old<") && !page.contains("Secret"));

    // After a change in the drawer, the page loads again. The list only gets a new row.
    let mut change = |page: &str, name: &str| {
        let headers = format!(
            "Accept: text/vnd.turbo-stream.html\r\nOrigin: http://maybe.test\r\nReferer: http://maybe.test{page}\r\n"
        );
        let form = format!("_method=patch&entry%5Bname%5D={name}");
        let page = browser.send("POST", &path("/transactions", 104, ""), &headers, &form);
        assert_eq!(page.status, 200);
        page.body.contains("reload_on_close")
    };
    assert!(change("/", "a") && change("/?period=last_day", "b") && !change("/transactions", "c"));
}

/// The nodes of the chart, by name.
fn nodes(page: &str) -> Vec<Value> {
    let json = page.split("data-sankey-chart-data-value='").nth(1).unwrap();
    let json = json.split('\'').next().unwrap();
    let json = json
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let json: Value = serde_json::from_str(&json).unwrap();
    json["nodes"].as_array().unwrap().clone()
}

#[test]
fn the_cashflow_chart_leads_to_the_transactions_in_it() {
    let sql = [
        category(60, "Food & \"Drink''s\" <1>", ""),
        category(
            61,
            "Coffee + cake",
            &set(61, "categories", "parent_id = unhex(printf('%032x', 60))"),
        ),
        category(
            62,
            "Salary",
            &set(62, "categories", "classification = 'income'"),
        ),
        category(63, "House", ""),
        category(64, "Unused", ""),
        spend(100, 20, 10, "date('now')", "Lunch"),
        in_category(100, 60),
        spend(101, 20, 5, "date('now', '-7 days')", "Espresso"),
        in_category(101, 61),
        spend(102, 20, -200, "date('now')", "Work"),
        in_category(102, 62),
        spend(103, 20, 30, "date('now')", "Mortgage"),
        in_category(103, 63),
        set(103, "transactions", "kind = 'loan_payment'"),
        spend(104, 20, 7, "date('now')", "What"),
        spend(105, 20, -3, "date('now')", "Found"),
        // A refund is income of the same category, and is not in the total of what was spent.
        spend(106, 20, -4, "date('now')", "Refund"),
        in_category(106, 60),
        // Before the period.
        spend(107, 20, 900, "date('now', '-8 days')", "Before"),
        in_category(107, 60),
        // Of nobody here.
        spend(108, 22, 70, "date('now')", "Secret lunch"),
    ];
    let server = start("home-cashflow", &sql.concat());
    let mut browser = server.signed_in("admin@one.test");
    let page = browser.get("/?cashflow_period=last_7_days").body;
    // Phones have a list, with the largest category first.
    let list = page.split(r#"id="cashflow-list""#).nth(1).unwrap();
    let list = list.split("lg:block").next().unwrap();
    let mut rest = list;
    for part in [
        "$155.00",
        "left of the income",
        "Spent on",
        "$52.00",
        ">House<",
        "58%",
        "$30.00",
        ">Food &",
        "29%",
        "$15.00",
        ">Uncategorized<",
        "13%",
        "$7.00",
        "Income",
        "$207.00",
        ">Salary<",
        "97%",
        "$200.00",
    ] {
        rest = rest
            .split_once(part)
            .unwrap_or_else(|| panic!("{part} in {list}"))
            .1;
    }
    let nodes = nodes(&page);
    let named = |name: &str, value: f64| {
        let is_it = |node: &&Value| node["name"] == name && node["value"] == value;
        nodes.iter().find(is_it).unwrap()["path"].as_str()
    };
    assert_eq!(nodes.len(), 8, "{nodes:?}");
    assert_eq!(named("Cash Flow", 207.0), None);
    assert_eq!(named("Surplus", 155.0), None);

    let period = Period::new("last_7_days", today(None));
    let dates = format!(
        "/transactions?q%5Bstart_date%5D={}&q%5Bend_date%5D={}",
        period.start, period.end
    );
    let food = "Food & \"Drink's\" <1>";
    let food_path = named(food, 15.0).unwrap();
    assert_eq!(
        food_path,
        format!(
            "{dates}&q%5Btypes%5D%5B%5D=expense&q%5Bcategories%5D%5B%5D=Food+%26+%22Drink%27s%22+%3C1%3E\
             &q%5Bcategories%5D%5B%5D=Coffee+%2B+cake"
        )
    );
    assert_eq!(
        named("Uncategorized", 3.0).unwrap(),
        format!("{dates}&q%5Btypes%5D%5B%5D=income&q%5Bcategories%5D%5B%5D=Uncategorized")
    );

    // Each list has the same total as the chart, and nothing of the other side.
    for (name, value, income, expense, count) in [
        (food, 15.0, "$0.00", "$15.00", 2),
        (food, 4.0, "$4.00", "$0.00", 1),
        ("Salary", 200.0, "$200.00", "$0.00", 1),
        ("House", 30.0, "$0.00", "$30.00", 1),
        ("Uncategorized", 7.0, "$0.00", "$7.00", 1),
        ("Uncategorized", 3.0, "$3.00", "$0.00", 1),
    ] {
        let list = browser.get(named(name, value).unwrap()).body;
        for part in [
            format!(r#"id="total-income">{income}<"#),
            format!(r#"id="total-expense">{expense}<"#),
            format!(r#"id="total-transactions">{count}<"#),
        ] {
            assert!(list.contains(&part), "{name} {value}: {part}");
        }
        assert!(!list.contains("Secret"));
    }
}
