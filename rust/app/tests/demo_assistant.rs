//! Compares what the lookup functions of the chat return with what they return in the Rails app, on the demo data:
//! `assistant.json`, which `rust/reference/assistant_results.rb` makes. Skipped without that file.

mod demo;

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::PathBuf;

use app::db::Database;
use app::import::import;
use app::model::assistant;
use app::model::family::Family;
use serde_json::Value;

fn results() -> Option<Value> {
    let home = std::env::var_os("REFERENCE_DIR").map(PathBuf::from);
    let home = home.or_else(|| Some(std::env::home_dir()?.join("maybe-reference")))?;
    let file = home.join("demo/assistant.json");
    let Ok(text) = std::fs::read_to_string(&file) else {
        let _ = writeln!(
            io::stderr(),
            "SKIPPED: no {}. See rust/reference/assistant_results.rb",
            file.display()
        );
        return None;
    };
    Some(serde_json::from_str(&text).unwrap())
}

/// Every value that is different, with its place.
fn differences(place: &str, ours: &Value, theirs: &Value, found: &mut Vec<String>) {
    match (ours, theirs) {
        (Value::Object(a), Value::Object(b)) => {
            let names: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
            for name in names {
                let none = Value::Null;
                let (a, b) = (a.get(name).unwrap_or(&none), b.get(name).unwrap_or(&none));
                differences(&format!("{place}.{name}"), a, b, found);
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (position, (a, b)) in a.iter().zip(b).enumerate() {
                differences(&format!("{place}[{position}]"), a, b, found);
            }
        }
        _ if ours == theirs => {}
        // Rails writes amounts as "12.0", and the app as "12".
        (Value::String(a), Value::String(b))
            if a.trim_end_matches(".0") == b.trim_end_matches(".0") => {}
        _ => found.push(format!("{place}: {ours} instead of {theirs}")),
    }
}

/// Lists whose order says nothing, such as accounts, are put in the order of their names.
fn sorted(mut answer: Value) -> Value {
    for list in ["/accounts", "/income/by_category", "/expense/by_category"] {
        if let Some(Value::Array(rows)) = answer.pointer_mut(list) {
            rows.sort_by_key(|row| (row["name"].to_string(), row.to_string()));
            for row in rows {
                if let Some(Value::Array(inner)) = row.get_mut("subcategory_totals") {
                    inner.sort_by_key(|row| row["name"].to_string());
                }
            }
        }
    }
    if let Some(Value::Array(rows)) = answer.pointer_mut("/transactions") {
        for row in rows.iter_mut() {
            if let Some(Value::Array(tags)) = row.get_mut("tags") {
                tags.sort_by_key(Value::to_string);
            }
        }
        rows.sort_by_key(Value::to_string);
    }
    answer
}

#[test]
fn the_functions_of_the_chat_answer_like_rails() {
    let (Some(theirs), Some(source)) = (results(), demo::demo()) else {
        return;
    };
    let file = demo::new_file("assistant.sqlite3");
    assert!(import(&source, &file).unwrap().passed());
    let db = Database::open(&file).unwrap().writer;

    let mut found = Vec::new();
    let mut compared = 0;
    for household in theirs.as_array().unwrap() {
        let id = household["family"].as_str().unwrap().parse().unwrap();
        let family = Family::find(&db, id).unwrap();
        for (number, asked) in household["answers"].as_array().unwrap().iter().enumerate() {
            let name = asked["name"].as_str().unwrap();
            let arguments = asked["arguments"].to_string();
            let ours = assistant::call(&db, &family, name, &arguments).unwrap();
            let place = format!("{} {number} {name}", family.currency);
            differences(
                &place,
                &sorted(ours),
                &sorted(asked["answer"].clone()),
                &mut found,
            );
            compared += 1;
        }
    }
    let _ = std::fs::remove_file(&file);
    let _ = writeln!(
        io::stderr(),
        "compared {compared} answers with Rails, {} values differ",
        found.len()
    );
    for line in found.iter().take(40) {
        let _ = writeln!(io::stderr(), "{line}");
    }
    assert!(compared > 0 && found.is_empty());
}
