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

/// Somebody else who saves for a long time, such as a sync, does not hold up those who only read.
#[test]
fn reading_does_not_wait_for_saving() {
    let server = Server::start("limit-saving", PEOPLE);
    let mut admin = server.signed_in("admin@one.test");

    let database = Database::open(&server.file).unwrap();
    database.writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    // More of them than read at the same time, and fewer than there are threads.
    let waiting: Vec<_> = (0..5)
        .map(|number| {
            let mut admin = admin.clone();
            let name = format!("M{number}");
            std::thread::spawn(move || {
                admin.post("/family_merchants", &[("family_merchant[name]", &name)])
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(300));
    let start = Instant::now();
    assert_eq!(server.browser().get("/sessions/new").status, 200);
    assert_eq!(admin.get("/settings/security").status, 200);
    let time = start.elapsed();
    assert!(time < Duration::from_secs(1), "{time:?}");
    database.writer.execute_batch("ROLLBACK").unwrap();
    for thread in waiting {
        assert_eq!(thread.join().unwrap().status, 303);
    }
    assert_eq!(server.value("SELECT count(*) FROM merchants"), 5);
}

/// The most memory that the process ever had, in KiB.
fn peak(server: &Server) -> u64 {
    let status = fs::read_to_string(format!("/proc/{}/status", server.process.id())).unwrap();
    let line = status
        .lines()
        .find(|line| line.starts_with("VmHWM"))
        .unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn large_forms_of_strangers_are_not_kept() {
    let server = Server::start("limit-bodies", PEOPLE);
    server.browser().get("/sessions/new");
    let before = peak(&server);
    let multipart = "multipart/form-data; boundary=line";
    let simple = "application/x-www-form-urlencoded";
    let strangers: Vec<_> = (0..8)
        .map(|number| {
            let mut browser = server.browser();
            // Not signed by us.
            browser.cookies.insert("session_token".into(), "30-00".into());
            std::thread::spawn(move || {
                let kind = if number % 2 == 0 { multipart } else { simple };
                let body = format!(
                    "--line\r\nContent-Disposition: form-data; name=\"user[first_name]\"\r\n\r\n{}\r\n--line--\r\n",
                    "a".repeat(8 * 1024 * 1024)
                );
                let path = format!("/users/{ADMIN_ID}");
                let status = browser.send_as("POST", &path, "", kind, &body).status;
                assert_eq!(status, 413);
            })
        })
        .collect();
    for stranger in strangers {
        stranger.join().unwrap();
    }
    let more = peak(&server) - before;
    assert!(more < 10 * 1024, "{more} KiB more");

    // Whoever is signed in can only send a large form where it has a file.
    let mut browser = server.signed_in("admin@one.test");
    let body = format!("family_merchant[name]={}", "a".repeat(100_000));
    assert_eq!(
        browser.send("POST", "/family_merchants", "", &body).status,
        413
    );
    // There, only the file can be large.
    let user = format!("/users/{ADMIN_ID}");
    let text = "a".repeat(100_000);
    let body = format!("user[first_name]={text}");
    assert_eq!(browser.send("POST", &user, "", &body).status, 413);
    let body = format!(
        "--line\r\nContent-Disposition: form-data; name=\"user[first_name]\"\r\n\r\n{text}\r\n--line--\r\n"
    );
    let page = browser.send_as("POST", &user, "", multipart, &body);
    assert_eq!(page.status, 413);
}

#[test]
fn large_pictures_are_not_kept_in_memory() {
    let server = Server::start("limit-uploads", PEOPLE);
    let browser = server.signed_in("admin@one.test");
    let before = peak(&server);
    let uploads: Vec<_> = (0..4)
        .map(|_| {
            let mut browser = browser.clone();
            std::thread::spawn(move || {
                super::storage::send_picture(&mut browser, 9 * 1024 * 1024).location
            })
        })
        .collect();
    for upload in uploads {
        assert_eq!(upload.join().unwrap(), "/settings/profile");
    }
    let more = peak(&server) - before;
    assert!(more < 10 * 1024, "{more} KiB more");
    assert_eq!(server.value("SELECT count(*) FROM active_storage_blobs"), 1);

    let mut browser = browser;
    let page = super::storage::send_picture(&mut browser, 10 * 1024 * 1024 + 1);
    assert_eq!(page.status, 413);
}
