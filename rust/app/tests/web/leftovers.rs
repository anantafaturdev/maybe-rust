//! Importing files and exporting are gone, but their tables are kept, because the data of the Rails app can have rows
//! in them.

use std::fs;
use std::path::Path;

use super::{Browser, PEOPLE, Server, path};

/// The second household imported a file, which made an account and added to another one, and has an export.
const IMPORTED: &str = "
    INSERT INTO depositories (id, created_at, updated_at)
    VALUES (unhex(printf('%032x', 30)), '', ''), (unhex(printf('%032x', 31)), '', '');
    INSERT INTO imports (id, family_id, account_id, type, status, raw_file_str, created_at, updated_at)
    VALUES (unhex(printf('%032x', 40)), unhex(printf('%032x', 2)), unhex(printf('%032x', 20)), 'TransactionImport', 'complete', 'Date', '', '');
    INSERT INTO accounts (id, family_id, name, accountable_type, accountable_id, balance, currency, import_id, created_at, updated_at) VALUES
      (unhex(printf('%032x', 20)), unhex(printf('%032x', 2)), 'Checking', 'Depository', unhex(printf('%032x', 30)), 0, 'USD', NULL, '', ''),
      (unhex(printf('%032x', 21)), unhex(printf('%032x', 2)), 'From a file', 'Depository', unhex(printf('%032x', 31)), 0, 'USD', unhex(printf('%032x', 40)), '', '');
    INSERT INTO categories (id, family_id, name, created_at, updated_at)
    VALUES (unhex(printf('%032x', 50)), unhex(printf('%032x', 2)), 'Food', '', '');
    INSERT INTO tags (id, family_id, name, created_at, updated_at)
    VALUES (unhex(printf('%032x', 51)), unhex(printf('%032x', 2)), 'Home', '', '');
    INSERT INTO transactions (id, category_id, created_at, updated_at) VALUES
      (unhex(printf('%032x', 60)), unhex(printf('%032x', 50)), '', ''),
      (unhex(printf('%032x', 61)), NULL, '', ''), (unhex(printf('%032x', 62)), NULL, '', '');
    INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at)
    VALUES (unhex(printf('%032x', 51)), 'Transaction', unhex(printf('%032x', 60)), '', '');
    INSERT INTO entries (id, account_id, entryable_type, entryable_id, amount, currency, date, name, import_id, created_at, updated_at) VALUES
      (unhex(printf('%032x', 70)), unhex(printf('%032x', 20)), 'Transaction', unhex(printf('%032x', 60)), 10000, 'USD', date('now'), 'Old tea', unhex(printf('%032x', 40)), '', ''),
      (unhex(printf('%032x', 71)), unhex(printf('%032x', 20)), 'Transaction', unhex(printf('%032x', 61)), 20000, 'USD', date('now'), 'Old bread', unhex(printf('%032x', 40)), '', ''),
      (unhex(printf('%032x', 72)), unhex(printf('%032x', 21)), 'Transaction', unhex(printf('%032x', 62)), 30000, 'USD', date('now'), 'Old soup', unhex(printf('%032x', 40)), '', '');
    INSERT INTO import_rows (import_id, name, created_at, updated_at)
    VALUES (unhex(printf('%032x', 40)), 'Old tea', '', ''), (unhex(printf('%032x', 40)), 'Old bread', '', '');
    INSERT INTO import_mappings (import_id, type, key, mappable_type, mappable_id, created_at, updated_at) VALUES
      (unhex(printf('%032x', 40)), 'Import::AccountMapping', 'File', 'Account', unhex(printf('%032x', 21)), '', ''),
      (unhex(printf('%032x', 40)), 'Import::CategoryMapping', 'Food', 'Category', unhex(printf('%032x', 50)), '', ''),
      (unhex(printf('%032x', 40)), 'Import::TagMapping', 'Home', 'Tag', unhex(printf('%032x', 51)), '', '');
    INSERT INTO family_exports (id, family_id, status, created_at, updated_at)
    VALUES (unhex(printf('%032x', 80)), unhex(printf('%032x', 2)), 'completed', '', '');
    INSERT INTO active_storage_blobs (id, key, filename, content_type, service_name, byte_size, created_at)
    VALUES (unhex(printf('%032x', 81)), 'oldexport', 'old.zip', 'application/zip', 'local', 3, '');
    INSERT INTO active_storage_attachments (name, record_type, record_id, blob_id, created_at)
    VALUES ('export_file', 'FamilyExport', unhex(printf('%032x', 80)), unhex(printf('%032x', 81)), '');";

const DELETE: (&str, &str) = ("_method", "delete");

#[test]
fn the_pages_are_gone() {
    let server = Server::start("leftover-pages", &format!("{PEOPLE}{IMPORTED}"));
    let mut admin = server.signed_in("admin@two.test");
    let import = path("/imports", 40, "");
    let export = path("/family_exports", 80, "/download");
    for gone in [
        "/imports",
        "/imports/new",
        &import,
        "/family_exports",
        "/family_exports/new",
        &export,
    ] {
        assert_eq!(admin.get(gone).status, 404, "{gone}");
    }
    for gone in ["/imports", "/family_exports"] {
        assert_eq!(admin.post(gone, &[]).status, 404, "{gone}");
    }
    for page in ["/", "/accounts", "/transactions", "/settings/profile"] {
        let body = admin.get(page).body;
        assert!(!body.contains("/imports") && !body.contains("/family_exports"));
    }
}

#[test]
fn what_was_imported_is_shown_and_deleted() {
    let folder = format!("{}/leftovers", env!("CARGO_TARGET_TMPDIR"));
    let stored = Path::new(&folder).join("ol/de/oldexport");
    fs::create_dir_all(stored.parent().unwrap()).unwrap();
    fs::write(&stored, "zip").unwrap();
    let env = vec![("STORAGE_DIR", folder)];
    let server = Server::start_with("leftovers", &format!("{PEOPLE}{IMPORTED}"), env);
    let mut admin = server.signed_in("admin@two.test");
    let list = |admin: &mut Browser| admin.get("/transactions").body;
    let count = |table: &str| server.value(&format!("SELECT count(*) FROM {table}"));

    let page = list(&mut admin);
    assert!(
        ["Old tea", "Old bread", "Old soup"]
            .iter()
            .all(|name| page.contains(name))
    );

    // One by one, several at once, and with their account.
    admin.post(&path("/transactions", 70, ""), &[DELETE]);
    assert!(!list(&mut admin).contains("Old tea"));
    let bread = path("", 71, "");
    let chosen = [("bulk_delete[entry_ids][]", &bread[1..])];
    admin.post("/transactions/bulk_deletion", &chosen);
    let page = list(&mut admin);
    assert!(!page.contains("Old bread") && page.contains("Old soup"));
    admin.post(&path("/accounts", 21, ""), &[DELETE]);
    assert!(!list(&mut admin).contains("Old soup"));
    assert_eq!((count("entries"), count("taggings")), (0, 0));
    assert_eq!((count("accounts"), count("import_mappings")), (1, 2));

    // Nothing of the household is left, not even the file of its export.
    admin.post(&path("/users", 12, ""), &[DELETE]);
    for table in [
        "imports",
        "import_rows",
        "import_mappings",
        "family_exports",
        "active_storage_attachments",
        "active_storage_blobs",
        "accounts",
    ] {
        assert_eq!(count(table), 0, "{table}");
    }
    assert!(!stored.exists());
    assert_eq!((count("families"), count("users")), (1, 2));
    assert_eq!(count("pragma_foreign_key_check"), 0);
}

/// A whole household with all its imported entries still there.
#[test]
fn a_household_with_imports_is_reset() {
    let server = Server::start("leftover-reset", &format!("{PEOPLE}{IMPORTED}"));
    let mut admin = server.signed_in("admin@two.test");
    admin.post(&path("/users", 12, "/reset"), &[DELETE]);
    for table in [
        "entries",
        "accounts",
        "imports",
        "import_rows",
        "import_mappings",
    ] {
        assert_eq!(
            server.value(&format!("SELECT count(*) FROM {table}")),
            0,
            "{table}"
        );
    }
    assert_eq!(
        server.value("SELECT count(*) FROM pragma_foreign_key_check"),
        0
    );
}
