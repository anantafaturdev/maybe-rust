//! The import of bank statements, with invented files and a fake Telegram.

use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::ai::wait;
use super::telegram::{ADA, TOKEN, Telegram, buttons};
use super::{PEOPLE, Server};

/// The account starts with nothing. "Old" was typed in a day after the bank's row for it.
const BANK: &str = "
    INSERT INTO accounts (id, family_id, name, accountable_type, balance, currency, created_at, updated_at) VALUES
      (unhex(printf('%032x', 20)), unhex(printf('%032x', 1)), 'BCA', 'Depository', 0, 'IDR', '', ''),
      (unhex(printf('%032x', 21)), unhex(printf('%032x', 1)), 'Cash', 'Depository', 0, 'IDR', '', '');
    INSERT INTO transactions (id, kind, created_at, updated_at) VALUES
      (unhex(printf('%032x', 30)), 'standard', '', ''), (unhex(printf('%032x', 31)), 'standard', '', '');
    INSERT INTO entries (id, account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at) VALUES
      (unhex(printf('%032x', 40)), unhex(printf('%032x', 20)), 'Transaction', unhex(printf('%032x', 30)), 200000000, 'IDR', '2026-01-04', 'Old', '', ''),
      (unhex(printf('%032x', 41)), unhex(printf('%032x', 21)), 'Transaction', unhex(printf('%032x', 31)), -500000000, 'IDR', '2026-01-05', 'Cash machine', '', '');";
const ENTRIES: &str = "SELECT count(*) FROM entries WHERE account_id = unhex(printf('%032x', 20))";
const ROWS: &str = "SELECT count(*) FROM app_bca_rows";
const BALANCE: &str = "SELECT balance / 10000 FROM accounts WHERE name = 'BCA'";

fn server(name: &str, telegram: &Telegram, is_dry_run: bool) -> Server {
    // The inbox is next to the database, so every test needs a folder of its own.
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("web-{name}"));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(folder.join("bca")).unwrap();
    let mut env = vec![
        ("BCA_IMPORT_AFTER", "2026-01-03".to_owned()),
        ("TELEGRAM_BOT_TOKEN", TOKEN.into()),
        ("TELEGRAM_ALLOWED_IDS", ADA.to_string()),
        ("TELEGRAM_API_URL", telegram.address.clone()),
    ];
    if !is_dry_run {
        env.push(("BCA_DRY_RUN", "false".into()));
    }
    Server::start_with(&format!("{name}/app"), &format!("{PEOPLE}{BANK}"), env)
}

/// Date or none, amount, direction and description.
type Row<'a> = (Option<&'a str>, u32, &'a str, &'a str);

const COFFEE: Row<'_> = (Some("2026-01-05"), 15_000, "DB", "QR COFFEE");

/// Two rows are the same, one was typed in, one is too old, and one is pending.
const WEEK: [Row<'_>; 7] = [
    (Some("2026-01-02"), 1_000, "DB", "TOO OLD"),
    (Some("2026-01-03"), 20_000, "DB", "TYPED IN"),
    COFFEE,
    COFFEE,
    (Some("2026-01-05"), 50_000, "DB", "ATM CASH"),
    (Some("2026-01-06"), 300_000, "CR", "SALARY"),
    (None, 7_000, "DB", "WAITING"),
];

/// The opening balance makes the balance of the app right, so that the row from before the start does not count.
fn statement(rows: &[Row<'_>], opening: i64) -> Value {
    let sum: i64 = rows
        .iter()
        .map(|(_, amount, direction, _)| match *direction {
            "CR" => i64::from(*amount),
            _ => -i64::from(*amount),
        })
        .sum();
    let rows: Vec<Value> = rows
        .iter()
        .map(|(date, amount, direction, description)| {
            json!({ "date": date, "amount": format!("{amount}.00"), "direction": direction, "description": description })
        })
        .collect();
    // The bank also counts the 10,000 that it holds back.
    let opening = opening + 10_000;
    json!({
        "version": 1, "from": "2026-01-01", "to": "2026-01-07",
        "opening": format!("{opening}.00"), "closing": format!("{}.00", opening + sum), "rows": rows,
    })
}

/// Leaves a file in the inbox and runs the import now rather than in a few minutes.
fn import(server: &mut Server, file: &Value) {
    server.stop();
    let inbox = server.file.with_file_name("bca");
    fs::write(inbox.join("20260107T010000Z.json"), file.to_string()).unwrap();
    fs::write(inbox.join(".unfinished.json"), "{").unwrap();
    server.execute(
        "INSERT INTO app_jobs (kind, dedupe, payload, status, attempts, run_at, created_at)
         VALUES ('bca_import', 'bca_import', '{}', 'running', 1, '2000', '2000');",
    );
    server.restart();
    wait(|| {
        let jobs = "SELECT count(*) FROM app_jobs WHERE kind = 'bca_import'";
        (server.value(jobs) == 0).then_some(())
    });
    let left: Vec<_> = fs::read_dir(inbox).unwrap().collect();
    assert_eq!(left.len(), 1, "only the unfinished file stays");
}

#[test]
fn rows_of_a_statement_are_added_once() {
    let telegram = Telegram::start();
    let mut server = server("bca", &telegram, false);
    import(&mut server, &statement(&WEEK, 1_000));
    let mut undo = Vec::new();
    // What is pending comes first.
    for name in ["WAITING", "QR COFFEE", "QR COFFEE", "ATM CASH", "SALARY"] {
        let (text, body) = telegram.reply();
        assert!(
            text.starts_with("Added from BCA\n") && text.contains(name),
            "{text}"
        );
        assert!(body["reply_parameters"].is_null());
        undo.extend(buttons(&body));
    }
    assert_eq!(undo.len(), 5);
    let (text, body) = telegram.reply();
    assert!(text.contains("The balances agree."), "{text}");
    assert!(buttons(&body).is_empty() && telegram.is_quiet());
    assert_eq!(server.value(ENTRIES), 6);
    // The one that was typed in is remembered as well.
    assert_eq!(server.value(ROWS), 6);
    assert_eq!(server.value(BALANCE), 193_000);
    assert_eq!(server.value("SELECT count(*) FROM transfers"), 1);

    // The same again says nothing.
    import(&mut server, &statement(&WEEK, 1_000));
    assert!(telegram.is_quiet());
    assert_eq!(server.value(ENTRIES), 6);

    // What was pending has a date and another description now, and is not added again. A third coffee is new.
    let mut more = WEEK.to_vec();
    more[6] = (Some("2026-01-07"), 7_000, "DB", "BOOKED");
    more.push(COFFEE);
    import(&mut server, &statement(&more, 1_000));
    let (text, coffee) = telegram.reply();
    assert!(text.contains("QR COFFEE"), "{text}");
    assert!(telegram.reply().0.contains("The balances agree."));
    assert_eq!(server.value(ENTRIES), 7);
    assert_eq!(server.value(ROWS), 7);
    import(&mut server, &statement(&more, 1_000));
    assert!(telegram.is_quiet());

    // What was undone does not come back, but the balances differ then.
    let (notice, text) = telegram.pressed(1, &buttons(&coffee)[0]);
    assert_eq!(notice, "Undone");
    assert!(text.contains("QR COFFEE"), "{text}");
    assert_eq!(telegram.pressed(2, &undo[3]).0, "Undone");
    assert_eq!(server.value(ENTRIES), 5);
    assert_eq!(server.value("SELECT count(*) FROM transfers"), 0);
    import(&mut server, &statement(&more, 1_000));
    let (text, _) = telegram.reply();
    assert!(
        text.contains("The balances differ by") && text.contains("65.000"),
        "{text}"
    );
    assert!(telegram.is_quiet());
    assert_eq!(server.value(ENTRIES), 5);
}

#[test]
fn a_dry_run_only_reports() {
    let telegram = Telegram::start();
    let mut server = server("bca-dry", &telegram, true);
    for _ in 0..2 {
        import(&mut server, &statement(&WEEK, 1_000));
        let (text, body) = telegram.reply();
        assert!(text.contains("Would add 5 to BCA:"), "{text}");
        assert!(text.contains("SALARY") && !text.contains("TYPED IN") && !text.contains("TOO OLD"));
        assert!(buttons(&body).is_empty());
        let (text, _) = telegram.reply();
        assert!(
            text.contains("App balance with these") && text.contains("The balances agree."),
            "{text}"
        );
        assert!(telegram.is_quiet());
        assert_eq!((server.value(ENTRIES), server.value(ROWS)), (1, 0));
    }
}

#[test]
fn failures_are_reported_and_add_nothing() {
    let telegram = Telegram::start();
    let mut server = server("bca-failures", &telegram, false);
    let mut wrong = statement(&WEEK, 1_000);
    wrong["closing"] = "1.00".into();
    let locked = "BCA did not accept the login. Remove the lock file login.lock";
    for (file, reason) in [
        (wrong, "do not add up"),
        (json!({ "version": 1, "error": locked }), locked),
        (json!([]), "cannot be read"),
    ] {
        import(&mut server, &file);
        let (text, _) = telegram.reply();
        assert!(
            text.starts_with("BCA sync failed: ") && text.contains(reason),
            "{text}"
        );
        assert!(telegram.is_quiet());
    }
    server.execute("UPDATE accounts SET status = 'disabled' WHERE name = 'BCA'");
    import(&mut server, &statement(&WEEK, 1_000));
    assert!(
        telegram
            .reply()
            .0
            .contains("exactly one active account called BCA")
    );
    assert_eq!((server.value(ENTRIES), server.value(ROWS)), (1, 0));
}

#[test]
fn a_withdrawal_is_a_transfer_to_cash() {
    let telegram = Telegram::start();
    let mut server = server("bca-cash", &telegram, false);
    let rows = [(Some("2026-01-05"), 200_000, "DB", "TARIKAN ATM 05/01")];
    import(&mut server, &statement(&rows, 200_000));
    assert!(telegram.reply().0.contains("ATM withdrawal"));
    assert_eq!(server.value("SELECT count(*) FROM transfers"), 1);
    assert_eq!(
        server.value("SELECT count(*) FROM transactions t JOIN entries e ON e.entryable_id = t.id
                      WHERE t.kind = 'funds_movement' AND e.name IN ('ATM withdrawal', 'Transfer to Cash')"),
        2
    );
    // What was there before, and what came out of the machine.
    assert_eq!(
        server.value("SELECT balance / 10000 FROM accounts WHERE name = 'Cash'"),
        250_000
    );
}
