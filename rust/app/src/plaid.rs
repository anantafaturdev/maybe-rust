//! Asks Plaid, which connects to banks. The answers are kept as they come, as JSON.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use crate::config;

const MAX_ANSWER: u64 = 20 * 1024 * 1024;
/// How far back transactions are asked for.
const HISTORY_DAYS: u32 = 730;
/// More pages than any account has, so that a wrong answer cannot keep asking.
const MOST_PAGES: usize = 1000;
const US_COUNTRIES: [&str; 2] = ["US", "CA"];
const EU_COUNTRIES: [&str; 15] = [
    "ES", "NL", "FR", "IE", "DE", "IT", "PL", "DK", "NO", "SE", "EE", "LT", "LV", "PT", "BE",
];
const PRODUCTS: [&str; 3] = ["transactions", "investments", "liabilities"];

#[derive(Debug)]
pub struct Error {
    /// Such as `ITEM_LOGIN_REQUIRED`. Empty if Plaid did not answer.
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Plaid: {} {}", self.code, self.message)
    }
}

fn failed(message: impl ToString) -> Error {
    Error {
        code: String::new(),
        message: message.to_string(),
    }
}

/// What changed in the transactions since the last time.
#[derive(Default)]
pub struct Transactions {
    pub added: Vec<Value>,
    pub modified: Vec<Value>,
    pub removed: Vec<Value>,
    /// Where to start the next time.
    pub cursor: String,
}

pub struct Investments {
    pub transactions: Vec<Value>,
    pub holdings: Vec<Value>,
    pub securities: Vec<Value>,
}

#[derive(Clone, Copy)]
pub struct Plaid<'a> {
    settings: &'a config::Plaid,
    is_eu: bool,
}

fn list(answer: &Value, name: &str) -> Vec<Value> {
    let found = answer.get(name).and_then(Value::as_array);
    found.cloned().unwrap_or_default()
}

fn text(answer: &Value, name: &str) -> Result<String, Error> {
    let found = answer.get(name).and_then(Value::as_str);
    let found = found.ok_or_else(|| failed(format!("the answer has no {name}")))?;
    Ok(found.to_owned())
}

impl<'a> Plaid<'a> {
    pub fn new(settings: &'a config::Plaid, is_eu: bool) -> Self {
        Self { settings, is_eu }
    }

    fn countries(&self) -> &'static [&'static str] {
        if self.is_eu {
            &EU_COUNTRIES
        } else {
            &US_COUNTRIES
        }
    }

    fn call(&self, path: &str, body: &Value) -> Result<Value, Error> {
        // The same as for email and prices. ureq has no other choice built in.
        #[expect(deprecated)]
        let ring = Arc::new(rustls::crypto::ring::default_provider());
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::WebPki)
            .unversioned_rustls_crypto_provider(ring)
            .build();
        let agent: Agent = Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .tls_config(tls)
            .build()
            .into();
        let mut answer = agent
            .post(format!("{}{path}", self.settings.url))
            .header("Content-Type", "application/json")
            .header("PLAID-CLIENT-ID", &self.settings.client_id)
            .header("PLAID-SECRET", &self.settings.secret)
            .header("Plaid-Version", "2020-09-14")
            .send(body.to_string())
            .map_err(failed)?;
        let status = answer.status();
        let body = answer
            .body_mut()
            .with_config()
            .limit(MAX_ANSWER)
            .read_to_string()
            .map_err(failed)?;
        let body: Value = serde_json::from_str(&body)
            .map_err(|_| failed(format!("status {status} without JSON")))?;
        if status.is_success() {
            return Ok(body);
        }
        let part = |name| body.get(name).and_then(Value::as_str).unwrap_or("");
        Err(Error {
            code: part("error_code").to_owned(),
            message: part("error_message").to_owned(),
        })
    }

    /// The token that the window of Plaid is opened with. With an access token, it repairs that connection.
    pub fn link_token(
        &self,
        user: &str,
        webhook: &str,
        redirect: &str,
        kind: &str,
        access_token: Option<&str>,
    ) -> Result<String, Error> {
        let mut body = Map::from_iter([
            ("user".to_owned(), json!({ "client_user_id": user })),
            ("client_name".to_owned(), json!("Maybe Finance")),
            ("country_codes".to_owned(), json!(self.countries())),
            ("language".to_owned(), json!("en")),
            ("webhook".to_owned(), json!(webhook)),
            ("redirect_uri".to_owned(), json!(redirect)),
            (
                "transactions".to_owned(),
                json!({ "days_requested": HISTORY_DAYS }),
            ),
        ]);
        match access_token {
            Some(token) => {
                body.insert("access_token".to_owned(), json!(token));
            }
            None => {
                // In the EU there are only transactions.
                let first = match kind {
                    "Investment" if !self.is_eu => "investments",
                    "CreditCard" | "Loan" if !self.is_eu => "liabilities",
                    _ => "transactions",
                };
                let others: Vec<&str> = PRODUCTS
                    .into_iter()
                    .filter(|product| !self.is_eu && *product != first)
                    .collect();
                body.insert("products".to_owned(), json!([first]));
                body.insert("additional_consented_products".to_owned(), json!(others));
            }
        }
        let answer = self.call("/link/token/create", &Value::Object(body))?;
        text(&answer, "link_token")
    }

    /// The access token and the id of the new connection.
    pub fn exchange(&self, public_token: &str) -> Result<(String, String), Error> {
        let body = json!({ "public_token": public_token });
        let answer = self.call("/item/public_token/exchange", &body)?;
        Ok((text(&answer, "access_token")?, text(&answer, "item_id")?))
    }

    fn with_token(&self, path: &str, token: &str) -> Result<Value, Error> {
        self.call(path, &json!({ "access_token": token }))
    }

    pub fn item(&self, token: &str) -> Result<Value, Error> {
        let mut answer = self.with_token("/item/get", token)?;
        answer
            .get_mut("item")
            .map(Value::take)
            .ok_or_else(|| failed("the answer has no item"))
    }

    pub fn institution(&self, id: &str) -> Result<Value, Error> {
        let body = json!({
            "institution_id": id,
            "country_codes": self.countries(),
            "options": { "include_optional_metadata": true },
        });
        let mut answer = self.call("/institutions/get_by_id", &body)?;
        answer
            .get_mut("institution")
            .map(Value::take)
            .ok_or_else(|| failed("the answer has no institution"))
    }

    pub fn accounts(&self, token: &str) -> Result<Vec<Value>, Error> {
        Ok(list(&self.with_token("/accounts/get", token)?, "accounts"))
    }

    pub fn remove(&self, token: &str) -> Result<(), Error> {
        self.with_token("/item/remove", token).map(|_| ())
    }

    pub fn transactions(&self, token: &str, cursor: Option<&str>) -> Result<Transactions, Error> {
        let mut found = Transactions {
            cursor: cursor.unwrap_or("").to_owned(),
            ..Transactions::default()
        };
        for _ in 0..MOST_PAGES {
            let mut body = json!({
                "access_token": token,
                "options": { "include_original_description": true },
            });
            if let Some(fields) = body.as_object_mut().filter(|_| !found.cursor.is_empty()) {
                fields.insert("cursor".to_owned(), json!(found.cursor));
            }
            let answer = self.call("/transactions/sync", &body)?;
            found.added.append(&mut list(&answer, "added"));
            found.modified.append(&mut list(&answer, "modified"));
            found.removed.append(&mut list(&answer, "removed"));
            found.cursor = text(&answer, "next_cursor")?;
            if answer.get("has_more").and_then(Value::as_bool) != Some(true) {
                return Ok(found);
            }
        }
        Err(failed("the transactions do not end"))
    }

    pub fn investments(&self, token: &str, start: &str, end: &str) -> Result<Investments, Error> {
        let answer = self.with_token("/investments/holdings/get", token)?;
        let holdings = list(&answer, "holdings");
        let mut securities = list(&answer, "securities");
        let mut transactions = Vec::new();
        for _ in 0..MOST_PAGES {
            let body = json!({
                "access_token": token,
                "start_date": start,
                "end_date": end,
                "options": { "offset": transactions.len() },
            });
            let answer = self.call("/investments/transactions/get", &body)?;
            let mut page = list(&answer, "investment_transactions");
            let is_empty = page.is_empty();
            transactions.append(&mut page);
            securities.append(&mut list(&answer, "securities"));
            let total = answer
                .get("total_investment_transactions")
                .and_then(Value::as_u64);
            if is_empty || total.is_none_or(|total| transactions.len() as u64 >= total) {
                return Ok(Investments {
                    transactions,
                    holdings,
                    securities,
                });
            }
        }
        Err(failed("the investment transactions do not end"))
    }

    pub fn liabilities(&self, token: &str) -> Result<Value, Error> {
        let mut answer = self.with_token("/liabilities/get", token)?;
        answer
            .get_mut("liabilities")
            .map(Value::take)
            .ok_or_else(|| failed("the answer has no liabilities"))
    }

    /// The public key that a webhook was signed with.
    pub fn webhook_key(&self, id: &str) -> Result<Value, Error> {
        let body = json!({ "key_id": id });
        let mut answer = self.call("/webhook_verification_key/get", &body)?;
        answer
            .get_mut("key")
            .map(Value::take)
            .ok_or_else(|| failed("the answer has no key"))
    }
}
