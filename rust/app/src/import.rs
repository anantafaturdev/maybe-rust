//! Copies the Postgres database of the Rails app into a new SQLite file, then compares every value.

mod check;
mod postgres;
mod value;

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use rusqlite::types::Null;

pub use check::{Report, TableReport};
pub use postgres::{Postgres, Row, Source};
use value::Kind;

use crate::db::Database;
use crate::error::{Error, Result};

struct Table {
    name: String,
    columns: Vec<Column>,
    /// The primary key. Every table has one, of a single column.
    key: Column,
}

#[derive(Clone)]
struct Column {
    name: String,
    kind: Kind,
    generated: bool,
}

/// Makes a new SQLite file from Postgres. The file only appears under its own name if every value is identical.
/// Both steps see Postgres at the same moment, so changes made meanwhile do not matter.
pub fn import(source: &Source, file: &Path) -> Result<Report> {
    if file.try_exists()? {
        return Err(format!("{} already exists", file.display()).into());
    }
    let mut postgres = Postgres::connect(source)?;
    let tables = read_tables(&mut postgres)?;

    let unfinished = with_suffix(file, ".unfinished");
    remove_database(&unfinished)?;
    let result = fill(&mut postgres, &tables, &unfinished);
    match &result {
        // Kept if the check failed, to find out why. The next import replaces it.
        Ok(report) if report.passed() => fs::rename(&unfinished, file)?,
        Ok(_) => {}
        Err(_) => remove_database(&unfinished)?,
    }
    result
}

/// Compares every value of an existing SQLite file with Postgres.
pub fn check(source: &Source, file: &Path) -> Result<Report> {
    let mut postgres = Postgres::connect(source)?;
    let tables = read_tables(&mut postgres)?;
    let db = Database::open(file)?;
    match_schema(&db.writer, &tables)?;
    let report = check::compare(&mut postgres, &db.readers, &tables)?;
    db.close()?;
    Ok(report)
}

fn fill(postgres: &mut Postgres, tables: &[Table], file: &Path) -> Result<Report> {
    let mut db = Database::create(file)?;
    match_schema(&db.writer, tables)?;
    copy_rows(postgres, &mut db.writer, tables)?;
    let report = check::compare(postgres, &db.readers, tables)?;
    db.close()?;
    if with_suffix(file, "-wal").try_exists()? {
        return Err("SQLite did not move everything into the main file".into());
    }
    Ok(report)
}

fn read_tables(postgres: &mut Postgres) -> Result<Vec<Table>> {
    postgres.query(
        "SELECT c.relname, a.attname, t.typname, format_type(a.atttypid, a.atttypmod), a.attgenerated <> '',
                coalesce(i.indnkeyatts = 1 AND a.attnum = i.indkey[0], false)
         FROM pg_class c
         JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
         JOIN pg_type t ON t.oid = a.atttypid
         LEFT JOIN pg_index i ON i.indrelid = c.oid AND i.indisprimary
         WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p')
         ORDER BY c.relname COLLATE \"C\", a.attnum",
    )?;
    let mut found: Vec<(String, Vec<Column>, Option<Column>)> = Vec::new();
    while let Some(row) = postgres.next_row()? {
        let (table, name) = (row.text(0)?, row.text(1)?);
        let (type_name, format) = (row.text(2)?, row.text(3)?);
        let kind = Kind::from_postgres(type_name, format)
            .ok_or_else(|| format!("{table}.{name}: no rule for the type {format}"))?;
        let column = Column {
            name: name.to_owned(),
            kind,
            generated: row.text(4)? == "t",
        };
        if found.last().is_none_or(|(last, ..)| last != table) {
            found.push((table.to_owned(), Vec::new(), None));
        }
        if let Some((_, columns, key)) = found.last_mut() {
            if row.text(5)? == "t" {
                *key = Some(column.clone());
            }
            columns.push(column);
        }
    }
    found
        .into_iter()
        .map(|(name, columns, key)| {
            let key = key.ok_or_else(|| format!("{name}: no primary key of one column"))?;
            Ok(Table { name, columns, key })
        })
        .collect()
}

/// Stops if a table or column exists on one side only, so nothing is left behind without a word.
fn match_schema(sqlite: &Connection, tables: &[Table]) -> Result<()> {
    let mut statement = sqlite.prepare(
        "SELECT m.name, c.name, c.type, c.hidden <> 0
         FROM sqlite_schema m JOIN pragma_table_xinfo(m.name) c
         WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\'
         AND m.name NOT LIKE 'app\\_%' ESCAPE '\\'",
    )?;
    let mut actual = statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<rusqlite::Result<Vec<(String, String, String, bool)>>>()?;
    let mut expected = Vec::new();
    for table in tables {
        for column in &table.columns {
            let sqlite_type = column.kind.sqlite_type().to_owned();
            expected.push((
                table.name.clone(),
                column.name.clone(),
                sqlite_type,
                column.generated,
            ));
        }
    }
    actual.sort();
    expected.sort();
    let difference = expected
        .iter()
        .find(|column| actual.binary_search(column).is_err())
        .map(|column| (column, "Postgres"))
        .or_else(|| {
            let extra = actual
                .iter()
                .find(|column| expected.binary_search(column).is_err());
            extra.map(|column| (column, "SQLite"))
        });
    match difference {
        None => Ok(()),
        Some(((table, column, ..), side)) => {
            Err(format!("{table}.{column} is only in {side}, or has another type there").into())
        }
    }
}

fn copy_rows(postgres: &mut Postgres, sqlite: &mut Connection, tables: &[Table]) -> Result<()> {
    // Tables refer to each other in circles, so references are checked at the end instead.
    sqlite.pragma_update(None, "foreign_keys", false)?;
    let transaction = sqlite.transaction()?;
    for table in tables {
        copy_table(postgres, &transaction, table)?;
    }
    transaction.commit()?;
    sqlite.pragma_update(None, "foreign_keys", true)?;
    sqlite.execute_batch("ANALYZE")?;
    Ok(())
}

fn copy_table(postgres: &mut Postgres, sqlite: &Connection, table: &Table) -> Result<()> {
    // Generated columns are calculated by SQLite itself.
    let columns: Vec<&Column> = table
        .columns
        .iter()
        .filter(|column| !column.generated)
        .collect();
    let name = quote(&table.name);
    let names = join(&columns, |column| quote(&column.name));
    let values = join(&columns, |_| "?".to_owned());
    let mut insert = sqlite.prepare(&format!("INSERT INTO {name} ({names}) VALUES ({values})"))?;

    let selected = join(&columns, |column| {
        column.kind.import_sql(&quote(&column.name))
    });
    postgres.query(&format!("SELECT {selected} FROM {name}"))?;
    let mut number = 0u64;
    while let Some(row) = postgres.next_row()? {
        number += 1;
        for (index, column) in columns.iter().enumerate() {
            match row.get(index)? {
                None => insert.raw_bind_parameter(index + 1, Null)?,
                Some(text) => {
                    let value = column.kind.encode(text).map_err(|reason| {
                        Error::from(reason)
                            .at(format!("{}.{}, row {number}", table.name, column.name))
                    })?;
                    insert.raw_bind_parameter(index + 1, value.as_ref())?;
                }
            }
        }
        insert
            .raw_execute()
            .map_err(|error| Error::from(error).at(format!("{}, row {number}", table.name)))?;
    }
    Ok(())
}

fn join(columns: &[&Column], text: impl Fn(&Column) -> String) -> String {
    columns
        .iter()
        .map(|column| text(column))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Quotes a name, which works the same way in both databases.
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn with_suffix(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn remove_database(file: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let file = with_suffix(file, suffix);
        if file.try_exists()? {
            fs::remove_file(file)?;
        }
    }
    Ok(())
}
