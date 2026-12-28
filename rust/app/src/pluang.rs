//! What somebody holds and traded at Pluang, read from its MCP server after they signed in there. Only the right to
//! read is asked for, and only the two tools that read are called. https://mcp.pluang.com/mcp

use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use jiff::Timestamp;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use ureq::Agent;

use crate::auth;
use crate::error::{Error, Result};
use crate::http;
use crate::money::Rate;

const SCOPE: &str = "market:read portfolio:read";
/// Pluang only sends people back to programs on their own computer. Nothing listens there, so they copy the address
/// that their browser could not open.
pub const RETURN_TO: &str = "http://localhost:8765/callback";
const MAX_ANSWER: u64 = 4 * 1024 * 1024;
/// Shares are counted in billionths.
pub const DECIMALS: u32 = 9;
const UNREADABLE: &str = "Pluang gave an answer that cannot be read";

/// A purchase or a sale of shares of the United States.
#[derive(Debug, PartialEq)]
pub struct Trade {
    pub symbol: String,
    /// In seconds since 1970.
    pub at: i64,
    /// Less than zero if they were sold.
    pub units: i64,
    /// What was paid or received, in whole rupiah, with fees.
    pub paid: i64,
}

pub struct Reading {
    /// Every share that is held, and how much of it.
    pub holdings: Vec<(String, i64)>,
    pub trades: Vec<Trade>,
}

/// The registration of this app, and what a sign-in needs until it is finished.
pub struct SignIn {
    pub client: String,
    pub secret: String,
    pub state: String,
    pub verifier: String,
}

pub struct Tokens {
    pub access: String,
    /// Each one works once. The next one replaces it.
    pub refresh: String,
}

pub enum Failure {
    /// Somebody has to sign in again.
    SignedOut,
    Other(Error),
}

impl<T: Into<Error>> From<T> for Failure {
    fn from(error: T) -> Self {
        Self::Other(error.into())
    }
}

fn random() -> Result<String> {
    Ok(BASE64_URL_SAFE_NO_PAD.encode(auth::random::<32>()?))
}

fn agent() -> Agent {
    http::client(Duration::from_secs(60)).build().new_agent()
}

/// Makes the app known to them. Each sign-in has its own.
pub fn register(url: &str) -> Result<SignIn> {
    let body = json!({
        "client_name": "Personal finance app", "redirect_uris": [RETURN_TO], "scope": SCOPE,
        "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"],
        "token_endpoint_auth_method": "client_secret_post",
    });
    let mut answer = agent()
        .post(&format!("{url}/register"))
        .header("Content-Type", "application/json")
        .send(body.to_string())
        .map_err(|_| "Pluang cannot be reached")?;
    let status = answer.status().as_u16();
    let text = answer.body_mut().with_config().limit(MAX_ANSWER);
    let text = text.read_to_string().map_err(|_| UNREADABLE)?;
    let found: Value =
        serde_json::from_str(&text).map_err(|_| format!("Pluang returned HTTP {status}"))?;
    let field = |name: &str| found.get(name)?.as_str().map(str::to_owned);
    Ok(SignIn {
        client: field("client_id").ok_or(UNREADABLE)?,
        secret: field("client_secret").ok_or(UNREADABLE)?,
        state: random()?,
        verifier: random()?,
    })
}

/// The page of Pluang where somebody says yes.
pub fn sign_in_page(url: &str, signin: &SignIn) -> String {
    let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(signin.verifier.as_bytes()));
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", &signin.client)
        .append_pair("redirect_uri", RETURN_TO)
        .append_pair("scope", SCOPE)
        .append_pair("state", &signin.state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", &format!("{url}/mcp"))
        .finish();
    format!("{url}/authorize?{query}")
}

/// The code in the address that the browser was sent to. None if it belongs to another sign-in.
pub fn code_in(address: &str, signin: &SignIn) -> Option<String> {
    let (_, query) = address.trim().split_once('?')?;
    let pairs: Vec<_> = form_urlencoded::parse(query.as_bytes()).collect();
    let value = |name| pairs.iter().find(|(key, _)| key == name).map(|(_, v)| v);
    (value("state")?.as_ref() == signin.state).then_some(())?;
    value("code").map(ToString::to_string)
}

fn token(url: &str, fields: &[(&str, &str)]) -> Result<Tokens, Failure> {
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish();
    let mut answer = agent()
        .post(&format!("{url}/token"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(body)
        .map_err(|_| "Pluang cannot be reached")?;
    let status = answer.status().as_u16();
    if matches!(status, 400 | 401) {
        return Err(Failure::SignedOut);
    }
    let text = answer.body_mut().with_config().limit(MAX_ANSWER);
    let text = text.read_to_string().map_err(|_| UNREADABLE)?;
    let found: Value =
        serde_json::from_str(&text).map_err(|_| format!("Pluang returned HTTP {status}"))?;
    let field = |name: &str| found.get(name)?.as_str().map(str::to_owned);
    Ok(Tokens {
        access: field("access_token").ok_or(UNREADABLE)?,
        refresh: field("refresh_token").ok_or(UNREADABLE)?,
    })
}

pub fn finish(url: &str, signin: &SignIn, code: &str) -> Result<Tokens, Failure> {
    token(
        url,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", RETURN_TO),
            ("client_id", &signin.client),
            ("client_secret", &signin.secret),
            ("code_verifier", &signin.verifier),
        ],
    )
}

pub fn renew(url: &str, client: &str, secret: &str, refresh: &str) -> Result<Tokens, Failure> {
    token(
        url,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", client),
            ("client_secret", secret),
        ],
    )
}

/// Ends a sign-in at Pluang. It does not matter much if that fails, because the app forgets it anyway.
pub fn revoke(url: &str, client: &str, secret: &str, refresh: &str) {
    let body = form_urlencoded::Serializer::new(String::new())
        .append_pair("token", refresh)
        .append_pair("client_id", client)
        .append_pair("client_secret", secret)
        .finish();
    let _ = agent()
        .post(&format!("{url}/revoke"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(body);
}

struct Server<'a> {
    url: String,
    access: &'a str,
    agent: Agent,
    session: Option<String>,
}

impl Server<'_> {
    /// Returns the result, or nothing for what has none.
    fn send(&mut self, body: &Value) -> Result<Value> {
        let mut request = self
            .agent
            .post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("Authorization", format!("Bearer {}", self.access));
        if let Some(session) = &self.session {
            request = request.header("Mcp-Session-Id", session);
        }
        let mut answer = request
            .send(body.to_string())
            .map_err(|_| "Pluang cannot be reached")?;
        let status = answer.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(format!("Pluang returned HTTP {status}").into());
        }
        let session = answer.headers().get("Mcp-Session-Id");
        if let Some(session) = session.and_then(|value| value.to_str().ok()) {
            self.session = Some(session.to_owned());
        }
        let text = answer.body_mut().with_config().limit(MAX_ANSWER);
        let text = text.read_to_string().map_err(|_| UNREADABLE)?;
        if body.get("id").is_none() {
            return Ok(Value::Null);
        }
        // As JSON, or as the last event of a stream.
        let json = match text.trim_start().starts_with('{') {
            true => text.as_str(),
            false => {
                let mut events = text.lines().filter_map(|line| line.strip_prefix("data:"));
                events.next_back().ok_or(UNREADABLE)?
            }
        };
        let mut answer: Value = serde_json::from_str(json).map_err(|_| UNREADABLE)?;
        match answer.get_mut("result") {
            Some(result) => Ok(result.take()),
            None => Err("Pluang refused to answer".into()),
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Result<Value> {
        let result = self.send(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        }))?;
        let text = result.pointer("/content/0/text").and_then(Value::as_str);
        let text = text.ok_or(UNREADABLE)?;
        let mut found: Value = serde_json::from_str(text).map_err(|_| UNREADABLE)?;
        if found.get("success") != Some(&Value::Bool(true)) {
            return Err("Pluang could not answer".into());
        }
        Ok(found.get_mut("data").map_or(Value::Null, Value::take))
    }
}

pub fn read(url: &str, access: &str) -> Result<Reading> {
    let mut server = Server {
        url: format!("{url}/mcp"),
        access,
        agent: agent(),
        session: None,
    };
    server.send(&json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": { "name": "personal-finance-app", "version": "1" } },
    }))?;
    server.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
    let purpose = "Update the finance app";
    let session = server.call("generate_new_session_id", json!({ "user_query": purpose }))?;
    let session = text_of(&session, "chatSessionId").ok_or(UNREADABLE)?;
    let session = session.to_owned();
    let common = |more: Value| {
        let mut all = json!({ "user_query": purpose, "chat_session_id": session });
        if let (Some(all), Value::Object(more)) = (all.as_object_mut(), more) {
            all.extend(more);
        }
        all
    };
    let held = server.call("portfolio_get_holdings", common(json!({ "limit": 100 })))?;
    let holdings = holdings(&held).ok_or(UNREADABLE)?;
    let mut trades: Vec<Trade> = Vec::new();
    // Each gives the 20 newest of its kind, and they cannot be combined.
    for filter in [
        json!({ "asset_class": "us_stocks" }),
        json!({ "transaction_type": "buy" }),
        json!({ "transaction_type": "sell" }),
    ] {
        let rows = server.call("portfolio_get_transaction_history", common(filter))?;
        // Nothing of a kind is null, not an empty list.
        let rows = match &rows {
            Value::Null => &[][..],
            other => other.as_array().ok_or(UNREADABLE)?.as_slice(),
        };
        for row in rows {
            let found = trade(row)?;
            trades.extend(found.filter(|found| !trades.contains(found)));
        }
    }
    Ok(Reading { holdings, trades })
}

fn text_of<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value.get(name)?.as_str()
}

fn holdings(data: &Value) -> Option<Vec<(String, i64)>> {
    let mut found = Vec::new();
    for category in data.get("assetCategories")?.as_array()? {
        if text_of(category, "assetCategory") != Some("global_equity") {
            continue;
        }
        let rows = category.get("assetCategoryData")?.as_array()?;
        // Otherwise some are left out.
        (category.get("totalCount")?.as_u64()? <= rows.len() as u64).then_some(())?;
        for row in rows {
            let symbol = row.pointer("/tileInfo/symbol")?.as_str()?;
            let count = row
                .pointer("/display/valueAndProfit/totalQuantity")?
                .as_f64()?;
            let count = Rate::parse(&format!("{count:.9}"))?.units(DECIMALS)?;
            found.push((symbol.to_owned(), count));
        }
    }
    Some(found)
}

/// The number in a text such as "-Rp528,539", "+$0.16" or "1.500000001 VGT".
fn figure(value: &Value) -> Option<Rate> {
    let word = value.as_str()?.split_whitespace().next()?;
    let digits: String = word
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    Rate::parse(&digits)
}

/// None for what is no purchase or sale of a share of the United States. One that cannot be read is an error, so that
/// nothing is left out without a word.
fn trade(row: &Value) -> Result<Option<Trade>> {
    let is_sale = match text_of(row, "action") {
        Some("Buy") => false,
        Some("Sell") => true,
        _ => return Ok(None),
    };
    let is_done = matches!(text_of(row, "status"), Some("Filled" | "Successful"));
    if text_of(row, "category") != Some("globalStock") || !is_done {
        return Ok(None);
    }
    let read = || {
        let total = figure(row.get("totalAmount")?)?;
        let rupiah = match text_of(row, "currency")? {
            "IDR" => total,
            "USD" => total.and(figure(row.get("fxRate")?)?)?,
            _ => return None,
        };
        let units = figure(row.get("assetQuantity")?)?.units(DECIMALS)?;
        let at: Timestamp = text_of(row, "date")?.parse().ok()?;
        Some(Trade {
            symbol: text_of(row, "assetSymbol")?.to_owned(),
            at: at.as_second(),
            units: if is_sale { -units } else { units },
            paid: rupiah.units(0)?,
        })
    };
    let found = read().ok_or("A trade in the history of Pluang cannot be read")?;
    Ok(Some(found))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trades_as_pluang_writes_them() {
        let row = json!({
            "date": "2025-03-04T10:00:00.000Z", "category": "globalStock", "assetSymbol": "VGT", "action": "Buy",
            "status": "Filled", "assetQuantity": "1.500000001 VGT", "totalAmount": "-$200.5", "currency": "USD",
            "fxRate": "Rp16,000",
        });
        let found = trade(&row).unwrap().unwrap();
        assert_eq!((found.units, found.paid), (1_500_000_001, 3_208_000));
        assert_eq!(found.at, 1_741_082_400);
        let mut other = row.clone();
        other["action"] = json!("Dividends Received");
        assert_eq!(trade(&other).unwrap(), None);
        let mut other = row.clone();
        other["action"] = json!("Sell");
        other["currency"] = json!("IDR");
        other["totalAmount"] = json!("+Rp1,500,000");
        let found = trade(&other).unwrap().unwrap();
        assert_eq!((found.units, found.paid), (-1_500_000_001, 1_500_000));
        other["totalAmount"] = json!("about a lot");
        assert!(trade(&other).is_err());
    }

    #[test]
    fn only_the_own_sign_in_counts() {
        let signin = SignIn {
            client: "a".into(),
            secret: "b".into(),
            state: "s-1".into(),
            verifier: "v".into(),
        };
        let code = |address| code_in(address, &signin);
        assert_eq!(
            code(" http://localhost:8765/callback?code=xy&state=s-1 ").as_deref(),
            Some("xy")
        );
        assert_eq!(
            code("http://localhost:8765/callback?code=xy&state=other"),
            None
        );
        assert_eq!(code("xy"), None);
        assert!(
            sign_in_page("https://p", &signin).contains("scope=market%3Aread+portfolio%3Aread&")
        );
    }
}
