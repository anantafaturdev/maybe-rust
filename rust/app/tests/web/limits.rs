//! How often passwords and codes can be guessed, and that guessing does not stop the app.

use std::time::Instant;

use super::*;

/// Counts start again at full minutes. Waits if that is about to happen.
fn wait_for_a_quiet_moment(period: u64) {
    let now = app::clock::unix(app::clock::now());
    let left = period - now % period;
    if left < 10 {
        std::thread::sleep(Duration::from_secs(left + 1));
    }
}

fn sign_in_from(server: &Server, network: &str, email: &str, password: &str) -> Page {
    let form = form_urlencoded::Serializer::new(String::new())
        .extend_pairs([("email", email), ("password", password)])
        .finish();
    let headers = format!("X-Forwarded-For: {network}\r\n");
    server.browser().send("POST", "/sessions", &headers, &form)
}

#[test]
fn passwords_can_only_be_guessed_a_few_times() {
    let server = Server::start("limit-passwords", PEOPLE);
    wait_for_a_quiet_moment(60);
    let (network, email) = ("198.51.100.7", "admin@one.test");
    // Signing in does not count, and does not give more guesses.
    for number in 0..10 {
        let page = sign_in_from(&server, network, email, "wrong");
        assert_eq!(page.status, 422, "{number}");
        let page = sign_in_from(&server, network, "member@one.test", PASSWORD);
        assert_eq!(page.status, if number < 9 { 303 } else { 429 });
    }
    let page = sign_in_from(&server, network, email, PASSWORD);
    assert_eq!(page.status, 429);
    assert!(page.body.contains("Too many attempts") && page.location.is_empty());
    // Another network does not help with this address, but other people are not in the way.
    let other = "203.0.113.9";
    let page = sign_in_from(&server, other, " Admin@One.test", PASSWORD);
    assert_eq!(page.status, 429);
    let page = sign_in_from(&server, other, "admin@two.test", PASSWORD);
    assert_eq!(page.status, 303);
}

#[test]
fn codes_can_only_be_guessed_a_few_times() {
    const SECRET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let sql = format!(
        "{PEOPLE} UPDATE users SET otp_secret = iif(role = 'member', lower('{SECRET}'), '{SECRET}'), otp_required = 1, otp_backup_codes = '[\"aaaa1111\"]'
         WHERE email IN ('admin@one.test', 'member@one.test')"
    );
    let server = Server::start("limit-codes", &sql);
    wait_for_a_quiet_moment(600);
    let code = || totp::code(SECRET, app::clock::unix(app::clock::now())).unwrap();
    let mut browser = server.browser();
    let page = browser.sign_in("admin@one.test", PASSWORD);
    assert_eq!(page.location, "/mfa/verify");
    // All at once.
    let statuses: Vec<_> = (0..20)
        .map(|_| {
            let mut browser = browser.clone();
            std::thread::spawn(move || browser.post("/mfa/verify", &[("code", "000")]).status)
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert_eq!(statuses.iter().filter(|status| **status == 422).count(), 5);
    assert_eq!(statuses.iter().filter(|status| **status == 429).count(), 15);
    // The password again gives no new tries, and neither a code nor a backup code works now.
    browser.sign_in("admin@one.test", PASSWORD);
    for code in [code(), "aaaa1111".into()] {
        assert_eq!(browser.post("/mfa/verify", &[("code", &code)]).status, 429);
    }
    assert!(!browser.is_signed_in());

    // Somebody else is not affected, and the right code starts the count again.
    for _ in 0..2 {
        let mut browser = server.browser();
        browser.sign_in("member@one.test", PASSWORD);
        for _ in 0..4 {
            assert_eq!(browser.post("/mfa/verify", &[("code", "000")]).status, 422);
        }
        assert_eq!(
            browser.post("/mfa/verify", &[("code", &code())]).location,
            "/"
        );
    }
}

#[test]
fn only_a_few_reset_emails_are_sent() {
    let server = Server::start("limit-resets", PEOPLE);
    wait_for_a_quiet_moment(900);
    for _ in 0..5 {
        let page = server
            .browser()
            .post("/password_reset", &[("email", "admin@one.test")]);
        assert_eq!(page.location, "/password_reset/new?step=pending");
    }
    for _ in 0..3 {
        server.mails.recv_timeout(Duration::from_secs(10)).unwrap();
    }
    assert!(
        server
            .mails
            .recv_timeout(Duration::from_millis(500))
            .is_err()
    );
}

#[test]
fn pages_open_while_many_people_sign_in() {
    let server = Server::start("limit-busy", PEOPLE);
    let started = Instant::now();
    // Checking the password of somebody who does not exist takes as long as a real one, about a quarter of a second.
    let guesses: Vec<_> = (1..=12)
        .map(|number| {
            let mut browser = server.browser();
            std::thread::spawn(move || {
                let headers = format!("X-Forwarded-For: 198.51.100.{number}\r\n");
                let form = format!("email=nobody{number}@one.test&password=wrong");
                assert_eq!(
                    browser.send("POST", "/sessions", &headers, &form).status,
                    422
                );
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(200));
    let asked = Instant::now();
    assert_eq!(server.browser().get("/sessions/new").status, 200);
    let page = asked.elapsed();
    for guess in guesses {
        guess.join().unwrap();
    }
    let all = started.elapsed();
    assert!(
        page < all / 4,
        "the page took {page:?}, all sign-ins {all:?}"
    );
}
