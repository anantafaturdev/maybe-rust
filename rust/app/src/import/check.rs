//! Compares every value in Postgres and SQLite. Reports numbers and column names, never contents.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

use rusqlite::Connection;
use rusqlite::fallible_streaming_iterator::FallibleStreamingIterator;
use rusqlite::types::ValueRef;

use super::postgres::Postgres;
use super::value::Kind;
use super::{Column, Table, join, quote};
use crate::error::{Error, Result};

#[derive(Debug, Default)]
pub struct Report {
    pub tables: Vec<TableReport>,
    /// Rows that point to a row that does not exist.
    pub broken_references: u64,
    /// What SQLite says about its own file: `ok`, or the first problem.
    pub integrity: String,
}

#[derive(Debug, Default)]
pub struct TableReport {
    pub name: String,
    pub postgres_rows: u64,
    pub sqlite_rows: u64,
    /// Rows that are only in Postgres.
    pub missing: u64,
    /// Rows that are only in SQLite.
    pub extra: u64,
    /// Values compared, including NULLs and calculated columns.
    pub values: u64,
    /// Values that differ, per column.
    pub different: BTreeMap<String, u64>,
}

impl Report {
    pub fn passed(&self) -> bool {
        !self.tables.is_empty()
            && self.tables.iter().all(TableReport::passed)
            && self.broken_references == 0
            && self.integrity == "ok"
    }
}

impl TableReport {
    pub fn passed(&self) -> bool {
        self.missing == 0 && self.extra == 0 && self.different.is_empty()
    }
}

pub(super) fn compare(
    postgres: &mut Postgres,
    [rows, references]: &[Connection; 2],
    tables: &[Table],
) -> Result<Report> {
    let mut report = Report::default();
    for table in tables {
        let table = compare_table(postgres, rows, table).map_err(|error| error.at(&table.name))?;
        report.tables.push(table);
    }
    let mut broken = references.prepare("PRAGMA foreign_key_check")?;
    let mut broken = broken.query([])?;
    while broken.next()?.is_some() {
        report.broken_references += 1;
    }
    report.integrity = references.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
    Ok(report)
}

/// Reads both sides in the order of the primary key, like the two halves of a zip.
fn compare_table(
    postgres: &mut Postgres,
    sqlite: &Connection,
    table: &Table,
) -> Result<TableReport> {
    let mut report = TableReport {
        name: table.name.clone(),
        ..TableReport::default()
    };
    let columns: Vec<&Column> = table.columns.iter().collect();
    let key_index = columns
        .iter()
        .position(|column| column.name == table.key.name);
    let key_index = key_index.ok_or("the primary key is not a column")?;
    let key = table.key.kind;
    let (name, key_name) = (quote(&table.name), quote(&table.key.name));
    // SQLite sorts text by its bytes.
    let order = if key == Kind::Text {
        " COLLATE \"C\""
    } else {
        ""
    };

    let selected = join(&columns, |column| {
        column.kind.check_sql(&quote(&column.name))
    });
    postgres.query(&format!(
        "SELECT {selected} FROM {name} ORDER BY {key_name}{order}"
    ))?;
    let selected = join(&columns, |column| quote(&column.name));
    let mut statement = sqlite.prepare(&format!(
        "SELECT {selected} FROM {name} ORDER BY {key_name}"
    ))?;
    let mut sqlite_rows = statement.query([])?;

    let mut different = vec![0u64; columns.len()];
    let mut text = String::new();
    let mut in_postgres = postgres.next_row()?.is_some();
    sqlite_rows.advance()?;
    loop {
        let order = match (in_postgres, sqlite_rows.get()) {
            (false, None) => break,
            (true, None) => Ordering::Less,
            (false, Some(_)) => Ordering::Greater,
            (true, Some(row)) => {
                text.clear();
                key.decode(row.get_ref(key_index)?, &mut text)
                    .map_err(Error::from)?;
                compare_keys(key, postgres.row().text(key_index)?, &text)?
            }
        };
        match (order, sqlite_rows.get()) {
            (Ordering::Less, _) => report.missing += 1,
            (Ordering::Greater, _) => report.extra += 1,
            (Ordering::Equal, row) => {
                let row = row.ok_or("a row disappeared")?;
                for (index, (column, different)) in columns.iter().zip(&mut different).enumerate() {
                    let expected = postgres.row().get(index)?;
                    report.values += 1;
                    if !is_same(column.kind, expected, row.get_ref(index)?, &mut text) {
                        *different += 1;
                    }
                }
            }
        }
        if order != Ordering::Greater {
            report.postgres_rows += 1;
            in_postgres = postgres.next_row()?.is_some();
        }
        if order != Ordering::Less {
            report.sqlite_rows += 1;
            sqlite_rows.advance()?;
        }
    }
    for (column, count) in columns.iter().zip(different) {
        if count > 0 {
            report.different.insert(column.name.clone(), count);
        }
    }
    Ok(report)
}

fn compare_keys(kind: Kind, a: &str, b: &str) -> Result<Ordering> {
    if kind == Kind::Integer {
        let number = |text: &str| text.parse::<i64>().map_err(|_| "a key is not a number");
        return Ok(number(a)?.cmp(&number(b)?));
    }
    Ok(a.cmp(b)) // the text of a UUID sorts like its bytes
}

fn is_same(kind: Kind, expected: Option<&str>, stored: ValueRef<'_>, text: &mut String) -> bool {
    match (expected, stored) {
        (None, stored) => stored == ValueRef::Null,
        (Some(_), ValueRef::Null) => false,
        (Some(expected), stored) => {
            text.clear();
            kind.decode(stored, text).is_ok() && text == expected
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let result = |passed| if passed { "PASS" } else { "FAIL" };
        let (mut rows, mut values) = (0, 0);
        for table in &self.tables {
            rows += table.postgres_rows;
            values += table.values;
            write!(
                f,
                "{}  {:<31}{:>8} rows{:>10} values",
                result(table.passed()),
                table.name,
                table.postgres_rows,
                table.values
            )?;
            if table.missing > 0 {
                write!(f, "  {} rows missing", table.missing)?;
            }
            if table.extra > 0 {
                write!(f, "  {} rows too many", table.extra)?;
            }
            for (column, count) in &table.different {
                write!(f, "  {column}: {count} different")?;
            }
            writeln!(f)?;
        }
        let failed = self.tables.iter().filter(|table| !table.passed()).count();
        let references = self.broken_references;
        writeln!(
            f,
            "{}  broken references: {references}",
            result(references == 0)
        )?;
        writeln!(
            f,
            "{}  integrity check: {}",
            result(self.integrity == "ok"),
            self.integrity
        )?;
        writeln!(
            f,
            "{}  {} tables, {rows} rows, {values} values compared, {failed} tables differ",
            result(self.passed()),
            self.tables.len()
        )
    }
}
