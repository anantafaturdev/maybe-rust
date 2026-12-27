//! Pictures in the folder for stored files.

use std::fs;
use std::path::Path;

use app::db::Database;

use super::{ADMIN_ID, Browser, PEOPLE, Page, Server};

/// Sends a picture of this size, as the form of the profile page does.
pub fn send_picture(browser: &mut Browser, size: usize) -> Page {
    // It starts like a JPEG file, which is all that the app looks at.
    let mut picture = vec![7; size];
    picture[..4].copy_from_slice(&[0xff, 0xd8, 0xff, 0xe0]);
    let start = "--line\r\nContent-Disposition: form-data; name=\"_method\"\r\n\r\npatch\r\n\
                 --line\r\nContent-Disposition: form-data; name=\"user[profile_image]\"; filename=\"me.jpg\"\r\n\r\n";
    let body = [start.as_bytes(), &picture, b"\r\n--line--\r\n"].concat();
    let kind = "multipart/form-data; boundary=line";
    browser.send_bytes("POST", &format!("/users/{ADMIN_ID}"), "", kind, &body)
}

#[test]
fn a_picture_goes_into_the_folder_and_comes_back() {
    let folder = format!("{}/one-picture", env!("CARGO_TARGET_TMPDIR"));
    let _ = fs::remove_dir_all(&folder);
    let env = vec![("STORAGE_DIR", folder.clone())];
    let server = Server::start_with("picture", PEOPLE, env);
    let mut admin = server.signed_in("admin@one.test");
    let stored = || {
        let db = Database::open(&server.file).unwrap();
        let sql = "SELECT key FROM active_storage_blobs WHERE service_name = 'local'";
        let key: String = db.writer.query_row(sql, [], |row| row.get(0)).unwrap();
        Path::new(&folder)
            .join(&key[..2])
            .join(&key[2..4])
            .join(&key)
    };
    assert_eq!(send_picture(&mut admin, 100).location, "/settings/profile");
    let first = stored();
    assert!(first.exists());

    // More than is read at once.
    assert_eq!(send_picture(&mut admin, 1_000_000).status, 303);
    let second = stored();
    assert!(second.exists() && !first.exists());
    let path = format!("/users/{ADMIN_ID}/profile_image");
    let answer = admin.bytes_of(&path);
    let head = String::from_utf8_lossy(&answer[..answer.len().min(1000)]).to_lowercase();
    assert!(head.contains("content-type: image/jpeg"), "{head}");
    assert!(head.contains("content-length: 1000000"), "{head}");
    assert!(answer.ends_with(&fs::read(&second).unwrap()));
    // Nobody else sees it.
    let head = server.signed_in("admin@two.test").head_of(&path);
    assert!(head.contains("404"), "{head}");
}

#[test]
fn an_account_can_have_a_logo() {
    let folder = format!("{}/logo", env!("CARGO_TARGET_TMPDIR"));
    let _ = fs::remove_dir_all(&folder);
    let sql = format!(
        "{PEOPLE} INSERT INTO depositories (id, created_at, updated_at) VALUES (unhex(printf('%032x', 20)), '', '');
         INSERT INTO accounts (id, family_id, name, accountable_type, accountable_id, currency, balance, status, created_at, updated_at)
         VALUES (unhex(printf('%032x', 21)), unhex(printf('%032x', 1)), 'Bank', 'Depository', unhex(printf('%032x', 20)),
                 'USD', 0, 'active', '', '');"
    );
    let server = Server::start_with("logo", &sql, vec![("STORAGE_DIR", folder)]);
    let mut admin = server.signed_in("admin@one.test");
    let id: app::id::Id = {
        let db = Database::open(&server.file).unwrap();
        let sql = "SELECT id FROM accounts";
        db.writer.query_row(sql, [], |row| row.get(0)).unwrap()
    };
    let (account, logo) = (
        format!("/depositories/{id}"),
        format!("/accounts/{id}/logo"),
    );
    assert!(admin.bytes_of(&logo).starts_with(b"HTTP/1.1 404"));

    let start = "--line\r\nContent-Disposition: form-data; name=\"_method\"\r\n\r\npatch\r\n\
                 --line\r\nContent-Disposition: form-data; name=\"account[name]\"\r\n\r\nBank\r\n\
                 --line\r\nContent-Disposition: form-data; name=\"account[logo]\"; filename=\"a.png\"\r\n\r\n";
    let body = [
        start.as_bytes(),
        b"\x89PNG\r\n\x1a\nrest",
        b"\r\n--line--\r\n",
    ]
    .concat();
    let kind = "multipart/form-data; boundary=line";
    assert_eq!(
        admin.send_bytes("POST", &account, "", kind, &body).status,
        303
    );
    let answer = admin.bytes_of(&logo);
    assert!(answer.starts_with(b"HTTP/1.1 200") && answer.ends_with(b"rest"));
    let mut other = server.signed_in("admin@two.test");
    assert!(other.bytes_of(&logo).starts_with(b"HTTP/1.1 404"));
}
