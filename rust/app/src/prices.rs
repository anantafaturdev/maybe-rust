//! Prices from other sites: of a bitcoin in rupiah, and of the shares of a fund. They are remembered for a while,
//! because both sites are free and refuse too many questions.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde::Deserialize;
use serde_json::Value;

use crate::clock;
use crate::config::Config;
use crate::http;
use crate::model::period;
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

    /// What a bitcoin cost at the end of every day (UTC) from this one until yesterday, in whole rupiah. The site for
    /// funds knows it since 2014, in dollars. The other one only knows a year.
    pub fn bitcoin_history(&self, from: Date) -> Result<Vec<(Date, i64)>, String> {
        let today = period::today(None);
        // Dollars are not traded at the weekend.
        let start = from.saturating_sub(10.days());
        let coins = self.ask_history("BTC-USD", start)?;
        let dollars = self.ask_history(DOLLAR, start)?;
        let days = coins.range(from..today).filter_map(|(date, price)| {
            let (_, rate) = dollars.range(..=*date).next_back()?;
            Some((*date, price.and(*rate)?.units(0)?))
        });
        Ok(days.collect())
    }

    /// What a share cost in rupiah at the end of every day from this one until yesterday, in whole rupiah.
    pub fn share_history(&self, symbol: &str, from: Date) -> Result<Vec<(Date, i64)>, String> {
        let today = period::today(None);
        let start = from.saturating_sub(10.days());
        // Everything that is not a letter or a digit is escaped, so a symbol cannot change the address.
        let escaped: String = form_urlencoded::byte_serialize(symbol.as_bytes()).collect();
        let shares = self.ask_history(&escaped.replace('+', "%20"), start)?;
        let dollars = self.ask_history(DOLLAR, start)?;
        let days = shares.range(start..today).filter_map(|(date, price)| {
            let (_, rate) = dollars.range(..=*date).next_back()?;
            Some((*date, price.and(*rate)?.units(0)?))
        });
        Ok(days.collect())
    }

    /// What a dollar cost in rupiah on the days since this one.
    pub fn dollars(&self, from: Date) -> Result<BTreeMap<Date, Rate>, String> {
        self.ask_history(DOLLAR, from.saturating_sub(10.days()))
    }

    fn ask_history(&self, symbol: &str, from: Date) -> Result<BTreeMap<Date, Rate>, String> {
        let start = TimeZone::UTC.to_timestamp(from.at(0, 0, 0, 0));
        let start = start.map_err(|_| "This day is too long ago")?;
        let escaped = symbol.replace('=', "%3D");
        let url = format!(
            "{}/v8/finance/chart/{escaped}?period1={}&period2={}&interval=1d",
            self.fund_url,
            start.as_second().max(0),
            clock::unix(clock::now()),
        );
        let answer = match self.get(&url) {
            Ok((200, text)) => text,
            Ok((status, _)) => return Err(format!("Price API returned HTTP {status}")),
            Err(_) => return Err("Price API unavailable".into()),
        };
        history(&answer).ok_or_else(|| "No past prices in API response".into())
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

    /// The status and the text.
    fn get(&self, url: &str) -> Result<(u16, String), ureq::Error> {
        let agent = http::client(Duration::from_secs(12))
            .timeout_connect(Some(Duration::from_secs(5)))
            .max_redirects(5)
            .build()
            .new_agent();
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

/// The closing prices in an answer. Days without one are left out.
fn history(json: &str) -> Option<BTreeMap<Date, Rate>> {
    #[derive(Deserialize)]
    struct Quote {
        close: Vec<Option<serde_json::Number>>,
    }
    let json: Value = serde_json::from_str(json).ok()?;
    let times = json.pointer("/chart/result/0/timestamp")?.as_array()?;
    let quote = json.pointer("/chart/result/0/indicators/quote/0")?;
    let quote = Quote::deserialize(quote).ok()?;
    let days = times.iter().zip(quote.close).filter_map(|(time, price)| {
        // A day of dollars starts at midnight in London, which is an hour earlier in summer.
        let time = Timestamp::from_second(time.as_i64()? + 3600).ok()?;
        let price = Rate::parse(&price?.to_string())?;
        (price != Rate::of_units(0, 0)).then_some((period::day_of(time, None), price))
    });
    Some(days.collect())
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

    #[test]
    fn past_prices() {
        // The second is a summer day in London, which starts at 23:00 the evening before.
        let answer = r#"{"chart":{"result":[{"timestamp":[1735689600,1753657200,1753747200],
            "indicators":{"quote":[{"close":[94419.75,16350.5,null]}]}}]}}"#;
        let days: Vec<_> = history(answer).unwrap().into_iter().collect();
        let days: Vec<_> = days
            .iter()
            .map(|(date, price)| format!("{date} {price}"))
            .collect();
        assert_eq!(days, ["2025-01-01 94419.75", "2025-07-28 16350.5"]);
        assert!(history("{}").is_none());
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
        let from = "2020-02-28".parse().unwrap();
        let past = prices.bitcoin_history(from).unwrap();
        assert!(past.len() > 2000 && past[0].0 == from, "{:?}", past[0]);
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
