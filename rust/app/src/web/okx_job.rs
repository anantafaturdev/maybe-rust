//! Puts together what happened at OKX. It only tells about trades of the last three months. For older ones it makes a
//! file for each quarter, which takes hours, so they come in later. Everything that was read once is kept.

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::civil::Date;

use super::App;
use crate::clock;
use crate::error::Result;
use crate::explorer::{Move, Scan};
use crate::id::Id;
use crate::model::okx::{self, Stored};
use crate::model::period;
use crate::money::{Amount, Rate};
use crate::okx::{Archive, Okx, Trade};

/// OKX allows 12 in a day.
const MOST_ASKED: usize = 10;
const DAY: i64 = 86_400;
/// A file that is still not there is asked for again.
const PATIENCE: i64 = 3 * DAY;
/// Less than this many satoshi are missing because of rounding.
const DUST: i64 = 100;

/// Returns what is known, and something that did not work although the rest did.
pub fn read(app: &App, wallet: Id) -> Result<(Scan, Option<String>)> {
    let settings = app.config.okx.as_ref();
    let settings = settings.ok_or("The settings have no OKX key")?;
    let okx = Okx::new(settings);
    okx.check_key()?;
    let reading = okx.read()?;
    app.db
        .write(|db| okx::save_trades(db, wallet, &reading.trades))?;
    let mut problem = read_archives(app, &okx, wallet)
        .err()
        .map(|e| e.to_string());

    let trades = app.db.read(|db| okx::trades(db, wallet))?;
    let first = trades.iter().map(|trade| trade.at).min();
    let dollars = match first.and_then(day) {
        Some(first) => app.prices.dollars(first).unwrap_or_else(|error| {
            problem = Some(error);
            BTreeMap::new()
        }),
        None => BTreeMap::new(),
    };
    let mut moves = reading.moves;
    moves.extend(orders(trades, &dollars));
    moves.extend(rest(&moves, reading.balance));
    let scan = Scan {
        scripts: Vec::new(),
        moves,
    };
    Ok((scan, problem))
}

fn day(at: i64) -> Option<Date> {
    Some(period::day_of(Timestamp::from_second(at).ok()?, None))
}

/// One movement for each order, which can be many trades. The file of a quarter and the list of the last three months
/// can both have an order, divided into other parts, so only the one that knows more of it counts.
fn orders(trades: Vec<Stored>, dollars: &BTreeMap<Date, Rate>) -> Vec<Move> {
    let mut sources: BTreeMap<(String, bool), Move> = BTreeMap::new();
    for trade in trades {
        let paid = rupiah(&trade, dollars);
        let txid = format!("okx-o{}", trade.order);
        let order = sources
            .entry((trade.order, trade.is_from_file))
            .or_insert_with(|| Move {
                txid,
                at: Some(trade.at),
                amount: 0,
                fee: 0,
                paid: Some(Amount::ZERO),
            });
        order.amount += trade.amount;
        order.at = order.at.min(Some(trade.at));
        order.paid = order.paid.zip(paid).map(|(sum, paid)| sum + paid);
    }
    let mut orders: BTreeMap<String, Move> = BTreeMap::new();
    for ((name, _), mut order) in sources {
        order.paid = order.paid.map(Amount::round_to_whole);
        let known = orders.get(&name).map_or(0, |known| known.amount.abs());
        if order.amount.abs() > known {
            orders.insert(name, order);
        }
    }
    orders.into_values().collect()
}

/// Dollars and the coins that stand for them cost the same. None for anything else, which then counts with the price
/// of the bitcoins on that day.
fn rupiah(trade: &Stored, dollars: &BTreeMap<Date, Rate>) -> Option<Amount> {
    let (currency, money) = trade.money.as_ref()?;
    let rate = match currency.as_str() {
        "IDR" => Rate::ONE,
        "USD" | "USDT" | "USDC" => *dollars.range(..=day(trade.at)?).next_back()?.1,
        _ => return None,
    };
    Amount::whole_number(1).times(money.and(rate)?).ok()
}

/// What nothing explains, such as trades in files that are not there yet, or coins that work somewhere in OKX.
/// It came at the beginning, or left just now.
fn rest(moves: &[Move], balance: i64) -> Option<Move> {
    let known: i64 = moves.iter().map(|one| one.amount).sum();
    let amount = balance - known;
    let now = i64::try_from(clock::unix(clock::now())).ok();
    let first = moves.iter().filter_map(|one| one.at).min();
    (amount.abs() >= DUST).then(|| Move {
        txid: okx::REST.into(),
        at: if amount > 0 { first.or(now) } else { now },
        amount,
        fee: 0,
        paid: None,
    })
}

/// Reads the files that are ready, and asks for others, the newest first.
fn read_archives(app: &App, okx: &Okx<'_>, wallet: Id) -> Result<()> {
    let now = i64::try_from(clock::unix(clock::now())).unwrap_or(i64::MAX);
    if !app.db.read(|db| okx::has_quarters(db, wallet))? {
        let first = okx.first_time()?.unwrap_or(now);
        let list = quarters(day(first), day(now));
        app.db.write(|db| okx::add_quarters(db, wallet, &list))?;
    }
    let mut waiting = app.db.read(|db| okx::open_quarters(db, wallet))?;
    waiting.sort_by(|a, b| b.name.cmp(&a.name));
    let is_recent = |at: &Option<i64>| at.is_some_and(|at| now - at < DAY);
    let mut asked = waiting
        .iter()
        .filter(|one| is_recent(&one.asked_at))
        .count();
    let mut problem = None;
    for quarter in &waiting {
        let result = (|| match okx.archive(&quarter.name)? {
            Archive::Ready(link) => {
                let trades: Vec<Trade> = okx.download(&link)?;
                app.db.write(|db| {
                    okx::save_trades(db, wallet, &trades)?;
                    okx::finish_quarter(db, wallet, &quarter.name)
                })
            }
            Archive::InWork => Ok(()),
            Archive::Empty => app
                .db
                .write(|db| okx::finish_quarter(db, wallet, &quarter.name)),
            Archive::Missing => {
                let is_waiting = quarter.asked_at.is_some_and(|at| now - at < PATIENCE);
                if is_waiting || asked >= MOST_ASKED {
                    return Ok(());
                }
                asked += 1;
                let is_empty = matches!(okx.ask_for_archive(&quarter.name)?, Archive::Empty);
                app.db.write(|db| match is_empty {
                    true => okx::finish_quarter(db, wallet, &quarter.name),
                    false => okx::ask_quarter(db, wallet, &quarter.name, now),
                })
            }
        })();
        // One that does not work does not stop the others.
        problem = result.err().or(problem);
    }
    problem.map_or(Ok(()), Err)
}

/// Those that are over, such as 2025-Q3. One more at the beginning, because their description of the dates in a file
/// contradicts itself.
fn quarters(first: Option<Date>, today: Option<Date>) -> Vec<String> {
    let number = |date: Date| i32::from(date.year()) * 4 + i32::from((date.month() - 1) / 3);
    let (Some(first), Some(today)) = (first, today) else {
        return Vec::new();
    };
    // They have nothing from before 2021.
    let range = (number(first) - 1).max(2021 * 4)..number(today);
    range
        .map(|number| format!("{}-Q{}", number / 4, number % 4 + 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarters_that_are_over() {
        let list = |first: &str, today: &str| quarters(first.parse().ok(), today.parse().ok());
        assert_eq!(
            list("2025-07-27", "2026-03-31"),
            ["2025-Q2", "2025-Q3", "2025-Q4"]
        );
        assert_eq!(list("2020-01-01", "2021-04-01"), ["2021-Q1"]);
        assert!(list("2026-12-28", "2026-12-28").len() == 1);
    }

    #[test]
    fn trades_of_an_order_are_one() {
        let trade = |order: &str, at, amount, money: Option<(&str, &str)>| Stored {
            order: order.trim_start_matches('+').into(),
            is_from_file: order.starts_with('+'),
            at,
            amount,
            money: money.map(|(text, currency)| (currency.into(), Rate::parse(text).unwrap())),
        };
        let dollars = BTreeMap::from([(day(0).unwrap(), Rate::parse("16000").unwrap())]);
        let found = orders(
            vec![
                trade("a", DAY, 100, Some(("1.5", "USDT"))),
                trade("a", 5, 50, Some(("0.5", "USDT"))),
                // The same order in a file, once with less of it and once with more.
                trade("+a", 5, 60, Some(("9", "USDT"))),
                trade("b", 5, 50, Some(("7", "EUR"))),
                trade("d", 5, 10, Some(("7", "EUR"))),
                trade("+d", 5, 30, Some(("9000", "IDR"))),
                trade("c", 5, -50, Some(("7000", "IDR"))),
            ],
            &dollars,
        );
        let texts: Vec<_> = found
            .iter()
            .map(|one| (one.amount, one.at, one.paid.map(|paid| paid.to_string())))
            .collect();
        assert_eq!(
            texts,
            [
                (150, Some(5), Some("32000.0".into())),
                (50, Some(5), None),
                (-50, Some(5), Some("7000.0".into())),
                (30, Some(5), Some("9000.0".into()))
            ]
        );
        assert_eq!(rest(&found, 5_180).unwrap().amount, 5_000);
        assert_eq!(rest(&found, 5_180).unwrap().at, Some(5));
        assert!(rest(&found, 179).is_none());
    }
}
