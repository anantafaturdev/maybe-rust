//! Runs the real server and talks to it over HTTP, for what the browser tests in `rust/e2e` cannot try: forged
//! cookies, a restart, links and codes that are used twice, and requests that no page offers.

#[path = "web/accounts.rs"]
mod accounts;
#[path = "web/ai.rs"]
mod ai;
#[path = "web/backup.rs"]
mod backup;
#[path = "web/bca.rs"]
mod bca;
#[path = "web/bills.rs"]
mod bills;
#[path = "web/chats.rs"]
mod chats;
#[path = "web/gmail.rs"]
mod gmail;
#[path = "web/health.rs"]
mod health;
#[path = "web/home.rs"]
mod home;
#[path = "web/leftovers.rs"]
mod leftovers;
#[path = "web/limits.rs"]
mod limits;
#[path = "web/notifications.rs"]
mod notifications;
#[path = "web/pluang.rs"]
mod pluang;
#[path = "web/storage.rs"]
mod storage;
#[path = "web/telegram.rs"]
mod telegram;
#[path = "web/transactions.rs"]
mod transactions;
#[path = "web/wallets.rs"]
mod wallets;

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
    /// More settings than every test server has.
    env: Vec<(&'static str, String)>,
}

impl Server {
    /// With an empty database, except for what the SQL adds.
    fn start(name: &str, sql: &str) -> Self {
        Self::start_with(name, sql, Vec::new())
    }

    fn start_with(name: &str, sql: &str, env: Vec<(&'static str, String)>) -> Self {
        let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("web-{name}.sqlite3"));
        for suffix in ["", "-wal", "-shm", ".secret"] {
            let _ = fs::remove_file(format!("{}{suffix}", file.display()));
        }
        let db = Database::create(&file).unwrap();
        db.writer.execute_batch(&sql.replace("HASH", HASH)).unwrap();
        db.close().unwrap();
        let (smtp_port, mails) = fake_mail_server();
        let (process, port) = run(&file, smtp_port, &env);
        Self {
            process,
            port,
            file,
            mails,
            smtp_port,
            env,
        }
    }

    fn restart(&mut self) {
        self.stop();
        (self.process, self.port) = run(&self.file, self.smtp_port, &self.env);
    }

    fn stop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }

    fn execute(&self, sql: &str) {
        let db = Database::open(&self.file).unwrap();
        db.writer.execute_batch(sql).unwrap();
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

fn run(file: &Path, smtp_port: u16, env: &[(&str, String)]) -> (Child, u16) {
    let prices = format!("http://127.0.0.1:{}", fake_price_server());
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
            ("BITCOIN_PRICE_URL", &prices),
            ("ETF_PRICE_URL", &prices),
        ])
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
    let line = lines
        .find_map(|line| line.ok().filter(|line| line.starts_with("listening on")))
        .unwrap();
    // Read on, so that the server can keep writing.
    std::thread::spawn(move || lines.for_each(drop));
    let address = line.split([' ', ',']).nth(2).unwrap();
    (
        process,
        address.rsplit_once(':').unwrap().1.parse().unwrap(),
    )
}

/// A bitcoin costs 1.6 billion rupiah, a share 300.50 dollars, and a dollar 16,000 rupiah. There is no price for a
/// fund called DOWN.
fn fake_price_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let lines = BufReader::new(connection.try_clone().unwrap()).lines();
            let lines = lines.map_while(Result::ok);
            let request: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
            let path = request.first().map_or("", String::as_str);
            let chart = |price| {
                format!(r#"{{"chart":{{"result":[{{"meta":{{"regularMarketPrice":{price}}}}}]}}}}"#)
            };
            // Past prices: a bitcoin costs 100,000 dollars on every day since 2024.
            let past = |price| {
                let days: Vec<_> = (19_723..30_000_i64)
                    .map(|day| (day * 86_400).to_string())
                    .collect();
                let prices = vec![price; days.len()].join(",");
                format!(
                    r#"{{"chart":{{"result":[{{"timestamp":[{}],"indicators":{{"quote":[{{"close":[{prices}]}}]}}}}]}}}}"#,
                    days.join(",")
                )
            };
            let (status, body) = if path.contains("period1") {
                let is_coin = path.contains("BTC-USD");
                ("200 OK", past(if is_coin { "100000" } else { "16000" }))
            } else if path.contains("DOWN") {
                ("503 Service Unavailable", "{}".to_owned())
            } else if path.contains("bitcoin") {
                ("200 OK", r#"{"bitcoin":{"idr":1600000000}}"#.to_owned())
            } else {
                (
                    "200 OK",
                    chart(if path.contains("USDIDR%3DX") {
                        "16000"
                    } else {
                        "300.5"
                    }),
                )
            };
            let length = body.len();
            let _ = write!(
                connection,
                "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
        }
    });
    port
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

    /// The status line and headers of an answer, for bodies that are not text.
    fn head_of(&mut self, path: &str) -> String {
        let answer = self.bytes_of(path);
        let head = String::from_utf8_lossy(&answer);
        head.split("\r\n\r\n").next().unwrap().to_owned()
    }

    /// The whole answer, with its headers.
    fn bytes_of(&mut self, path: &str) -> Vec<u8> {
        let cookies: Vec<_> = self
            .cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: maybe.test\r\nConnection: close\r\nCookie: {}\r\n\r\n",
            cookies.join("; ")
        )
        .unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        answer
    }

    fn sign_in(&mut self, email: &str, password: &str) -> Page {
        self.post("/sessions", &[("email", email), ("password", password)])
    }

    fn is_signed_in(&mut self) -> bool {
        self.get("/settings/security").status == 200
    }

    fn send(&mut self, method: &str, path: &str, headers: &str, body: &str) -> Page {
        let kind = "application/x-www-form-urlencoded";
        self.send_as(method, path, headers, kind, body)
    }

    fn send_as(&mut self, method: &str, path: &str, headers: &str, kind: &str, body: &str) -> Page {
        self.send_bytes(method, path, headers, kind, body.as_bytes())
    }

    /// For a body that is not text, such as one with a picture.
    fn send_bytes(
        &mut self,
        method: &str,
        path: &str,
        headers: &str,
        kind: &str,
        body: &[u8],
    ) -> Page {
        let cookies: Vec<_> = self
            .cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: maybe.test\r\nConnection: close\r\nCookie: {}\r\n{headers}\
             Content-Type: {kind}\r\nContent-Length: {}\r\n\r\n",
            cookies.join("; "),
            body.len()
        )
        .unwrap();
        stream.write_all(body).unwrap();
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
    // Pages only name their icons. The file with all of them can be kept forever, because its name changes with it.
    let page = browser.get("/").body;
    let (_, rest) = page.split_once("<use href=\"/assets/icons-").unwrap();
    let (name, _) = rest.split_once('#').unwrap();
    let icons = browser.get(&format!("/assets/icons-{name}"));
    assert_eq!(icons.status, 200);
    assert!(icons.body.contains(r#"<symbol id="pie-chart""#));
}

#[test]
fn a_reset_link_works_once() {
    let server = Server::start("reset", PEOPLE);
    let mut browser = server.browser();
    let mut signed_in = server.signed_in("admin@one.test");
    let mut member = server.signed_in("member@one.test");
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
    assert!(!signed_in.is_signed_in(), "with the old password");
    assert!(member.is_signed_in());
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
    totp::code(secret, app::clock::unix(app::clock::now())).unwrap()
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
    member.post("/settings/hosting/clear_cache", &delete);
    assert!(
        member
            .get("/settings/hosting")
            .body
            .contains("You are not authorized")
    );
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
    // The settings are for every household, and anybody can become admin of a new one.
    let require_invite = [
        ("_method", "patch"),
        ("setting[require_invite_for_signup]", "1"),
    ];
    stranger.post("/invite_codes", &[]);
    stranger.post("/settings/hosting", &require_invite);
    let page = stranger.get("/settings/hosting").body;
    assert!(page.contains("You are not authorized") && page.contains("disabled"));
    assert_eq!(stranger.get("/invite_codes").location, "/settings/hosting");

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

    // Whoever signed up first, and super admins, decide about the installation.
    admin.post("/invite_codes", &[]);
    admin.post("/settings/hosting", &require_invite);
    server.execute("UPDATE users SET role = 'super_admin' WHERE email = 'admin@two.test'");
    stranger.post("/invite_codes", &[]);
    assert_eq!(stranger.get("/invite_codes").status, 200);
    assert_eq!(server.value("SELECT count(*) FROM invite_codes"), 2);
    assert_eq!(server.value("SELECT count(*) FROM settings"), 1);
}

/// Nothing can bring prices and rates back, and they belong to every household.
#[test]
fn calculating_again_keeps_prices_and_other_households() {
    let server = Server::start("clear", &format!("{PEOPLE}{ACCOUNTS}"));
    server.execute(
        "INSERT INTO exchange_rates (from_currency, to_currency, rate, date, created_at, updated_at)
           VALUES ('EUR', 'USD', '1.1', '2026-01-01', '', '');
         INSERT INTO securities (id, ticker, created_at, updated_at) VALUES (unhex(printf('%032x', 30)), 'ACME', '', '');
         INSERT INTO security_prices (security_id, date, price, created_at, updated_at)
           VALUES (unhex(printf('%032x', 30)), '2026-01-01', 10000, '', '');
         INSERT INTO plaid_items (id, family_id, name, plaid_id, created_at, updated_at)
           VALUES (unhex(printf('%032x', 31)), unhex(printf('%032x', 1)), 'Bank', 'x', '', '');
         INSERT INTO plaid_accounts (id, plaid_item_id, plaid_id, plaid_type, currency, name, created_at, updated_at)
           VALUES (unhex(printf('%032x', 32)), unhex(printf('%032x', 31)), 'x', 'investment', 'USD', 'Linked', '', '');
         INSERT INTO accounts (id, family_id, name, accountable_type, balance, currency, plaid_account_id, created_at, updated_at)
           VALUES (unhex(printf('%032x', 33)), unhex(printf('%032x', 1)), 'Linked', 'Investment', 10000, 'USD', unhex(printf('%032x', 32)), '', '');
         INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, created_at, updated_at)
           SELECT id, unhex(printf('%032x', 30)), date('now'), 10000, 10000, 10000, 'USD', '', '' FROM accounts
           WHERE name IN ('Linked', 'It''s <mine>');",
    );
    let theirs = "SELECT count(*) FROM balances WHERE account_id = unhex(printf('%032x', 22)) AND created_at = ''";
    assert_eq!(server.value(theirs), 1);
    let mut admin = server.signed_in("admin@one.test");
    let page = admin.post("/settings/hosting/clear_cache", &[("_method", "delete")]);
    assert_eq!(page.location, "/settings/hosting");
    for (table, rows) in [("exchange_rates", 1), ("security_prices", 1)] {
        assert_eq!(
            server.value(&format!("SELECT count(*) FROM {table}")),
            rows,
            "{table}"
        );
    }
    assert_eq!(server.value(theirs), 1);
    assert_eq!(
        server.value(
            "SELECT count(*) FROM balances b JOIN accounts a ON a.id = b.account_id
                      WHERE a.name = 'Card' AND b.created_at = ''"
        ),
        0,
        "calculated again"
    );
    // Only the bank knows what is in a linked account.
    assert_eq!(
        server.value("SELECT count(*) FROM holdings h JOIN accounts a ON a.id = h.account_id WHERE a.name = 'Linked'"),
        1
    );
    assert_eq!(
        server.value("SELECT count(*) FROM holdings h JOIN accounts a ON a.id = h.account_id WHERE a.name <> 'Linked'"),
        0
    );
}

#[test]
fn signing_up() {
    let server = Server::start(
        "sign-up",
        "INSERT INTO invite_codes (token, created_at, updated_at) VALUES ('abcd1234', '', '');",
    );
    let mut browser = server.browser();
    assert_eq!(browser.get("/").location, "/registration/new");
    // Phones ask for these without signing in.
    assert_eq!(browser.get("/up").body, "ok");
    let head = browser.get("/registration/new").body;
    assert!(head.contains(r#"<link rel="manifest" href="/manifest">"#));
    let page = browser.get("/manifest");
    let manifest: serde_json::Value = serde_json::from_str(&page.body).unwrap();
    assert!(page.headers.contains("application/manifest+json"));
    assert_eq!(manifest["display"], "standalone");
    assert_eq!(manifest["icons"][0]["src"], "/assets/logo-pwa.png");
    assert!(
        browser
            .get("/registration/new")
            .body
            .contains("The first account manages this app")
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

/// Transactions of the accounts above. The ids of entries and transactions are the same: 30 and 31 are a transfer
/// that was found, 32 is alone, 33 fits to 32, and 34 is a transaction of the other household that also would.
const TRANSACTIONS: &str = "
    CREATE TEMP TABLE new (id, account, amount, name);
    INSERT INTO new VALUES (30, 20, 500000, 'Paid'), (31, 21, -500000, 'Received'), (32, 20, 70000, 'Lunch <b>'),
      (33, 21, -70000, 'Refund'), (34, 22, -70000, 'Secret refund');
    INSERT INTO transactions (id, kind, created_at, updated_at)
    SELECT unhex(printf('%032x', id)), iif(id < 32, 'funds_movement', 'standard'), '', '' FROM new;
    INSERT INTO entries (id, account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
    SELECT unhex(printf('%032x', id)), unhex(printf('%032x', account)), 'Transaction', unhex(printf('%032x', id)), amount,
      'USD', '2026-01-02', name, '', '' FROM new;
    INSERT INTO transfers (id, inflow_transaction_id, outflow_transaction_id, notes, created_at, updated_at)
    VALUES (unhex(printf('%032x', 40)), unhex(printf('%032x', 31)), unhex(printf('%032x', 30)), 'Old note', '', '');
    INSERT INTO categories (id, family_id, name, created_at, updated_at) VALUES
      (unhex(printf('%032x', 50)), unhex(printf('%032x', 1)), 'Debt', '', ''),
      (unhex(printf('%032x', 51)), unhex(printf('%032x', 2)), 'Theirs', '', '');";

fn path(start: &str, id: u32, end: &str) -> String {
    format!("{start}/00000000-0000-0000-0000-{id:012x}{end}")
}

#[test]
fn transfers_are_confirmed_rejected_and_removed() {
    let start = |name| Server::start(name, &format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}"));
    let server = start("transfers");
    let mut browser = server.signed_in("member@one.test");
    let transfer = path("/transfers", 40, "");
    let status = |status| [("_method", "patch"), ("transfer[status]", status)];
    let confirmed = "SELECT count(*) FROM transfers WHERE status = 'confirmed'";

    let page = browser.get(&transfer).body;
    for text in [
        "Payment to Card",
        "-$50.00",
        "+$50.00",
        "January 02, 2026",
        "Old note",
        "Confirm match",
        "Reject match",
    ] {
        assert!(page.contains(text), "{text}");
    }
    assert!(!page.contains("Uncategorized"), "only for loans");
    let part = browser.send("GET", &transfer, "Turbo-Frame: drawer\r\n", "");
    assert!(part.body.contains("Old note") && !part.body.contains("<html"));

    // Another household sees and changes nothing.
    let mut stranger = server.signed_in("admin@two.test");
    assert_eq!(stranger.get(&transfer).status, 404);
    assert_eq!(stranger.post(&transfer, &status("rejected")).status, 404);
    let delete = [("_method", "delete")];
    assert_eq!(stranger.post(&transfer, &delete).status, 404);
    assert_eq!(browser.get("/transfers/nonsense").status, 404);
    assert_eq!(server.value("SELECT count(*) FROM transfers"), 1);

    // Confirming keeps the notes, which Rails empties.
    let page = browser.post(&transfer, &status("confirmed"));
    assert_eq!(page.location, "/transactions");
    assert!(browser.get("/").body.contains("Transfer updated"));
    assert_eq!(server.value(confirmed), 1);
    let page = browser.get(&transfer).body;
    assert!(page.contains("Payment is confirmed") && page.contains("Old note"));

    // The drawer saves by itself, without another page. A category of another household is ignored.
    let form = format!(
        "_method=patch&transfer[notes]=New&transfer[category_id]={}",
        &path("", 51, "")[1..]
    );
    let accept = "Accept: text/vnd.turbo-stream.html, text/html\r\n";
    let page = browser.send("POST", &transfer, accept, &form);
    assert_eq!((page.status, page.body.as_str()), (200, ""));
    assert!(browser.get(&transfer).body.contains("New</textarea>"));
    let category = "SELECT count(*) FROM transactions WHERE category_id IS NOT NULL";
    assert_eq!(server.value(category), 0);
    browser.send("POST", &transfer, accept, &form.replace("033", "032"));
    assert_eq!(server.value(category), 1);

    // Back to where the form was, but never to another site.
    for (from, to) in [
        (
            "http://maybe.test/settings/profile?x=1",
            "/settings/profile?x=1",
        ),
        ("http://evil.test/settings", "/transactions"),
        ("http://maybe.test.evil.test/", "/transactions"),
        ("http://maybe.test@evil.test/", "/transactions"),
    ] {
        let referer = format!("Referer: {from}\r\n");
        let form = "_method=patch&transfer[status]=confirmed";
        let page = browser.send("POST", &transfer, &referer, form);
        assert_eq!(page.location, to, "{from}");
    }

    let standard = "SELECT count(*) FROM transactions WHERE kind = 'standard'";
    assert_eq!(server.value(standard), 3);
    browser.post(&transfer, &status("rejected"));
    assert_eq!(server.value("SELECT count(*) FROM transfers"), 0);
    assert_eq!(server.value("SELECT count(*) FROM rejected_transfers"), 1);
    assert_eq!(server.value(standard), 5);
    assert_eq!(browser.post(&transfer, &status("rejected")).status, 404);

    assert!(browser.get("/").body.contains("Not a transfer anymore"));

    // Deleting takes both halves, and Undo brings them back as they were.
    let server = start("transfers-deleted");
    let mut browser = server.signed_in("admin@one.test");
    // These two fit together as well, and would be found.
    Database::open(&server.file)
        .unwrap()
        .writer
        .execute_batch("DELETE FROM entries WHERE name = 'Refund'")
        .unwrap();
    let entries = server.value("SELECT count(*) FROM entries");
    let page = browser.get(&transfer).body;
    assert!(page.contains("Delete transfer") && page.contains("Not a transfer"));
    browser.post(&transfer, &status("confirmed"));
    browser.get("/transactions");
    let balance = |name| {
        server.value(&format!(
            "SELECT balance FROM accounts WHERE name LIKE '{name}'"
        ))
    };
    let mut delete_and_undo = || {
        let page = browser.post(&transfer, &delete);
        assert_eq!(page.location, "/transactions");
        let page = browser.get("/transactions").body;
        assert!(page.contains("Transfer deleted"));
        assert_eq!(server.value("SELECT count(*) FROM transfers"), 0);
        assert_eq!(server.value("SELECT count(*) FROM entries"), entries - 2);
        assert_eq!(browser.post(&transfer, &delete).status, 404);
        let without = [balance("%mine%"), balance("Card")];

        let undo = page
            .split("action=\"/deleted/")
            .nth(1)
            .expect("an undo button");
        let undo = format!("/deleted/{}", undo.split('"').next().unwrap());
        browser.post(&undo, &[]);
        browser.get("/transactions");
        assert_eq!(server.value("SELECT count(*) FROM entries"), entries);
        assert_eq!(server.value(confirmed), 1);
        assert!(browser.get(&transfer).body.contains("Old note"));
        (without, [balance("%mine%"), balance("Card")])
    };
    // The balances of the test data were never calculated, so the first time does that.
    let (_, with) = delete_and_undo();
    let (without, again) = delete_and_undo();
    assert_eq!(again, with);
    // The bank has the money again, and the card its debt.
    assert_eq!(without, [with[0] + 500_000, with[1] + 500_000]);
}

#[test]
fn both_halves_of_a_transfer_are_changed_together() {
    let server = Server::start(
        "transfers-changed",
        &format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS} DELETE FROM entries WHERE name = 'Refund';"),
    );
    let mut browser = server.signed_in("admin@one.test");
    let transfer = path("/transfers", 40, "");
    let form = |amount, date| {
        [
            ("_method", "patch"),
            ("transfer[amount]", amount),
            ("transfer[date]", date),
        ]
    };
    let half = |name: &str, amount: i64, date: &str| {
        server.value(&format!(
            "SELECT count(*) FROM entries WHERE name = '{name}' AND amount = {amount} AND date = '{date}'"
        )) == 1
    };
    let is_old = || {
        half("Paid", 500_000, "2026-01-02")
            && half("Received", -500_000, "2026-01-02")
            && server.value("SELECT count(*) FROM transfers") == 1
    };
    let balances = || {
        ["%mine%", "Card"].map(|name| {
            server.value(&format!(
                "SELECT balance FROM accounts WHERE name LIKE '{name}'"
            ))
        })
    };
    let undo = |browser: &mut Browser| {
        let page = browser.get("/transactions").body;
        let id = page.split("action=\"/deleted/").nth(1).expect("no undo");
        let path = format!("/deleted/{}", id.split('"').next().unwrap());
        move |browser: &mut Browser| {
            browser.post(&path, &[]);
            browser.get("/transactions").body
        }
    };
    assert!(
        browser
            .get(&transfer)
            .body
            .contains(r#"name="transfer[amount]" id="transfer_amount" value="50.00""#)
    );

    // Nothing wrong is saved, and nothing of another household.
    for (amount, date, problem) in [
        ("0", "2026-01-02", "Enter an amount above zero"),
        ("-5", "2026-01-02", "Enter an amount above zero"),
        ("5", "1900-01-01", "Enter a date within the last 30 years"),
    ] {
        browser.post(&transfer, &form(amount, date));
        assert!(
            browser.get("/transactions").body.contains(problem),
            "{problem}"
        );
    }
    let mut stranger = server.signed_in("admin@two.test");
    let page = stranger.post(&transfer, &form("5", "2026-01-02"));
    assert_eq!(page.status, 404);
    browser.post(&transfer, &form("50", "2026-01-02"));
    assert!(
        !browser.get("/transactions").body.contains("/deleted/"),
        "nothing was changed"
    );
    assert!(is_old());

    // The first time also calculates the balances of the test data.
    browser.post(&transfer, &form("80.50", "2026-01-05"));
    assert!(half("Paid", 805_000, "2026-01-05") && half("Received", -805_000, "2026-01-05"));
    let changed = balances();
    let back = undo(&mut browser);
    assert!(back(&mut browser).contains("Change undone"));
    assert!(is_old());
    // The bank paid 30.50 more, and the card owes that much less.
    assert_eq!(balances(), changed.map(|balance| balance + 305_000));

    // If one half is different by now, the other one does not go back alone.
    browser.post(&transfer, &form("60", "2026-01-02"));
    let back = undo(&mut browser);
    let run = |sql: &str| {
        let database = Database::open(&server.file).unwrap();
        database.writer.execute_batch(sql).unwrap();
    };
    run("UPDATE entries SET amount = -610000 WHERE name = 'Received'");
    assert!(back(&mut browser).contains("This cannot be undone anymore"));
    assert!(half("Paid", 600_000, "2026-01-02"));
    run("UPDATE entries SET amount = 500000 WHERE name = 'Paid';
         UPDATE entries SET amount = -500000 WHERE name = 'Received';");

    // What a bank said stays.
    run(
        "INSERT INTO app_bca_rows (account_id, date, amount, description, number, entry_id)
         SELECT account_id, date, amount, '', 1, id FROM entries WHERE name = 'Paid'",
    );
    let page = browser.get(&transfer).body;
    assert!(page.contains("one side comes from your bank") && !page.contains("transfer[amount]"));
    browser.post(&transfer, &form("60", "2026-01-02"));
    assert!(
        browser
            .get("/transactions")
            .body
            .contains("come from your bank")
    );
    assert!(is_old());
}

#[test]
fn two_transactions_are_matched_by_hand() {
    let server = Server::start("matches", &format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}"));
    let mut browser = server.signed_in("admin@one.test");
    let (lunch, id) = (
        path("/transactions", 32, "/transfer_match"),
        path("", 33, ""),
    );
    fn form<'a>(method: &'a str, field: &'a str, id: &'a str) -> [(&'a str, &'a str); 2] {
        [("transfer_match[method]", method), (field, id)]
    }
    let (entry, account) = (
        "transfer_match[matched_entry_id]",
        "transfer_match[target_account_id]",
    );
    let count = "SELECT count(*) FROM transfers WHERE status = 'confirmed'";

    let page = browser.get(&format!("{lunch}/new")).body;
    assert!(page.contains("From account: It&#39;s &#60;mine&#62;"));
    assert!(page.contains("Lunch &#60;b&#62;") && page.contains("Refund"));
    assert!(!page.contains("Secret"));
    let other = browser.get(&path("/transactions", 33, "/transfer_match/new"));
    assert!(other.body.contains("To account: Card") && other.body.contains("Lunch"));
    // Nothing fits, so there is only the choice of an account.
    let alone = browser.get(&path("/transactions", 31, "/transfer_match/new"));
    assert!(alone.body.contains("couldn&#39;t find") || alone.body.contains("couldn't find"));

    for (id, status) in [(34, 404), (99, 404), (31, 303)] {
        let id = path("", id, "");
        let page = browser.post(&lunch, &form("existing", entry, &id[1..]));
        assert_eq!(page.status, status, "{id}");
    }
    let page = browser.get("/").body;
    assert!(page.contains("Must have opposite amounts"));
    let stranger = path("", 22, "");
    let page = browser.post(&lunch, &form("new", account, &stranger[1..]));
    assert_eq!(page.status, 404);
    assert_eq!(server.value(count), 0);

    let page = browser.post(&lunch, &form("existing", entry, &id[1..]));
    assert_eq!(page.location, "/transactions");
    assert!(browser.get("/").body.contains("Transfer created"));
    assert_eq!(server.value(count), 1);
    let again = browser.post(&lunch, &form("new", account, &path("", 21, "")[1..]));
    assert_eq!(again.status, 303);
    assert!(
        browser
            .get("/")
            .body
            .contains("Already part of another transfer")
    );
    assert_eq!(server.value("SELECT count(*) FROM entries"), 5);
}

#[test]
fn the_other_half_of_a_transfer_is_added() {
    let server = Server::start("halves", &format!("{PEOPLE}{ACCOUNTS}{TRANSACTIONS}"));
    let mut browser = server.signed_in("admin@one.test");
    let form = [
        ("transfer_match[method]", "new"),
        ("transfer_match[target_account_id]", &path("", 21, "")[1..]),
    ];
    let page = browser.post(&path("/transactions", 32, "/transfer_match"), &form);
    assert_eq!(page.status, 303);
    let new = "SELECT amount FROM entries WHERE name = 'Transfer to Card' AND date = '2026-01-02'";
    assert_eq!(server.value(new), -70_000);
    // The balances of that account are calculated again: 50 and 7 and 7 dollars were paid back.
    let day = "SELECT cash_inflows FROM balances WHERE account_id = unhex(printf('%032x', 21)) AND date = '2026-01-02'";
    assert_eq!(server.value(day), 640_000);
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
        3,
        "one for the balances, one for the spending of this month and one for the cash flow"
    );
    let text = |currency| {
        format!("Exchange rates to USD are missing. Some amounts in {currency} are counted 1:1.")
    };
    assert!(notices[0].contains(&text("EUR")) && notices[1].contains(&text("GBP")));
    assert!(notices[2].contains(&text("GBP")));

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
    assert_eq!(body.matches("missing-rates").count(), 2);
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
    assert_eq!(left(&page), "lg:w-full");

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
    assert_eq!(left(&page), "lg:w-0");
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
             VALUES (unhex(printf('%032x', 1)), '2026-01-02', 7, '', '');

         -- The other half of the transaction above.
         INSERT INTO transactions (id, created_at, updated_at) SELECT entryable_id, '', '' FROM entries WHERE entryable_type = 'Transaction';
         INSERT INTO transactions (id, created_at, updated_at) VALUES (zeroblob(16), '', '');
         INSERT INTO entries (account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
             VALUES (unhex(printf('%032x', 1)), 'Transaction', zeroblob(16), 50000, 'USD', '2026-01-05', '', '', '');",
    );
    assert_eq!(
        server.value("SELECT count(*) FROM transfers WHERE status = 'pending'"),
        1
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

#[test]
fn an_invitation_is_sent_by_email() {
    let server = Server::start("invite", PEOPLE);
    let mut admin = server.signed_in("admin@one.test");
    let invite = [
        ("invitation[email]", "new@one.test"),
        ("invitation[role]", "member"),
    ];
    admin.post("/invitations", &invite);
    let mail = server.mails.recv_timeout(Duration::from_secs(10)).unwrap();
    let mail = mail.replace("=\n", "").replace("=3D", "=");
    assert!(mail.contains("To: new@one.test\n"), "{mail}");
    assert!(
        mail.contains("Subject: Ada has invited you to join their household on Maybe!"),
        "{mail}"
    );
    assert!(mail.contains("join the One family"), "{mail}");
    let accept = "http://maybe.test/invitations/";
    let token = mail
        .split(accept)
        .nth(1)
        .unwrap()
        .split('/')
        .next()
        .unwrap();
    let opened = server
        .browser()
        .get(&format!("/invitations/{token}/accept"));
    assert_eq!(
        opened.location,
        format!("/registration/new?invitation={token}")
    );
    // Nobody is invited twice, and members cannot invite.
    admin.post("/invitations", &invite);
    let mut member = server.signed_in("member@one.test");
    member.post(
        "/invitations",
        &[
            ("invitation[email]", "other@one.test"),
            ("invitation[role]", "member"),
        ],
    );
    assert!(
        server
            .mails
            .recv_timeout(Duration::from_millis(500))
            .is_err()
    );
}
