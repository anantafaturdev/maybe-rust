//! Exports the demo households and compares the files with those of the Rails app, which `./reference capture demo`
//! saves. Skipped without them, or when the reference stack is not running.

mod demo;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::PathBuf;

use app::db::Database;
use app::import::import;
use app::model::export;
use app::model::family::{self, Family};
use demo::{demo, new_file};
use serde_json::Value;

fn results() -> Option<PathBuf> {
    let folder = std::env::var_os("REFERENCE_RESULTS")
        .map(PathBuf::from)
        .or_else(|| {
            let home = PathBuf::from(std::env::var_os("HOME")?);
            Some(home.join("maybe-reference/demo/a"))
        })?;
    let folder = folder.join("export");
    if !folder.is_dir() {
        let _ = writeln!(io::stderr(), "SKIPPED: no export in {}", folder.display());
        return None;
    }
    Some(folder)
}

/// The lines of a CSV file, sorted, because the order of the Rails app follows ids that both share anyway.
fn csv_lines(text: &str) -> Vec<Vec<String>> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .from_reader(text.as_bytes());
    let mut lines: Vec<Vec<String>> = reader
        .records()
        .map(|record| record.unwrap().iter().map(str::to_owned).collect())
        .collect();
    lines.sort();
    lines
}

/// The tags of a transaction have no order of their own, so they are compared in any.
fn sort_tags(mut lines: Vec<Vec<String>>) -> Vec<Vec<String>> {
    for line in &mut lines {
        let mut tags: Vec<&str> = line[5].split(',').collect();
        tags.sort_unstable();
        line[5] = tags.join(",");
    }
    lines.sort();
    lines
}

/// The objects of all.ndjson, by kind and id. What a sync changes after the input was copied is left out.
fn objects(text: &str) -> BTreeMap<(String, String), Value> {
    text.lines()
        .map(|line| {
            let mut object: Value = serde_json::from_str(line).unwrap();
            let kind = object["type"].as_str().unwrap().to_owned();
            let id = object["data"]["id"].as_str().unwrap().to_owned();
            if let Some(tags) = object["data"]["tag_ids"].as_array_mut() {
                tags.sort_by_key(Value::to_string);
            }
            if kind == "Account" {
                for changed in ["updated_at", "balance", "cash_balance"] {
                    object["data"][changed] = Value::Null;
                }
            }
            ((kind, id), object)
        })
        .collect()
}

#[test]
fn the_files_are_those_of_the_rails_app() {
    let Some(source) = demo() else { return };
    let Some(results) = results() else { return };
    let file = new_file("export.sqlite3");
    assert!(import(&source, &file).unwrap().passed());
    let db = Database::open(&file).unwrap().writer;

    let mut households: Vec<Family> = family::ids(&db)
        .unwrap()
        .into_iter()
        .map(|id| Family::find(&db, id).unwrap())
        .collect();
    assert_eq!(households.len(), 2);
    households.sort_by_key(|family| family.currency != "USD");

    for (number, family) in households.iter().enumerate() {
        let theirs = results.join(format!("family-{}", number + 1));
        let path = new_file(&format!("export-{number}.zip"));
        export::write(&db, family, File::create(&path).unwrap()).unwrap();
        let mut zip = zip::ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let mut read = |name: &str| {
            let mut text = String::new();
            zip.by_name(name)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            text
        };
        for name in ["transactions.csv", "trades.csv", "categories.csv"] {
            let (ours, theirs) = (
                csv_lines(&read(name)),
                csv_lines(&fs::read_to_string(theirs.join(name)).unwrap()),
            );
            let (ours, theirs) = if name == "transactions.csv" {
                (sort_tags(ours), sort_tags(theirs))
            } else {
                (ours, theirs)
            };
            assert_eq!(ours.len(), theirs.len(), "{name}");
            let different = ours.iter().zip(&theirs).find(|(a, b)| a != b);
            assert_eq!(different, None, "{name}");
        }
        // Balances of accounts are those after a sync in the capture, so only the rest of each line is compared.
        let without_balance = |text: String| {
            let mut lines = csv_lines(&text);
            lines.iter_mut().for_each(|line| line[4].clear());
            lines.sort();
            lines
        };
        let ours = without_balance(read("accounts.csv"));
        assert_eq!(
            ours,
            without_balance(fs::read_to_string(theirs.join("accounts.csv")).unwrap())
        );

        let ours = objects(&read("all.ndjson"));
        let theirs = objects(&fs::read_to_string(theirs.join("all.ndjson")).unwrap());
        // The Rails app makes a budget when its page is opened, which the capture did.
        let is_made_by_a_page = |kind: &str| kind == "Budget" || kind == "BudgetCategory";
        let missing: Vec<_> = theirs
            .keys()
            .filter(|key| !ours.contains_key(*key) && !is_made_by_a_page(&key.0))
            .take(3)
            .collect();
        let extra: Vec<_> = ours
            .keys()
            .filter(|key| !theirs.contains_key(*key))
            .take(3)
            .collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "missing {missing:?}, extra {extra:?}"
        );
        let different = ours.iter().find(|(key, value)| theirs[*key] != **value);
        if let Some((key, value)) = different {
            panic!("{key:?}\nours   {value}\ntheirs {}", theirs[key]);
        }
    }
}
