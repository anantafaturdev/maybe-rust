//! `app backup` while the app runs and somebody else is writing.

use super::*;
use std::os::unix::fs::PermissionsExt;
use std::process::Output;

use rusqlite::Connection;

fn backup(server: &Server, out: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_app"))
        .args(["backup", out])
        .env_clear()
        .env("DATABASE_PATH", &server.file)
        .output()
        .unwrap()
}

fn count(file: &Path, sql: &str) -> i64 {
    let db = Connection::open(file).unwrap();
    db.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn a_backup_has_what_is_not_in_the_main_file_yet() {
    const TAGS: &str = "SELECT count(*) FROM tags";
    let mut server = Server::start("backup", PEOPLE);
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let [out, plain] = ["backup-out.sqlite3", "backup-plain.sqlite3"].map(|name| folder.join(name));
    for file in [&out, &plain] {
        let _ = fs::remove_file(file);
    }
    server.execute(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500)
         INSERT INTO tags (family_id, name, created_at, updated_at)
         SELECT unhex(printf('%032x', 1)), 'tag ' || i, '', '' FROM n",
    );
    // What the old backup script did. If this has the rows, the test does not test anything.
    fs::copy(&server.file, &plain).unwrap();
    assert_eq!(count(&plain, TAGS), 0);

    // Somebody is in the middle of a change, which must neither stop the backup nor be in it.
    let writer = Connection::open(&server.file).unwrap();
    writer
        .execute_batch("BEGIN IMMEDIATE; DELETE FROM tags WHERE name <> 'tag 1'")
        .unwrap();
    let made = backup(&server, out.to_str().unwrap());
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    assert_eq!(count(&out, TAGS), 500);
    assert_eq!(
        fs::metadata(&out).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // To the standard output, for the container. Nothing else may be in it.
    let made = backup(&server, "-");
    assert!(made.status.success());
    fs::write(&plain, &made.stdout).unwrap();
    assert_eq!(count(&plain, TAGS), 500);
    writer.execute_batch("ROLLBACK").unwrap();

    // An older backup is never written over.
    let before = fs::read(&out).unwrap();
    assert!(!backup(&server, out.to_str().unwrap()).status.success());
    assert!(fs::read(&out).unwrap() == before);

    drop(writer);

    // The app works with the restored file.
    server.stop();
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", server.file.display()));
    }
    fs::copy(&out, &server.file).unwrap();
    server.restart();
    server.signed_in("admin@one.test");
    let db = Connection::open(&server.file).unwrap();
    let mode: String = db
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}

#[test]
fn a_backup_that_fails_leaves_nothing() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let out = folder.join("backup-of-nothing.sqlite3");
    let _ = fs::remove_file(&out);
    let made = Command::new(env!("CARGO_BIN_EXE_app"))
        .args(["backup", out.to_str().unwrap(), "/nowhere/app.sqlite3"])
        .env_clear()
        .output()
        .unwrap();
    assert!(!made.status.success());
    assert!(!out.exists());
}
