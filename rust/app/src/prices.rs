//! Prices from other sites: of a bitcoin in rupiah, and of the shares of a fund. They are remembered for a while,
//! because both sites are free and refuse too many questions.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use crate::config::Config;
use crate::money::{Amount, Rate};

const BITCOIN: &str = "bitcoin";
const DOLLAR: &str = "USDIDR=X";
const MAX_ANSWER: u64 = 1024 * 1024;

pub struct Prices {
    bitcoin_url: String,
    fund_url: String,
    known: Mutex<HashMap<String, (Instant, Rate)>>,
}

impl Prices {
    pub fn new(config: &Config) -> Self {
        Self {
            bitcoin_url: config.bitcoin_url.clone(),
            fund_url: config.fund_url.clone(),
            known: Mutex::default(),
        }
    }

    /// What a number of bitcoins is worth in rupiah. `Err` can be shown to the user.
    pub fn bitcoin(&self, count: Rate) -> Result<Amount, String> {
        let price = self.known_or(BITCOIN, Duration::from_secs(5 * 60), || self.ask_bitcoin())?;
        value(&[price, count])
    }

    /// What shares are worth in rupiah. Their price is in dollars.
    pub fn fund(&self, symbol: &str, shares: Rate) -> Result<Amount, String> {
        let hour = Duration::from_secs(60 * 60);
        let price = self.known_or(symbol, hour, || self.ask_fund(symbol))?;
        let rate = self.known_or(DOLLAR, hour, || self.ask_fund(DOLLAR))?;
        value(&[price, rate, shares])
    }

    fn known_or(
        &self,
        name: &str,
        lifetime: Duration,
        ask: impl FnOnce() -> Result<Rate, String>,
    ) -> Result<Rate, String> {
        let known = || self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((since, price)) = known().get(name)
            && since.elapsed() < lifetime
        {
            return Ok(*price);
        }
        // Without the lock, so that a slow site does not stop the others.
        let price = ask()?;
        let mut known = known();
        known.retain(|_, (since, _)| since.elapsed() < Duration::from_secs(60 * 60));
        known.insert(name.to_owned(), (Instant::now(), price));
        Ok(price)
    }

    fn ask_bitcoin(&self) -> Result<Rate, String> {
        let url = format!(
            "{}/api/v3/simple/price?ids=bitcoin&vs_currencies=idr",
            self.bitcoin_url
        );
        let answer = match self.get(&url) {
            Ok((200, text)) => text,
            Ok((status, _)) => return Err(format!("Bitcoin price API returned HTTP {status}")),
            Err(_) => return Err("Bitcoin price API unavailable".into()),
        };
        price(&answer, "/bitcoin/idr")
            .ok_or_else(|| "Bitcoin IDR price missing from API response".into())
    }

    fn ask_fund(&self, symbol: &str) -> Result<Rate, String> {
        // Everything that is not a letter or a digit is escaped, so a symbol cannot change the address.
        let escaped: String = form_urlencoded::byte_serialize(symbol.as_bytes()).collect();
        let escaped = escaped.replace('+', "%20");
        let url = format!(
            "{}/v8/finance/chart/{escaped}?range=5d&interval=1d",
            self.fund_url
        );
        let answer = match self.get(&url) {
            Ok((200, text)) => text,
            Ok((status, _)) => {
                return Err(format!("Price API returned HTTP {status} for {symbol}"));
            }
            Err(_) => return Err(format!("Price API unavailable for {symbol}")),
        };
        price(&answer, "/chart/result/0/meta/regularMarketPrice")
            .ok_or_else(|| format!("No price in API response for {symbol}"))
    }

    /// The status and the text. The client only exists while it is used, because its certificates take memory.
    fn get(&self, url: &str) -> Result<(u16, String), ureq::Error> {
        // The same as for email. ureq has no other choice built in. The reason for the warning are attackers with a
        // quantum computer, who may know what a bitcoin costs.
        #[expect(deprecated)]
        let ring = Arc::new(rustls::crypto::ring::default_provider());
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::WebPki)
            .unversioned_rustls_crypto_provider(ring)
            .build();
        let agent: Agent = Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(12)))
            .http_status_as_error(false)
            .tls_config(tls)
            .build()
            .into();
        let mut answer = agent
            .get(url)
            .header("Accept", "application/json")
            // The site for funds refuses clients that it does not know.
            .header("User-Agent", "Mozilla/5.0")
            .call()?;
        let status = answer.status().as_u16();
        let text = answer
            .body_mut()
            .with_config()
            .limit(MAX_ANSWER)
            .read_to_string()?;
        Ok((status, text))
    }
}

/// A positive number somewhere in a JSON text.
fn price(json: &str, place: &str) -> Option<Rate> {
    let json: Value = serde_json::from_str(json).ok()?;
    let number = json.pointer(place)?.as_number()?.to_string();
    Rate::parse(&number).filter(|price| *price != Rate::of_units(0, 0))
}

/// The product, without decimals: nobody pays with parts of a rupiah.
fn value(factors: &[Rate]) -> Result<Amount, String> {
    let product = factors
        .iter()
        .try_fold(Rate::ONE, |product, factor| product.and(*factor));
    product
        .and_then(|product| Amount::plain(&product.to_string()))
        .map(Amount::round_to_whole)
        .ok_or_else(|| "The value is too large".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_in_answers() {
        let bitcoin = |json| price(json, "/bitcoin/idr").map(|price| price.to_string());
        assert_eq!(
            bitcoin(r#"{"bitcoin":{"idr":1600000000}}"#).as_deref(),
            Some("1600000000")
        );
        assert_eq!(
            bitcoin(r#"{"bitcoin":{"idr":1.6e9}}"#).as_deref(),
            Some("1600000000")
        );
        for wrong in [
            "",
            "<html>",
            "{}",
            r#"{"bitcoin":{"idr":0}}"#,
            r#"{"bitcoin":{"idr":-5}}"#,
            r#"{"bitcoin":{"idr":"5"}}"#,
        ] {
            assert_eq!(bitcoin(wrong), None, "{wrong}");
        }
        let fund = r#"{"chart":{"result":[{"meta":{"regularMarketPrice":300.5}}]}}"#;
        let found = price(fund, "/chart/result/0/meta/regularMarketPrice").unwrap();
        assert_eq!(found.to_string(), "300.5");
    }

    /// Only by hand, because it needs the internet: cargo test real_sites -- --ignored
    #[test]
    #[ignore = "asks the real sites"]
    fn real_sites_answer() {
        let prices = Prices {
            bitcoin_url: "https://api.coingecko.com".into(),
            fund_url: "https://query1.finance.yahoo.com".into(),
            known: Mutex::default(),
        };
        let million = Amount::plain("1000000").unwrap();
        assert!(prices.bitcoin(Rate::ONE).unwrap() > million);
        assert!(prices.fund("VTI", Rate::ONE).unwrap() > million);
        let unknown = prices.fund("NO/SUCH?FUND", Rate::ONE).unwrap_err();
        assert!(unknown.contains("HTTP 404"), "{unknown}");
    }

    #[test]
    fn values_have_no_decimals() {
        let value = |factors: &[&str]| {
            let factors: Vec<_> = factors.iter().map(|f| Rate::parse(f).unwrap()).collect();
            value(&factors).map(|amount| amount.to_string())
        };
        assert_eq!(value(&["1600000000", "0.0125"]).unwrap(), "20000000.0");
        assert_eq!(value(&["300.5", "16000", "2.5"]).unwrap(), "12020000.0");
        assert_eq!(value(&["1600000001", "0.00000001"]).unwrap(), "16.0");
        assert_eq!(value(&["1612345678", "0.12345678"]).unwrap(), "199055006.0");
        assert!(value(&["1600000000", "9999999"]).is_err());
    }
}
