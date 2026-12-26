//! Runs the real server and talks to it over HTTP, for what the browser tests in `rust/e2e` cannot try: forged
//! cookies, a restart, links and codes that are used twice, and requests that no page offers.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use app::auth::totp;
use app::db::Database;

/// "Password1!", hashed by the Rails app.
const HASH: &str = "$2a$04$CAWA3sPSW5Gmx1TjaqXnXezT3VB2fuYci9uqwIP8Wb0fKBC2IDzOK";
const PASSWORD: &str = "Password1!";

struct Server {
    process: Child,
    port: u16,
    file: PathBuf,
    mails: Receiver<String>,
    smtp_port: u16,
}

impl Server {
    /// With an empty database, except for what the SQL adds.
    fn start(name: &str, sql: &str) -> Self {
        let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("web-{name}.sqlite3"));
        for suffix in ["", "-wal", "-shm", ".secret"] {
            let _ = fs::remove_file(format!("{}{suffix}", file.display()));
        }
        let db = Database::create(&file).unwrap();
        db.writer.execute_batch(&sql.replace("HASH", HASH)).unwrap();
        db.close().unwrap();
        let (smtp_port, mails) = fake_mail_server();
        let (process, port) = run(&file, smtp_port);
        Self {
            process,
            port,
            file,
            mails,
            smtp_port,
        }
    }

    fn restart(&mut self) {
        self.stop();
        (self.process, self.port) = run(&self.file, self.smtp_port);
    }

    fn stop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }

    /// One value from the database.
    fn value(&self, sql: &str) -> i64 {
        let db = Database::open(&self.file).unwrap();
        db.writer.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    fn browser(&self) -> Browser {
        Browser {
            port: self.port,
            cookies: BTreeMap::new(),
        }
    }

    fn signed_in(&self, email: &str) -> Browser {
        let mut browser = self.browser();
        let page = browser.sign_in(email, PASSWORD);
        assert_eq!(page.location, "/", "{}", page.body);
        browser
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(file: &Path, smtp_port: u16) -> (Child, u16) {
    let mut process = Command::new(env!("CARGO_BIN_EXE_app"))
        .arg("serve")
        .arg(file)
        .env_clear()
        .envs([
            ("PORT", "0"),
            ("HTTPS", "false"),
            ("APP_DOMAIN", "maybe.test"),
        ])
        .envs([
            ("SMTP_ADDRESS", "127.0.0.1"),
            ("SMTP_PORT", &smtp_port.to_string()),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
    let line = lines
        .find_map(|line| line.ok().filter(|line| line.starts_with("listening on")))
        .unwrap();
    let address = line.split([' ', ',']).nth(2).unwrap();
    (
        process,
        address.rsplit_once(':').unwrap().1.parse().unwrap(),
    )
}

/// Accepts every message and passes on its text.
fn fake_mail_server() -> (u16, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, mails) = channel();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let lines = BufReader::new(connection.try_clone().unwrap()).lines();
            connection.write_all(b"220 fake\r\n").unwrap();
            let mut text: Option<String> = None;
            for line in lines.map_while(Result::ok) {
                let answer = match &mut text {
                    Some(_) if line == "." => {
                        sender.send(text.take().unwrap()).unwrap();
                        "250 ok"
                    }
                    Some(text) => {
                        text.push_str(&line);
                        text.push('\n');
                        continue;
                    }
                    None if line == "DATA" => {
                        text = Some(String::new());
                        "354 go on"
                    }
                    None if line == "QUIT" => break,
                    None => "250 ok",
                };
                let _ = write!(connection, "{answer}\r\n");
            }
        }
    });
    (port, mails)
}

/// Keeps cookies, but does not follow redirects.
#[derive(Clone)]
struct Browser {
    port: u16,
    cookies: BTreeMap<String, String>,
}

struct Page {
    status: u16,
    location: String,
    headers: String,
    body: String,
}

impl Browser {
    fn get(&mut self, path: &str) -> Page {
        self.send("GET", path, "", "")
    }

    fn post(&mut self, path: &str, form: &[(&str, &str)]) -> Page {
        let form = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        self.send("POST", path, "Origin: http://maybe.test\r\n", &form)
    }

    fn sign_in(&mut self, email: &str, password: &str) -> Page {
        self.post("/sessions", &[("email", email), ("password", password)])
    }

    fn is_signed_in(&mut self) -> bool {
        self.get("/settings/security").status == 200
    }

    fn send(&mut self, method: &str, path: &str, headers: &str, body: &str) -> Page {
        let cookies: Vec<_> = self
            .cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: maybe.test\r\nConnection: close\r\nCookie: {}\r\n{headers}\
             Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
            cookies.join("; "),
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (headers, body) = answer.split_once("\r\n\r\n").unwrap();
        let mut location = String::new();
        for line in headers.lines() {
            match line.split_once(": ") {
                Some(("location", value)) => value.clone_into(&mut location),
                Some(("set-cookie", value)) => {
                    let (name, rest) = value.split_once('=').unwrap();
                    let value = rest.split(';').next().unwrap();
                    self.cookies.insert(name.into(), value.into());
                    self.cookies.retain(|_, value| !value.is_empty());
                }
                _ => {}
            }
        }
        Page {
            status: headers[9..12].parse().unwrap(),
            location,
            headers: headers.to_owned(),
            body: body.to_owned(),
        }
    }
}

/// Two households: one with an admin and a member, and one with only an admin.
const PEOPLE: &str = "
    INSERT INTO families (id, name, created_at, updated_at)
    VALUES (unhex(printf('%032x', 1)), 'One', '', ''), (unhex(printf('%032x', 2)), 'Two', '', '');
    INSERT INTO users (id, family_id, email, first_name, role, password_digest, onboarded_at, created_at, updated_at) VALUES
      (unhex(printf('%032x', 10)), unhex(printf('%032x', 1)), 'admin@one.test', 'Ada', 'admin', 'HASH', '2026', '1', ''),
      (unhex(printf('%032x', 11)), unhex(printf('%032x', 1)), 'member@one.test', 'Max', 'member', 'HASH', '2026', '2', ''),
      (unhex(printf('%032x', 12)), unhex(printf('%032x', 2)), 'admin@two.test', 'Eve', 'admin', 'HASH', '2026', '3', '');
    INSERT INTO invitations (id, email, role, token, family_id, inviter_id, expires_at, created_at, updated_at) VALUES
      (unhex(printf('%032x', 13)), 'guest@one.test', 'member', 'secret-token', unhex(printf('%032x', 1)), unhex(printf('%032x', 10)), '2999', '', '');";
const ADMIN_ID: &str = "00000000-0000-0000-0000-00000000000a";
const MEMBER_ID: &str = "00000000-0000-0000-0000-00000000000b";
const INVITATION_ID: &str = "00000000-0000-0000-0000-00000000000d";

#[test]
fn only_our_own_session_cookies_count() {
    let mut server = Server::start("sessions", PEOPLE);
    let mut browser = server.signed_in("admin@one.test");
    let page = browser.get("/");
    assert!(page.body.contains("Welcome back, Ada"));
    let token = browser.cookies["session_token"].clone();

    let session_id = {
        let db = Database::open(&server.file).unwrap();
        let sql = "SELECT lower(hex(id)) FROM sessions";
        let id: String = db.writer.query_row(sql, [], |row| row.get(0)).unwrap();
        id
    };
    let (content, signature) = token.split_once('-').unwrap();
    let mut other_content = content.to_owned();
    other_content.replace_range(
        content.len() - 1..,
        if content.ends_with('0') { "1" } else { "0" },
    );
    for forged in [
        String::new(),
        session_id,
        content.to_owned(),
        format!("{content}-"),
        format!("{other_content}-{signature}"),
        format!("{content}-{}", "0".repeat(64)),
        format!("{token}00"),
        token[..token.len() - 2].to_owned(),
    ] {
        let mut forger = server.browser();
        forger
            .cookies
            .insert("session_token".into(), forged.clone());
        assert_eq!(forger.get("/").location, "/sessions/new", "{forged}");
    }

    // Sessions are in the database, and the key is in a file, so a restart changes nothing.
    server.restart();
    browser.port = server.port;
    assert!(browser.is_signed_in());

    // Signing out ends the session itself, not only the cookie in this browser.
    let mut copy = browser.clone();
    let id = copy.get("/").body;
    let id = id
        .split("/sessions/")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    let mut other = server.signed_in("admin@two.test");
    other.post(&format!("/sessions/{id}"), &[("_method", "delete")]);
    assert!(
        copy.is_signed_in(),
        "nobody can end the session of somebody else"
    );
    let page = browser.post(&format!("/sessions/{id}"), &[("_method", "delete")]);
    assert_eq!(page.location, "/sessions/new");
    assert!(!browser.cookies.contains_key("session_token"));
    assert!(!copy.is_signed_in());
}

#[test]
fn cookies_and_forms_are_protected() {
    let server = Server::start("protection", PEOPLE);
    let mut browser = server.browser();
    let page = browser.sign_in("admin@one.test", PASSWORD);
    let cookie = page
        .headers
        .lines()
        .find(|line| line.starts_with("set-cookie: session_token"));
    assert!(cookie.unwrap().contains("; HttpOnly; SameSite=Lax"));

    let form = "_method=patch&user[first_name]=Changed";
    for headers in [
        "Origin: http://evil.test\r\n",
        "Origin: null\r\n",
        "Sec-Fetch-Site: cross-site\r\n",
    ] {
        let page = browser.send("POST", &format!("/users/{ADMIN_ID}"), headers, form);
        assert_eq!(page.status, 403, "{headers}");
    }
    assert!(browser.get("/").body.contains("Welcome back, Ada"));

    // A name is text, not HTML.
    browser.post(
        &format!("/users/{ADMIN_ID}"),
        &[("_method", "patch"), ("user[first_name]", "<b>Ada</b>")],
    );
    let page = browser.get("/");
    assert!(page.body.contains("Welcome back, &#60;b&#62;Ada") && !page.body.contains("<b>Ada"));

    let large = format!("email={}", "a".repeat(70_000));
    assert_eq!(
        server
            .browser()
            .send("POST", "/sessions", "", &large)
            .status,
        413
    );
    assert_eq!(browser.get("/assets/../web-protection.sqlite3").status, 404);
}

#[test]
fn a_reset_link_works_once() {
    let server = Server::start("reset", PEOPLE);
    let mut browser = server.browser();
    let mut ask = |email: &str, host: &str| {
        let body = format!("email={email}");
        // The address in the email must not follow what the request says.
        let page = browser.send(
            "POST",
            "/password_reset",
            &format!("X-Forwarded-Host: {host}\r\n"),
            &body,
        );
        assert_eq!(page.location, "/password_reset/new?step=pending");
    };
    ask("nobody@one.test", "evil.test");
    ask("ADMIN@one.test%20", "evil.test");
    let mail = server.mails.recv_timeout(Duration::from_secs(10)).unwrap();
    let mail = mail.replace("=\n", "").replace("=3D", "=");
    assert!(
        mail.contains("To: admin@one.test\n")
            && mail.contains("Subject: Maybe: Reset your password\n")
    );
    assert!(
        server.mails.try_recv().is_err(),
        "nobody@one.test got no email"
    );

    let link = mail
        .split("href=\"http://maybe.test")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    assert!(browser.get(link).body.contains("Password confirmation"));
    let path = link.replace("/edit", "");
    let mut reset = |path: &str, password: &str, again: &str| {
        let form = [
            ("_method", "patch"),
            ("user[password]", password),
            ("user[password_confirmation]", again),
        ];
        browser.post(path, &form)
    };
    let page = reset(&path, "Changed2@", "Changed3@");
    assert!(
        page.status == 422
            && page
                .body
                .contains("Password Confirmation doesn&#39;t match Password")
    );
    assert_eq!(reset(&path, "", "").status, 422);
    assert_eq!(
        reset(&path, "Changed2@", "Changed2@").location,
        "/sessions/new"
    );
    assert_eq!(
        reset(&path, "Changed3@", "Changed3@").location,
        "/password_reset/new",
        "used twice"
    );
    assert_eq!(browser.get(link).location, "/password_reset/new");

    assert_eq!(browser.sign_in("admin@one.test", PASSWORD).status, 422);
    assert_eq!(browser.sign_in("admin@one.test", "Changed2@").location, "/");
}

#[test]
fn a_password_alone_is_not_enough_with_two_factor() {
    let server = Server::start("two-factor", PEOPLE);
    let mut browser = server.signed_in("admin@one.test");
    let page = browser.get("/mfa/new").body;
    let secret = page
        .split("readonly autocomplete=\"off\" value=\"")
        .nth(1)
        .unwrap();
    let secret = secret.split('"').next().unwrap().to_owned();
    let code = current_code(&secret);
    let page = browser.post("/mfa", &[("code", &code)]).body;
    let codes: Vec<&str> = page
        .split("font-mono text-lg\">")
        .skip(1)
        .map(|rest| rest.split('<').next().unwrap())
        .collect();
    assert_eq!(codes.len(), 8);

    let half_signed_in = || {
        let mut browser = server.browser();
        assert_eq!(
            browser.sign_in("admin@one.test", PASSWORD).location,
            "/mfa/verify"
        );
        assert!(!browser.cookies.contains_key("session_token"));
        browser
    };
    let mut browser = half_signed_in();
    assert!(!browser.is_signed_in());
    // The cookie that remembers the first step is not a session.
    let waiting = browser.cookies["two_factor"].clone();
    browser.cookies.insert("session_token".into(), waiting);
    assert!(!browser.is_signed_in());
    browser.cookies.remove("session_token");

    assert_eq!(browser.post("/mfa/verify", &[("code", "")]).status, 422);
    assert_eq!(
        browser.post("/mfa/verify", &[("code", "00000000")]).status,
        422
    );
    assert_eq!(
        browser.post("/mfa/verify", &[("code", codes[3])]).location,
        "/"
    );
    assert!(browser.is_signed_in());
    let mut browser = half_signed_in();
    assert_eq!(
        browser.post("/mfa/verify", &[("code", codes[3])]).status,
        422,
        "used twice"
    );
    assert_eq!(
        browser.post("/mfa/verify", &[("code", codes[4])]).location,
        "/"
    );

    let mut stranger = server.browser();
    assert_eq!(
        stranger.post("/mfa/verify", &[("code", codes[5])]).location,
        "/sessions/new"
    );
}

fn current_code(secret: &str) -> String {
    let now = app::clock::unix(app::clock::now());
    (0..1_000_000)
        .map(|number| format!("{number:06}"))
        .find(|code| totp::verify(secret, code, now))
        .unwrap()
}

#[test]
fn members_cannot_do_what_admins_can() {
    let server = Server::start("members", PEOPLE);
    let mut member = server.signed_in("member@one.test");
    let mut stranger = server.signed_in("admin@two.test");
    let remove_admin = format!("/settings/profile?user_id={ADMIN_ID}");
    let remove_member = format!("/settings/profile?user_id={MEMBER_ID}");
    let remove_invitation = format!("/invitations/{INVITATION_ID}");
    let delete = [("_method", "delete")];

    member.post(&remove_admin, &delete);
    member.post(&remove_invitation, &delete);
    member.post(
        "/invitations",
        &[
            ("invitation[email]", "x@x.test"),
            ("invitation[role]", "admin"),
        ],
    );
    member.post("/invite_codes", &[]);
    member.post(
        "/settings/hosting",
        &[
            ("_method", "patch"),
            ("setting[require_invite_for_signup]", "1"),
        ],
    );
    member.post(
        "/users/x",
        &[
            ("_method", "patch"),
            ("user[family_attributes][name]", "Mine"),
            ("user[role]", "admin"),
        ],
    );
    assert!(
        !member
            .get("/settings/profile")
            .body
            .contains("secret-token")
    );
    // An admin of another household.
    stranger.post(&remove_member, &delete);
    stranger.post(&remove_invitation, &delete);

    assert_eq!(server.value("SELECT count(*) FROM users"), 3);
    assert_eq!(
        server.value("SELECT count(*) FROM users WHERE role = 'admin'"),
        2
    );
    assert_eq!(server.value("SELECT count(*) FROM invitations"), 1);
    assert_eq!(server.value("SELECT count(*) FROM invite_codes"), 0);
    assert_eq!(server.value("SELECT count(*) FROM settings"), 0);
    assert_eq!(
        server.value("SELECT count(*) FROM families WHERE name = 'Mine'"),
        0
    );

    let mut admin = server.signed_in("admin@one.test");
    admin.post(&remove_admin, &delete);
    assert_eq!(
        server.value("SELECT count(*) FROM users"),
        3,
        "not themselves"
    );
    admin.post(&remove_member, &delete);
    admin.post(&remove_invitation, &delete);
    assert_eq!(server.value("SELECT count(*) FROM users"), 2);
    assert_eq!(server.value("SELECT count(*) FROM invitations"), 0);
    assert!(!member.is_signed_in());
}

#[test]
fn signing_up() {
    let server = Server::start(
        "sign-up",
        "INSERT INTO invite_codes (token, created_at, updated_at) VALUES ('abcd1234', '', '');",
    );
    let mut browser = server.browser();
    assert_eq!(browser.get("/").location, "/registration/new");
    assert!(
        browser
            .get("/registration/new")
            .body
            .contains("Welcome to Self Hosted Maybe!")
    );

    let sign_up = |email: &str, password: &str, code: &str| {
        let mut browser = server.browser();
        let form = [
            ("user[email]", email),
            ("user[password]", password),
            ("user[invite_code]", code),
        ];
        let page = browser.post("/registration", &form);
        (browser, page)
    };
    let (mut admin, page) = sign_up(" First@One.test ", PASSWORD, "");
    assert_eq!(page.location, "/");
    assert_eq!(
        server
            .value("SELECT count(*) FROM users WHERE email = 'first@one.test' AND role = 'admin'"),
        1
    );
    assert!(
        sign_up("first@one.test", PASSWORD, "")
            .1
            .body
            .contains("Email has already been taken")
    );
    assert!(
        sign_up("first", PASSWORD, "")
            .1
            .body
            .contains("Email is invalid")
    );

    // The first-time setup cannot be skipped, but signing out works.
    assert_eq!(admin.get("/").location, "/onboarding");
    let wrong = [
        ("_method", "patch"),
        ("user[family_attributes][currency]", "XXXX"),
    ];
    assert_eq!(admin.post("/users/x", &wrong).status, 422);
    let done = [
        ("_method", "patch"),
        ("user[onboarded_at]", "now"),
        ("user[redirect_to]", "home"),
    ];
    assert_eq!(admin.post("/users/x", &done).location, "/");
    assert_eq!(admin.get("/").status, 200);

    // A code is used up by an account, not by a mistake in the form.
    admin.post(
        "/settings/hosting",
        &[
            ("_method", "patch"),
            ("setting[require_invite_for_signup]", "1"),
        ],
    );
    assert_eq!(
        sign_up("second@one.test", "short", "abcd1234").1.status,
        422
    );
    assert_eq!(sign_up("second@one.test", PASSWORD, "wrong").1.status, 422);
    assert_eq!(
        sign_up("second@one.test", PASSWORD, "ABCD1234").1.location,
        "/"
    );
    assert_eq!(
        sign_up("third@one.test", PASSWORD, "abcd1234").1.status,
        422
    );
    assert_eq!(server.value("SELECT count(*) FROM users"), 2);
    assert_eq!(server.value("SELECT count(*) FROM families"), 2);
}

/// An account of each household, with balances for all but the last days.
const ACCOUNTS: &str = "
    INSERT INTO accounts (id, family_id, name, accountable_type, balance, currency, created_at, updated_at) VALUES
      (unhex(printf('%032x', 20)), unhex(printf('%032x', 1)), 'It''s <mine>', 'Depository', 12345000, 'USD', '', ''),
      (unhex(printf('%032x', 21)), unhex(printf('%032x', 1)), 'Card', 'CreditCard', 1000000, 'USD', '', ''),
      (unhex(printf('%032x', 22)), unhex(printf('%032x', 2)), 'Secret', 'Depository', 99990000, 'USD', '', '');
    INSERT INTO balances (account_id, date, balance, start_cash_balance, flows_factor, created_at, updated_at) VALUES
      (unhex(printf('%032x', 20)), '2020-01-01', 0, 12345000, 1, '', ''),
      (unhex(printf('%032x', 21)), '2020-01-01', 0, 1000000, -1, '', ''),
      (unhex(printf('%032x', 22)), '2020-01-01', 0, 99990000, 1, '', '');
    INSERT INTO categories (family_id, name, created_at, updated_at)
    VALUES (unhex(printf('%032x', 1)), 'Rent', '', '');";

#[test]
fn the_home_page_shows_only_our_own_accounts() {
    let server = Server::start("home", &format!("{PEOPLE}{ACCOUNTS}"));
    let mut browser = server.signed_in("admin@one.test");
    let page = browser.get("/");
    assert_eq!(page.status, 200);
    assert!(page.body.contains("$1,134.50"), "assets minus debts");
    assert!(page.body.contains("It&#39;s &#60;mine&#62;") && !page.body.contains("<mine>"));
    assert!(page.body.contains("No cash flow data") && !page.body.contains("Secret"));
    // Unknown periods are the usual one.
    assert_eq!(browser.get("/?period=%27&cashflow_period=x").status, 200);

    let own = browser.get("/accounts/00000000-0000-0000-0000-000000000015/sparkline");
    assert!(
        own.body.contains(r#""amount":"100.0""#),
        "debts are positive"
    );
    for path in [
        "/accounts/00000000-0000-0000-0000-000000000016/sparkline",
        "/accounts/nonsense/sparkline",
        "/accountable_sparklines/nonsense",
    ] {
        assert_eq!(browser.get(path).status, 404, "{path}");
    }
    let kind = browser.get("/accountable_sparklines/depository").body;
    assert!(kind.contains(r#""amount":"1234.5""#) && !kind.contains("9999"));

    let part = browser.send("GET", "/", "Turbo-Frame: cashflow_sankey_section\r\n", "");
    assert!(part.body.contains("cashflow_period") && !part.body.contains("<html"));

    let empty = Server::start("empty", PEOPLE);
    let page = empty.signed_in("admin@one.test").get("/");
    assert!(page.body.contains("No accounts yet"));
}

#[test]
fn missing_exchange_rates_are_shown() {
    let foreign = "
        UPDATE accounts SET currency = 'EUR' WHERE name = 'Card';
        INSERT INTO transactions (id, created_at, updated_at) VALUES (zeroblob(16), '', '');
        INSERT INTO entries (account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
        VALUES (unhex(printf('%032x', 20)), 'Transaction', zeroblob(16), 50000, 'GBP', date('now'), '', '', '');";
    let server = Server::start("rates", &format!("{PEOPLE}{ACCOUNTS}{foreign}"));
    let mut browser = server.signed_in("admin@one.test");
    let body = browser.get("/").body;
    let notices: Vec<_> = body
        .split(r#"data-testid="missing-rates">"#)
        .skip(1)
        .collect();
    assert_eq!(
        notices.len(),
        2,
        "one for the balances and one for the cash flow"
    );
    let text = |currency| {
        format!("Exchange rates to USD are missing. Some amounts in {currency} are counted 1:1.")
    };
    assert!(notices[0].contains(&text("EUR")) && notices[1].contains(&text("GBP")));

    // Rates on or before every day, but none for the day of the transaction.
    let db = Database::open(&server.file).unwrap();
    let add = "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)";
    let rates = format!(
        "{add} VALUES ('EUR', 'USD', '2020-01-01', '2', '', ''), ('GBP', 'USD', '2020-01-01', '2', '', '');
         {add} SELECT 'EUR', 'USD', date('now', days || ' days'), '2', '', '' FROM
             (SELECT -1 AS days UNION SELECT 0 UNION SELECT 1);"
    );
    db.writer.execute_batch(&rates).unwrap();
    db.close().unwrap();
    let body = browser.get("/").body;
    assert_eq!(body.matches("missing-rates").count(), 1);
    assert!(body.contains(&text("GBP")) && body.contains("$1,034.50"));

    let other = server.signed_in("admin@two.test").get("/");
    assert!(!other.body.contains("missing-rates"));
}

#[test]
fn tabs_and_sidebars_are_remembered() {
    let server = Server::start("layout", &format!("{PEOPLE}{ACCOUNTS}"));
    let mut browser = server.signed_in("admin@one.test");
    let headers = "Origin: http://maybe.test\r\nAccept: application/json\r\n";
    let left = |page: &Page| {
        let target = r#"" data-app-layout-target="leftSidebar""#;
        let before = page.body.split(target).next().unwrap().to_owned();
        before.rsplit(' ').next().unwrap().to_owned()
    };
    let page = browser.get("/");
    assert!(
        page.body
            .contains(r#"<div data-id="liability" data-DS--tabs-target="panel" class="hidden">"#)
    );
    assert_eq!(left(&page), "w-full");

    let tab = "current_session%5Btab_key%5D=account_sidebar_tab&current_session%5Btab_value%5D=";
    for (value, wanted) in [
        ("liability", "liability"),
        ("nonsense", "liability"),
        ("all", "all"),
    ] {
        let answer = browser.send("PUT", "/current_session", headers, &format!("{tab}{value}"));
        assert_eq!((answer.status, answer.body.as_str()), (200, ""));
        let open = format!(r#"<div data-id="{wanted}" data-DS--tabs-target="panel">"#);
        assert!(browser.get("/").body.contains(&open), "{value}");
    }
    // The other tabs are remembered for one browser, the sidebars for the person.
    let path = format!("/users/{ADMIN_ID}");
    let answer = browser.send("PATCH", &path, headers, "user%5Bshow_sidebar%5D=false");
    assert_eq!((answer.status, answer.body.as_str()), (200, ""));
    let page = server.signed_in("admin@one.test").get("/");
    assert_eq!(left(&page), "w-0");
    assert!(
        page.body
            .contains(r#"<div data-id="asset" data-DS--tabs-target="panel">"#)
    );
    assert!(
        !browser
            .get("/")
            .body
            .contains("Your profile has been updated")
    );

    let other_site = "Origin: http://evil.test\r\n";
    let answer = browser.send("PATCH", &path, other_site, "user%5Bshow_sidebar%5D=true");
    assert_eq!(answer.status, 403);
}

/// How the container starts: no file on the command line, and nothing in the folder yet.
#[test]
fn first_start_and_health_check() {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("web-first-start.sqlite3");
    for suffix in ["", "-wal", "-shm", ".secret"] {
        let _ = fs::remove_file(format!("{}{suffix}", file.display()));
    }
    // A free port, because the health check has to know it.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    drop(listener);
    let command = |name: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_app"));
        command.arg(name).env_clear().env("PORT", &port);
        command.env("DATABASE_PATH", &file);
        command
    };
    let is_healthy = || command("health").output().unwrap().status.success();

    assert!(!is_healthy());
    let mut server = command("serve").stdout(Stdio::piped()).spawn().unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let healthy = lines.any(|line| line.unwrap().starts_with("listening on")) && is_healthy();
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(healthy);
    assert!(file.exists());
}

#[test]
fn calculates_what_is_missing_at_the_start() {
    let server = Server::start(
        "balances",
        "INSERT INTO families (id, created_at, updated_at) VALUES (zeroblob(16), '', '');
         INSERT INTO accounts (id, family_id, accountable_type, currency, balance, created_at, updated_at)
             VALUES (zeroblob(16), zeroblob(16), 'Depository', 'USD', 0, '', '');
         INSERT INTO entries (account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
             VALUES (zeroblob(16), 'Transaction', randomblob(16), -50000, 'USD', '2026-01-02', '', '', '');

         -- Bought two shares for three dollars each. Has balances, but they are from before the holdings.
         INSERT INTO accounts (id, family_id, accountable_type, currency, balance, created_at, updated_at)
             VALUES (unhex(printf('%032x', 1)), zeroblob(16), 'Investment', 'USD', 0, '', '');
         INSERT INTO securities (id, ticker, created_at, updated_at) VALUES (zeroblob(16), 'TEST', '', '');
         INSERT INTO trades (id, security_id, qty, price, currency, created_at, updated_at)
             VALUES (zeroblob(16), zeroblob(16), 20000, 30000, 'USD', '', '');
         INSERT INTO entries (account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
             VALUES (unhex(printf('%032x', 1)), 'Trade', zeroblob(16), 60000, 'USD', '2026-01-02', '', '', '');
         INSERT INTO balances (account_id, date, balance, created_at, updated_at)
             VALUES (unhex(printf('%032x', 1)), '2026-01-02', 7, '', '');",
    );
    let count = "SELECT count(*) FROM balances WHERE account_id = zeroblob(16)";
    assert_eq!(server.value(count), 2);
    let balance = "SELECT balance FROM accounts WHERE id = zeroblob(16)";
    assert_eq!(server.value(balance), 50_000);
    for value in [
        "SELECT amount FROM holdings WHERE date = '2026-01-02'",
        "SELECT end_non_cash_balance FROM balances WHERE account_id <> zeroblob(16) AND date = '2026-01-02'",
    ] {
        assert_eq!(server.value(value), 60_000);
    }
}
