//! What is said in Telegram when an import stops working.

use std::fs;

use super::ai::wait;
use super::telegram::{ADA, TOKEN, Telegram};
use super::{Server, gmail};

fn bot(telegram: &Telegram) -> Vec<(&'static str, String)> {
    vec![
        ("TELEGRAM_BOT_TOKEN", TOKEN.into()),
        ("TELEGRAM_ALLOWED_IDS", ADA.to_string()),
        ("TELEGRAM_API_URL", telegram.address.clone()),
    ]
}

/// Looks at the imports now rather than at the next quarter of an hour.
fn check(server: &mut Server) {
    server.stop();
    server.execute(
        "INSERT INTO app_jobs (kind, dedupe, payload, status, attempts, run_at, created_at)
         VALUES ('import_check', 'import_check', '{}', 'running', 1, '2000', '2000');",
    );
    server.restart();
    wait(|| {
        let jobs = "SELECT count(*) FROM app_jobs WHERE kind = 'import_check'";
        (server.value(jobs) == 0).then_some(())
    });
}

/// The next message, once the app has noted that it was sent, so that a restart does not send it again.
fn said(server: &Server, telegram: &Telegram) -> String {
    let (text, _) = telegram.reply();
    wait(|| {
        let unsent = "SELECT count(*) FROM app_telegram_messages WHERE reply IS NOT NULL";
        (server.value(unsent) == 0).then_some(())
    });
    text
}

#[test]
fn an_import_that_stops_is_told_about_once_and_when_it_works_again() {
    let telegram = Telegram::start();
    let mut env = bot(&telegram);
    // Nothing listens there.
    env.push(("GMAIL_IMAP_PORT", "1".to_owned()));
    let (mut server, _commands) = gmail::server_with("health-gmail", false, env);
    server.stop();
    server.execute(
        "INSERT INTO app_jobs (kind, dedupe, payload, status, attempts, run_at, created_at)
         VALUES ('gmail_import', 'gmail_import', '{}', 'running', 1, '2000', '2000');",
    );
    server.restart();
    wait(|| {
        let failed = "SELECT count(*) FROM app_imports WHERE problem IS NOT NULL";
        (server.value(failed) == 1).then_some(())
    });

    // One failure is not enough.
    check(&mut server);
    assert!(telegram.is_quiet());

    server.execute("UPDATE app_imports SET worked_at = worked_at - 7200 WHERE name = 'gmail'");
    check(&mut server);
    let text = said(&server, &telegram);
    assert!(
        text.starts_with("⚠️ The Gmail import has not worked since ") && text.contains("Reason: "),
        "{text}"
    );
    check(&mut server);
    assert!(telegram.is_quiet());

    // As after a run that worked.
    server.execute("UPDATE app_imports SET problem = NULL, worked_at = unixepoch()");
    check(&mut server);
    assert_eq!(said(&server, &telegram), "✅ The Gmail import works again.");
}

#[test]
fn an_old_reading_of_wallets_or_pluang_is_told_about() {
    let telegram = Telegram::start();
    let (mut server, _commands) = gmail::server_with("health-old", false, bot(&telegram));
    server.stop();
    server.execute(
        "INSERT INTO accounts (id, family_id, name, accountable_type, balance, currency, created_at, updated_at)
         VALUES (unhex(printf('%032x', 25)), unhex(printf('%032x', 1)), 'Coins', 'Crypto', 0, 'IDR', '', '');
         INSERT INTO app_bitcoin_wallets (id, account_id, name, key, read_at, problem)
         VALUES (randomblob(16), unhex(printf('%032x', 25)), 'One', 'x', unixepoch(), 'No explorer');
         INSERT INTO app_pluang (family_id, client_id, client_secret, refresh_token, read_at)
         VALUES (unhex(printf('%032x', 1)), 'a', 'b', 'c', unixepoch() - 3 * 86400);",
    );
    server.restart();
    check(&mut server);
    let text = said(&server, &telegram);
    assert!(
        text.starts_with("⚠️ The Pluang check has not worked since ")
            && text.ends_with("It has not run."),
        "{text}"
    );
    assert!(telegram.is_quiet(), "a new problem of a wallet can pass");

    server.execute(
        "UPDATE app_imports SET failing_since = failing_since - 3 * 86400 WHERE name = 'wallets'",
    );
    check(&mut server);
    let text = said(&server, &telegram);
    assert!(
        text.starts_with("⚠️ The Bitcoin wallet check ") && text.ends_with("Reason: No explorer"),
        "{text}"
    );
}

#[test]
fn a_payment_email_that_cannot_be_read_is_told_about() {
    let telegram = Telegram::start();
    let rules = concat!(env!("CARGO_TARGET_TMPDIR"), "/health-rules.json");
    fs::write(
        rules,
        r#"{ "account": "Wallet", "senders": ["bank.example", "shop.example"], "rules": [
            { "source": "offer", "subject": "A special offer for you",
              "fields": { "name": "Merchant", "amount": "Jumlah", "date": "Time" } } ] }"#,
    )
    .unwrap();
    let mut env = bot(&telegram);
    env.push(("GMAIL_RULES", rules.to_owned()));
    let (mut server, commands) = gmail::server_with("health-unread", false, env);
    gmail::import(&mut server, &commands);
    let text = said(&server, &telegram);
    assert_eq!(
        text,
        "⚠️ The email \"A special offer for you\" of 13 Dec could not be read, so no transaction \
         was added. Please add it yourself."
    );
    // The others have no rule, so they are nothing to worry about.
    gmail::import(&mut server, &commands);
    assert!(telegram.is_quiet());
}
