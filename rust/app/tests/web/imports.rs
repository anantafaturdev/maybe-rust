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
fn there_is_a_sample_for_every_kind_of_file() {
    let server = Server::start("import-samples", PEOPLE);
    let mut browser = server.signed_in("admin@one.test");
    for (kind, start) in [
        ("TransactionImport", "date*,amount*,name,"),
        ("TradeImport", "date*,ticker*,"),
        ("AccountImport", "Account type*,Name*,"),
        ("MintImport", "Date,Amount,Account Name,"),
    ] {
        let page = browser.post("/imports", &[("import[type]", kind)]);
        let page = browser.get(&format!("{}/sample_csv", page.location));
        assert!(page.headers.contains("text/csv"), "{}", page.headers);
        assert!(page.body.starts_with(start), "{}", page.body);
        assert!(page.body.lines().count() > 2);
    }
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

/// An import with `rows` rows, where the category changes with every one, after the form for the columns was sent.
fn configured(browser: &mut super::Browser, rows: usize) -> (String, super::Page) {
    let import = new_import(browser);
    let lines = (0..rows).map(|row| format!("2026-12-01,-1,File {row:04}\n"));
    let text = format!("Date,Amount,Category\n{}", lines.collect::<String>());
    let page = browser.post(
        &format!("{import}/upload"),
        &[("_method", "patch"), ("import[raw_file_str]", &text)],
    );
    assert!(page.location.contains("/configuration"));
    let form = [
        ("_method", "patch"),
        ("import[date_col_label]", "Date"),
        ("import[date_format]", "%Y-%m-%d"),
        ("import[amount_col_label]", "Amount"),
        ("import[category_col_label]", "Category"),
    ];
    let page = browser.post(&format!("{import}/configuration"), &form);
    (import, page)
}

#[test]
fn assignments_are_shown_in_pages() {
    let server = Server::start("import-pages", &format!("{PEOPLE}{ACCOUNTS}"));
    let mut browser = server.signed_in("admin@one.test");
    let (import, page) = configured(&mut browser, 120);
    assert!(page.location.ends_with("/clean"), "{}", page.location);
    let show = |browser: &mut super::Browser, page: usize| {
        let page = browser.get(&format!("{import}/confirm?step=1&page={page}"));
        assert_eq!(page.status, 200);
        page.body
    };
    let lines = |body: &str| body.matches("/mappings/").count();
    let first = show(&mut browser, 1);
    assert_eq!(lines(&first), 50);
    assert!(first.contains("File 0000") && first.contains("Add as new category"));
    let last = show(&mut browser, 3);
    assert_eq!(lines(&last), 20);
    assert!(last.contains("File 0119") && !last.contains("File 0000"));

    // Saving a choice leads back to the same page, where it is chosen.
    server.execute(
        "INSERT INTO categories (family_id, name, color, lucide_icon, classification, created_at, updated_at)
         VALUES (unhex(printf('%032x', 1)), 'Known', '#fff', 'shapes', 'expense', '', '')",
    );
    let known = show(&mut browser, 3);
    let known = known.split("\">Known<").next().unwrap();
    let known = known.rsplit("value=\"").next().unwrap().to_owned();
    let mapping = last
        .split("/mappings/")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let page = browser.send(
        "POST",
        &format!("{import}/mappings/{mapping}"),
        &format!("Referer: http://maybe.test{import}/confirm?step=1&page=3\r\n"),
        &format!("_method=patch&import_mapping[mappable_id]={known}"),
    );
    assert!(page.location.ends_with("/confirm?step=1&page=3"));
    assert!(show(&mut browser, 3).contains(&format!("value=\"{known}\" selected")));

    // The more a household has, the fewer lines there are, because each one has all choices.
    server.execute(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
         INSERT INTO categories (family_id, name, color, lucide_icon, classification, created_at, updated_at)
         SELECT unhex(printf('%032x', 1)), 'Own ' || i, '#fff', 'shapes', 'expense', '', '' FROM n",
    );
    let page = show(&mut browser, 1);
    assert_eq!(lines(&page), 10);
    assert!(page.len() < 5_000_000, "{}", page.len());
}

#[test]
fn a_file_that_is_too_large_is_refused_before_its_rows_are_kept() {
    let server = Server::start("import-large", &format!("{PEOPLE}{ACCOUNTS}"));
    let mut browser = server.signed_in("admin@one.test");
    let (import, page) = configured(&mut browser, 501);
    assert_eq!(page.location, format!("{import}/configuration"));
    let page = browser.get(&page.location).body;
    assert!(page.contains("more than 500 different values"));
    assert_eq!(server.value("SELECT count(*) FROM import_rows"), 0);
}
