//! The Gmail import against a mailbox of invented emails.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use super::ai::{fake_ai_server, settings, wait};
use super::{PEOPLE, Server};

const WALLET: &str = "
    INSERT INTO accounts (id, family_id, name, accountable_type, balance, currency, created_at, updated_at) VALUES
      (unhex(printf('%032x', 20)), unhex(printf('%032x', 1)), 'Wallet', 'Depository', 0, 'IDR', '', ''),
      (unhex(printf('%032x', 21)), unhex(printf('%032x', 1)), 'Card', 'CreditCard', 0, 'IDR', '', '');
    INSERT INTO categories (family_id, name, created_at, updated_at)
    VALUES (unhex(printf('%032x', 1)), 'Transportation', '', '');";

const EMAILS: [&str; 10] = [
    "qr",
    "parking",
    "transfer",
    "transfer_other",
    "received",
    "opened",
    "matured",
    "unknown",
    "old",
    "shop",
];

/// Has the emails above, and passes on every command that it is sent.
fn fake_imap_server() -> (u16, Receiver<String>) {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/gmail");
    let emails: Vec<String> = EMAILS
        .iter()
        .map(|name| fs::read_to_string(directory.join(format!("{name}.eml"))).unwrap())
        .collect();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, commands) = channel();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let lines = BufReader::new(connection.try_clone().unwrap()).lines();
            connection.write_all(b"* OK fake\r\n").unwrap();
            for line in lines.map_while(Result::ok) {
                let (tag, command) = line.split_once(' ').unwrap();
                let _ = sender.send(command.to_owned());
                if let Some(criteria) = command.strip_prefix("UID SEARCH ") {
                    let words = criteria
                        .split_once("SUBJECT \"")
                        .map(|(_, rest)| rest.split('"').next().unwrap().to_owned());
                    let found: Vec<String> = emails
                        .iter()
                        .enumerate()
                        .filter(|(_, email)| {
                            words.as_ref().is_none_or(|words| {
                                email
                                    .lines()
                                    .any(|l| l.starts_with("Subject:") && l.contains(words))
                            })
                        })
                        .map(|(place, _)| (place + 1).to_string())
                        .collect();
                    write!(connection, "* SEARCH {}\r\n", found.join(" ")).unwrap();
                } else if let Some(rest) = command.strip_prefix("UID FETCH ") {
                    let (number, part) = rest.split_once(" BODY.PEEK").unwrap();
                    let number: usize = number.parse().unwrap();
                    let email = &emails[number - 1];
                    let identity = email.lines().find(|line| line.starts_with("Message-ID:"));
                    let text = match part {
                        "[]" => email.clone(),
                        "[HEADER.FIELDS (MESSAGE-ID)]" => {
                            format!("{}\r\n\r\n", identity.unwrap())
                        }
                        other => panic!("{other}"),
                    };
                    write!(
                        connection,
                        "* {number} FETCH (UID {number} BODY{part} {{{}}}\r\n{text})\r\n",
                        text.len()
                    )
                    .unwrap();
                }
                write!(connection, "{tag} OK done\r\n").unwrap();
                if command == "LOGOUT" {
                    break;
                }
            }
        }
    });
    (port, commands)
}

fn server(name: &str, is_dry_run: bool) -> (Server, Receiver<String>) {
    server_with(name, is_dry_run, Vec::new())
}

pub(super) fn server_with(
    name: &str,
    is_dry_run: bool,
    more: Vec<(&'static str, String)>,
) -> (Server, Receiver<String>) {
    let (port, commands) = fake_imap_server();
    let rules = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/gmail/rules.json");
    let mut env = vec![
        ("GMAIL_ADDRESS", "me@example.test".to_owned()),
        ("GMAIL_APP_PASSWORD", "app \"password\"".to_owned()),
        ("GMAIL_IMPORT_AFTER", "2026-12-01T00:00:00+07:00".to_owned()),
        ("GMAIL_RULES", rules.to_owned()),
        ("GMAIL_IMAP_ADDRESS", "127.0.0.1".to_owned()),
        ("GMAIL_IMAP_PORT", port.to_string()),
        ("GMAIL_IMAP_TLS", "false".to_owned()),
    ];
    if !is_dry_run {
        env.push(("GMAIL_DRY_RUN", "false".to_owned()));
    }
    env.extend(more);
    let server = Server::start_with(name, &format!("{PEOPLE}{WALLET}"), env);
    (server, commands)
}

/// Runs the import now rather than at the next quarter of an hour, and gives back what was asked of the mailbox.
pub(super) fn import(server: &mut Server, commands: &Receiver<String>) -> Vec<String> {
    server.stop();
    server.execute(
        "INSERT INTO app_jobs (kind, dedupe, payload, status, attempts, run_at, created_at)
         VALUES ('gmail_import', 'gmail_import', '{}', 'running', 1, '2000', '2000');",
    );
    server.restart();
    let mut asked = Vec::new();
    while asked.last().is_none_or(|command| command != "LOGOUT") {
        asked.push(commands.recv_timeout(Duration::from_secs(10)).unwrap());
    }
    // The job is taken away when it is done.
    for _ in 0..100 {
        let waiting = "SELECT count(*) FROM app_jobs WHERE kind = 'gmail_import' AND status IN ('queued', 'running')";
        if server.value(waiting) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    asked
}

fn noted(server: &Server, status: &str) -> i64 {
    server.value(&format!(
        "SELECT count(*) FROM gmail_messages WHERE status = '{status}'"
    ))
}

#[test]
fn payments_in_emails_become_transactions_once() {
    let (mut server, commands) = server("gmail", false);
    let asked = import(&mut server, &commands);
    assert_eq!(asked[0], r#"LOGIN "me@example.test" "app \"password\"""#);
    assert_eq!(asked[1], "EXAMINE INBOX");
    assert!(
        asked[2].starts_with("UID SEARCH SINCE ")
            && asked[2].ends_with(r#" OR FROM "bank.example" FROM "shop.example""#),
        "{}",
        asked[2]
    );
    // No email is marked as read, and nothing in the mailbox is changed.
    for command in &asked[2..asked.len() - 1] {
        assert!(
            command.starts_with("UID SEARCH ")
                || (command.starts_with("UID FETCH ") && command.contains(" BODY.PEEK[")),
            "{command}"
        );
    }

    assert_eq!(noted(&server, "created"), 7);
    assert_eq!(noted(&server, "skipped_unparsed"), 1);
    assert_eq!(server.value("SELECT count(*) FROM gmail_messages"), 8);
    assert_eq!(server.value("SELECT count(*) FROM entries"), 7);
    let received =
        "SELECT count(*) FROM entries WHERE name = 'Transfer From Budi Santoso' AND amount < 0";
    assert_eq!(server.value(received), 1);
    // The one from before the date is left alone.
    let old = "SELECT count(*) FROM gmail_messages WHERE message_id LIKE '%old@%'";
    assert_eq!(server.value(old), 0);
    let in_card = "SELECT count(*) FROM entries WHERE account_id = unhex(printf('%032x', 21))";
    assert_eq!(server.value(in_card), 1);
    // Only the interest of the deposit comes in.
    let interest = "SELECT count(*) FROM entries WHERE name LIKE 'Interest %' AND amount < 0";
    assert_eq!(server.value(interest), 1);
    let parking = "SELECT count(*) FROM entries e JOIN transactions t ON t.id = e.entryable_id
        JOIN categories c ON c.id = t.category_id WHERE e.name = 'Parking' AND c.name = 'Transportation'";
    assert_eq!(server.value(parking), 1);

    // Deleting a transaction does not bring it back.
    server.execute(
        "UPDATE gmail_messages SET entry_id = NULL; DELETE FROM entries WHERE name = 'Parking';",
    );
    let again = import(&mut server, &commands);
    // Only what is new is read as a whole. The one from before the date and the opening of the deposit were not noted.
    let read = |asked: &[String]| {
        let whole = asked.iter().filter(|c| c.ends_with(" BODY.PEEK[]"));
        whole.count()
    };
    assert!(read(&asked) >= EMAILS.len(), "{asked:?}");
    assert!(read(&again) <= 2, "{again:?}");
    assert_eq!(server.value("SELECT count(*) FROM entries"), 6);
    assert_eq!(server.value("SELECT count(*) FROM gmail_messages"), 8);
}

#[test]
fn the_ai_is_asked_about_what_the_rules_leave() {
    let (address, asked) = fake_ai_server(|_, _| {
        let body = r#"{"output":[{"type":"message","content":[{"type":"output_text","text":"{\"categorizations\":[]}"}]}]}"#;
        (200, "application/json", body.to_owned())
    });
    let (mut server, commands) = server_with("gmail-ai", false, settings(address));
    import(&mut server, &commands);
    let (_, question) = asked.recv_timeout(Duration::from_secs(10)).unwrap();
    let input = question["input"][0]["content"].as_str().unwrap();
    let list = input.rsplit("```json\n").next().unwrap();
    // Those with a category already are not asked about.
    assert!(!list.contains("\"Parking\""), "{list}");
    let open = "SELECT count(*) FROM transactions WHERE category_id IS NULL";
    let listed = i64::try_from(list.matches("\"id\"").count()).unwrap();
    assert_eq!(listed, server.value(open));
    wait(|| {
        (server.value("SELECT count(*) FROM app_jobs WHERE kind = 'auto_categorize'") == 0)
            .then_some(())
    });
    let locked = "SELECT count(*) FROM transactions WHERE locked_attributes LIKE '%category_id%'";
    assert_eq!(server.value(locked), listed);
}

#[test]
fn a_dry_run_adds_nothing() {
    let (mut server, commands) = server("gmail-dry", true);
    let asked = import(&mut server, &commands);
    assert!(asked.iter().any(|c| c.starts_with("UID FETCH ")));
    assert_eq!(server.value("SELECT count(*) FROM entries"), 0);
    assert_eq!(server.value("SELECT count(*) FROM gmail_messages"), 0);
}

/// The phone is faster than the email about the same payment.
#[test]
fn an_email_takes_over_what_a_notification_added() {
    let token = "0123456789abcdef0123456789abcdef";
    let more = vec![
        ("NOTIFY_TOKEN", token.to_owned()),
        ("NOTIFY_ACCOUNT", "Card".to_owned()),
    ];
    let (mut server, commands) = server_with("gmail-notified", false, more);
    let header = format!("Authorization: Bearer {token}\r\n");
    let form = "posted=1797356460000&title=%E2%9C%85+Toko&text=Transaksi+Rp106.400+sukses.";
    let page = server
        .browser()
        .send("POST", "/notifications", &header, form);
    assert_eq!(page.body, "added");

    import(&mut server, &commands);
    let in_card = "SELECT count(*) FROM entries WHERE account_id = unhex(printf('%032x', 21))";
    assert_eq!(server.value(in_card), 1);
    let named = "SELECT count(*) FROM entries e JOIN gmail_messages g ON g.entry_id = e.id
        WHERE e.name LIKE 'Shop - %' AND e.notes LIKE 'Imported from Gmail%'";
    assert_eq!(server.value(named), 1);
    assert_eq!(server.value("SELECT count(*) FROM entries"), 7);
}
