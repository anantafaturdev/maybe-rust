//! What was read from Pluang, and what it means for an ETF account: the shares it holds, what they cost, and what they
//! were worth on every day. See pluang.rs and web/pluang_job.rs.

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::account::Account;
use super::details::Details;
use super::family::Family;
use super::period::{self, Period};
use super::series::{Point, Series};
use super::to_date;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Currency, Rate};
use crate::pluang::{DECIMALS, Reading, SignIn};

/// A millionth of a share, which is the smallest that the app keeps, is rounding.
const DUST: i64 = 1000;

/// A household that is signed in.
pub struct Link {
    pub client: String,
    pub secret: String,
    pub refresh: String,
    /// In seconds since 1970, and why the last attempt failed.
    pub read_at: Option<i64>,
    pub problem: Option<String>,
    pub is_signed_out: bool,
}

pub fn connection(db: &Connection, family: Id) -> Result<Option<Link>> {
    let sql = "SELECT client_id, client_secret, refresh_token, read_at, problem, is_signed_out
               FROM app_pluang WHERE family_id = ?";
    Ok(db
        .query_row(sql, [family], |row| {
            Ok(Link {
                client: row.get(0)?,
                secret: row.get(1)?,
                refresh: row.get(2)?,
                read_at: row.get(3)?,
                problem: row.get(4)?,
                is_signed_out: row.get(5)?,
            })
        })
        .optional()?)
}

pub fn families(db: &Connection) -> Result<Vec<Id>> {
    let mut statement = db.prepare("SELECT family_id FROM app_pluang")?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn save_signin(db: &Connection, family: Id, signin: &SignIn) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO app_pluang_signins (family_id, client_id, client_secret, state, verifier)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![family, signin.client, signin.secret, signin.state, signin.verifier],
    )?;
    Ok(())
}

/// A sign-in that was started and not finished.
pub fn signin(db: &Connection, family: Id) -> Result<Option<SignIn>> {
    let sql = "SELECT client_id, client_secret, state, verifier FROM app_pluang_signins WHERE family_id = ?";
    Ok(db
        .query_row(sql, [family], |row| {
            Ok(SignIn {
                client: row.get(0)?,
                secret: row.get(1)?,
                state: row.get(2)?,
                verifier: row.get(3)?,
            })
        })
        .optional()?)
}

/// What was read before stays.
pub fn save_connection(db: &Connection, family: Id, signin: &SignIn, refresh: &str) -> Result<()> {
    db.execute(
        "INSERT INTO app_pluang (family_id, client_id, client_secret, refresh_token) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (family_id) DO UPDATE SET client_id = excluded.client_id, client_secret = excluded.client_secret,
             refresh_token = excluded.refresh_token, problem = NULL, is_signed_out = 0",
        params![family, signin.client, signin.secret, refresh],
    )?;
    db.execute(
        "DELETE FROM app_pluang_signins WHERE family_id = ?",
        [family],
    )?;
    Ok(())
}

/// Not if somebody signed in anew in the meantime.
pub fn save_refresh(db: &Connection, family: Id, client: &str, refresh: &str) -> Result<()> {
    db.execute(
        "UPDATE app_pluang SET refresh_token = ?3 WHERE family_id = ?1 AND client_id = ?2",
        params![family, client, refresh],
    )?;
    Ok(())
}

pub fn save_problem(db: &Connection, family: Id, problem: &str, is_signed_out: bool) -> Result<()> {
    db.execute(
        "UPDATE app_pluang SET problem = ?2, is_signed_out = ?3 WHERE family_id = ?1",
        params![family, problem, is_signed_out],
    )?;
    Ok(())
}

/// The shares replace those of before. Trades are kept, because Pluang only tells the newest ones.
pub fn save_reading(db: &Connection, family: Id, reading: &Reading, at: i64) -> Result<()> {
    let known = db.execute(
        "UPDATE app_pluang SET read_at = ?2, problem = NULL, is_signed_out = 0 WHERE family_id = ?1",
        params![family, at],
    )?;
    if known == 0 {
        // Disconnected in the meantime.
        return Ok(());
    }
    db.execute(
        "DELETE FROM app_pluang_holdings WHERE family_id = ?",
        [family],
    )?;
    for (symbol, units) in &reading.holdings {
        db.execute(
            "INSERT OR REPLACE INTO app_pluang_holdings (family_id, symbol, units) VALUES (?1, ?2, ?3)",
            params![family, symbol, units],
        )?;
    }
    for trade in &reading.trades {
        db.execute(
            "INSERT OR REPLACE INTO app_pluang_trades (family_id, symbol, at, units, paid)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![family, trade.symbol, trade.at, trade.units, trade.paid],
        )?;
    }
    Ok(())
}

pub fn disconnect(db: &Connection, family: Id) -> Result<()> {
    db.execute("DELETE FROM app_pluang WHERE family_id = ?", [family])?;
    db.execute(
        "DELETE FROM app_pluang_signins WHERE family_id = ?",
        [family],
    )?;
    db.execute(
        "DELETE FROM app_pluang_accounts WHERE account_id IN (SELECT id FROM accounts WHERE family_id = ?)",
        [family],
    )?;
    Ok(())
}

/// Whether the shares of an account are those at Pluang.
pub fn is_following(db: &Connection, account: Id) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM app_pluang_accounts WHERE account_id = ?)";
    Ok(db.query_row(sql, [account], |row| row.get(0))?)
}

pub fn follow(db: &Connection, account: Id) -> Result<()> {
    db.execute(
        "INSERT INTO app_pluang_accounts (account_id) VALUES (?) ON CONFLICT DO NOTHING",
        [account],
    )?;
    Ok(())
}

/// The ticker of an ETF account.
pub fn symbol(db: &Connection, account: &Account) -> Result<String> {
    let details = Details::load(db, account.kind, account.detail)?;
    Ok(details.get("symbol").to_owned())
}

/// The symbols that a household traded, and since when.
pub fn traded(db: &Connection, family: Id) -> Result<Vec<(String, Date)>> {
    let mut statement = db.prepare(
        "SELECT symbol, min(at) FROM app_pluang_trades WHERE family_id = ? GROUP BY symbol",
    )?;
    let rows = statement.query_map([family], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let dated = rows
        .into_iter()
        .filter_map(|(symbol, at)| Some((symbol, day(at, None)?)));
    Ok(dated.collect())
}

pub fn save_prices(db: &Connection, symbol: &str, prices: &[(Date, i64)]) -> Result<()> {
    let mut insert = db.prepare(
        "INSERT OR REPLACE INTO app_share_prices (symbol, date, price) VALUES (?1, ?2, ?3)",
    )?;
    for (date, price) in prices {
        insert.execute(params![symbol, date.to_string(), price])?;
    }
    Ok(())
}

fn day(at: i64, timezone: Option<&str>) -> Option<Date> {
    let time = Timestamp::from_second(at).ok()?;
    Some(period::day_of(time, timezone))
}

/// What one share cost in rupiah at the end of a day, or else of the last day before it.
pub struct Prices(BTreeMap<Date, i64>);

impl Prices {
    fn load(db: &Connection, symbol: &str) -> Result<Self> {
        let sql = "SELECT date, price FROM app_share_prices WHERE symbol = ?";
        let mut statement = db.prepare(sql)?;
        let rows = statement.query_map([symbol], |row| Ok((to_date(row, 0)?, row.get(1)?)))?;
        Ok(Self(rows.collect::<rusqlite::Result<_>>()?))
    }

    fn worth(&self, units: i64, date: Date) -> Option<Amount> {
        if units == 0 {
            return Some(Amount::ZERO);
        }
        // A purchase on the first day can be before the first price.
        let (_, price) = self
            .0
            .range(..=date)
            .next_back()
            .or(self.0.first_key_value())?;
        let value = Amount::whole_number(*price)
            .times(Rate::of_units(units, DECIMALS))
            .ok()?;
        Some(value.round_to_whole())
    }
}

/// A trade as the account shows it.
#[derive(Clone, Copy)]
pub struct Event {
    pub date: Date,
    /// Less than zero if they were sold.
    pub units: i64,
    pub paid: Amount,
}

#[derive(Default)]
pub struct Position {
    pub units: i64,
    pub cost: Amount,
    /// Gained by shares that were sold.
    pub realised: Amount,
    /// Shares that no trade explains. Their cost is a guess.
    pub unexplained: i64,
    /// The newest first.
    pub events: Vec<Event>,
    /// The oldest first: what was held and what it had cost after each day with a trade.
    pub history: Vec<(Date, i64, Amount)>,
}

/// The cost of some of the shares, in whole rupiah.
fn share(cost: Amount, part: i64, whole: i64) -> Amount {
    if part >= whole {
        return cost;
    }
    cost.part(part, whole).round_to_whole()
}

/// `trades` are the oldest first. `held` is what Pluang says is there now.
fn calculate(mut trades: Vec<Event>, held: i64, prices: &Prices, today: Date) -> Position {
    let mut position = Position::default();
    let explained: i64 = trades.iter().map(|trade| trade.units).sum();
    let missing = held - explained;
    if missing > DUST {
        // There since the first that is known.
        let date = trades.first().map_or(today, |trade| trade.date);
        let paid = prices.worth(missing, date).unwrap_or(Amount::ZERO);
        position.unexplained = missing;
        trades.insert(
            0,
            Event {
                date,
                units: missing,
                paid,
            },
        );
    }
    for trade in &trades {
        if trade.units >= 0 {
            position.units += trade.units;
            position.cost = position.cost + trade.paid;
        } else {
            let sold = (-trade.units).min(position.units);
            let cost = share(position.cost, sold, position.units);
            position.cost = position.cost - cost;
            position.units -= sold;
            position.realised = position.realised + trade.paid - cost;
        }
        position
            .history
            .push((trade.date, position.units, position.cost));
    }
    // Shares that left without a sale, such as after a reverse split, and rounding.
    if position.units - held > DUST {
        let cost = share(position.cost, position.units - held, position.units);
        position.cost = position.cost - cost;
    }
    position.units = held;
    if let Some(last) = position.history.last_mut() {
        (last.1, last.2) = (held, position.cost);
    }
    trades.reverse();
    position.events = trades;
    position
}

/// None until Pluang was read, and if it knows nothing about the symbol of the account.
pub fn position(db: &Connection, family: &Family, symbol: &str) -> Result<Option<Position>> {
    if connection(db, family.id)?.is_none_or(|connection| connection.read_at.is_none()) {
        return Ok(None);
    }
    let mut statement = db.prepare(
        "SELECT at, units, paid FROM app_pluang_trades WHERE family_id = ?1 AND symbol = ?2 ORDER BY at, units",
    )?;
    let rows = statement.query_map(params![family.id, symbol], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let trades: Vec<Event> = rows
        .into_iter()
        .filter_map(|(at, units, paid)| {
            Some(Event {
                date: day(at, family.timezone.as_deref())?,
                units,
                paid: Amount::whole_number(paid),
            })
        })
        .collect();
    let held: Option<i64> = db
        .query_row(
            "SELECT units FROM app_pluang_holdings WHERE family_id = ?1 AND symbol = ?2",
            params![family.id, symbol],
            |row| row.get(0),
        )
        .optional()?;
    // Not listed any more only means nothing if it is known to be all sold.
    let is_sold = !trades.is_empty() && trades.iter().map(|t| t.units).sum::<i64>() <= DUST;
    let Some(held) = held.or(is_sold.then_some(0)) else {
        return Ok(None);
    };
    let prices = Prices::load(db, symbol)?;
    Ok(Some(calculate(trades, held, &prices, family.today())))
}

/// What the shares of an account that follows Pluang were worth at the end of each day before today, and nothing on
/// the day before the first ones came.
pub fn past_values(db: &Connection, account: Id, today: Date) -> Result<BTreeMap<Date, Amount>> {
    let mut values = BTreeMap::new();
    if !is_following(db, account)? {
        return Ok(values);
    }
    let sql = "SELECT family_id FROM accounts WHERE id = ?";
    let family = Family::find(db, db.query_row(sql, [account], |row| row.get(0))?)?;
    let Some(account) = Account::find(db, family.id, account)? else {
        return Ok(values);
    };
    let symbol = symbol(db, &account)?;
    let Some(position) = position(db, &family, &symbol)? else {
        return Ok(values);
    };
    let first = position.history.first().map(|(date, ..)| *date);
    let Some(before) = first.and_then(|first| first.yesterday().ok()) else {
        return Ok(values);
    };
    let prices = Prices::load(db, &symbol)?;
    let mut history = position.history.iter().peekable();
    let mut units = 0;
    for date in before.series(jiff::Span::new().days(1)) {
        if date >= today {
            break;
        }
        while let Some(next) = history.next_if(|next| next.0 <= date) {
            units = next.1;
        }
        values.extend(prices.worth(units, date).map(|worth| (date, worth)));
    }
    Ok(values)
}

/// What the shares were worth on every day compared with what they had cost. Today counts with the balance that the
/// account shows.
pub fn profits(
    db: &Connection,
    symbol: &str,
    position: &Position,
    currency: Currency,
    period: &Period,
    now: Amount,
) -> Result<Series> {
    let prices = Prices::load(db, symbol)?;
    let mut history = position.history.iter().peekable();
    let (mut units, mut cost) = (0, Amount::ZERO);
    let days = period.start.series(jiff::Span::new().days(1));
    let points = days.take_while(|date| *date <= period.end).map(|date| {
        while let Some(next) = history.next_if(|next| next.0 <= date) {
            (units, cost) = (next.1, next.2);
        }
        let worth = prices.worth(units, date).unwrap_or(cost);
        let is_today = date == period.end;
        Point {
            date,
            start: cost,
            end: if is_today { now } else { worth },
        }
    });
    Ok(Series::of_profits(points.collect(), currency))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHARE: i64 = 1_000_000_000;

    fn on(day: i8) -> Date {
        jiff::civil::date(2026, 1, day)
    }

    fn event(day: i8, units: i64, paid: i64) -> Event {
        Event {
            date: on(day),
            units,
            paid: Amount::whole_number(paid),
        }
    }

    fn run(trades: Vec<Event>, held: i64) -> (i64, String, String, i64) {
        let prices = Prices(BTreeMap::from([(on(1), 100), (on(5), 200)]));
        let all = calculate(trades, held, &prices, on(20));
        (
            all.units,
            all.cost.to_string(),
            all.realised.to_string(),
            all.unexplained,
        )
    }

    #[test]
    fn shares_cost_what_was_paid() {
        let bought = vec![event(2, 2 * SHARE, 300), event(3, 2 * SHARE, 500)];
        assert_eq!(
            run(bought.clone(), 4 * SHARE),
            (4 * SHARE, "800.0".into(), "0.0".into(), 0)
        );
        let mut sold = bought.clone();
        sold.push(event(6, -SHARE, 350));
        assert_eq!(
            run(sold, 3 * SHARE),
            (3 * SHARE, "600.0".into(), "150.0".into(), 0)
        );
        // One share more than the trades explain, at the price of the first day with one.
        assert_eq!(
            run(bought.clone(), 5 * SHARE),
            (5 * SHARE, "900.0".into(), "0.0".into(), SHARE)
        );
        // Half of them are gone without a sale.
        assert_eq!(
            run(bought, 2 * SHARE),
            (2 * SHARE, "400.0".into(), "0.0".into(), 0)
        );
    }
}
