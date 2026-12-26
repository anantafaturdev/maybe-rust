//! The SQLite database: one connection that writes and two that read, each with a small cache.

use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, TransactionBehavior};

use crate::error::{Error, Result};

const SCHEMA: &str = include_str!("schema.sql");
const APP_SCHEMA: &str = include_str!("app_schema.sql");
const CACHE_KIB: i32 = 2048;

pub struct Database {
    // Closed in this order: only the writer can clean up the write-ahead log, so it goes last.
    pub readers: [Connection; 2],
    pub writer: Connection,
}

impl Database {
    /// Creates a new file with empty tables, readable only by its owner.
    pub fn create(path: &Path) -> Result<Self> {
        new_private_file(path)?;
        let mut writer = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        use_write_ahead_log(&writer)?;
        do_not_wait_for_the_disk(&writer)?;
        let transaction = writer.transaction()?;
        transaction.execute_batch(SCHEMA)?;
        transaction.execute_batch(APP_SCHEMA)?;
        transaction.commit()?;
        Self::with_readers(path, writer)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let writer = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|error| error.at(path.display()))?;
        do_not_wait_for_the_disk(&writer)?;
        Self::with_readers(path, writer)
    }

    /// Lets others read while something is saved. The file remembers it, but a copy made by `backup` does not have it.
    pub fn use_write_ahead_log(&self) -> Result<()> {
        use_write_ahead_log(&self.writer)
    }

    /// Adds the tables and indexes that this version of the app has and the file does not.
    pub fn add_app_tables(&self) -> Result<()> {
        self.writer.execute_batch(APP_SCHEMA)?;
        Ok(())
    }

    /// Fails if nothing can be saved, or if this is not a database of this app. SQLite opens a file that it
    /// cannot write without a complaint, and then only the first change would fail.
    pub fn check_writable(&self) -> Result<()> {
        if self.writer.is_readonly("main")? {
            return Err("this file cannot be written".into());
        }
        self.writer
            .execute_batch("BEGIN IMMEDIATE; SELECT 1 FROM users LIMIT 0; ROLLBACK")?;
        Ok(())
    }

    fn with_readers(path: &Path, writer: Connection) -> Result<Self> {
        let reader = || connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY);
        Ok(Self {
            readers: [reader()?, reader()?],
            writer,
        })
    }

    /// Closes all connections, leaving everything in the one main file.
    pub fn close(self) -> Result<()> {
        for reader in self.readers {
            reader.close().map_err(|(_, error)| error)?;
        }
        self.writer.close().map_err(|(_, error)| error)?;
        Ok(())
    }
}

/// Writes everything that is saved in `source` into the new file `target`, which only its owner can read. Works while
/// the app uses the database, also for what is not in the main file yet. A plain copy of the main file misses that.
pub fn backup(source: &Path, target: &Path) -> Result<()> {
    let db = connect(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| error.at(source.display()))?;
    // SQLite writes into an existing file only if it is empty, and would let everybody read a new one.
    new_private_file(target)?;
    let made = (|| {
        db.execute(
            "VACUUM INTO ?",
            [target
                .to_str()
                .ok_or("the name of the backup is not text")?],
        )?;
        let copy = connect(target, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let state: String = copy.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
        if state != "ok" {
            return Err(Error::Message(format!("the backup is damaged: {state}")));
        }
        Ok(())
    })();
    if made.is_err() {
        let _ = std::fs::remove_file(target);
    }
    made
}

fn new_private_file(path: &Path) -> Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map(|_| ())
        .map_err(|error| Error::from(error).at(path.display()))
}

fn use_write_ahead_log(writer: &Connection) -> Result<()> {
    let mode: String =
        writer.pragma_update_and_check(None, "journal_mode", "wal", |row| row.get(0))?;
    if mode == "wal" {
        Ok(())
    } else {
        Err("this file cannot use a write-ahead log".into())
    }
}

/// With a write-ahead log, SQLite then waits for the disk only when it moves the log into the main file, and not each
/// time that something is saved. That makes saving faster, also for those who wait for it.
///
/// The price: if the power fails or the whole machine crashes, what was saved in the last moments can be gone,
/// although the app said that it was saved. The file itself cannot be damaged by it, a change is still there completely
/// or not at all, and nothing is lost when only the app or its container stops. Set it to FULL to wait every time.
fn do_not_wait_for_the_disk(writer: &Connection) -> Result<()> {
    writer.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(())
}

/// The connections, for use by several threads.
pub struct Pool {
    readers: [Mutex<Connection>; 2],
    writer: Mutex<Connection>,
}

impl Pool {
    pub fn new(database: Database) -> Self {
        Self {
            readers: database.readers.map(Mutex::new),
            writer: Mutex::new(database.writer),
        }
    }

    pub fn read<T>(&self, work: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let [first, second] = &self.readers;
        let reader = match first.try_lock() {
            Ok(reader) => reader,
            Err(TryLockError::Poisoned(reader)) => reader.into_inner(),
            Err(TryLockError::WouldBlock) => lock(second),
        };
        work(&reader)
    }

    /// Saves everything that `work` changes, or nothing if it fails.
    pub fn write<T>(&self, work: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut writer = lock(&self.writer);
        let transaction = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = work(&transaction)?;
        transaction.commit()?;
        Ok(result)
    }
}

/// A thread that crashed while it had the connection leaves it usable, because its transaction was undone.
fn lock(connection: &Mutex<Connection>) -> MutexGuard<'_, Connection> {
    connection.lock().unwrap_or_else(PoisonError::into_inner)
}

fn connect(path: &Path, mode: OpenFlags) -> Result<Connection> {
    let connection = Connection::open_with_flags(path, mode | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.pragma_update(None, "cache_size", -CACHE_KIB)?;
    connection.pragma_update(None, "foreign_keys", true)?;
    Ok(connection)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_database() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        db
    }

    #[test]
    fn notices_files_that_cannot_be_used() {
        let file = std::env::temp_dir().join(format!("app-db-{}.sqlite3", std::process::id()));
        let problem = |writer| {
            let database = Database::with_readers(&file, writer).unwrap();
            database.check_writable().map_err(|error| error.to_string())
        };

        std::fs::write(&file, "").unwrap();
        let empty = problem(connect(&file, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap());
        assert!(empty.unwrap_err().contains("no such table"));

        std::fs::remove_file(&file).unwrap();
        let database = Database::create(&file).unwrap();
        database.check_writable().unwrap();
        database.close().unwrap();
        let read_only = problem(connect(&file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap());
        assert_eq!(read_only.unwrap_err(), "this file cannot be written");
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn default_ids_are_version_4_uuids() {
        let db = empty_database();
        for _ in 0..100 {
            let id: String = db
                .query_row(
                    "INSERT INTO families (created_at, updated_at) VALUES ('', '') RETURNING hex(id)",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(id.len(), 32);
            assert_eq!(&id[12..13], "4");
            assert!("89AB".contains(&id[16..17]));
        }
    }

    #[test]
    fn refuses_text_as_money_and_missing_parents() {
        let db = empty_database();
        let insert = |amount: &str| {
            db.execute_batch(&format!(
                "INSERT INTO entries (account_id, amount, currency, date, name, created_at, updated_at)
                 VALUES (randomblob(16), {amount}, 'USD', '2026-01-01', 'Test', '', '')"
            ))
            .unwrap_err()
            .to_string()
        };
        assert!(insert("'abc'").contains("cannot store TEXT value in INTEGER column"));
        assert!(insert("10000").contains("FOREIGN KEY constraint failed"));
    }
}
