use std::env;
use std::fmt;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use chrono::{Datelike, Duration as ChronoDuration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

const USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Mobile Safari/537.36";
const DEFAULT_BASE: &str = "https://m.klikbca.com";
const MAX_ANSWER: u64 = 10 * 1024 * 1024;
const DAYS: i64 = 7;

#[derive(Debug)]
struct Problem(String);

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Problem {}

impl From<String> for Problem {
    fn from(value: String) -> Self {
        Problem(value)
    }
}

impl From<&str> for Problem {
    fn from(value: &str) -> Self {
        Problem(value.to_string())
    }
}

#[derive(Serialize)]
struct StatementFile {
    version: u32,
    made_at: String,
    from: String,
    to: String,
    opening: String,
    closing: String,
    rows: Vec<RowOut>,
}

#[derive(Serialize)]
struct RowOut {
    date: Option<String>,
    amount: String,
    direction: String,
    description: String,
}

#[derive(Serialize)]
struct ErrorFile {
    version: u32,
    made_at: String,
    error: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Row {
    date: Option<String>,
    amount: String,
    direction: String,
    description: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Statement {
    from: String,
    to: String,
    opening: String,
    closing: String,
    rows: Vec<Row>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaywrightCookie {
    name: String,
    value: String,
    #[serde(default)]
    domain: String,
    #[serde(default = "default_path")]
    path: String,
    #[serde(default)]
    secure: bool,
    #[serde(default)]
    expires: Option<f64>,
}

fn default_path() -> String {
    "/".to_string()
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            let message = problem.to_string();
            if let Err(write_error) = write_error(&message) {
                eprintln!("error: {message} (and the failure could not be saved: {write_error})");
            } else {
                eprintln!("error: {message}");
            }
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Problem> {
    let inbox = PathBuf::from(env::var("INBOX").unwrap_or_else(|_| "/inbox".to_string()));
    let now = now_utc()?;
    let made_at = format_iso_millis(now);
    let jkt = now + ChronoDuration::hours(7);
    let to = jkt.date_naive();
    let from = to - ChronoDuration::days(DAYS - 1);

    let statement = if let Ok(html_file) = env::var("BCA_STMT_HTML") {
        let html = fs::read_to_string(&html_file).map_err(|e| format!("the statement file cannot be read: {e}"))?;
        parse_statement(&html, from, to)?
    } else {
        fetch_statement(from, to)?
    };

    let file = StatementFile {
        version: 1,
        made_at,
        from: statement.from,
        to: statement.to,
        opening: statement.opening,
        closing: statement.closing,
        rows: statement.rows.into_iter().map(|row| RowOut {
            date: row.date,
            amount: row.amount,
            direction: row.direction,
            description: row.description,
        }).collect(),
    };
    let text = serde_json::to_string(&file).map_err(|_| "the statement cannot be written")?;
    write_atomic(&inbox, &text, &format_iso_for_file(now))?;
    Ok(())
}

fn now_utc() -> Result<chrono::DateTime<Utc>, Problem> {
    if let Ok(raw) = env::var("BCA_NOW") {
        let parsed = chrono::DateTime::parse_from_rfc3339(&raw)
            .map_err(|_| "BCA_NOW is not a date")?;
        return Ok(parsed.with_timezone(&Utc));
    }
    Ok(Utc::now())
}

fn format_iso_millis(now: chrono::DateTime<Utc>) -> String {
    now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

fn format_iso_for_file(now: chrono::DateTime<Utc>) -> String {
    format!("{}.json", now.format("%Y%m%dT%H%M%S%3fZ"))
}

fn write_error(message: &str) -> Result<(), Problem> {
    let inbox = PathBuf::from(env::var("INBOX").unwrap_or_else(|_| "/inbox".to_string()));
    let now = now_utc().unwrap_or_else(|_| Utc::now());
    let file = ErrorFile {
        version: 1,
        made_at: format_iso_millis(now),
        error: message.to_string(),
    };
    let text = serde_json::to_string(&file).map_err(|_| "the result cannot be written")?;
    write_atomic(&inbox, &text, &format_iso_for_file(now))
}

fn write_atomic(inbox: &Path, text: &str, name: &str) -> Result<(), Problem> {
    fs::create_dir_all(inbox).map_err(|e| format!("the folder for the statement cannot be made: {e}"))?;
    let unfinished = inbox.join(format!(".{name}"));
    let file = inbox.join(name);
    let mut out = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&unfinished)
        .map_err(|e| format!("the file of the statement cannot be opened: {e}"))?;
    out.write_all(text.as_bytes())
        .map_err(|e| format!("the file of the statement cannot be written: {e}"))?;
    out.sync_all().ok();
    drop(out);
    fs::rename(&unfinished, &file).map_err(|e| format!("the file of the statement cannot be renamed: {e}"))?;
    Ok(())
}

fn base_url() -> String {
    env::var("BCA_BASE").unwrap_or_else(|_| DEFAULT_BASE.to_string()).trim_end_matches('/').to_string()
}

fn host_of(base: &str) -> String {
    let rest = base
        .strip_prefix("https://")
        .or_else(|| base.strip_prefix("http://"))
        .unwrap_or(base);
    rest.split('/').next().unwrap_or("").split(':').next().unwrap_or("").to_string()
}

fn domain_matches(domain: &str, host: &str) -> bool {
    let d = domain.trim_start_matches('.').to_ascii_lowercase();
    let h = host.to_ascii_lowercase();
    h == d || h.ends_with(&format!(".{d}"))
}

fn load_cookies(path: &str, base: &str) -> Result<Vec<PlaywrightCookie>, Problem> {
    let text = fs::read_to_string(path).map_err(|_| "the session cookies cannot be read")?;
    let cookies: Vec<PlaywrightCookie> =
        serde_json::from_str(&text).map_err(|_| "the session cookies cannot be read")?;
    let host = host_of(base);
    let now = Utc::now().timestamp() as f64;
    let mut kept = Vec::new();
    for cookie in cookies {
        if !domain_matches(&cookie.domain, &host) {
            continue;
        }
        if let Some(expires) = cookie.expires {
            if expires > 0.0 && expires < now {
                continue;
            }
        }
        if cookie.name.is_empty() {
            continue;
        }
        kept.push(cookie);
    }
    if kept.is_empty() {
        return Err("the session cookies are empty".into());
    }
    Ok(kept)
}

fn fetch_statement(from: NaiveDate, to: NaiveDate) -> Result<Statement, Problem> {
    let base = base_url();
    let cookies_path = env::var("BCA_COOKIES").map_err(|_| "BCA_COOKIES is not set")?;
    let cookies = load_cookies(&cookies_path, &base)?;

    let config = ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        .timeout_global(Some(Duration::from_secs(30)))
        .build();
    let agent: ureq::Agent = config.into();

    let uri: ureq::http::Uri = format!("{base}/").parse().map_err(|_| "the bank address cannot be read")?;
    {
        let mut jar = agent.cookie_jar_lock();
        for cookie in &cookies {
            let mut text = format!("{}={}; Path={}", cookie.name, cookie.value, cookie.path);
            if cookie.secure {
                text.push_str("; Secure");
            }
            let parsed = ureq::Cookie::parse(text, &uri)
                .map_err(|_| "the session cookies cannot be used")?;
            jar.insert(parsed, &uri).map_err(|_| "the session cookies cannot be used")?;
        }
    }

    let result = fetch_statement_html(&agent, &base, from, to)
        .and_then(|html| parse_statement(&html, from, to));
    if logout(&agent, &base).is_err() {
        eprintln!("warning: the logout failed; the session ends by itself after some minutes");
    }
    result
}

/// Signs out, so that BCA's one session is free again for the next run or for a person.
fn logout(agent: &ureq::Agent, base: &str) -> Result<(), Problem> {
    let url = format!("{base}/authentication.do?value(actions)=logout");
    let mut response = agent
        .get(&url)
        .header("Referer", &format!("{base}/login.jsp"))
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Accept-Language", "id-ID,id;q=0.9,en;q=0.8")
        .call()
        .map_err(|_| "the logout did not work")?;
    let status = response.status().as_u16();
    let _ = response.body_mut().with_config().limit(MAX_ANSWER).read_to_string();
    if status >= 400 {
        return Err("the logout did not work".into());
    }
    Ok(())
}

fn read_response(mut response: ureq::http::Response<ureq::Body>) -> Result<(u16, String), Problem> {
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_ANSWER)
        .read_to_string()
        .map_err(|_| "the answer of the bank cannot be read")?;
    Ok((status, body))
}

fn rejected_session(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    (lower.contains("window.location") && lower.contains("ibank.klikbca.com"))
        || lower.contains("txt_user_id")
        || lower.contains("silakan masukkan")
        || lower.contains("value(actions)=block")
        || lower.contains("302 moved temporarily")
}

fn fetch_statement_html(
    agent: &ureq::Agent,
    base: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<String, Problem> {
    let login_referer = format!("{base}/authentication.do");
    let info_url = format!("{base}/menu.do?value(actions)=acctinfo");
    let statement_url = format!("{base}/accountstmt.do?value(actions)=acct_stmt");
    let view_url = format!("{base}/accountstmt.do?value(actions)=acctstmtview");

    // After login the site serves the account menu and then the statement form by POST.
    let response = agent
        .post(&info_url)
        .header("Referer", &login_referer)
        .header("Origin", base)
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Accept-Language", "id-ID,id;q=0.9,en;q=0.8")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send("")
        .map_err(|_| "the account information page cannot be opened")?;
    let (status, info_page) = read_response(response)?;
    if status >= 300 && status < 400 {
        return Err("the session was not accepted by the bank".into());
    }
    if status >= 400 {
        return Err("the account information page cannot be opened".into());
    }
    if rejected_session(&info_page) {
        return Err("the session was not accepted by the bank".into());
    }

    let response = agent
        .post(&statement_url)
        .header("Referer", &info_url)
        .header("Origin", base)
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Accept-Language", "id-ID,id;q=0.9,en;q=0.8")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send("")
        .map_err(|_| "the statement page cannot be opened")?;
    let (status, form_page) = read_response(response)?;
    if status >= 300 && status < 400 {
        return Err("the session was not accepted by the bank".into());
    }
    if status >= 400 {
        return Err("the statement page cannot be opened".into());
    }
    if rejected_session(&form_page) {
        return Err("the session was not accepted by the bank".into());
    }

    let fields = statement_form_fields(&form_page, from, to)?;
    let action = statement_form_action(&form_page, base).unwrap_or(view_url);
    let refs: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let response = agent
        .post(&action)
        .header("Referer", &statement_url)
        .header("Origin", base)
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Accept-Language", "id-ID,id;q=0.9,en;q=0.8")
        .send_form(refs)
        .map_err(|_| "the statement cannot be requested")?;
    let (status, html) = read_response(response)?;
    if status >= 300 && status < 400 {
        return Err("the session was not accepted by the bank".into());
    }
    if status >= 400 {
        return Err("the statement cannot be requested".into());
    }
    if rejected_session(&html) {
        return Err("the session was not accepted by the bank".into());
    }
    Ok(html)
}

fn absolute_url(value: &str, base: &str) -> String {
    if value.starts_with("http://") || value.starts_with("https://") {
        value.to_string()
    } else if let Some(rest) = value.strip_prefix('/') {
        format!("{base}/{rest}")
    } else {
        format!("{base}/{value}")
    }
}

/// The markup without comments and scripts, so old or sketched controls are not sent.
fn without_comments_and_scripts(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0;
    while i < bytes.len() {
        if lower[i..].starts_with("<!--") {
            if let Some(end) = lower[i + 4..].find("-->") {
                i = i + 4 + end + 3;
            } else {
                break;
            }
        } else if lower[i..].starts_with("<script") || lower[i..].starts_with("<style") {
            let name = if lower[i..].starts_with("<script") { "script" } else { "style" };
            let closing = format!("</{name}");
            if let Some(end) = lower[i..].find(&closing) {
                if let Some(gt) = lower[i + end..].find('>') {
                    i = i + end + gt + 1;
                } else {
                    break;
                }
            } else {
                break;
            }
        } else if bytes[i] == b'<' {
            out.push('<');
            i += 1;
        } else {
            let next = lower[i..].find('<').map(|p| i + p).unwrap_or(bytes.len());
            out.push_str(&html[i..next]);
            i = next;
        }
    }
    out
}

/// The opening tag and the content of the statement form.
fn statement_form_parts(html: &str) -> Option<(String, String)> {
    let clean = without_comments_and_scripts(html);
    let lower = clean.to_ascii_lowercase();
    let mut offset = 0;
    let mut fallback: Option<(String, String)> = None;
    while let Some(pos) = lower[offset..].find("<form") {
        let start = offset + pos;
        let after = start + 5;
        if let Some(ch) = lower[after..].chars().next() {
            if !ch.is_whitespace() && ch != '>' && ch != '/' {
                offset = after;
                continue;
            }
        }
        let Some(rel_end) = find_tag_end(&lower[start..]) else { break };
        let tag_end = start + rel_end;
        let Some(close_rel) = lower[tag_end..].find("</form>") else { break };
        let close = tag_end + close_rel;
        let tag = clean[start..=tag_end].to_string();
        let inner = clean[tag_end + 1..close].to_string();
        if attr(&tag, "name").as_deref() == Some("iBankForm") {
            return Some((tag, inner));
        }
        if fallback.is_none() {
            fallback = Some((tag, inner));
        }
        offset = close + "</form>".len();
    }
    fallback
}

fn statement_form_action(html: &str, base: &str) -> Option<String> {
    let (tag, _) = statement_form_parts(html)?;
    let action = attr(&tag, "action")?;
    let value = action.trim();
    if value.is_empty() || value == "#" {
        return None;
    }
    Some(absolute_url(value, base))
}

/// The fields of the statement form, with the date selects set to the wanted days.
fn statement_form_fields(html: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<(String, String)>, Problem> {
    let (_, form) = statement_form_parts(html)
        .ok_or_else(|| "the site is unfamiliar: the statement form is missing".to_string())?;
    let mut fields: Vec<(String, String)> = Vec::new();
    for input in tags(&form, "input") {
        let name = attr(&input, "name").unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let kind = attr(&input, "type").unwrap_or_else(|| "text".to_string()).to_ascii_lowercase();
        if kind == "submit" || kind == "button" || kind == "image" || kind == "reset" || kind == "file" {
            continue;
        }
        if (kind == "checkbox" || kind == "radio") && attr(&input, "checked").is_none() {
            continue;
        }
        fields.push((name, attr(&input, "value").unwrap_or_default()));
    }
    let selects = select_elements(&form);
    for (tag, inner) in &selects {
        let Some(name) = attr(tag, "name").filter(|name| !name.is_empty()) else { continue };
        let options = select_options(inner);
        let chosen = options.iter().find(|option| option.selected).or_else(|| options.first());
        if let Some(option) = chosen {
            fields.push((name, option.value.clone()));
        }
    }
    for (name, wanted) in [
        ("value(startDt)", from.day()),
        ("value(startMt)", from.month()),
        ("value(endDt)", to.day()),
        ("value(endMt)", to.month()),
    ] {
        let inner = selects
            .iter()
            .find(|(tag, _)| attr(tag, "name").as_deref() == Some(name))
            .map(|(_, inner)| inner.as_str())
            .ok_or_else(|| "the site is unfamiliar: the days of the statement cannot be chosen".to_string())?;
        let value = select_options(inner)
            .into_iter()
            .find(|option| option.value.trim().parse::<u32>().ok() == Some(wanted))
            .map(|option| option.value)
            .ok_or_else(|| "the site is unfamiliar: the days of the statement cannot be chosen".to_string())?;
        if let Some(field) = fields.iter_mut().find(|(field_name, _)| field_name == name) {
            field.1 = value;
        } else {
            fields.push((name.to_string(), value));
        }
    }
    // Without the years, the site takes the current one for both, and refuses a week that starts in December.
    for (name, wanted) in [("value(startYr)", from.year()), ("value(endYr)", to.year())] {
        let Some((_, inner)) = selects.iter().find(|(tag, _)| attr(tag, "name").as_deref() == Some(name)) else {
            continue;
        };
        let value = select_options(inner)
            .into_iter()
            .find(|option| option.value.trim().parse::<i32>().ok() == Some(wanted))
            .map(|option| option.value)
            .ok_or_else(|| "the site is unfamiliar: the year of the statement cannot be chosen".to_string())?;
        if let Some(field) = fields.iter_mut().find(|(field_name, _)| field_name == name) {
            field.1 = value;
        } else {
            fields.push((name.to_string(), value));
        }
    }
    Ok(fields)
}

fn select_elements(html: &str) -> Vec<(String, String)> {
    let lower = html.to_ascii_lowercase();
    let mut result = Vec::new();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find("<select") {
        let start = offset + pos;
        let after = start + 7;
        if let Some(ch) = lower[after..].chars().next() {
            if !ch.is_whitespace() && ch != '>' && ch != '/' {
                offset = after;
                continue;
            }
        }
        let Some(rel_end) = find_tag_end(&lower[start..]) else { break };
        let tag_end = start + rel_end;
        let Some(close_rel) = lower[tag_end..].find("</select>") else { break };
        let close = tag_end + close_rel;
        result.push((html[start..=tag_end].to_string(), html[tag_end + 1..close].to_string()));
        offset = close + "</select>".len();
    }
    result
}

fn tags(html: &str, name: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let needle = format!("<{name}");
    let mut result = Vec::new();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find(&needle) {
        let start = offset + pos;
        let after = start + needle.len();
        // Not <inputx
        if let Some(ch) = lower[after..].chars().next() {
            if !ch.is_whitespace() && ch != '>' && ch != '/' {
                offset = after;
                continue;
            }
        }
        if let Some(end_rel) = find_tag_end(&lower[start..]) {
            let end = start + end_rel;
            result.push(html[start..=end].to_string());
            offset = end + 1;
        } else {
            break;
        }
    }
    result
}

fn find_tag_end(lower_from_lt: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, ch) in lower_from_lt.char_indices() {
        if i == 0 {
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '>' {
            return Some(i);
        }
    }
    None
}

fn attr(tag: &str, wanted: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    // Skip the tag name.
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
        i += 1;
    }
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' || bytes[i] == b'/' {
            break;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' && bytes[i] != b'>' {
            i += 1;
        }
        let name = &lower[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i] as char;
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] as char != quote {
                    i += 1;
                }
                value = tag[start..i].to_string();
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                let start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                value = tag[start..i].trim_end_matches('/').to_string();
            }
        }
        if name == wanted {
            return Some(decode_entities(&value));
        }
    }
    None
}

struct SelectOption {
    value: String,
    selected: bool,
}

fn select_options(select: &str) -> Vec<SelectOption> {
    let lower = select.to_ascii_lowercase();
    let mut options = Vec::new();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find("<option") {
        let start = offset + pos;
        let after = start + 7;
        if let Some(ch) = lower[after..].chars().next() {
            if !ch.is_whitespace() && ch != '>' && ch != '/' {
                offset = after;
                continue;
            }
        }
        let Some(rel_end) = find_tag_end(&lower[start..]) else { break };
        let tag_end = start + rel_end;
        let tag = &select[start..=tag_end];
        let (close, next) = if let Some(close_rel) = lower[tag_end..].find("</option>") {
            (tag_end + close_rel, tag_end + close_rel + "</option>".len())
        } else if let Some(next_rel) = lower[tag_end..].find("<option") {
            (tag_end + next_rel, tag_end + next_rel)
        } else {
            (select.len(), select.len())
        };
        let text = decode_entities(&strip_tags(&select[tag_end + 1..close]));
        let value = attr(tag, "value").unwrap_or_else(|| text.clone());
        options.push(SelectOption { value, selected: attr(tag, "selected").is_some() });
        if next <= offset {
            break;
        }
        offset = next;
    }
    options
}

// ---------- HTML and statement parsing ----------

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Element { name: String, children: Vec<Node> },
}

impl Node {
    fn text(&self, out: &mut String) {
        match self {
            Node::Text(text) => out.push_str(text),
            Node::Element { name, children } => {
                match name.as_str() {
                    "br" => {
                        out.push('\n');
                        return;
                    }
                    "div" | "p" | "li" | "tr" | "table" => out.push('\n'),
                    _ => {}
                }
                for child in children {
                    child.text(out);
                }
                if matches!(name.as_str(), "div" | "p" | "li" | "tr" | "table") {
                    out.push('\n');
                }
            }
        }
    }

    fn has_descendant_element(&self, wanted: &str) -> bool {
        match self {
            Node::Text(_) => false,
            Node::Element { name: _, children } => {
                children.iter().any(|child| match child {
                    Node::Text(_) => false,
                    Node::Element { name: child_name, .. } => {
                        child_name == wanted || child.has_descendant_element(wanted)
                    }
                })
            }
        }
    }

    fn collect_rows(&self, rows: &mut Vec<Vec<Vec<String>>>) {
        if let Node::Element { name, children } = self {
            if name == "tr" && !self.has_descendant_element("table") {
                let mut cells = Vec::new();
                for child in children {
                    if let Node::Element { name: cell_name, children: cell_children } = child {
                        if cell_name == "td" || cell_name == "th" {
                            let mut text = String::new();
                            for node in cell_children {
                                node.text(&mut text);
                            }
                            cells.push(lines_of(&text));
                        }
                    }
                }
                rows.push(cells);
            }
            for child in children {
                child.collect_rows(rows);
            }
        }
    }
}

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

fn parse_html(html: &str) -> Node {
    let root = Node::Element { name: "#root".to_string(), children: Vec::new() };
    let mut stack: Vec<Node> = vec![root];
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if html[i..].starts_with("<!--") {
                if let Some(end) = html[i + 4..].find("-->") {
                    i = i + 4 + end + 3;
                } else {
                    i = bytes.len();
                }
                continue;
            }
            if html[i..].starts_with("<!") || html[i..].starts_with("<?") {
                if let Some(end) = html[i..].find('>') {
                    i += end + 1;
                } else {
                    i = bytes.len();
                }
                continue;
            }
            if html[i..].starts_with("</") {
                let name_start = i + 2;
                let name_end = html[name_start..]
                    .find(|c: char| c == '>' || c.is_whitespace())
                    .map(|p| name_start + p)
                    .unwrap_or(bytes.len());
                let name = lower[name_start..name_end].to_string();
                if let Some(end) = html[name_end..].find('>') {
                    i = name_end + end + 1;
                } else {
                    i = bytes.len();
                }
                if let Some(pos) = (1..stack.len()).rev().find(|&idx| {
                    matches!(&stack[idx], Node::Element { name: n, .. } if n == &name)
                }) {
                    while stack.len() - 1 > pos {
                        close_one(&mut stack);
                    }
                    close_one(&mut stack);
                }
                continue;
            }
            let Some(rel_end) = find_tag_end(&html[i..]) else {
                push_text(&mut stack, &html[i..]);
                break;
            };
            let end = i + rel_end;
            let tag_text = &html[i + 1..end];
            let self_closing = tag_text.trim_end().ends_with('/');
            let name: String = tag_text
                .trim_start_matches('/')
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != '/' && *c != '>')
                .collect::<String>()
                .to_ascii_lowercase();
            i = end + 1;
            if name.is_empty() {
                continue;
            }
            if name == "script" || name == "style" || name == "textarea" || name == "title" {
                // Skip raw text content; nothing in it is a statement row.
                let closing = format!("</{name}");
                if let Some(pos) = lower[i..].find(&closing) {
                    if let Some(gt) = lower[i + pos..].find('>') {
                        i = i + pos + gt + 1;
                    } else {
                        i = bytes.len();
                    }
                } else {
                    i = bytes.len();
                }
                continue;
            }
            auto_close(&mut stack, &name);
            let element = Node::Element { name: name.clone(), children: Vec::new() };
            let is_void = VOID_TAGS.contains(&name.as_str()) || self_closing;
            if is_void {
                if let Some(Node::Element { children, .. }) = stack.last_mut() {
                    children.push(element);
                }
            } else {
                stack.push(element);
            }
        } else {
            let next = html[i..].find('<').map(|p| i + p).unwrap_or(bytes.len());
            push_text(&mut stack, &html[i..next]);
            i = next;
        }
    }
    while stack.len() > 1 {
        close_one(&mut stack);
    }
    stack.pop().unwrap()
}

fn close_one(stack: &mut Vec<Node>) {
    if stack.len() > 1 {
        let node = stack.pop().unwrap();
        if let Some(Node::Element { children, .. }) = stack.last_mut() {
            children.push(node);
        }
    }
}

fn push_text(stack: &mut Vec<Node>, text: &str) {
    if text.is_empty() {
        return;
    }
    let decoded = decode_entities(text);
    if let Some(Node::Element { children, .. }) = stack.last_mut() {
        children.push(Node::Text(decoded));
    }
}

fn auto_close(stack: &mut Vec<Node>, opening: &str) {
    let close_from = |stack: &mut Vec<Node>, names: &[&str]| {
        if let Some(pos) = (1..stack.len()).rev().find(|&idx| {
            matches!(&stack[idx], Node::Element { name, .. } if names.contains(&name.as_str()))
        }) {
            while stack.len() - 1 > pos {
                close_one(stack);
            }
            close_one(stack);
            true
        } else {
            false
        }
    };
    match opening {
        "td" | "th" => {
            close_from(stack, &["td", "th"]);
        }
        "tr" => {
            close_from(stack, &["td", "th"]);
            close_from(stack, &["tr"]);
        }
        _ => {}
    }
}

fn extract_table_rows(html: &str) -> Vec<Vec<Vec<String>>> {
    let root = parse_html(html);
    let mut rows = Vec::new();
    root.collect_rows(&mut rows);
    rows
}

fn lines_of(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let mut consumed = 0;
        let mut replacement: Option<String> = None;
        if let Some(semi) = after.find(';') {
            if semi <= 10 {
                let body = &after[..semi];
                let lower = body.to_ascii_lowercase();
                replacement = match lower.as_str() {
                    "amp" => Some("&".to_string()),
                    "lt" => Some("<".to_string()),
                    "gt" => Some(">".to_string()),
                    "quot" => Some("\"".to_string()),
                    "apos" => Some("'".to_string()),
                    "nbsp" => Some(" ".to_string()),
                    _ if lower.starts_with("#x") => u32::from_str_radix(&lower[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string()),
                    _ if lower.starts_with('#') => lower[1..]
                        .parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string()),
                    _ => None,
                };
                if replacement.is_some() {
                    consumed = semi + 1;
                }
            }
        }
        if let Some(value) = replacement {
            out.push_str(&value);
            rest = &after[consumed..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().to_string()
}

/// Cents, or None if this is not exactly one amount such as 1,250,000.00.
fn cents(text: &str) -> Option<i64> {
    let s = text.trim();
    let mut rest = s;
    let mut negative = false;
    if let Some(after) = rest.strip_prefix('-') {
        negative = true;
        rest = after;
    }
    let lower = rest.to_ascii_lowercase();
    if lower.starts_with("rp") {
        rest = &rest[2..];
        if let Some(after) = rest.strip_prefix('.') {
            rest = after;
        }
        rest = rest.trim_start();
    }
    if let Some(after) = rest.strip_prefix('-') {
        negative = true;
        rest = after;
    }
    let dot = rest.rfind('.')?;
    let whole_text = &rest[..dot];
    let frac = &rest[dot + 1..];
    if frac.len() != 2 || !frac.chars().all(|c| c.is_ascii_digit()) || whole_text.is_empty() {
        return None;
    }
    let whole_digits = if whole_text.contains(',') {
        let parts: Vec<&str> = whole_text.split(',').collect();
        if parts.is_empty() || parts[0].is_empty() || parts[0].len() > 3 || !parts[0].chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        for part in &parts[1..] {
            if part.len() != 3 || !part.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
        }
        parts.concat()
    } else {
        if !whole_text.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        whole_text.to_string()
    };
    let whole: i64 = whole_digits.parse().ok()?;
    let frac_num: i64 = frac.parse().ok()?;
    let value = whole.checked_mul(100)?.checked_add(frac_num)?;
    Some(if negative { -value } else { value })
}

fn plain(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let padded = if digits.len() < 3 {
        format!("{}{}", "0".repeat(3 - digits.len()), digits)
    } else {
        digits
    };
    let split = padded.len() - 2;
    format!("{}{}.{}", if value < 0 { "-" } else { "" }, &padded[..split], &padded[split..])
}

fn collapse_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_ws = true;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn parse_date_cells(text: &str) -> Option<(u32, u32, Option<i32>)> {
    let parts: Vec<&str> = text.split('/').collect();
    if parts.len() != 2 && parts.len() != 3 {
        return None;
    }
    if parts[0].len() != 2 || parts[1].len() != 2 || !parts[0].chars().all(|c| c.is_ascii_digit()) || !parts[1].chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let day = parts[0].parse::<u32>().ok()?;
    let month = parts[1].parse::<u32>().ok()?;
    let year = if parts.len() == 3 {
        if parts[2].len() != 4 || !parts[2].chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        Some(parts[2].parse::<i32>().ok()?)
    } else {
        None
    };
    Some((day, month, year))
}

fn day_in_week(day: u32, month: u32, year: Option<i32>, from: NaiveDate, to: NaiveDate) -> Result<String, Problem> {
    let found = if let Some(y) = year {
        NaiveDate::from_ymd_opt(y, month, day)
    } else {
        let candidate = NaiveDate::from_ymd_opt(to.year(), month, day);
        match candidate {
            Some(date) if date <= to => Some(date),
            _ => NaiveDate::from_ymd_opt(to.year() - 1, month, day),
        }
    };
    let Some(date) = found else {
        return Err("a row of the statement has a day outside of the week that was asked for".into());
    };
    if date < from || date > to {
        return Err("a row of the statement has a day outside of the week that was asked for".into());
    }
    Ok(date.format("%Y-%m-%d").to_string())
}

fn apart(cells: Vec<Vec<String>>) -> Vec<Vec<String>> {
    if let Some(last_cell) = cells.last() {
        if let Some(last_line) = last_cell.last() {
            let trimmed = last_line.trim();
            let upper = trimmed.to_ascii_uppercase();
            for direction in ["DB", "CR"] {
                if upper.ends_with(direction) {
                    let prefix = trimmed[..trimmed.len() - direction.len()].trim_end();
                    if !prefix.is_empty() && !prefix.chars().any(|c| c.is_whitespace()) && prefix.ends_with(|c: char| c.is_ascii_digit()) {
                        // Same shape as ^(\S+\.\d{2})\s*(DB|CR)$
                        let bytes = prefix.as_bytes();
                        if bytes.len() >= 4 && bytes[bytes.len() - 3] == b'.' && bytes[bytes.len() - 2].is_ascii_digit() && bytes[bytes.len() - 1].is_ascii_digit() {
                            let mut new_cells = cells[..cells.len() - 1].to_vec();
                            let mut new_last = last_cell[..last_cell.len() - 1].to_vec();
                            new_last.push(prefix.to_string());
                            new_cells.push(new_last);
                            new_cells.push(vec![direction.to_string()]);
                            return new_cells;
                        }
                    }
                }
            }
        }
    }
    cells
}

fn balance(rows: &[Vec<Vec<String>>], opening: bool) -> Result<i64, Problem> {
    let mut found: Vec<i64> = Vec::new();
    for cells in rows {
        let text = collapse_ws(&cells.iter().flatten().cloned().collect::<Vec<_>>().join(" "));
        let lower = text.to_ascii_lowercase();
        let prefixes: &[&str] = if opening {
            &["saldo awal", "opening balance", "starting balance", "beginning balance"]
        } else {
            &["saldo akhir", "closing balance", "ending balance"]
        };
        let mut matched: Option<&str> = None;
        for prefix in prefixes {
            if lower.starts_with(prefix) {
                matched = Some(prefix);
                break;
            }
        }
        let Some(prefix) = matched else { continue };
        let mut rest = text[prefix.len()..].trim_start();
        if let Some(after) = rest.strip_prefix(':') {
            rest = after.trim_start();
        }
        let value = cents(rest).ok_or_else(|| {
            // The shape of what is there, without the numbers, to see what changed.
            let shape: String = rest.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).take(60).collect();
            format!("a balance on the statement page cannot be read: {} is \"{shape}\"", prefix)
        })?;
        if !found.contains(&value) {
            found.push(value);
        }
    }
    if found.len() != 1 {
        return Err("the statement page is unfamiliar: it does not have one opening and one closing balance".into());
    }
    Ok(found[0])
}

fn parse_statement(html: &str, from: NaiveDate, to: NaiveDate) -> Result<Statement, Problem> {
    let rows = extract_table_rows(html);
    let closing = balance(&rows, false)?;
    // A week without transactions has no opening balance, only the closing one.
    let is_quiet = rows.iter().any(|row| row.iter().flatten().any(|line| line.trim().eq_ignore_ascii_case("TIDAK ADA TRANSAKSI")));
    let opening = match balance(&rows, true) {
        Err(_) if is_quiet => closing,
        opening => opening?,
    };
    let strange = "the statement page is unfamiliar: a row has not all of a day, a description, one amount and DB or CR";

    let mut transactions: Vec<(Option<String>, i64, String, String)> = Vec::new();
    for raw in &rows {
        let filtered: Vec<Vec<String>> = raw.iter().filter(|cell| !cell.is_empty()).cloned().collect();
        let cells = apart(filtered);
        if cells.is_empty() {
            continue;
        }
        let first = cells[0].join(" ").to_ascii_uppercase();
        let last = cells[cells.len() - 1].join(" ").to_ascii_uppercase();
        let date = parse_date_cells(&first);
        let direction = if last == "DB" || last == "CR" { Some(last.clone()) } else { None };
        if date.is_none() && first != "PEND" && direction.is_none() {
            continue;
        }
        if (date.is_none() && first != "PEND") || direction.is_none() || cells.len() < 3 {
            return Err(strange.into());
        }
        let middle = &cells[1..cells.len() - 1];
        let own: Vec<usize> = middle
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.len() == 1 && cents(&cell[0]).is_some())
            .map(|(i, _)| i)
            .collect();
        let (amount, lines): (i64, Vec<String>) = if own.len() == 1 && middle.len() > 1 {
            let own_index = own[0];
            let amount = cents(&middle[own_index][0]).ok_or(strange)?;
            let lines = middle
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != own_index)
                .flat_map(|(_, cell)| cell.iter().cloned())
                .collect();
            (amount, lines)
        } else if own.len() <= 1 {
            let mut lines: Vec<String> = middle.iter().flat_map(|cell| cell.iter().cloned()).collect();
            let amount_text = lines.pop().ok_or(strange)?;
            let amount = cents(&amount_text).ok_or(strange)?;
            (amount, lines)
        } else {
            return Err(strange.into());
        };
        if amount <= 0 {
            return Err(strange.into());
        }
        let date_out = match date {
            Some((day, month, year)) => Some(day_in_week(day, month, year, from, to)?),
            None => None,
        };
        let description = collapse_ws(&lines.join(" "));
        transactions.push((date_out, amount, direction.unwrap(), description));
    }

    let after = |only_dated: bool| -> Option<i64> {
        let mut sum = opening;
        for (date, amount, direction, _) in &transactions {
            if only_dated && date.is_none() {
                continue;
            }
            let signed = if direction == "CR" { *amount } else { -*amount };
            sum = sum.checked_add(signed)?;
        }
        Some(sum)
    };
    // Rows on a page that says there are none would make the opening balance a guess.
    if is_quiet && !transactions.is_empty() {
        return Err("the statement page is unfamiliar: it has rows but says there are none".into());
    }
    let adds_up = after(false) == Some(closing) || after(true) == Some(closing);
    if !adds_up {
        return Err("the rows of the statement do not add up to its closing balance".into());
    }

    Ok(Statement {
        from: from.format("%Y-%m-%d").to_string(),
        to: to.format("%Y-%m-%d").to_string(),
        opening: plain(opening),
        closing: plain(closing),
        rows: transactions
            .into_iter()
            .map(|(date, amount, direction, description)| Row {
                date,
                amount: plain(amount),
                direction,
                description,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn fake_statement(rows: &str, closing: &str) -> String {
        format!(
            r#"<table><tr><td>
  <table><tr><td colspan="2"><b>MUTASI REKENING</b></td></tr><tr><td>PERIODE</td><td>28/12/2026 - 03/01/2027</td></tr></table>
  <table><tr><td>TGL.</td><td>KETERANGAN</td><td></td></tr>{rows}</table>
  <table><tr><td>SALDO AWAL</td><td>:</td><td>Rp. 100,000.00</td></tr><tr><td>SALDO AKHIR</td><td>:</td><td>{closing}</td></tr></table>
</td></tr></table>"#
        )
    }

    #[test]
    fn a_week_without_transactions_has_no_opening_balance() {
        let page = |note: &str, rows: &str| {
            fake_statement(rows, "1,000.00").replace("Rp. 100,000.00", "").replace("<table><tr><td>TGL.", &format!("<table><tr><td>{note}</td></tr></table><table><tr><td>TGL."))
        };
        let parse = |html: String| parse_statement(&html, date(2026, 12, 28), date(2027, 1, 3));
        let quiet = parse(page("TIDAK ADA TRANSAKSI", "")).unwrap();
        assert_eq!((quiet.opening.as_str(), quiet.closing.as_str(), quiet.rows.len()), ("1000.00", "1000.00", 0));
        // Any other page without an opening balance is still refused, and so are rows on a page that has none.
        assert!(parse(page("TANGGAL AWAL LEBIH BESAR DARI TANGGAL AKHIR", "")).is_err());
        let row = "<tr><td>PEND</td><td>A</td><td>5.00</td><td>DB</td></tr>";
        assert!(parse(page("TIDAK ADA TRANSAKSI", row)).is_err());
    }

    #[test]
    fn amounts_and_plain() {
        assert_eq!(cents("1,250,000.50"), Some(125000050));
        assert_eq!(cents("Rp. 100,000.00"), Some(10000000));
        assert_eq!(cents("100.00 DB"), None);
        assert_eq!(cents("100,00"), None);
        assert_eq!(cents("1.00"), Some(100));
        assert_eq!(cents("-1,000.00"), Some(-100000));
        assert_eq!(plain(125000050), "1250000.50");
        assert_eq!(plain(10000000), "100000.00");
        assert_eq!(plain(-100000), "-1000.00");
        assert_eq!(plain(5), "0.05");
    }

    #[test]
    fn parses_the_invented_page() {
        let rows = r#"
  <tr><td>PEND</td><td>QR PAYMENT<br>SHOP ONE<br>7,000.00</td><td>DB</td></tr>
  <tr><td>31/12</td><td>TRSF E-BANKING CR<br>3112/ABCDE/WS00001<br>MONTHLY &amp; BONUS<br>1,250,000.50</td><td>CR</td></tr>
  <tr><td>02/01</td><td>QR PAYMENT<br>COFFEE<br>15,000.00<td>DB
  <tr><td>02/01</td><td>QR PAYMENT<br>COFFEE<br>15,000.00<td>DB
  <tr><td>03/01</td><td>ADMIN FEE</td><td>500.00</td><td>DB</td></tr>"#;
        let html = fake_statement(rows, "1,312,500.50");
        let result = parse_statement(&html, date(2026, 12, 28), date(2027, 1, 3)).unwrap();
        assert_eq!(result.from, "2026-12-28");
        assert_eq!(result.to, "2027-01-03");
        assert_eq!(result.opening, "100000.00");
        assert_eq!(result.closing, "1312500.50");
        let expected = vec![
            Row { date: None, amount: "7000.00".into(), direction: "DB".into(), description: "QR PAYMENT SHOP ONE".into() },
            Row { date: Some("2026-12-31".into()), amount: "1250000.50".into(), direction: "CR".into(), description: "TRSF E-BANKING CR 3112/ABCDE/WS00001 MONTHLY & BONUS".into() },
            Row { date: Some("2027-01-02".into()), amount: "15000.00".into(), direction: "DB".into(), description: "QR PAYMENT COFFEE".into() },
            Row { date: Some("2027-01-02".into()), amount: "15000.00".into(), direction: "DB".into(), description: "QR PAYMENT COFFEE".into() },
            Row { date: Some("2027-01-03".into()), amount: "500.00".into(), direction: "DB".into(), description: "ADMIN FEE".into() },
        ];
        assert_eq!(result.rows, expected);
    }

    #[test]
    fn refusals_match_the_js_parser() {
        let from = date(2026, 12, 28);
        let to = date(2027, 1, 3);
        let rows = r#"<tr><td>PEND</td><td>QR PAYMENT<br>SHOP ONE<br>7,000.00</td><td>DB</td></tr>"#;
        let wrong = parse_statement(&fake_statement(rows, "1,000,000.01"), from, to).unwrap_err().to_string();
        assert!(wrong.contains("do not add up"), "{wrong}");
        let wrong = parse_statement("<p>Come back later</p>", from, to).unwrap_err().to_string();
        assert!(wrong.contains("does not have one opening"), "{wrong}");
        let bad_rows = r#"<tr><td>02/01</td><td>QR PAYMENT<br>SHOP ONE</td><td>DB</td></tr>"#;
        let wrong = parse_statement(&fake_statement(bad_rows, "100,000.00"), from, to).unwrap_err().to_string();
        assert!(wrong.contains("has not all of"), "{wrong}");
    }

    #[test]
    fn statement_form_fields_follow_the_page_controls() {
        let html = r#"
          <form name="iBankForm" method="POST">
            <input type="hidden" name="value(r1)" value="1">
            <select name="value(D1)"><option value="0">account</option></select>
            <select name="value(startDt)"><option value="01">1</option><option value="28" selected>28</option></select>
            <select name="value(startMt)"><option value="12" selected>12</option></select>
            <select name="value(startYr)"><option value="2026">2026</option><option value="2027" selected>2027</option></select>
            <!--<select name="thn1"><option value="1999" selected>1999</option></select>-->
            <select name="value(endDt)"><option value="03" selected>3</option></select>
            <select name="value(endMt)"><option value="01" selected>1</option></select>
            <select name="value(endYr)"><option value="2027" selected>2027</option></select>
            <input type="submit" value="Lihat Mutasi Rekening">
          </form>
          <script>var old = '<form name="other"><input name="no" value="x"></form>';</script>"#;
        let fields = statement_form_fields(html, date(2026, 12, 28), date(2027, 1, 3)).unwrap();
        let expected: Vec<(String, String)> = [
            ("value(r1)", "1"),
            ("value(D1)", "0"),
            ("value(startDt)", "28"),
            ("value(startMt)", "12"),
            ("value(startYr)", "2026"),
            ("value(endDt)", "03"),
            ("value(endMt)", "01"),
            ("value(endYr)", "2027"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        assert_eq!(fields, expected);
        let missing = r#"<form name="iBankForm"><select name="value(startDt)"><option value="28">28</option></select></form>"#;
        let wrong = statement_form_fields(missing, date(2026, 12, 28), date(2027, 1, 3)).unwrap_err().to_string();
        assert!(wrong.contains("cannot be chosen"), "{wrong}");
        assert!(rejected_session(r#"<input id="txt_user_id" name="user">"#));
        assert!(rejected_session(r#"<a href="authentication.do?value(actions)=block">login</a>"#));
        assert!(!rejected_session("<table><tr><td>SALDO AWAL</td></tr></table>"));
    }

    #[test]
    fn other_row_forms() {
        let from = date(2026, 12, 28);
        let to = date(2027, 1, 3);
        let page = |rows: &str, opening: &str, closing: &str| {
            format!(
                r#"<table><tr><td>SALDO AWAL</td><td>:</td><td>{opening}</td></tr>{rows}<tr><td>SALDO AKHIR</td><td>:</td><td>{closing}</td></tr></table>"#
            )
        };
        let rows = r#"<tr><td>02/01/2027</td><td>A</td><td>100.00 DB</td></tr>"#;
        let result = parse_statement(&page(rows, "1,000.00", "900.00"), from, to).unwrap();
        assert_eq!(result.rows[0].amount, "100.00");
        let rows = r#"<tr><td>02/01</td><td>A</td><td>100.00</td><td>DB</td></tr>"#;
        let result = parse_statement(&page(rows, "1,000.00", "900.00"), from, to).unwrap();
        assert_eq!(result.rows[0].description, "A");
        let rows = r#"<tr><td>02/01</td><td>A</td><td>100.00</td><td>DB</td></tr><tr><td>PEND</td><td>B</td><td>5.00</td><td>DB</td></tr>"#;
        let result = parse_statement(&page(rows, "1,000.00", "895.00"), from, to).unwrap();
        assert_eq!(result.rows.len(), 2);
        assert_eq!(result.rows[0].description, "A");
        assert_eq!(result.rows[1].description, "B");
        for row in [
            r#"<tr><td>20/12</td><td>A</td><td>100.00</td><td>DB</td></tr>"#,
            r#"<tr><td>31/02/2027</td><td>A</td><td>100.00</td><td>DB</td></tr>"#,
            r#"<tr><td>02/01</td><td>A</td><td>100,00</td><td>DB</td></tr>"#,
            r#"<tr><td>02/01</td><td>A</td><td>100.00</td></tr>"#,
            r#"<tr><td>A</td><td>100.00</td><td>DB</td></tr>"#,
            r#"<tr><td>02/01</td><td>1.00</td><td>100.00</td><td>DB</td></tr>"#,
        ] {
            assert!(parse_statement(&page(row, "1,000.00", "900.00"), from, to).is_err(), "{row}");
        }
    }
}
