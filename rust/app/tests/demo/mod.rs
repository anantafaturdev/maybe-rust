//! Where the tests with the demo data get it from.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use app::import::Source;
use jiff::civil::{Date, date};

/// The day on which Rails calculated the demo data. Copies of live data have their own, see `demo_totals.rs`.
#[allow(dead_code)] // not every test needs it
pub const TODAY: Date = date(2026, 12, 26);

/// Condition for the holdings that can be calculated: all but those that the bank of a linked account reports today.
#[allow(dead_code)] // not every test needs it
pub fn calculated(today: Date) -> String {
    format!(
        "date < '{today}' OR account_id IN (SELECT id FROM accounts WHERE plaid_account_id IS NULL)"
    )
}

/// Says why a test compares nothing. That is an error with REFERENCE_REQUIRED=1, so that a check that has to compare
/// something, such as `side-by-side.sh`, cannot pass without doing it.
pub fn skip(reason: &str) {
    let is_required = std::env::var("REFERENCE_REQUIRED").is_ok_and(|value| value == "1");
    assert!(!is_required, "REFERENCE_REQUIRED=1, but {reason}");
    // Written directly, because `eprintln!` is hidden when a test passes.
    let _ = writeln!(io::stderr(), "SKIPPED: {reason}");
}

/// Something in the private folder of the reference app, such as `demo/a`.
#[allow(dead_code)] // not every test needs it
pub fn saved(name: &str) -> PathBuf {
    let home = std::env::var_os("REFERENCE_DIR").map(PathBuf::from);
    let home = home.or_else(|| Some(std::env::home_dir()?.join("maybe-reference")));
    home.expect("a home directory").join(name)
}

/// What `./reference capture demo a` saved, or another folder with REFERENCE_RESULTS.
#[allow(dead_code)] // not every test needs it
pub fn results() -> PathBuf {
    std::env::var_os("REFERENCE_RESULTS").map_or_else(|| saved("demo/a"), PathBuf::from)
}

/// The untouched demo data. `./reference up` copies it to the database that the app works in, which tests change.
pub fn demo() -> Option<Source> {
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
        skip(&format!(
            "{container} is not running. Start it with: cd rust/reference && ./reference up demo"
        ));
        return None;
    }
    Some(Source {
        container: Some(container),
        database: Some("input_demo".into()),
    })
}

pub fn new_file(name: &str) -> PathBuf {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_file(&file);
    file
}
