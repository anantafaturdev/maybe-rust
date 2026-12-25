//! Imports the demo data of the reference stack (`rust/reference`). Skipped when that stack is not running.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use app::db::Database;
use app::import::{Postgres, Report, Source, check, import};
use rusqlite::Connection;

/// Rows in the demo data, counted with psql.
const ROWS: [(&str, u64); 63] = [
    ("accounts", 30),
    ("active_storage_attachments", 0),
    ("active_storage_blobs", 0),
    ("active_storage_variant_records", 0),
    ("addresses", 1),
    ("api_keys", 3),
    ("ar_internal_metadata", 2),
    ("balances", 31_367),
    ("budget_categories", 75),
    ("budgets", 5),
    ("categories", 28),
    ("chats", 1),
    ("credit_cards", 4),
    ("cryptos", 2),
    ("data_enrichments", 27),
    ("depositories", 8),
    ("entries", 8_954),
    ("etfs", 1),
    ("exchange_rates", 5_455),
    ("families", 2),
    ("family_exports", 0),
    ("gmail_messages", 6),
    ("holdings", 7_073),
    ("impersonation_session_logs", 0),
    ("impersonation_sessions", 0),
    ("import_mappings", 7),
    ("import_rows", 3),
    ("imports", 1),
    ("investments", 7),
    ("invitations", 1),
    ("invite_codes", 0),
    ("loans", 3),
    ("merchants", 4),
    ("messages", 2),
    ("mobile_devices", 0),
    ("oauth_access_grants", 0),
    ("oauth_access_tokens", 0),
    ("oauth_applications", 1),
    ("other_assets", 1),
    ("other_liabilities", 1),
    ("plaid_accounts", 3),
    ("plaid_items", 1),
    ("properties", 1),
    ("rejected_transfers", 0),
    ("rule_actions", 5),
    ("rule_conditions", 7),
    ("rules", 4),
    ("schema_migrations", 203),
    ("securities", 4),
    ("security_prices", 4_364),
    ("sessions", 0),
    ("settings", 0),
    ("subscriptions", 1),
    ("syncs", 29),
    ("taggings", 116),
    ("tags", 5),
    ("tool_calls", 1),
    ("trades", 539),
    ("transactions", 8_400),
    ("transfers", 470),
    ("users", 3),
    ("valuations", 15),
    ("vehicles", 2),
];

/// The untouched demo data. `./reference up` copies it to the database that the app works in, which tests change.
fn demo() -> Option<Source> {
    let stack = std::env::var("REFERENCE_STACK").unwrap_or_else(|_| "maybe-reference".into());
    let container = format!("{stack}-db");
    let running = Command::new("docker")
        .args([
            "container",
            "inspect",
            "-f",
            "{{.State.Running}}",
            &container,
        ])
        .output()
        .is_ok_and(|output| output.stdout.starts_with(b"true"));
    if !running {
        // Written directly, because `eprintln!` is hidden when a test passes.
        let _ = writeln!(
            io::stderr(),
            "SKIPPED: {container} is not running. Start it with: cd rust/reference && ./reference up demo"
        );
        return None;
    }
    Some(Source {
        container: Some(container),
        database: Some("input_demo".into()),
    })
}

fn new_file(name: &str) -> PathBuf {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_file(&file);
    file
}

fn counts(report: &Report) -> Vec<(&str, u64)> {
    report
        .tables
        .iter()
        .map(|table| (table.name.as_str(), table.sqlite_rows))
        .collect()
}

#[test]
fn every_value_arrives() {
    let Some(source) = demo() else { return };
    let file = new_file("every_value.sqlite3");
    let report = import(&source, &file).unwrap();
    assert!(report.passed(), "{report}");
    assert_eq!(counts(&report), ROWS);

    // An existing file is never replaced.
    assert!(
        import(&source, &file)
            .unwrap_err()
            .to_string()
            .contains("already exists")
    );
}

#[test]
fn differences_are_noticed() {
    let Some(source) = demo() else { return };
    let file = new_file("differences.sqlite3");
    assert!(import(&source, &file).unwrap().passed());

    let db = Database::open(&file).unwrap();
    db.writer
        .execute_batch(
            "PRAGMA foreign_keys = OFF;
             UPDATE entries SET amount = amount + 1 WHERE id = (SELECT min(id) FROM entries);
             UPDATE balances SET start_cash_balance = start_cash_balance + 1 WHERE id = (SELECT max(id) FROM balances);
             UPDATE accounts SET created_at = substr(created_at, 1, 19) WHERE id = (SELECT min(id) FROM accounts);
             UPDATE users SET last_name = coalesce(last_name, '') || ' ' WHERE id = (SELECT min(id) FROM users);
             DELETE FROM tags WHERE id = (SELECT max(id) FROM tags);
             INSERT INTO invite_codes (token, created_at, updated_at) VALUES ('extra', '', '');",
        )
        .unwrap();
    db.close().unwrap();

    let report = check(&source, &file).unwrap();
    assert!(!report.passed());
    assert!(
        report.broken_references > 0,
        "the deleted tag is still in use"
    );
    let found: Vec<_> = report
        .tables
        .iter()
        .filter(|table| !table.passed())
        .map(|table| {
            let columns: Vec<_> = table
                .different
                .iter()
                .map(|(name, n)| (name.as_str(), *n))
                .collect();
            (table.name.as_str(), table.missing, table.extra, columns)
        })
        .collect();
    // One balance changes three columns, because SQLite calculates two of them from the first.
    let balance = vec![
        ("end_balance", 1),
        ("end_cash_balance", 1),
        ("start_balance", 1),
        ("start_cash_balance", 1),
    ];
    assert_eq!(
        found,
        [
            ("accounts", 0, 0, vec![("created_at", 1)]),
            ("balances", 0, 0, balance),
            ("entries", 0, 0, vec![("amount", 1)]),
            ("invite_codes", 0, 1, vec![]),
            ("tags", 1, 0, vec![]),
            ("users", 0, 0, vec![("last_name", 1)]),
        ]
    );
}

#[test]
fn postgres_is_only_read() {
    let Some(source) = demo() else { return };
    let mut postgres = Postgres::connect(&source).unwrap();
    postgres.query("DELETE FROM tags RETURNING 1").unwrap();
    let error = postgres.next_row().unwrap_err().to_string();
    assert!(error.contains("read-only transaction"), "{error}");
}

/// Columns, defaults, keys, indexes and references must be the same on both sides. The import checks the types.
#[test]
fn schema_is_the_same() {
    let Some(source) = demo() else { return };
    let mut postgres = Postgres::connect(&source).unwrap();
    let file = new_file("schema.sqlite3");
    let sqlite = Database::create(&file).unwrap().writer;

    let columns = same(
        &mut postgres,
        "SELECT concat_ws(' ', c.relname, a.attnum, a.attname, a.attnotnull::int, (a.attgenerated <> '')::int,
                (a.attgenerated = '' AND coalesce(pg_get_expr(d.adbin, d.adrelid) NOT LIKE 'nextval%', false))::int,
                (a.attnum = i.indkey[0])::int)
         FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
         JOIN pg_index i ON i.indrelid = c.oid AND i.indisprimary
         LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
         WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r'",
        &sqlite,
        "SELECT concat_ws(' ', m.name,
                row_number() OVER (PARTITION BY m.name ORDER BY c.cid), c.name, c.\"notnull\", c.hidden <> 0,
                c.dflt_value IS NOT NULL, c.pk)
         FROM sqlite_schema m JOIN pragma_table_xinfo(m.name) c
         WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\'",
    );
    let references = same(
        &mut postgres,
        "SELECT concat_ws(' ', conrelid::regclass, a.attname, confrelid::regclass, p.attname,
                CASE confdeltype WHEN 'a' THEN 'NO ACTION' WHEN 'c' THEN 'CASCADE' WHEN 'n' THEN 'SET NULL' ELSE '?' END)
         FROM pg_constraint JOIN pg_attribute a ON a.attrelid = conrelid AND a.attnum = conkey[1]
         JOIN pg_attribute p ON p.attrelid = confrelid AND p.attnum = confkey[1]
         WHERE contype = 'f' AND connamespace = 'public'::regnamespace",
        &sqlite,
        "SELECT concat_ws(' ', m.name, f.\"from\", f.\"table\", f.\"to\", f.on_delete)
         FROM sqlite_schema m JOIN pragma_foreign_key_list(m.name) f WHERE m.type = 'table'",
    );
    // Calculated index columns have no name. Both sides show them as '?'.
    let indexes = same(
        &mut postgres,
        "SELECT concat_ws(' ', t.relname, c.relname, i.indisunique::int, (i.indpred IS NOT NULL)::int,
                (SELECT string_agg(coalesce(a.attname, '?') || CASE WHEN i.indoption[k.n - 1] & 1 = 1 THEN ' desc' ELSE '' END, ',' ORDER BY k.n)
                 FROM unnest(i.indkey) WITH ORDINALITY k(attnum, n) LEFT JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = k.attnum AND k.attnum > 0))
         FROM pg_index i JOIN pg_class c ON c.oid = i.indexrelid JOIN pg_class t ON t.oid = i.indrelid
         WHERE t.relnamespace = 'public'::regnamespace AND NOT i.indisprimary",
        &sqlite,
        "SELECT concat_ws(' ', m.name, i.name, i.\"unique\", i.partial,
                (SELECT group_concat(coalesce(k.name, '?') || iif(k.\"desc\", ' desc', ''), ',' ORDER BY k.seqno) FROM pragma_index_xinfo(i.name) k WHERE k.key))
         FROM sqlite_schema m JOIN pragma_index_list(m.name) i WHERE m.type = 'table' AND i.origin = 'c'",
    );
    assert_eq!((columns, references, indexes), (596, 53, 115));
}

/// Runs a query with one column on both sides, and returns the number of rows if they are the same.
fn same(
    postgres: &mut Postgres,
    postgres_sql: &str,
    sqlite: &Connection,
    sqlite_sql: &str,
) -> usize {
    let mut expected = BTreeSet::new();
    postgres.query(postgres_sql).unwrap();
    while let Some(row) = postgres.next_row().unwrap() {
        expected.insert(row.text(0).unwrap().to_owned());
    }
    let mut statement = sqlite.prepare(sqlite_sql).unwrap();
    let actual: BTreeSet<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let difference: Vec<_> = expected.symmetric_difference(&actual).collect();
    assert!(difference.is_empty(), "{difference:#?}");
    actual.len()
}
