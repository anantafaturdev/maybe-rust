//! What somebody has and did at the exchange OKX, read with a key that can do nothing else.
//! https://www.okx.com/docs-v5/en/

use std::collections::HashMap;
use std::thread::sleep;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use ureq::Agent;

use crate::clock;
use crate::config::Okx as Settings;
use crate::error::{Error, Result};
use crate::explorer::{Move, is_transaction};
use crate::http;
use crate::money::Rate;

const COIN: &str = "BTC";
/// Marks trades that were in a file.
pub const FROM_FILE: &str = "file:";
/// The most rows in an answer, and the most answers for one question.
const PAGE: usize = 100;
const MOST_PAGES: usize = 60;
const MAX_ANSWER: u64 = 4 * 1024 * 1024;
const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_UNPACKED: usize = 64 * 1024 * 1024;
/// Coins that came into the account without a trade or a deposit: bought with a card, rewards, gifts and interest.
const GIVEN: [&str; 6] = ["28", "48", "49", "200", "229", "314"];
/// Interest, which can come every hour, so that there is one line for each month.
const INTEREST: [&str; 5] = ["83", "89", "307", "308", "309"];

/// A purchase or a sale of bitcoins.
#[derive(Debug, PartialEq)]
pub struct Trade {
    pub id: String,
    pub order: String,
    pub at: i64,
    /// In satoshi, after the fee. Less than zero if they were sold.
    pub amount: i64,
    /// What was paid or received for it, with its currency, after the fee. None if that was another coin.
    pub money: Option<(String, Rate)>,
}

/// What is known without files.
pub struct Reading {
    /// In satoshi.
    pub balance: i64,
    pub trades: Vec<Trade>,
    /// Deposits, withdrawals and gifts.
    pub moves: Vec<Move>,
}

/// The file with everything that happened in a quarter.
pub enum Archive {
    /// It has to be asked for.
    Missing,
    /// It takes them a few hours.
    InWork,
    /// Nothing happened in it, or it is too long ago.
    Empty,
    Ready(String),
}

pub struct Okx<'a> {
    settings: &'a Settings,
    agent: Agent,
    pause: Duration,
}

#[derive(Deserialize)]
struct Answer {
    code: String,
    #[serde(default)]
    data: Vec<Value>,
}

/// A field, which are all texts. Empty if there is none.
fn text<'a>(row: &'a Value, name: &str) -> &'a str {
    row.get(name).and_then(Value::as_str).unwrap_or("")
}

fn seconds(row: &Value, name: &str) -> Option<i64> {
    Some(text(row, name).parse::<i64>().ok()? / 1000)
}

/// A number without its sign, and whether it is less than zero.
fn number(text: &str) -> Option<(bool, Rate)> {
    let (is_negative, digits) = match text.trim().strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.trim()),
    };
    // Tiny numbers can be written like 1E-8.
    let number = match digits.contains(['e', 'E']) {
        true => Rate::parse(&format!("{:.12}", digits.parse::<f64>().ok()?))?,
        false => Rate::parse(digits)?,
    };
    Some((is_negative, number))
}

fn satoshi(text: &str) -> Option<i64> {
    let (is_negative, number) = number(text)?;
    let units = number.units(8)?;
    Some(if is_negative { -units } else { units })
}

impl<'a> Okx<'a> {
    pub fn new(settings: &'a Settings) -> Self {
        // Everything may be asked at least five times in a second, except for bills. Tests need no pause.
        let pause = if settings.url.starts_with("https:") {
            220
        } else {
            0
        };
        Self {
            settings,
            agent: http::client(Duration::from_secs(60)).build().new_agent(),
            pause: Duration::from_millis(pause),
        }
    }

    /// Fails if somebody could trade or withdraw with the key.
    pub fn check_key(&self) -> Result<()> {
        let rows = self.get("/api/v5/account/config")?;
        let can = rows.first().map_or("", |row| text(row, "perm"));
        if can.contains("trade") || can.contains("withdraw") {
            return Err("This OKX key can trade or withdraw. Make a new one that can only read, and delete this one".into());
        }
        Ok(())
    }

    pub fn read(&self) -> Result<Reading> {
        let mut trades = Vec::new();
        let fills = self.pages("/api/v5/trade/fills-history?instType=SPOT", "billId", 1)?;
        trades.extend(fills.iter().filter_map(fill));
        let converts = self.pages("/api/v5/asset/convert/history?", "ts", 1)?;
        trades.extend(converts.iter().filter_map(convert));
        let mut moves = Vec::new();
        let deposits = self.pages("/api/v5/asset/deposit-history?ccy=BTC", "ts", 1)?;
        add_up(&mut moves, deposits.iter().filter_map(deposit));
        let withdrawals = self.pages("/api/v5/asset/withdrawal-history?ccy=BTC", "ts", 1)?;
        add_up(&mut moves, withdrawals.iter().filter_map(withdrawal));
        let bills = "/api/v5/asset/bills-history?ccy=BTC&pagingType=2";
        let bills = self.pages(bills, "billId", 5)?;
        add_up(&mut moves, bills.iter().filter_map(gift));
        // The balance last, because coins that came in between are found the next time.
        Ok(Reading {
            balance: self.balance()?,
            trades,
            moves,
        })
    }

    /// In the accounts for deposits, for trading and for savings.
    fn balance(&self) -> Result<i64> {
        const UNREADABLE: &str = "OKX gave a balance that cannot be read";
        let mut sum = 0;
        for row in self.get("/api/v5/asset/balances?ccy=BTC")? {
            sum += satoshi(text(&row, "bal")).ok_or(UNREADABLE)?;
        }
        for row in self.get("/api/v5/account/balance?ccy=BTC")? {
            let details = row.get("details").and_then(Value::as_array);
            for row in details.into_iter().flatten() {
                if text(row, "ccy") == COIN {
                    sum += satoshi(text(row, "cashBal")).ok_or(UNREADABLE)?;
                }
            }
        }
        for row in self.get("/api/v5/finance/savings/balance?ccy=BTC")? {
            sum += satoshi(text(&row, "amt")).ok_or(UNREADABLE)?;
        }
        Ok(sum)
    }

    /// When something happened in the account for the first time.
    pub fn first_time(&self) -> Result<Option<i64>> {
        let bills = self.pages("/api/v5/asset/bills-history?pagingType=2", "billId", 5)?;
        if bills.len() >= PAGE * MOST_PAGES {
            return Ok(Some(0));
        }
        Ok(bills.iter().filter_map(|row| seconds(row, "ts")).min())
    }

    /// `quarter` is like 2025-Q3.
    pub fn archive(&self, quarter: &str) -> Result<Archive> {
        let (year, part) = quarter.split_once('-').ok_or("this is no quarter")?;
        let path = format!("/api/v5/account/bills-history-archive?year={year}&quarter={part}");
        let rows = match self.answer("GET", &path, "")? {
            Answer { code, data } if code == "0" => data,
            Answer { code, .. } => {
                return archive_state(&code).ok_or_else(|| explain(&code).into());
            }
        };
        let Some(row) = rows.first() else {
            return Ok(Archive::Missing);
        };
        Ok(match (text(row, "state"), text(row, "fileHref")) {
            ("finished", link) if !link.is_empty() => Archive::Ready(link.to_owned()),
            ("ongoing", _) => Archive::InWork,
            _ => Archive::Missing,
        })
    }

    /// Asks them to make the file. Only 12 times a day.
    pub fn ask_for_archive(&self, quarter: &str) -> Result<Archive> {
        let (year, part) = quarter.split_once('-').ok_or("this is no quarter")?;
        let body = json!({ "year": year, "quarter": part }).to_string();
        let answer = self.answer("POST", "/api/v5/account/bills-history-archive", &body)?;
        match answer.code.as_str() {
            "0" => Ok(Archive::InWork),
            code => archive_state(code).ok_or_else(|| explain(code).into()),
        }
    }

    /// The trades in a file. Its address is a secret, so it is in no message, and the key is not sent there.
    pub fn download(&self, link: &str) -> Result<Vec<Trade>> {
        let is_test = self.settings.url.starts_with("http:");
        // Their example has no encryption. The file is asked for with it anyway.
        let link = match link.strip_prefix("http://") {
            Some(rest) if !is_test => format!("https://{rest}"),
            _ => link.to_owned(),
        };
        let failed = |_| Error::from("A file with older trades could not be loaded from OKX");
        let mut answer = self.agent.get(&link).call().map_err(failed)?;
        if answer.status().as_u16() != 200 {
            return Err("OKX did not give a file with older trades".into());
        }
        let body = answer.body_mut().with_config().limit(MAX_FILE);
        let file = unpack(&body.read_to_vec().map_err(failed)?)
            .ok_or("A file with older trades from OKX cannot be read")?;
        archived(&String::from_utf8_lossy(&file))
    }

    /// Rows from the newest to the oldest. Each page starts after the last row of the one before.
    fn pages(&self, path: &str, mark: &str, slower: u32) -> Result<Vec<Value>> {
        let mut all: Vec<Value> = Vec::new();
        for _ in 0..MOST_PAGES {
            let after = all.last().map(|row| text(row, mark).to_owned());
            let after = after.map_or(String::new(), |after| format!("&after={after}"));
            sleep(self.pause * (slower - 1));
            let page = self.get(&format!("{path}&limit={PAGE}{after}"))?;
            let is_last = page.len() < PAGE;
            all.extend(page);
            if is_last {
                return Ok(all);
            }
        }
        // Nobody has that many trades, but interest comes every hour. What is older counts as not explained.
        Ok(all)
    }

    fn get(&self, path: &str) -> Result<Vec<Value>> {
        let answer = self.answer("GET", &path.replace("?&", "?"), "")?;
        match answer.code.as_str() {
            "0" => Ok(answer.data),
            code => Err(explain(code).into()),
        }
    }

    /// Tries again if they are busy.
    fn answer(&self, method: &str, path: &str, body: &str) -> Result<Answer> {
        for wait in [2, 5, 20, 0] {
            sleep(self.pause);
            match self.ask_once(method, path, body) {
                Ok(answer) if !matches!(answer.code.as_str(), "50011" | "50013" | "50001") => {
                    return Ok(answer);
                }
                Err(error) if wait == 0 => return Err(error),
                _ => sleep(Duration::from_secs(wait)),
            }
        }
        Err("OKX is busy. It is asked again later".into())
    }

    fn ask_once(&self, method: &str, path: &str, body: &str) -> Result<Answer> {
        let settings = self.settings;
        let now = Timestamp::try_from(clock::now()).map_err(|_| "the clock is wrong")?;
        let time = now.strftime("%Y-%m-%dT%H:%M:%S.%3fZ").to_string();
        let mut mac = Hmac::<Sha256>::new_from_slice(settings.secret.as_bytes())
            .map_err(|_| "the OKX secret cannot be used")?;
        mac.update(format!("{time}{method}{path}{body}").as_bytes());
        let signature = BASE64_STANDARD.encode(mac.finalize().into_bytes());
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", settings.url))
            .header("Content-Type", "application/json")
            .header("OK-ACCESS-KEY", &settings.key)
            .header("OK-ACCESS-SIGN", signature)
            .header("OK-ACCESS-TIMESTAMP", time)
            .header("OK-ACCESS-PASSPHRASE", &settings.passphrase);
        // No message repeats what was sent.
        let sent = match body {
            "" => request.body(()).ok().map(|request| self.agent.run(request)),
            body => request
                .body(body)
                .ok()
                .map(|request| self.agent.run(request)),
        };
        let sent = sent.ok_or("the OKX key has letters that cannot be sent")?;
        let mut answer = sent.map_err(|_| "OKX cannot be reached")?;
        let status = answer.status();
        let body = answer.body_mut().with_config().limit(MAX_ANSWER);
        let text = body
            .read_to_string()
            .map_err(|_| "OKX stopped in the middle of an answer")?;
        serde_json::from_str(&text)
            .map_err(|_| format!("OKX returned HTTP {}", status.as_u16()).into())
    }
}

/// What a refusal says about the file of a quarter.
fn archive_state(code: &str) -> Option<Archive> {
    match code {
        "51604" => Some(Archive::Missing),
        "51607" => Some(Archive::InWork),
        "51605" | "51608" => Some(Archive::Empty),
        _ => None,
    }
}

fn explain(code: &str) -> String {
    match code {
        "50110" | "50121" => "OKX does not accept this key from the address of this server. Add the address to the key",
        "50101" | "50111" | "50119" => "OKX does not know this key. Was it deleted, or is it from another region or for demo trading?",
        "50105" => "The passphrase of the OKX key is wrong",
        "50113" => "The secret of the OKX key is wrong",
        "50102" | "50112" => "The clock of this server is wrong, so OKX refuses to answer",
        "50120" => "The OKX key is not allowed to read this",
        _ => return format!("OKX refused to answer, with the code {code}"),
    }
    .into()
}

/// Several deposits can be in one transaction.
fn add_up(all: &mut Vec<Move>, more: impl Iterator<Item = Move>) {
    let mut places: HashMap<String, usize> = HashMap::new();
    for one in more {
        let known = places.get(&one.txid).and_then(|place| all.get_mut(*place));
        if let Some(known) = known {
            known.amount += one.amount;
            known.at = known.at.min(one.at);
            known.fee += one.fee;
        } else {
            places.insert(one.txid.clone(), all.len());
            all.push(one);
        }
    }
}

/// The id that the chain knows, so that the other wallet has the same. Transfers within OKX have none.
fn chain_id(row: &Value, own: &str) -> String {
    let id = text(row, "txId").to_lowercase();
    if is_transaction(&id) {
        id
    } else {
        format!("okx-{own}")
    }
}

fn deposit(row: &Value) -> Option<Move> {
    let is_there = matches!(text(row, "state"), "1" | "2");
    (is_there && text(row, "ccy") == COIN).then_some(())?;
    Some(Move {
        txid: chain_id(row, &format!("d{}", text(row, "depId"))),
        at: seconds(row, "ts"),
        amount: satoshi(text(row, "amt"))?,
        fee: 0,
        paid: None,
    })
}

fn withdrawal(row: &Value) -> Option<Move> {
    let is_gone = !matches!(text(row, "state"), "-1" | "-2" | "-3");
    (is_gone && text(row, "ccy") == COIN).then_some(())?;
    let fee = match text(row, "feeCcy") {
        COIN | "" => satoshi(text(row, "fee")).unwrap_or(0).abs(),
        _ => 0,
    };
    Some(Move {
        txid: chain_id(row, &format!("w{}", text(row, "wdId"))),
        at: seconds(row, "ts"),
        amount: -(satoshi(text(row, "amt"))? + fee),
        fee,
        paid: None,
    })
}

fn gift(row: &Value) -> Option<Move> {
    let amount = satoshi(text(row, "balChg"))?;
    let at = seconds(row, "ts")?;
    let kind = text(row, "type");
    let is_interest = INTEREST.contains(&kind);
    let is_gift = is_interest || GIVEN.contains(&kind);
    let txid = if is_interest {
        let month = Timestamp::from_second(at).ok()?.strftime("%Y-%m");
        format!("okx-i{month}")
    } else {
        format!("okx-b{}", text(row, "billId"))
    };
    (is_gift && text(row, "ccy") == COIN && amount > 0).then_some(Move {
        txid,
        at: Some(at),
        amount,
        fee: 0,
        paid: None,
    })
}

/// One of the last three months.
fn fill(row: &Value) -> Option<Trade> {
    let pair = text(row, "instId");
    let (base, quote) = pair.split_once('-')?;
    let is_buy = text(row, "side") == "buy";
    let (_, size) = number(text(row, "fillSz"))?;
    let (_, price) = number(text(row, "fillPx"))?;
    let money = price.and(size)?;
    // Less than zero, except for the few who get something for trading.
    let (is_cost, fee) = number(text(row, "fee")).unwrap_or((false, Rate::ZERO));
    let fee_currency = text(row, "feeCcy");
    let with_fee = |amount: Rate, is_received: bool| match is_cost == is_received {
        true => amount.minus(fee),
        false => amount.plus(fee),
    };
    // Bitcoins are bought with money, or are the money that buys something else.
    let (is_received, mut coins, mut other) = match (base, quote) {
        (COIN, _) => (is_buy, size, Some((quote.to_owned(), money))),
        (_, COIN) => (!is_buy, money, None),
        _ => return None,
    };
    if fee_currency == COIN {
        coins = with_fee(coins, is_received);
    } else if let Some((currency, money)) = &mut other
        && currency == fee_currency
    {
        *money = with_fee(*money, !is_received);
    }
    let amount = coins.units(8)?;
    Some(Trade {
        id: format!("{pair}:{}", text(row, "tradeId")),
        order: text(row, "ordId").to_owned(),
        at: seconds(row, "fillTime").or_else(|| seconds(row, "ts"))?,
        amount: if is_received { amount } else { -amount },
        money: other,
    })
}

/// "Convert" is a trade with OKX itself, without a fee.
fn convert(row: &Value) -> Option<Trade> {
    (text(row, "state") == "fullyFilled").then_some(())?;
    let is_buy = text(row, "side") == "buy";
    let (base, quote) = (text(row, "baseCcy"), text(row, "quoteCcy"));
    let (is_received, coins, money) = match (base, quote) {
        (COIN, _) => (is_buy, "fillBaseSz", Some((quote, "fillQuoteSz"))),
        (_, COIN) => (!is_buy, "fillQuoteSz", Some((base, "fillBaseSz"))),
        _ => return None,
    };
    let amount = satoshi(text(row, coins))?;
    let money = money.and_then(|(currency, field)| {
        let (_, money) = number(text(row, field))?;
        Some((currency.to_owned(), money))
    });
    let id = text(row, "tradeId");
    Some(Trade {
        id: format!("convert:{id}"),
        order: format!("c{id}"),
        at: seconds(row, "ts")?,
        amount: if is_received { amount } else { -amount },
        money,
    })
}

/// The trades in a table with a row for each currency that changed.
fn archived(table: &str) -> Result<Vec<Trade>> {
    let table = table.trim_start_matches('\u{feff}');
    let mut lines = table.lines().filter(|line| !line.trim().is_empty());
    let clean = |cell: &str| cell.trim().trim_matches(['"', '\'']).trim().to_owned();
    let Some(head) = lines.next() else {
        return Ok(Vec::new());
    };
    let mark = if head.contains('\t') { '\t' } else { ',' };
    let names: Vec<_> = head.split(mark).map(clean).collect();
    for needed in [
        "instId", "ts", "balChg", "ccy", "tradeId", "ordId", "subType",
    ] {
        if !names.iter().any(|name| name == needed) {
            return Err("A file with older trades from OKX has other columns than expected".into());
        }
    }
    let rows: Vec<HashMap<&str, String>> = lines
        .map(|line| {
            let cells = line.split(mark).map(clean);
            names.iter().map(String::as_str).zip(cells).collect()
        })
        .collect();
    let cell = |row: &HashMap<&str, String>, name| row.get(name).cloned().unwrap_or_default();
    let is_trade = |row: &HashMap<&str, String>| {
        let is_spot = matches!(cell(row, "instType").as_str(), "SPOT" | "");
        let is_pair = cell(row, "instId").matches('-').count() == 1;
        let kind = cell(row, "subType");
        is_spot
            && is_pair
            && matches!(kind.as_str(), "1" | "2" | "204" | "205")
            && !cell(row, "tradeId").is_empty()
    };
    let id =
        |row: &HashMap<&str, String>| format!("{}:{}", cell(row, "instId"), cell(row, "tradeId"));
    let mut others: HashMap<String, (String, Rate)> = HashMap::new();
    for row in rows
        .iter()
        .filter(|row| is_trade(row) && cell(row, "ccy") != COIN)
    {
        if let Some((_, money)) = number(&cell(row, "balChg")) {
            others.insert(id(row), (cell(row, "ccy"), money));
        }
    }
    let coins = rows
        .iter()
        .filter(|row| is_trade(row) && cell(row, "ccy") == COIN);
    let trades = coins.filter_map(|row| {
        let pair = cell(row, "instId");
        let time = [cell(row, "fillTime"), cell(row, "ts")];
        let time = time.iter().find_map(|time| time.parse::<i64>().ok())?;
        let amount = satoshi(&cell(row, "balChg"))?;
        let quote = pair.strip_prefix("BTC-");
        let money = quote.and_then(|quote| {
            others.remove(&id(row)).or_else(|| {
                let (_, price) = number(&cell(row, "px"))?;
                let money = price.and(Rate::of_units(amount.abs(), 8))?;
                Some((quote.to_owned(), money))
            })
        });
        Some(Trade {
            id: format!("{FROM_FILE}{}", id(row)),
            order: cell(row, "ordId"),
            at: time / 1000,
            amount,
            money,
        })
    });
    Ok(trades.collect())
}

/// The first file in a zip archive, or what was packed with gzip. Anything else is returned as it is.
fn unpack(file: &[u8]) -> Option<Vec<u8>> {
    let short = |at: usize| {
        let bytes = file.get(at..at + 2)?;
        Some(usize::from(u16::from_le_bytes(bytes.try_into().ok()?)))
    };
    let inflate =
        |packed| miniz_oxide::inflate::decompress_to_vec_with_limit(packed, MAX_UNPACKED).ok();
    if file.starts_with(b"PK\x03\x04") {
        let content = file.get(30 + short(26)? + short(28)?..)?;
        return match short(8)? {
            0 => {
                let size = u32::from_le_bytes(file.get(18..22)?.try_into().ok()?);
                content
                    .get(..usize::try_from(size).ok()?)
                    .map(<[u8]>::to_vec)
            }
            8 => inflate(content),
            _ => None,
        };
    }
    if file.starts_with(&[0x1f, 0x8b]) {
        let flags = *file.get(3)?;
        let mut content = file.get(10..)?;
        if flags & 4 != 0 {
            content = content.get(2 + short(10)?..)?;
        }
        for flag in [8, 16] {
            if flags & flag != 0 {
                let end = content.iter().position(|byte| *byte == 0)?;
                content = content.get(end + 1..)?;
            }
        }
        return inflate(content);
    }
    Some(file.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(trade: Option<Trade>) -> (i64, String) {
        let trade = trade.unwrap();
        let money = trade
            .money
            .map(|(currency, money)| format!("{money} {currency}"));
        (trade.amount, money.unwrap_or_default())
    }

    #[test]
    fn fees_belong_to_the_price() {
        let row = |pair: &str, side: &str, fee: &str, currency: &str| {
            json!({ "instId": pair, "side": side, "fillSz": "0.5", "fillPx": "1000", "fee": fee, "feeCcy": currency,
                    "tradeId": "7", "ordId": "8", "fillTime": "1708587373361" })
        };
        let read = |pair, side, fee, currency| told(fill(&row(pair, side, fee, currency)));
        assert_eq!(
            read("BTC-USDT", "buy", "-0.001", "BTC"),
            (49_900_000, "500 USDT".into())
        );
        assert_eq!(
            read("BTC-USDT", "buy", "-2", "USDT"),
            (50_000_000, "502 USDT".into())
        );
        assert_eq!(
            read("BTC-USDT", "sell", "-2", "USDT"),
            (-50_000_000, "498 USDT".into())
        );
        assert_eq!(
            read("BTC-USDT", "sell", "2", "USDT"),
            (-50_000_000, "502 USDT".into())
        );
        // Here bitcoins are what others pay with.
        let mut coins = row("ETH-BTC", "buy", "-0.001", "ETH");
        coins["fillPx"] = json!("0.04");
        assert_eq!(told(fill(&coins)), (-2_000_000, String::new()));
        coins["side"] = json!("sell");
        coins["fee"] = json!("-0.0001");
        coins["feeCcy"] = json!("BTC");
        assert_eq!(told(fill(&coins)), (1_990_000, String::new()));
        assert!(fill(&row("ETH-USDT", "buy", "0", "")).is_none());
        assert_eq!(
            fill(&row("BTC-USDT", "buy", "0", "BTC")).unwrap().id,
            "BTC-USDT:7"
        );
    }

    #[test]
    fn withdrawals_include_their_fee() {
        let id = "AB".repeat(32);
        let row = json!({ "ccy": "BTC", "amt": "0.01", "fee": "0.0001", "feeCcy": "BTC", "state": "2",
                          "txId": id, "wdId": "5", "ts": "1655251200000" });
        let found = withdrawal(&row).unwrap();
        assert_eq!(
            (found.amount, found.fee, found.at),
            (-1_010_000, 10_000, Some(1_655_251_200))
        );
        assert_eq!(found.txid, id.to_lowercase());
        let mut other = row.clone();
        other["txId"] = json!("");
        assert_eq!(withdrawal(&other).unwrap().txid, "okx-w5");
        other["state"] = json!("-2");
        assert!(withdrawal(&other).is_none());
    }

    #[test]
    fn files_with_older_trades() {
        let table = "\u{feff}instType,billId,subType,ts,balChg,sz,px,ccy,fee,instId,ordId,tradeId,fillTime\r\n\
            SPOT,1,1,1753600000000,0.000999,0.001,100000,BTC,-0.000001,BTC-USDT,9,77,1753599999000\r\n\
            SPOT,2,1,1753600000000,-100,100,100000,USDT,0,BTC-USDT,9,77,1753599999000\r\n\
            SPOT,3,2,1753600000000,-1E-3,0.001,100000,BTC,0,BTC-USDC,10,78,\r\n\
            SWAP,4,3,1753600000000,-1,1,1,BTC,0,BTC-USD-SWAP,11,79,\r\n\
            ,5,11,1753600000000,1,1,,BTC,0,,,,\r\n";
        let trades = archived(table).unwrap();
        assert_eq!(trades.len(), 2);
        assert_eq!(
            (trades[0].id.as_str(), trades[0].at),
            ("file:BTC-USDT:77", 1_753_599_999)
        );
        let mut trades = trades.into_iter();
        assert_eq!(told(trades.next()), (99_900, "100 USDT".into()));
        assert_eq!(told(trades.next()), (-100_000, "100 USDC".into()));
        assert!(archived("a,b\n1,2").is_err());
        assert!(archived("").unwrap().is_empty());
    }

    #[test]
    fn packed_files() {
        let packed = miniz_oxide::deflate::compress_to_vec(b"hello", 6);
        let mut zip = b"PK\x03\x04\x14\0\x08\0\x08\0".to_vec();
        // Sizes that are only told after the content, as programs do that write while they pack.
        zip.extend([0; 16]);
        zip.extend([5, 0, 2, 0]);
        zip.extend(b"a.csvxx");
        zip.extend(&packed);
        zip.extend(b"PK\x07\x08 more");
        assert_eq!(unpack(&zip).unwrap(), b"hello");
        let mut gzip = vec![0x1f, 0x8b, 8, 8, 0, 0, 0, 0, 0, 3];
        gzip.extend(b"a.csv\0");
        gzip.extend(&packed);
        gzip.extend([0; 8]);
        assert_eq!(unpack(&gzip).unwrap(), b"hello");
        assert_eq!(unpack(b"hello").unwrap(), b"hello");
        assert!(unpack(b"PK\x03\x04").is_none());
    }
}
