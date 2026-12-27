use std::env;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use chrono::Local;
use regex::Regex;
use serde_json::json;

const ENV_FILE: &str = "/etc/maybe-bca.env";
const MAX_ANSWER: u64 = 10 * 1024 * 1024;

fn main() -> ExitCode {
    match run() {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Load credentials from the env file.
    let env_file = fs::read_to_string(ENV_FILE)?;
    for line in env_file.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            env::set_var(key.trim(), value.trim());
        }
    }
    let user_id = env::var("BCA_USER_ID")?;
    let pin = env::var("BCA_PIN")?;

    // Agent keeps cookies automatically.
    let agent = ureq::Agent::new_with_defaults();

    // 1. GET the login page to start a session.
    let _ = agent
        .get("https://m.klikbca.com/login.jsp")
        .call()
        .map_err(|e| format!("login page: {e}"))?;

    // 2. POST the login credentials.
    let login = agent
        .post("https://m.klikbca.com/authentication.do")
        .send_form(vec![
            ("txt_user_id", &user_id),
            ("txt_pswd", &pin),
            ("value(actions)", &String::from("login")),
            ("value(user_id)", &user_id),
            ("value(pswd)", &pin),
            ("value(mobile)", &String::from("true")),
            ("mobile", &String::from("true")),
            ("value(Submit)", &String::from("LOGIN")),
            ("value(f)", &String::from("")),
        ])
        .map_err(|e| format!("login POST: {e}"))?;
    // The login may still show an error page; check the status.
    if login.status().as_u16() >= 400 {
        return Err(format!("login failed with status {}", login.status()).into());
    }

    // 3. Fetch the statement page.
    let mut statement = agent
        .get("https://m.klikbca.com/statement")
        .call()
        .map_err(|e| format!("statement fetch: {e}"))?;
    let body = statement
        .body_mut()
        .with_config()
        .limit(MAX_ANSWER)
        .read_to_string()?;

    // 4. Parse the simple WAP HTML: extract opening, closing and rows.
    let opening_re = Regex::new(r"Opening[^<]*<[^>]*>([^<]+)<")?;
    let closing_re = Regex::new(r"Closing[^<]*<[^>]*>([^<]+)<")?;
    let row_re = Regex::new(r"<tr[^>]*>(.*?)</tr>")?;

    let mut opening = String::new();
    let mut closing = String::new();
    if let Some(m) = opening_re.captures(&body) {
        opening = m[1].trim().to_string();
    }
    if let Some(m) = closing_re.captures(&body) {
        closing = m[1].trim().to_string();
    }

    let mut rows: Vec<serde_json::Value> = Vec::new();
    for cap in row_re.captures_iter(&body) {
        let row = &cap[0];
        // Each row: <td>date</td><td>amount</td><td>direction</td><td>description</td>
        // We'll grab the first four td contents.
        let cells = Regex::new(r"<td[^>]*>(.*?)</td>")
            .unwrap()
            .captures_iter(row)
            .map(|c| c[1].trim().to_string())
            .collect::<Vec<String>>();
        if cells.len() >= 4 {
            rows.push(json!({
                "date": cells[0],
                "amount": cells[1],
                "direction": cells[2],
                "description": cells[3],
            }));
        }
    }

    // 5. Write the JSON file to /var/lib/maybe-bca (which is mounted to /bca/).
    let json = json!({
        "version": 1,
        "opening": opening,
        "closing": closing,
        "rows": rows,
    });

    let out_dir = Path::new("/var/lib/maybe-bca");
    fs::create_dir_all(out_dir)?;
    let out_path = out_dir.join(format!("{}.json", Local::now().format("%Y-%m-%d")));
    let mut f = fs::File::create(&out_path)?;
    f.write_all(serde_json::to_string_pretty(&json)?.as_bytes())?;
    Ok(())
}
