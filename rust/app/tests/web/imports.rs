//! Imports over HTTP, for what the browser tests do not try.

use std::time::Duration;

use super::{ACCOUNTS, PEOPLE, Server};

/// The address of a new import of transactions.
fn new_import(browser: &mut super::Browser) -> String {
    let page = browser.post("/imports", &[("import[type]", "TransactionImport")]);
    page.location.trim_end_matches("/upload").to_owned()
}

#[test]
fn a_long_file_can_be_pasted() {
    let server = Server::start("import-paste", &format!("{PEOPLE}{ACCOUNTS}"));
    let mut browser = server.signed_in("admin@one.test");
    let import = new_import(&mut browser);
    let rows = "2026-12-01,-1,A purchase with a rather long name\n".repeat(3_000);
    let text = format!("Date,Amount,Name\n{rows}");
    assert!(text.len() > 64 * 1024);
    let boundary = "line";
    let part = |name: &str, value: &str| {
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        )
    };
    let body = format!(
        "{}{}--{boundary}--\r\n",
        part("_method", "patch"),
        part("import[raw_file_str]", &text)
    );
    let page = browser.send_as(
        "POST",
        &format!("{import}/upload"),
        "Origin: http://maybe.test\r\n",
        &format!("multipart/form-data; boundary={boundary}"),
        &body,
    );
    assert!(page.location.contains("/configuration"), "{}", page.status);
    assert_eq!(
        server.value("SELECT length(raw_file_str) FROM imports"),
        i64::try_from(text.len()).unwrap()
    );

    // A script sends the same as a simple form.
    let import = new_import(&mut browser);
    let page = browser.post(
        &format!("{import}/upload"),
        &[("_method", "patch"), ("import[raw_file_str]", &text)],
    );
    assert!(page.location.contains("/configuration"), "{}", page.status);
}

#[test]
fn an_import_belongs_to_one_household() {
    let server = Server::start("import-others", &format!("{PEOPLE}{ACCOUNTS}"));
    let mut browser = server.signed_in("admin@one.test");
    let import = new_import(&mut browser);
    let mut other = server.signed_in("admin@two.test");
    for page in ["", "/upload", "/configuration", "/clean", "/confirm"] {
        assert_eq!(other.get(&format!("{import}{page}")).status, 404, "{page}");
    }
    let page = other.post(&import, &[("_method", "delete")]);
    assert_eq!(page.status, 404);
    assert_eq!(server.value("SELECT count(*) FROM imports"), 1);
}

/// The job that publishes is kept in the database, so an app that stops before it is done does it after the start.
#[test]
fn a_waiting_publish_is_done_after_a_restart() {
    let mut server = Server::start("import-restart", &format!("{PEOPLE}{ACCOUNTS}"));
    let mut browser = server.signed_in("admin@one.test");
    let import = new_import(&mut browser);
    server.stop();
    let name = import.rsplit('/').next().unwrap();
    let id = name.replace('-', "");
    server.execute(&format!(
        "UPDATE imports SET status = 'importing', raw_file_str = 'x', account_id = (SELECT id FROM accounts
           WHERE family_id = unhex(printf('%032x', 1)) AND accountable_type = 'Depository' LIMIT 1),
           date_format = '%Y-%m-%d';
         INSERT INTO import_rows (import_id, date, amount, name, currency, created_at, updated_at)
           VALUES (unhex('{id}'), '2026-12-01', '-5', 'Waited', 'USD', '', '');
         INSERT INTO app_jobs (kind, family_id, dedupe, payload, status, attempts, run_at, created_at)
           SELECT 'import_publish', family_id, 'import {name}', json_object('import', '{name}'), 'running', 1, '2000', '2000'
           FROM imports;"
    ));
    server.restart();
    for _ in 0..100 {
        if server.value("SELECT count(*) FROM entries WHERE name = 'Waited'") == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        server.value("SELECT count(*) FROM entries WHERE name = 'Waited'"),
        1
    );
    assert_eq!(
        server.value("SELECT count(*) FROM imports WHERE status = 'complete'"),
        1
    );
}

#[test]
fn only_admins_of_the_household_get_an_export() {
    let server = Server::start("export", &format!("{PEOPLE}{ACCOUNTS}"));
    let mut admin = server.signed_in("admin@one.test");
    assert_eq!(
        admin.post("/family_exports", &[]).location,
        "/settings/profile"
    );
    for _ in 0..100 {
        if server.value("SELECT count(*) FROM family_exports WHERE status = 'completed'") == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let page = admin.get("/settings/profile").body;
    let link = page
        .split("href=\"/family_exports/")
        .find(|part| part.contains("/download\""));
    let id = link.unwrap().split('/').next().unwrap();
    let path = format!("/family_exports/{id}/download");
    // The body is a zip, which is not text, so only the start of the answer is read.
    assert!(
        admin
            .head_of(&path)
            .contains("content-type: application/zip")
    );
    for other in ["member@one.test", "admin@two.test"] {
        let head = server.signed_in(other).head_of(&path);
        assert!(
            !head.contains("application/zip") && head.contains("303"),
            "{other}: {head}"
        );
    }
    assert_eq!(server.browser().get(&path).location, "/sessions/new");
}
