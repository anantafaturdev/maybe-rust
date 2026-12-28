//! What a Bitcoin wallet received and sent, from a block explorer that speaks like mempool.space. An explorer on an own
//! node does too. It is asked about single addresses, never about the key.

use std::collections::{HashMap, HashSet};
use std::thread::sleep;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use ureq::Agent;

use crate::bitcoin::{Key, Script};
use crate::error::Result;
use crate::http;
use crate::money::Amount;

/// After this many addresses without anything, wallets do not look further either.
const GAP: usize = 20;
/// The confirmed transactions on a full page. The next page starts after the last of them.
const PAGE: usize = 25;
/// So that a key of a shop or an exchange does not keep the app busy for hours.
const MOST_ADDRESSES: usize = 2_000;
const MOST_TRANSACTIONS: usize = 5_000;
const MAX_ANSWER: u64 = 8 * 1024 * 1024;

/// What one transaction did to the wallet.
#[derive(Debug, PartialEq)]
pub struct Move {
    pub txid: String,
    /// Seconds since 1970. None until it is in a block.
    pub at: Option<i64>,
    /// In satoshi. Less than zero if more left than came back as change.
    pub amount: i64,
    /// What the miners got, if it was paid from this wallet.
    pub fee: i64,
    /// What the coins cost or brought in rupiah. Only an exchange knows it.
    pub paid: Option<Amount>,
}

#[derive(Debug)]
pub struct Scan {
    /// The kinds of addresses that were used. Empty if there are none.
    pub scripts: Vec<Script>,
    pub moves: Vec<Move>,
}

#[derive(Deserialize)]
struct Totals {
    tx_count: u64,
    funded_txo_sum: i64,
    spent_txo_sum: i64,
}

#[derive(Deserialize)]
struct Address {
    chain_stats: Totals,
    mempool_stats: Totals,
}

#[derive(Deserialize)]
struct Output {
    scriptpubkey_address: Option<String>,
    value: i64,
}

#[derive(Deserialize)]
struct Input {
    prevout: Option<Output>,
}

#[derive(Deserialize)]
struct Status {
    confirmed: bool,
    block_time: Option<i64>,
}

#[derive(Deserialize)]
struct Transaction {
    txid: String,
    vin: Vec<Input>,
    vout: Vec<Output>,
    fee: i64,
    status: Status,
}

struct Explorer<'a> {
    url: &'a str,
    agent: Agent,
    pause: Duration,
}

/// Everything that happened in the wallet. `scripts` are the kinds of addresses to look for.
pub fn scan(url: &str, key: &Key, scripts: &[Script]) -> Result<Scan> {
    // A public explorer is asked slowly. An own one in the same network is not encrypted, and needs no pause.
    let pause = if url.starts_with("https:") { 150 } else { 0 };
    let explorer = Explorer {
        url,
        agent: http::client(Duration::from_secs(30)).build().new_agent(),
        pause: Duration::from_millis(pause),
    };
    let mut used = Vec::new();
    let mut own = HashSet::new();
    let mut transactions = HashMap::new();
    let mut balance = 0;
    for script in scripts {
        let before = transactions.len();
        for number in [0, 1] {
            let chain = key.chain(number).ok_or("the key has no addresses")?;
            let mut unused = 0;
            for number in 0.. {
                if unused == GAP {
                    break;
                }
                // One that cannot exist is left out, like in wallets.
                let Some(address) = chain.address(number, *script) else {
                    continue;
                };
                let found: Address = explorer.ask(&address)?;
                let (chain, waiting) = (&found.chain_stats, &found.mempool_stats);
                if chain.tx_count + waiting.tx_count == 0 {
                    unused += 1;
                } else {
                    unused = 0;
                    balance += chain.funded_txo_sum - chain.spent_txo_sum + waiting.funded_txo_sum
                        - waiting.spent_txo_sum;
                    explorer.history(&address, &mut transactions)?;
                }
                own.insert(address);
                if own.len() > MOST_ADDRESSES || transactions.len() > MOST_TRANSACTIONS {
                    return Err("This wallet has too many transactions".into());
                }
            }
        }
        if transactions.len() > before {
            used.push(*script);
        }
    }
    let moves: Vec<Move> = transactions
        .into_values()
        .map(|transaction| movement(transaction, &own))
        .collect();
    // Otherwise something was added while we were reading.
    if moves.iter().map(|one| one.amount).sum::<i64>() != balance {
        return Err("The block explorer gave numbers that do not add up. Try again later".into());
    }
    Ok(Scan {
        scripts: used,
        moves,
    })
}

fn movement(transaction: Transaction, own: &HashSet<String>) -> Move {
    let sum = |outputs: &mut dyn Iterator<Item = &Output>| -> i64 {
        let is_own = |output: &&Output| {
            let address = output.scriptpubkey_address.as_ref();
            address.is_some_and(|address| own.contains(address))
        };
        outputs.filter(is_own).map(|output| output.value).sum()
    };
    let spent = sum(&mut transaction.vin.iter().filter_map(|i| i.prevout.as_ref()));
    let received = sum(&mut transaction.vout.iter());
    Move {
        txid: transaction.txid,
        at: transaction
            .status
            .block_time
            .filter(|_| transaction.status.confirmed),
        amount: received - spent,
        fee: if spent > 0 { transaction.fee } else { 0 },
        paid: None,
    }
}

impl Explorer<'_> {
    fn history(&self, address: &str, all: &mut HashMap<String, Transaction>) -> Result<()> {
        let mut page: Vec<Transaction> = self.ask(&format!("{address}/txs"))?;
        loop {
            let mut confirmed = page.iter().filter(|one| one.status.confirmed);
            let is_full = confirmed.clone().count() >= PAGE;
            let last = confirmed.next_back().map(|one| one.txid.clone());
            all.extend(page.into_iter().map(|one| (one.txid.clone(), one)));
            let Some(last) = last.filter(|_| is_full && all.len() <= MOST_TRANSACTIONS) else {
                return Ok(());
            };
            if !is_transaction(&last) {
                return Err("The block explorer gave an answer that cannot be read".into());
            }
            page = self.ask(&format!("{address}/txs/chain/{last}"))?;
        }
    }

    /// Waits and tries again if it is asked too often. Errors do not name the address.
    fn ask<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let url = format!("{}/api/address/{path}", self.url);
        for wait in [5, 15, 40, 0] {
            sleep(self.pause);
            let answer = self
                .agent
                .get(&url)
                .header("Accept", "application/json")
                .call();
            // One connection that breaks does not end the work of minutes.
            let mut answer = match answer {
                Ok(answer) => answer,
                Err(_) if wait > 0 => {
                    sleep(Duration::from_secs(wait));
                    continue;
                }
                Err(_) => return Err("The block explorer cannot be reached".into()),
            };
            match answer.status().as_u16() {
                200 => {
                    let body = answer.body_mut().with_config().limit(MAX_ANSWER);
                    let text = match body.read_to_string() {
                        Ok(text) => text,
                        Err(_) if wait > 0 => {
                            sleep(Duration::from_secs(wait));
                            continue;
                        }
                        Err(_) => {
                            return Err(
                                "The block explorer stopped in the middle of an answer".into()
                            );
                        }
                    };
                    return serde_json::from_str(&text).map_err(|_| {
                        "The block explorer gave an answer that cannot be read".into()
                    });
                }
                429 | 502..=504 if wait > 0 => sleep(Duration::from_secs(wait)),
                429 => break,
                status => return Err(format!("The block explorer returned HTTP {status}").into()),
            }
        }
        Err("The block explorer was asked too often. It is asked again later".into())
    }
}

/// Only then is it safe in an address.
pub fn is_transaction(txid: &str) -> bool {
    txid.len() == 64 && txid.bytes().all(|digit| digit.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_is_not_sent() {
        let own = HashSet::from(["mine".to_owned(), "change".to_owned()]);
        let read = |json: &str| movement(serde_json::from_str(json).unwrap(), &own);
        let sent = read(
            r#"{"txid":"a","fee":10,"status":{"confirmed":true,"block_time":5},
                "vin":[{"prevout":{"scriptpubkey_address":"mine","value":1000}}],
                "vout":[{"scriptpubkey_address":"shop","value":300},{"scriptpubkey_address":"change","value":690},
                        {"scriptpubkey_type":"op_return","value":0}]}"#,
        );
        assert_eq!((sent.at, sent.amount, sent.fee), (Some(5), -310, 10));
        // A reward of a miner has no origin.
        let received = read(
            r#"{"txid":"b","fee":0,"status":{"confirmed":false},"vin":[{"prevout":null}],
                "vout":[{"scriptpubkey_address":"mine","value":7}]}"#,
        );
        assert_eq!((received.at, received.amount, received.fee), (None, 7, 0));
    }
}
