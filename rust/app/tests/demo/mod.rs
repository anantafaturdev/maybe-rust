//! Where the tests with the demo data get it from.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use app::import::Source;

/// Condition for the holdings that can be calculated: all but those that the bank of a linked account reports today.
#[allow(dead_code)] // not every test needs it
pub const CALCULATED: &str =
    "date < '2026-12-26' OR account_id IN (SELECT id FROM accounts WHERE plaid_account_id IS NULL)";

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

pub fn new_file(name: &str) -> PathBuf {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_file(&file);
    file
}
