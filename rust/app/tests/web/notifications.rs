//! Notifications from the phone, with invented ones.

use super::{PEOPLE, Server};

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
/// The card starts with nothing. "Typed" was typed in by hand.
const CARD: &str = "
    INSERT INTO accounts (id, family_id, name, accountable_type, balance, currency, created_at, updated_at) VALUES
      (unhex(printf('%032x', 20)), unhex(printf('%032x', 1)), 'CC Honest', 'CreditCard', 0, 'IDR', '', '');
    INSERT INTO transactions (id, kind, created_at, updated_at) VALUES (unhex(printf('%032x', 30)), 'standard', '', '');
    INSERT INTO entries (id, account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at) VALUES
      (unhex(printf('%032x', 40)), unhex(printf('%032x', 20)), 'Transaction', unhex(printf('%032x', 30)), 200000000, 'IDR', '2027-01-03', 'Typed', '', '');";
const ENTRIES: &str = "SELECT count(*) FROM entries WHERE entryable_type = 'Transaction'";
/// 3 January 2027, in the evening.
const POSTED: &str = "1798993200000";

#[test]
fn a_payment_is_added_once() {
    let server = Server::start_with(
        "notifications",
        &format!("{PEOPLE}{CARD}"),
        vec![("NOTIFY_TOKEN", TOKEN.to_owned())],
    );
    let send = |token: &str, posted: &str, title: &str, text: &str| {
        let mut browser = server.browser();
        let header = format!("Authorization: Bearer {token}\r\n");
        let form = form_urlencoded::Serializer::new(String::new())
            .extend_pairs([("posted", posted), ("title", title), ("text", text)])
            .finish();
        let page = browser.send("POST", "/notifications", &header, &form);
        (page.status, page.body)
    };
    let paid = "Transaksi Rp45.600 sukses.";

    assert_eq!(send("wrong", POSTED, "✅ Toko", paid).0, 401);
    assert_eq!(send(TOKEN, "soon", "✅ Toko", paid).0, 400);
    assert_eq!(server.value(ENTRIES), 1);

    assert_eq!(send(TOKEN, POSTED, "✅ Toko", paid), (200, "added".into()));
    assert_eq!(send(TOKEN, POSTED, "✅ Toko", paid), (200, "known".into()));
    assert_eq!(server.value(ENTRIES), 2);
    assert_eq!(
        server.value(
            "SELECT amount / 10000 FROM entries WHERE name = 'Toko' AND date = '2027-01-03'"
        ),
        45_600
    );

    // Typed in already, and only once.
    let typed = "Transaksi Rp20.000 sukses.";
    assert_eq!(send(TOKEN, POSTED, "✅ Warung", typed).1, "matched");
    assert_eq!(send(TOKEN, "1798993200001", "✅ Warung", typed).1, "added");
    assert_eq!(
        send(TOKEN, POSTED, "❌ Toko", "Transaksi Rp5.000 gagal.").1,
        "held"
    );
    assert_eq!(server.value(ENTRIES), 3);
}

#[test]
fn nothing_is_there_without_a_token() {
    let server = Server::start("notifications-off", PEOPLE);
    let mut browser = server.browser();
    let page = browser.send("POST", "/notifications", "", "posted=1");
    assert_eq!(page.status, 404);
}
