//! Exports in the folder for stored files.

use std::fs;
use std::path::Path;
use std::time::Duration;

use app::db::Database;

use super::{ACCOUNTS, PEOPLE, Server};

#[test]
fn an_export_goes_into_the_folder_and_comes_back() {
    let folder = format!("{}/one-export", env!("CARGO_TARGET_TMPDIR"));
    let _ = fs::remove_dir_all(&folder);
    let env = vec![("STORAGE_DIR", folder.clone())];
    let server = Server::start_with("export-file", &format!("{PEOPLE}{ACCOUNTS}"), env);
    let mut admin = server.signed_in("admin@one.test");
    admin.post("/family_exports", &[]);
    for _ in 0..100 {
        if server.value("SELECT count(*) FROM family_exports WHERE status = 'completed'") == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let key = {
        let db = Database::open(&server.file).unwrap();
        let sql = "SELECT key FROM active_storage_blobs WHERE service_name = 'local'";
        let key: String = db.writer.query_row(sql, [], |row| row.get(0)).unwrap();
        key
    };
    let file = Path::new(&folder)
        .join(&key[..2])
        .join(&key[2..4])
        .join(&key);
    assert!(file.exists());

    let page = admin.get("/settings/profile").body;
    let link = page
        .split("href=\"/family_exports/")
        .find(|part| part.contains("/download\""));
    let id = link.unwrap().split('/').next().unwrap();
    let head = admin.head_of(&format!("/family_exports/{id}/download"));
    assert!(head.contains("content-type: application/zip"), "{head}");

    // More than is read at once.
    let large = vec![7; 1_000_000];
    fs::write(&file, &large).unwrap();
    let answer = admin.bytes_of(&format!("/family_exports/{id}/download"));
    let head = String::from_utf8_lossy(&answer[..answer.len().min(1000)]).to_lowercase();
    assert!(head.contains("content-length: 1000000"), "{head}");
    assert!(answer.ends_with(&large));
}

#[test]
fn only_the_last_exports_are_kept() {
    let env = vec![(
        "STORAGE_DIR",
        format!("{}/kept-exports", env!("CARGO_TARGET_TMPDIR")),
    )];
    let server = Server::start_with("exports", &format!("{PEOPLE}{ACCOUNTS}"), env);
    let mut admin = server.signed_in("admin@one.test");
    let mut other = server.signed_in("admin@two.test");
    other.post("/family_exports", &[]);
    for _ in 0..7 {
        admin.post("/family_exports", &[]);
    }
    let waiting = "SELECT count(*) FROM family_exports WHERE status IN ('pending', 'processing')";
    for _ in 0..200 {
        if server.value(waiting) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let of = |family: u32| {
        server.value(&format!(
            "SELECT count(*) FROM family_exports WHERE status = 'completed' AND family_id = unhex(printf('%032x', {family}))"
        ))
    };
    assert_eq!((of(1), of(2)), (5, 1));
    assert_eq!(server.value("SELECT count(*) FROM active_storage_blobs"), 6);
}
