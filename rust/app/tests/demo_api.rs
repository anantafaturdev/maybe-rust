//! Compares the answers of the API with those of the Rails app on the demo data, which `./reference capture demo`
//! saves. Skipped without them.

mod demo;

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use app::import::import;
use serde_json::Value;

/// The demo households and their keys, as in `rust/reference/demo_data.rb`.
const FAMILIES: [(&str, &str); 2] = [("family-1", "demo-key-usd"), ("family-2", "demo-key-idr")];

fn captured() -> Option<PathBuf> {
    let home = std::env::var_os("REFERENCE_DIR").map(PathBuf::from);
    let home = home.or_else(|| Some(std::env::home_dir()?.join("maybe-reference")))?;
    let folder = home.join("demo/a/api");
    if !folder.is_dir() {
        let _ = writeln!(
            io::stderr(),
            "SKIPPED: no {}. See rust/reference/README.md",
            folder.display()
        );
        return None;
    }
    Some(folder)
}

/// The address that a saved answer is of, from its file name.
fn address(name: &str) -> Option<String> {
    // Their numbers change with every request.
    if matches!(name, "usage" | "no_key" | "wrong_key") {
        return None;
    }
    let (start, rest) = name.split_once('_').unwrap_or((name, ""));
    let rest = rest.replace("ids_=", "ids%5B%5D=").replace("a_25", "a%25");
    Some(match rest.as_str() {
        "" => format!("/{start}"),
        query if query.contains('=') => format!("/{start}?{query}"),
        id => format!("/{start}/{id}"),
    })
}

fn get(port: u16, path: &str, key: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "GET /api/v1{path} HTTP/1.1\r\nHost: maybe.test\r\nConnection: close\r\nX-Api-Key: {key}\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let (headers, body) = answer.split_once("\r\n\r\n").unwrap();
    let body = serde_json::from_str(body).unwrap_or_else(|_| Value::String(body.to_owned()));
    (headers[9..12].parse().unwrap(), body)
}

#[test]
fn the_api_answers_like_the_rails_app() {
    let (Some(folder), Some(source)) = (captured(), demo::demo()) else {
        return;
    };
    let file = demo::new_file("demo-api.sqlite3");
    // The server of an earlier run was killed, so its journal can still be there.
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", file.display()));
    }
    import(&source, &file).unwrap();
    let keys = Command::new("python3")
        .arg("-I")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../reference/demo_keys.py"
        ))
        .arg(&file)
        .status()
        .unwrap();
    assert!(keys.success());

    let mut server = Command::new(env!("CARGO_BIN_EXE_app"))
        .arg("serve")
        .arg(&file)
        .env_clear()
        .envs([("PORT", "0"), ("HTTPS", "false")])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let port: u16 = lines
        .find_map(|line| {
            let line = line.unwrap();
            let (_, address) = line.split_once("listening on ")?;
            address.split(',').next()?.rsplit(':').next()?.parse().ok()
        })
        .unwrap();

    let (mut compared, mut different) = (0, Vec::new());
    for (family, key) in FAMILIES {
        for saved in fs::read_dir(folder.join(family)).unwrap() {
            let saved = saved.unwrap().path();
            let name = saved.file_stem().unwrap().to_str().unwrap();
            let Some(path) = address(name) else {
                continue;
            };
            let theirs: Value = serde_json::from_str(&fs::read_to_string(&saved).unwrap()).unwrap();
            let (status, mut ours) = get(port, &path, key);
            // With a filter by tag, Rails shows only that tag of each transaction. The app shows all of them,
            // because a program that sends the list back would remove the others.
            if let Some((_, tag)) = path.split_once("tag_ids%5B%5D=") {
                for row in ours["transactions"].as_array_mut().unwrap() {
                    row["tags"]
                        .as_array_mut()
                        .unwrap()
                        .retain(|known| known["id"] == tag);
                }
            }
            compared += 1;
            let found = different.len();
            if u64::from(status) != theirs["status"].as_u64().unwrap() {
                different.push(format!("{family} {path}: status {status}"));
            }
            differences(
                &format!("{family} {path} "),
                &ours,
                &theirs["body"],
                &mut different,
            );
            different.truncate(found + 5);
        }
    }
    let _ = server.kill();
    let _ = server.wait();
    assert!(compared > 30, "only {compared}");
    assert!(
        different.is_empty(),
        "of {compared} answers:\n{}",
        different.join("\n")
    );
}

fn differences(place: &str, ours: &Value, theirs: &Value, found: &mut Vec<String>) {
    match (ours, theirs) {
        (Value::Object(a), Value::Object(b)) => {
            for name in a
                .keys()
                .chain(b.keys().filter(|name| !a.contains_key(*name)))
            {
                let none = Value::String("(missing)".into());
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
        _ => found.push(format!("{place}: {ours} instead of {theirs}")),
    }
}
