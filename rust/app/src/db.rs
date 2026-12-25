//! The SQLite database: one connection that writes and two that read, each with a small cache.

use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::error::{Error, Result};

const SCHEMA: &str = include_str!("schema.sql");
const CACHE_KIB: i32 = 2048;

pub struct Database {
    // Closed in this order: only the writer can clean up the write-ahead log, so it goes last.
    pub readers: [Connection; 2],
    pub writer: Connection,
}

impl Database {
    /// Creates a new file with empty tables, readable only by its owner.
    pub fn create(path: &Path) -> Result<Self> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|error| Error::from(error).at(path.display()))?;
        let mut writer = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        writer
            .pragma_update_and_check(None, "journal_mode", "wal", |row| row.get::<_, String>(0))?;
        let transaction = writer.transaction()?;
        transaction.execute_batch(SCHEMA)?;
        transaction.commit()?;
        Self::with_readers(path, writer)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let writer = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|error| error.at(path.display()))?;
        Self::with_readers(path, writer)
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
