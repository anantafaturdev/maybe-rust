//! Forgets all transfers, finds them again, and compares them with those that the Rails app found in the same way:
//! `./reference matches demo` saves them. Skipped without those files, or when the stack is not running. For another
//! copy of the data, set REFERENCE_DATABASE and REFERENCE_MATCHES. Prints only numbers, because it can be private.

mod demo;

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use app::db::{Database, Pool};
use app::import::import;
use app::model::transfer::match_everywhere;
use rusqlite::Connection;

const FORGET: &str = include_str!("../../reference/unmatch.sql");
const TRANSFERS: &str = "SELECT lower(hex(inflow_transaction_id)) || ',' || lower(hex(outflow_transaction_id)) || ',' || status
                         FROM transfers";
const KINDS: &str =
    "SELECT lower(hex(id)) || ',' || kind FROM transactions WHERE kind <> 'standard'";
const DAYS: &str =
    "SELECT CAST(abs(julianday(i.date) - julianday(o.date)) AS INTEGER) FROM entries i, entries o
                    WHERE i.entryable_id = unhex(?) AND o.entryable_id = unhex(?)";

fn folder() -> Option<PathBuf> {
    let folder = std::env::var_os("REFERENCE_MATCHES").map(PathBuf::from);
    let folder = folder.or_else(|| {
        let home = std::env::var_os("REFERENCE_DIR").map(PathBuf::from);
        let home = home.or_else(|| Some(std::env::home_dir()?.join("maybe-reference")))?;
        Some(home.join("demo/matches"))
    })?;
    if !folder.join("transfers.csv").is_file() {
        let _ = writeln!(
            io::stderr(),
            "SKIPPED: nothing in {}. Make it with: cd rust/reference && ./reference matches demo",
            folder.display()
        );
        return None;
    }
    Some(folder)
}

/// The transactions in these transfers, and the days between them in total.
fn summary<'a>(
    db: &Connection,
    pairs: impl Iterator<Item = &'a String>,
) -> (BTreeSet<&'a str>, i64) {
    let (mut transactions, mut days) = (BTreeSet::new(), 0);
    for pair in pairs {
        let mut fields = pair.split(',');
        let ids = [fields.next().unwrap(), fields.next().unwrap()];
        days += db.query_row(DAYS, ids, |row| row.get::<_, i64>(0)).unwrap();
        transactions.extend(ids);
    }
    (transactions, days)
}

fn rows(db: &Connection, sql: &str) -> BTreeSet<String> {
    let mut statement = db.prepare(sql).unwrap();
    let rows = statement.query_map([], |row| row.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

#[test]
fn finds_the_transfers_that_rails_finds() {
    let (Some(folder), Some(mut source)) = (folder(), demo::demo()) else {
        return;
    };
    if let Ok(database) = std::env::var("REFERENCE_DATABASE") {
        source.database = Some(database);
    }
    let file = demo::new_file("transfers.sqlite3");
    assert!(import(&source, &file).unwrap().passed());
    let db = Database::open(&file).unwrap();
    db.writer.execute_batch(FORGET).unwrap();
    let before = rows(&db.writer, TRANSFERS).len();
    let db = Pool::new(db);
    let found = match_everywhere(&db).unwrap();
    assert_eq!(match_everywhere(&db).unwrap(), 0, "nothing is left");
    drop(db);

    let db = Database::open(&file).unwrap().writer;
    let compare = |name: &str, sql| {
        let theirs = fs::read_to_string(folder.join(name).with_extension("csv")).unwrap();
        let theirs: BTreeSet<_> = theirs.lines().map(|line| line.replace('-', "")).collect();
        let ours = rows(&db, sql);
        assert!(!ours.is_empty());
        let _ = writeln!(
            io::stderr(),
            "{name}: {} in both apps, {} only here, {} only in Rails",
            ours.intersection(&theirs).count(),
            ours.difference(&theirs).count(),
            theirs.difference(&ours).count()
        );
        (ours, theirs)
    };
    let (ours, theirs) = compare("transfers", TRANSFERS);
    assert_eq!((before, found), (0, ours.len()));
    let (our_kinds, their_kinds) = compare("kinds", KINDS);
    assert!(our_kinds == their_kinds);
    if std::env::var_os("REFERENCE_MATCHES").is_none() {
        assert!(ours == theirs);
    }
    // With other data, Rails can choose differently between pairs that are equally close, because it leaves their order
    // to Postgres. It must still find the same transactions, equally close.
    let same = (
        summary(&db, ours.difference(&theirs)),
        summary(&db, theirs.difference(&ours)),
    );
    assert!(same.0 == same.1, "not only pairs that are equally close");
    let _ = fs::remove_file(&file);
}
