//! Bills: what is due, how it gets paid, and the reminders.

use std::time::Duration;

use app::model::period::today;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

use super::ai::wait;
use super::telegram::{ADA, TOKEN, Telegram};
use super::{ACCOUNTS, Browser, PEOPLE, Server};

/// Dollars that were spent on a day. The entry has the same id as the transaction.
fn spend(id: u32, account: u32, dollars: i64, date: Date, name: &str) -> String {
    format!(
        "INSERT INTO transactions (id, kind, created_at, updated_at)
         VALUES (unhex(printf('%032x', {id})), 'standard', '', '');
         INSERT INTO entries (id, account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
         VALUES (unhex(printf('%032x', {id})), unhex(printf('%032x', {account})), 'Transaction',
           unhex(printf('%032x', {id})), {dollars}0000, 'USD', '{date}', '{name}', '', '');"
    )
}

/// The texts of a page or a part of it.
fn text(html: &str) -> String {
    let texts = html.split('>').filter_map(|part| part.split('<').next());
    let words = texts.flat_map(str::split_whitespace);
    words.collect::<Vec<_>>().join(" ")
}

fn part(browser: &mut Browser, path: &str, id: &str) -> String {
    let page = browser.get(path).body;
    let start = page.split_once(&format!("id=\"{id}\""));
    start.map_or(String::new(), |(_, rest)| {
        text(&format!("<{}", rest.split("</section>").next().unwrap()))
    })
}

/// The address of the only bill.
fn address(browser: &mut Browser) -> String {
    let page = browser.get("/bills").body;
    let id = page.split("id=\"bill_").nth(1).unwrap();
    format!("/bills/{}", id.split('"').next().unwrap())
}

fn day(date: Date) -> String {
    date.strftime("%b %-d").to_string()
}

#[test]
fn bills_are_found_confirmed_and_paid() {
    let today = today(None);
    // A day that every month has.
    let days = (3..).find(|days| today.saturating_add(days.days()).day() <= 28);
    let days: i32 = days.unwrap();
    let due = today.saturating_add(days.days());
    let before = |months: i64| due.saturating_sub(months.months());
    let sql = [
        spend(100, 20, 500, before(3), "Rent 01"),
        spend(101, 20, 510, before(2), "RENT 02"),
        spend(102, 20, 520, before(1), "Rent 03"),
        spend(103, 20, 10, before(3), "Gym"),
        spend(104, 20, 10, before(2), "Gym"),
        spend(105, 20, 10, before(1), "Gym"),
    ];
    let server = Server::start("bills", &format!("{PEOPLE}{ACCOUNTS}{}", sql.concat()));
    let mut browser = server.signed_in("admin@one.test");
    let entries = server.value("SELECT count(*) FROM entries");
    let home = text(&browser.get("/").body);
    assert!(home.contains("You have 2 payments that seem to repeat every month."));

    // One is a bill, and the other one is not.
    let offer = part(&mut browser, "/bills", "bill-suggestion");
    assert!(offer.contains("Rent 03 , about $510.00"), "{offer}");
    let answer = |browser: &mut Browser, words: &str, answer: &str| {
        let form = [("words", words), ("answer", answer)];
        assert_eq!(browser.post("/bills/suggestion", &form).location, "/bills");
    };
    answer(&mut browser, "rent", "yes");
    // Twice, such as on two devices.
    answer(&mut browser, "rent", "yes");
    answer(&mut browser, "gym", "no");
    assert_eq!(server.value("SELECT count(*) FROM app_bills"), 1);
    assert_eq!(part(&mut browser, "/bills", "bill-suggestion"), "");
    let open = part(&mut browser, "/bills", "open-bills");
    let wanted = format!("Rent 03 {} ±$510.00 in {days} days", day(due));
    assert!(open.contains(&wanted), "{open}");
    let home = text(&browser.get("/").body);
    assert!(
        home.contains(&format!("$510.00 due in the next 14 days {wanted}")),
        "{home}"
    );

    // Its transaction arrives, some days early, and is deleted again.
    server.execute(&spend(110, 20, 505, today, "Rent 04"));
    let paid = part(&mut browser, "/bills", "paid-bills");
    assert!(
        paid.contains(&format!("Rent 03 {} $505.00 Paid", day(today))),
        "{paid}"
    );
    assert!(!part(&mut browser, "/bills", "open-bills").contains(&day(due)));
    server.execute("DELETE FROM entries WHERE name = 'Rent 04'");
    assert!(part(&mut browser, "/bills", "open-bills").contains(&wanted));

    // Marking it adds no transaction, and can be undone.
    let bill = format!("{}/paid", address(&mut browser));
    let on = due.to_string();
    assert_eq!(browser.post(&bill, &[("due", &on)]).location, "/bills");
    assert!(part(&mut browser, "/bills", "paid-bills").contains("$510.00 Marked · Undo"));
    assert!(!part(&mut browser, "/bills", "open-bills").contains(&day(due)));
    assert_eq!(server.value("SELECT count(*) FROM entries"), entries);
    browser.post(&bill, &[("_method", "delete"), ("due", &on)]);
    assert!(part(&mut browser, "/bills", "open-bills").contains(&wanted));
    let other_day = due.saturating_add(1.day()).to_string();
    for wrong in ["", "x", &other_day] {
        assert_eq!(
            browser.post(&bill, &[("due", wrong)]).status,
            404,
            "{wrong}"
        );
    }

    // Another household.
    let mut other = server.signed_in("admin@two.test");
    assert_eq!(other.post(&bill, &[("due", &on)]).status, 404);
    let path = address(&mut browser);
    assert_eq!(other.get(&format!("{path}/edit")).status, 404);
    assert_eq!(other.post(&path, &[("_method", "delete")]).status, 404);
    assert!(text(&other.get("/bills").body).contains("No bills yet"));

    assert_eq!(
        browser.post(&path, &[("_method", "delete")]).location,
        "/bills"
    );
    assert!(text(&browser.get("/bills").body).contains("No bills yet"));
    assert_eq!(server.value("SELECT count(*) FROM entries"), entries);
}

#[test]
fn a_bill_that_is_typed_in() {
    let today = today(None);
    let sql = spend(100, 20, 40, today, "PT INDIHOME 0021");
    let server = Server::start("bill-form", &format!("{PEOPLE}{ACCOUNTS}{sql}"));
    let mut browser = server.signed_in("admin@one.test");
    let day = today.day().to_string();
    let form = |name, amount, day| {
        [
            ("bill[name]", name),
            ("bill[amount]", amount),
            ("bill[day]", day),
            ("bill[words]", "Indihome"),
        ]
    };
    for (name, amount, day, problem) in [
        (" ", "40", "5", "Give it a name"),
        ("Internet", "0", "5", "more than zero"),
        ("Internet", "x", "5", "more than zero"),
        ("Internet", "40", "32", "from 1 to 31"),
        ("Internet", "40", "", "from 1 to 31"),
    ] {
        let page = browser.post("/bills", &form(name, amount, day));
        assert_eq!(page.status, 422, "{problem}");
        assert!(page.body.contains(problem), "{problem}");
    }
    assert_eq!(server.value("SELECT count(*) FROM app_bills"), 0);

    // It is paid already, under the other name.
    assert_eq!(
        browser
            .post("/bills", &form("<Internet>", "40", &day))
            .location,
        "/bills"
    );
    let paid = part(&mut browser, "/bills", "paid-bills");
    assert!(
        paid.contains("&#60;Internet&#62;") && paid.contains("$40.00 Paid"),
        "{paid}"
    );
    let path = address(&mut browser);
    let page = browser.get(&format!("{path}/edit")).body;
    assert!(page.contains("value=\"indihome\"") && page.contains("value=\"40.00\""));
    let mut change = form("Internet", "90", &day).to_vec();
    change.push(("_method", "patch"));
    assert_eq!(browser.post(&path, &change).location, "/bills");
    // Less than half of it is something else.
    assert_eq!(part(&mut browser, "/bills", "paid-bills"), "");
    assert!(part(&mut browser, "/bills", "open-bills").contains("$90.00 today"));

    let reset = [("_method", "delete")];
    assert_eq!(
        browser
            .post("/users/00000000-0000-0000-0000-00000000000a/reset", &reset)
            .status,
        303
    );
    assert_eq!(server.value("SELECT count(*) FROM app_bills"), 0);
}

/// A time zone where it is about noon now, so that reminders are sent.
fn noon() -> String {
    let hour = TimeZone::UTC.to_datetime(Timestamp::now()).hour();
    // The signs in these names are the other way round.
    match i32::from(hour) - 12 {
        0 => "Etc/GMT".into(),
        behind => format!("Etc/GMT{behind:+}"),
    }
}

#[test]
fn a_reminder_the_day_before() {
    let zone = noon();
    let today = today(Some(&zone));
    let tomorrow = today.saturating_add(1.day());
    let bill = |name: &str, due: Date, more: &str| {
        let words = name.to_lowercase();
        format!(
            "INSERT INTO app_bills (family_id, name, words, amount, currency, day, first_due)
             VALUES (unhex(printf('%032x', 1)), '{name}', '{words}', 5000000, 'USD', {}, '{due}');{more}",
            due.day()
        )
    };
    let telegram = Telegram::start();
    let env = vec![
        ("TELEGRAM_BOT_TOKEN", TOKEN.to_owned()),
        ("TELEGRAM_ALLOWED_IDS", ADA.to_string()),
        ("TELEGRAM_API_URL", telegram.address.clone()),
    ];
    let sql = format!("{PEOPLE}{ACCOUNTS}UPDATE families SET timezone = '{zone}';");
    let mut server = Server::start_with("bill-reminders", &sql, env);
    server.execute(
        &[
            bill("Rent", tomorrow, "UPDATE app_bills SET is_estimate = 1;"),
            bill("Later", today.saturating_add(2.days()), ""),
            bill(
                "Quiet",
                tomorrow,
                "UPDATE app_bills SET remind = 0 WHERE name = 'Quiet';",
            ),
            bill("Paid", tomorrow, &spend(100, 20, 500, today, "Paid")),
        ]
        .concat(),
    );
    let run = |server: &mut Server| {
        server.stop();
        server.execute(
            "INSERT INTO app_jobs (kind, dedupe, payload, status, attempts, run_at, created_at)
             VALUES ('bill_reminders', 'test', '{}', 'running', 1, '2000', '2000');",
        );
        server.restart();
        let jobs = "SELECT count(*) FROM app_jobs WHERE dedupe = 'test'";
        wait(|| (server.value(jobs) == 0).then_some(()));
    };
    run(&mut server);
    let mail = server.mails.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(mail.contains("To: admin@one.test\n"), "{mail}");
    assert!(
        mail.contains("Subject: Maybe: Rent is due tomorrow\n"),
        "{mail}"
    );
    assert!(mail.contains("about $500.00") && mail.contains("http://maybe.test"));
    let (said, _) = telegram.reply();
    assert_eq!(said, "🔔 Rent, about $500.00, is due tomorrow.");

    // Once is enough, and nobody else hears about it.
    run(&mut server);
    assert!(server.mails.recv_timeout(Duration::from_secs(1)).is_err());
    assert_eq!(
        server.value("SELECT count(*) FROM app_telegram_messages"),
        1
    );
}
