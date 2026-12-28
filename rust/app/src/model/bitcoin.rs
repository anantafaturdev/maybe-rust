//! Bitcoin wallets that belong to an account, and what their coins cost.
//!
//! The chain knows when coins came, but not what was paid for them. Until somebody says it, that is the price of the
//! day. All coins of an account have the same average cost, wherever they are. A transaction between two of its wallets
//! changes nothing but the fee. Between two accounts of a household, coins take their cost along. For that, all accounts
//! are calculated together.

use std::collections::{BTreeMap, HashMap};

use jiff::Timestamp;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::account::Account;
use super::family::Family;
use super::period::{self, Period};
use super::series::{Point, Series};
use super::{okx, sync, to_date, valuation};
use crate::bitcoin::Script;
use crate::clock;
use crate::error::Result;
use crate::explorer::Scan;
use crate::id::Id;
use crate::money::{Amount, Currency, Rate};

/// Prices are only known in this one.
pub const CURRENCY: &str = "IDR";
const COIN: i64 = 100_000_000;

pub struct Wallet {
    pub id: Id,
    pub name: String,
    pub key: String,
    pub scripts: Vec<Script>,
    pub read_at: Option<i64>,
    pub problem: Option<String>,
    /// In satoshi.
    pub amount: i64,
}

impl Wallet {
    /// Enough of the key to recognise it.
    pub fn short_key(&self) -> String {
        if self.key == okx::KEY {
            return "Read with an API key".into();
        }
        let end = self.key.len().saturating_sub(6);
        let parts = (self.key.get(..8), self.key.get(end..));
        format!("{}…{}", parts.0.unwrap_or(""), parts.1.unwrap_or(""))
    }
}

/// Who somebody said is on the other side of a transaction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Other {
    Stranger,
    /// An own wallet that the app does not know. The coins still count here.
    Own,
    /// Another Bitcoin account of the household, without wallets. The coins count there.
    Account,
}

impl Other {
    const ALL: [Self; 3] = [Self::Stranger, Self::Own, Self::Account];

    pub fn name(self) -> &'static str {
        match self {
            Self::Stranger => "stranger",
            Self::Own => "own",
            Self::Account => "account",
        }
    }

    pub fn by_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|other| other.name() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Coins that came from somebody else.
    Bought,
    /// Coins that came back from an own wallet that the app does not know.
    Returned,
    /// Coins that are gone. `false` until somebody said so.
    Gone(bool),
    /// Coins that went to an own wallet that the app does not know.
    Away,
    /// Coins that went to another account of the household, with their cost. `true` if the app saw them arrive.
    Passed(bool),
    /// The same coins in that account.
    Inherited,
    /// Between wallets of the account, or within one. Only the fee is gone.
    Internal,
}

/// A transaction, as the whole account sees it.
pub struct Event {
    pub txid: String,
    pub date: Date,
    pub is_confirmed: bool,
    pub kind: Kind,
    /// In satoshi, without the fee, and never less than zero.
    pub amount: i64,
    pub fee: i64,
    /// What this was worth on that day. None if the price is not known.
    pub worth: Option<Amount>,
    /// What somebody said was really paid or received.
    pub paid: Option<Amount>,
    /// What the exchange says about it.
    pub told: Option<Amount>,
}

impl Event {
    pub fn is_incoming(&self) -> bool {
        matches!(self.kind, Kind::Bought | Kind::Returned | Kind::Inherited)
    }

    /// Whether somebody has to say what it was. The others are known.
    pub fn is_open(&self) -> bool {
        !matches!(
            self.kind,
            Kind::Internal | Kind::Inherited | Kind::Passed(true)
        )
    }
}

/// What is owned after an event.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Holding {
    date: Date,
    amount: i64,
    cost: Amount,
}

#[derive(Default)]
pub struct Position {
    /// In satoshi, also what is in wallets that the app does not know.
    pub amount: i64,
    /// The part in those.
    pub away: i64,
    pub cost: Amount,
    /// Gained by coins that are gone.
    pub realised: Amount,
    /// The newest first.
    pub events: Vec<Event>,
    /// Some price is not known, so the cost is too low.
    pub lacks_prices: bool,
    /// The oldest first.
    history: Vec<Holding>,
}

impl Position {
    /// What one bitcoin cost.
    pub fn average(&self) -> Amount {
        self.cost.part(COIN, self.amount)
    }

    pub fn undecided(&self) -> usize {
        let open = self.events.iter();
        open.filter(|event| event.kind == Kind::Gone(false)).count()
    }
}

/// As a number of bitcoins.
pub fn coins(satoshi: i64) -> Rate {
    Rate::of_units(satoshi, 8)
}

pub fn wallets(db: &Connection, account: Id) -> Result<Vec<Wallet>> {
    let mut statement = db.prepare(
        "SELECT id, name, key, scripts, read_at, problem,
                (SELECT coalesce(sum(amount), 0) FROM app_bitcoin_moves WHERE wallet_id = w.id)
         FROM app_bitcoin_wallets w WHERE account_id = ? ORDER BY rowid",
    )?;
    let rows = statement.query_map([account], |row| {
        let scripts: String = row.get(3)?;
        Ok(Wallet {
            id: row.get(0)?,
            name: row.get(1)?,
            key: row.get(2)?,
            scripts: scripts.split(' ').filter_map(Script::by_name).collect(),
            read_at: row.get(4)?,
            problem: row.get(5)?,
            amount: row.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Accounts with wallets, and their households.
pub fn accounts(db: &Connection) -> Result<Vec<(Id, Id)>> {
    let mut statement = db.prepare(
        "SELECT DISTINCT a.family_id, a.id FROM accounts a JOIN app_bitcoin_wallets w ON w.account_id = a.id
         WHERE coalesce(a.status, '') NOT IN ('pending_deletion', 'disabled')",
    )?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// False if the account has this key already.
pub fn add_wallet(db: &Connection, account: Id, name: &str, key: &str) -> Result<bool> {
    let added = db.execute(
        "INSERT INTO app_bitcoin_wallets (account_id, name, key) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
        params![account, name, key],
    )?;
    Ok(added > 0)
}

/// Without any wallet, the last amount stays and can be typed again.
pub fn remove_wallet(db: &Connection, account: Id, wallet: Id) -> Result<()> {
    db.execute(
        "DELETE FROM app_bitcoin_wallets WHERE account_id = ?1 AND id = ?2",
        [account, wallet],
    )?;
    db.execute(
        "DELETE FROM app_bitcoin_accounts WHERE account_id = ?1
         AND NOT EXISTS (SELECT 1 FROM app_bitcoin_wallets WHERE account_id = ?1)",
        [account],
    )?;
    Ok(())
}

/// Takes over what was read. Transactions that are gone were replaced before they were in a block.
pub fn save_scan(db: &Connection, wallet: Id, scan: &Scan) -> Result<()> {
    let scripts: Vec<_> = scan.scripts.iter().map(|script| script.name()).collect();
    let time = i64::try_from(clock::unix(clock::now())).unwrap_or(i64::MAX);
    let known = db.execute(
        "UPDATE app_bitcoin_wallets SET scripts = ?2, read_at = ?3, problem = NULL WHERE id = ?1",
        params![wallet, scripts.join(" "), time],
    )?;
    if known == 0 {
        // Removed in the meantime.
        return Ok(());
    }
    db.execute(
        "DELETE FROM app_bitcoin_moves WHERE wallet_id = ?",
        [wallet],
    )?;
    let mut insert = db.prepare(
        "INSERT INTO app_bitcoin_moves (wallet_id, txid, at, amount, fee) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    db.execute(
        "DELETE FROM app_bitcoin_values WHERE wallet_id = ?",
        [wallet],
    )?;
    let mut insert_value =
        db.prepare("INSERT INTO app_bitcoin_values (wallet_id, txid, paid) VALUES (?1, ?2, ?3)")?;
    for one in &scan.moves {
        insert.execute(params![wallet, one.txid, one.at, one.amount, one.fee])?;
        if let Some(paid) = one.paid {
            insert_value.execute(params![wallet, one.txid, paid])?;
        }
    }
    Ok(())
}

pub fn save_problem(db: &Connection, wallet: Id, problem: &str) -> Result<()> {
    db.execute(
        "UPDATE app_bitcoin_wallets SET problem = ?2 WHERE id = ?1",
        params![wallet, problem],
    )?;
    Ok(())
}

pub fn save_note(
    db: &Connection,
    account: Id,
    txid: &str,
    other: Other,
    paid: Option<Amount>,
) -> Result<()> {
    db.execute(
        "INSERT INTO app_bitcoin_notes (account_id, txid, other, paid) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT DO UPDATE SET other = excluded.other, paid = excluded.paid",
        params![account, txid, other.name(), paid],
    )?;
    Ok(())
}

/// Whether the amount of the account is that of its wallets.
pub fn is_active(db: &Connection, account: Id) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM app_bitcoin_accounts WHERE account_id = ?)";
    Ok(db.query_row(sql, [account], |row| row.get(0))?)
}

pub fn activate(db: &Connection, account: Id) -> Result<()> {
    db.execute(
        "INSERT INTO app_bitcoin_accounts (account_id) VALUES (?) ON CONFLICT DO NOTHING",
        [account],
    )?;
    Ok(())
}

/// Gives an active account the amount of its wallets. Its value follows when the price is looked up the next time,
/// except that nothing is worth nothing. Returns whether the amount is another one.
pub fn apply(db: &Connection, account: &Account, family: &Family) -> Result<bool> {
    let Some(detail) = account.detail else {
        return Ok(false);
    };
    if !is_active(db, account.id)? {
        return Ok(false);
    }
    let amount = position(db, account.id, family)?.amount.max(0);
    let changed = db.execute(
        "UPDATE cryptos SET bitcoin_amount = ?2, updated_at = ?3 WHERE id = ?1 AND bitcoin_amount <> ?2",
        params![detail, amount, super::now()],
    )?;
    if amount == 0 && !account.balance.is_zero() {
        valuation::set_current(db, account, Amount::ZERO, family.today())?;
        sync::update_and_match(db, account.id, family)?;
    }
    Ok(changed > 0)
}

/// The days for which prices are needed but not there: from this one on.
pub fn prices_needed(db: &Connection) -> Result<Option<Date>> {
    let first: Option<i64> = db.query_row("SELECT min(at) FROM app_bitcoin_moves", [], |row| {
        row.get(0)
    })?;
    let Some(first) = first.and_then(day) else {
        return Ok(None);
    };
    let known = db.query_row(
        "SELECT coalesce(min(date), ''), coalesce(max(date), '') FROM app_bitcoin_prices",
        [],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    let (Ok(oldest), Ok(newest)) = (known.0.parse::<Date>(), known.1.parse::<Date>()) else {
        return Ok(Some(first));
    };
    if first < oldest {
        return Ok(Some(first));
    }
    let next = newest.tomorrow().unwrap_or(newest);
    Ok((next < period::today(None)).then_some(next))
}

pub fn save_prices(db: &Connection, prices: &[(Date, i64)]) -> Result<()> {
    let mut insert = db.prepare(
        "INSERT INTO app_bitcoin_prices (date, price) VALUES (?1, ?2) ON CONFLICT DO UPDATE SET price = excluded.price",
    )?;
    for (date, price) in prices {
        insert.execute(params![date.to_string(), price])?;
    }
    Ok(())
}

/// The day in UTC, as the prices count them.
fn day(at: i64) -> Option<Date> {
    let time = Timestamp::from_second(at).ok()?;
    Some(period::day_of(time, None))
}

/// The price of a day, or else of the last day before it.
struct Prices(BTreeMap<Date, i64>);

impl Prices {
    fn load(db: &Connection) -> Result<Self> {
        let mut statement = db.prepare("SELECT date, price FROM app_bitcoin_prices")?;
        let rows = statement.query_map([], |row| Ok((to_date(row, 0)?, row.get(1)?)))?;
        Ok(Self(rows.collect::<rusqlite::Result<_>>()?))
    }

    fn worth(&self, amount: i64, date: Date) -> Option<Amount> {
        let (_, price) = self.0.range(..=date).next_back()?;
        let value = Amount::whole_number(*price).times(coins(amount)).ok()?;
        Some(value.round_to_whole())
    }
}

/// A transaction before it is known what it means.
struct Raw {
    account: Id,
    txid: String,
    at: Option<i64>,
    /// Of all wallets of the account together, so nothing but the fee is left of one between them.
    amount: i64,
    fee: i64,
    note: Option<(Other, Option<Amount>)>,
    told: Option<Amount>,
}

/// Of all accounts of the household.
fn load(db: &Connection, family: Id) -> Result<Vec<Raw>> {
    let mut statement = db.prepare(
        "SELECT w.account_id, m.txid, max(m.at), sum(m.amount), max(m.fee), n.other, n.paid,
                (SELECT sum(v.paid) FROM app_bitcoin_values v JOIN app_bitcoin_wallets o ON o.id = v.wallet_id
                 WHERE o.account_id = w.account_id AND v.txid = m.txid)
         FROM accounts a JOIN app_bitcoin_wallets w ON w.account_id = a.id
         JOIN app_bitcoin_moves m ON m.wallet_id = w.id
         LEFT JOIN app_bitcoin_notes n ON n.account_id = w.account_id AND n.txid = m.txid
         WHERE a.family_id = ? GROUP BY w.account_id, m.txid",
    )?;
    let rows = statement.query_map([family], |row| {
        let other: Option<String> = row.get(5)?;
        let paid = row.get(6)?;
        Ok(Raw {
            account: row.get(0)?,
            txid: row.get(1)?,
            at: row.get(2)?,
            amount: row.get(3)?,
            fee: row.get(4)?,
            note: other
                .and_then(|other| Other::by_name(&other))
                .map(|other| (other, paid)),
            told: row.get(7)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn position(db: &Connection, account: Id, family: &Family) -> Result<Position> {
    let timezone = family.timezone.as_deref();
    let mut all = calculate(load(db, family.id)?, &Prices::load(db)?, timezone);
    Ok(all.remove(&account).unwrap_or_default())
}

/// The accounts that one transaction has to do with.
#[derive(Default)]
struct Sides {
    /// The last time is the right one, if a wallet was read before the transaction was in a block.
    at: Option<i64>,
    /// In satoshi: what left accounts without the fee, and what came to others.
    left: i64,
    arrived: i64,
}

impl Sides {
    /// Coins that only changed the account.
    fn passed(&self) -> i64 {
        self.left.min(self.arrived)
    }
}

fn calculate(
    mut moves: Vec<Raw>,
    prices: &Prices,
    timezone: Option<&str>,
) -> HashMap<Id, Position> {
    let mut sides: HashMap<String, Sides> = HashMap::new();
    for raw in &moves {
        let side = sides.entry(raw.txid.clone()).or_default();
        side.at = side.at.max(raw.at);
        side.left += (-raw.amount - raw.fee).max(0);
        side.arrived += raw.amount.max(0);
    }
    let side_of = |raw: &Raw| sides.get(&raw.txid);
    moves.sort_by_cached_key(|raw| {
        let (at, left) = side_of(raw).map_or((None, 0), |side| (side.at, side.left));
        // Within a block, what comes from others goes first, because it can be spent there again. Within a
        // transaction, coins leave before they arrive.
        let is_incoming = raw.amount > 0;
        (
            at.is_none(),
            at,
            left > 0 || !is_incoming,
            raw.txid.clone(),
            is_incoming,
        )
    });

    let now = Timestamp::try_from(clock::now()).unwrap_or(Timestamp::UNIX_EPOCH);
    let mut positions: HashMap<Id, Position> = HashMap::new();
    // The coins of a transaction that are on their way to another account, and their cost.
    let mut under_way: HashMap<String, (i64, Amount)> = HashMap::new();
    for raw in &moves {
        let side = side_of(raw);
        let at = side.and_then(|side| side.at);
        let time = at.and_then(|at| Timestamp::from_second(at).ok());
        let time = time.unwrap_or(now);
        let other = raw.note.map(|(other, _)| other);
        let is_incoming = raw.amount > 0;
        // Without the fee, which nobody got who matters here.
        let amount = match is_incoming {
            true => raw.amount,
            false => (-raw.amount - raw.fee).max(0),
        };
        let passed = side.map_or(0, Sides::passed).min(amount);
        let kind = match (is_incoming, other) {
            (true, _) if passed == amount => Kind::Inherited,
            (true, Some(Other::Own)) => Kind::Returned,
            (true, _) => Kind::Bought,
            (false, _) if amount == 0 => Kind::Internal,
            (false, _) if passed == amount => Kind::Passed(true),
            (false, Some(Other::Own)) => Kind::Away,
            (false, Some(Other::Account)) => Kind::Passed(false),
            // A sale at an exchange is no question.
            (false, _) => Kind::Gone(other.is_some() || raw.told.is_some()),
        };
        let event = Event {
            txid: raw.txid.clone(),
            date: period::day_of(time, timezone),
            is_confirmed: at.is_some(),
            kind,
            amount,
            fee: if is_incoming { 0 } else { raw.fee },
            worth: prices.worth(amount, period::day_of(time, None)),
            paid: raw.note.and_then(|(_, paid)| paid),
            told: raw.told,
        };
        let all = positions.entry(raw.account).or_default();
        let mut lacks_prices = false;
        let mut value_of = |part: i64| {
            let worth = event.paid.or(event.told).or(event.worth);
            lacks_prices |= worth.is_none() && part > 0;
            worth
                .unwrap_or(Amount::ZERO)
                .part(part, amount)
                .round_to_whole()
        };
        // What did not come from another account, or did not go to one.
        let rest = amount - passed;
        if is_incoming {
            let (coins, cost) = under_way.remove(&raw.txid).unwrap_or_default();
            let share = share(cost, passed, coins);
            if coins > passed {
                under_way.insert(raw.txid.clone(), (coins - passed, cost - share));
            }
            // What the app never saw leave is new to it.
            let back = match kind {
                Kind::Returned => rest.min(all.away),
                _ => 0,
            };
            all.away -= back;
            all.cost = all.cost + share + value_of(rest - back);
            all.amount += amount - back;
        } else {
            let share_of = |part, cost, whole| share(cost, part, whole);
            // The fee makes the other coins more expensive, unless they are sold.
            let is_gone = matches!(kind, Kind::Gone(_));
            if passed > 0 {
                let cost = share_of(passed, all.cost, all.amount);
                let way = under_way.entry(raw.txid.clone()).or_default();
                *way = (way.0 + passed, way.1 + cost);
                all.cost = all.cost - cost;
                all.amount -= passed;
            }
            match kind {
                Kind::Gone(_) | Kind::Passed(false) => {
                    let spent = if is_gone { rest + raw.fee } else { rest };
                    let cost = share_of(spent, all.cost, all.amount);
                    all.cost = all.cost - cost;
                    all.amount -= rest;
                    if is_gone {
                        all.realised = all.realised + value_of(rest) - cost;
                    }
                }
                Kind::Away => all.away += rest,
                _ => {}
            }
            // Also right if less than the fee is gone, because others paid a part of it.
            all.amount -= -raw.amount - amount;
        }
        all.lacks_prices |= lacks_prices;
        all.history.push(Holding {
            date: event.date,
            amount: all.amount,
            cost: all.cost,
        });
        all.events.push(event);
    }
    for position in positions.values_mut() {
        position.events.reverse();
    }
    positions
}

/// The cost of some of the coins, in whole rupiah. Never more than all of it.
fn share(cost: Amount, part: i64, whole: i64) -> Amount {
    if part >= whole {
        return if part > 0 { cost } else { Amount::ZERO };
    }
    cost.part(part, whole).round_to_whole()
}

/// What the coins were worth on every day compared with what they had cost. Today counts with the balance that the
/// account shows.
pub fn profits(
    db: &Connection,
    position: &Position,
    currency: Currency,
    period: &Period,
    now: Amount,
) -> Result<Series> {
    let prices = Prices::load(db)?;
    let mut history = position.history.iter().peekable();
    let mut holding = None;
    let days = period.start.series(jiff::Span::new().days(1));
    let points = days.take_while(|date| *date <= period.end).map(|date| {
        while let Some(next) = history.next_if(|next| next.date <= date) {
            holding = Some(next);
        }
        let (amount, cost) = holding.map_or((0, Amount::ZERO), |h| (h.amount, h.cost));
        // A day without a price shows no gain.
        let worth = prices.worth(amount, date).unwrap_or(cost);
        let is_today = date == period.end;
        Point {
            date,
            start: cost,
            end: if is_today { now } else { worth },
        }
    });
    Ok(Series::of_profits(points.collect(), currency))
}

/// What the coins of an account that follows wallets were worth at the end of each day before today, and nothing on the
/// day before the first ones came. The balance history of such an account is this, not what was typed once.
pub fn past_values(db: &Connection, account: Id, today: Date) -> Result<BTreeMap<Date, Amount>> {
    let mut values = BTreeMap::new();
    if !is_active(db, account)? {
        return Ok(values);
    }
    let sql = "SELECT family_id FROM accounts WHERE id = ?";
    let family = Family::find(db, db.query_row(sql, [account], |row| row.get(0))?)?;
    let history = position(db, account, &family)?.history;
    let first = history.first().map(|holding| holding.date);
    let Some(before) = first.and_then(|first| first.yesterday().ok()) else {
        return Ok(values);
    };
    let prices = Prices::load(db)?;
    let mut history = history.iter().peekable();
    let mut amount = 0;
    for date in before.series(jiff::Span::new().days(1)) {
        if date >= today {
            break;
        }
        while let Some(next) = history.next_if(|next| next.date <= date) {
            amount = next.amount.max(0);
        }
        // Without a price, the day keeps what it had.
        let worth = match amount {
            0 => Some(Amount::ZERO),
            _ => prices.worth(amount, date),
        };
        values.extend(worth.map(|worth| (date, worth)));
    }
    Ok(values)
}

/// The event with this transaction, and the household's view of it.
pub fn find(events: Vec<Event>, txid: &str) -> Option<Event> {
    events.into_iter().find(|event| event.txid == txid)
}

/// The amount that somebody typed, or that was taken over last, in satoshi.
pub fn stored_amount(db: &Connection, account: &Account) -> Result<i64> {
    let sql = "SELECT bitcoin_amount FROM cryptos WHERE id = ?";
    let found = db.query_row(sql, [account.detail], |row| row.get(0));
    Ok(found.optional()?.unwrap_or(0))
}

/// What so many coins are worth, with the last price that is stored.
pub fn worth(db: &Connection, amount: i64, today: Date) -> Result<Option<Amount>> {
    Ok(Prices::load(db)?.worth(amount, today))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;

    fn account(number: u8) -> Id {
        format!("{number:032x}").parse().unwrap()
    }

    fn raw(day: i64, amount: i64, fee: i64) -> Raw {
        Raw {
            account: account(1),
            txid: format!("{day}"),
            at: Some(day * DAY),
            amount,
            fee,
            note: None,
            told: None,
        }
    }

    fn own(raw: Raw) -> Raw {
        let note = Some((Other::Own, None));
        Raw { note, ..raw }
    }

    /// A bitcoin costs a million rupiah more every day, from one million on January 1st, 1970.
    fn run(moves: Vec<Raw>) -> Position {
        run_all(moves).remove(&account(1)).unwrap()
    }

    fn run_all(moves: Vec<Raw>) -> HashMap<Id, Position> {
        let prices = (0..100).map(|n| (day(n * DAY).unwrap(), (n + 1) * 1_000_000));
        calculate(moves, &Prices(prices.collect()), None)
    }

    fn text(position: &Position) -> (i64, i64, String, String) {
        let (cost, realised) = (position.cost, position.realised);
        let texts = (cost.to_string(), realised.to_string());
        (position.amount, position.away, texts.0, texts.1)
    }

    #[test]
    fn coins_cost_the_price_of_their_day() {
        let all = run(vec![raw(0, COIN, 0), raw(2, COIN, 0)]);
        assert_eq!(text(&all), (2 * COIN, 0, "4000000.0".into(), "0.0".into()));
        assert_eq!(all.average().to_string(), "2000000.0");
        // Unless somebody says what it was.
        let mut second = raw(2, COIN, 0);
        second.note = Some((Other::Stranger, Amount::plain("5000000")));
        let all = run(vec![raw(0, COIN, 0), second]);
        assert_eq!(all.cost.to_string(), "6000000.0");
    }

    #[test]
    fn coins_that_are_gone_take_their_cost_along() {
        // Half of it, for 5 million each.
        let all = run(vec![raw(0, 2 * COIN, 0), raw(4, -COIN, 0)]);
        assert_eq!(
            text(&all),
            (COIN, 0, "1000000.0".into(), "4000000.0".into())
        );
        assert_eq!(all.undecided(), 1);
        // Nothing is left of nothing.
        let all = run(vec![raw(0, COIN, 0), raw(4, -COIN, 1000)]);
        assert_eq!((all.amount, all.cost), (0, Amount::ZERO));
        assert_eq!(all.average(), Amount::ZERO);
    }

    #[test]
    fn coins_in_an_own_wallet_keep_their_cost() {
        let there = own(raw(4, -COIN, 1000));
        let all = run(vec![raw(0, 2 * COIN, 0), there]);
        let away = COIN - 1000;
        assert_eq!(
            text(&all),
            (2 * COIN - 1000, away, "2000000.0".into(), "0.0".into())
        );
        assert_eq!(all.undecided(), 0);

        // They come back, with half a bitcoin that was never seen.
        let there = own(raw(4, -COIN, 0));
        let back = own(raw(9, COIN * 3 / 2, 0));
        let all = run(vec![raw(0, 2 * COIN, 0), there, back]);
        assert_eq!(
            text(&all),
            (COIN * 5 / 2, 0, "7000000.0".into(), "0.0".into())
        );
    }

    #[test]
    fn between_known_wallets_only_the_fee_is_gone() {
        let all = run(vec![raw(0, COIN, 0), raw(4, -500, 500)]);
        assert_eq!(all.events[0].kind, Kind::Internal);
        assert_eq!(
            text(&all),
            (COIN - 500, 0, "1000000.0".into(), "0.0".into())
        );
    }

    #[test]
    fn coins_take_their_cost_to_another_account() {
        let there = |day, amount| Raw {
            account: account(2),
            ..raw(day, amount, 0)
        };
        // Bought for 2 million. A quarter goes over, whatever somebody said about it before.
        for note in [None, Some((Other::Own, None)), Some((Other::Account, None))] {
            let sent = Raw {
                note,
                ..raw(4, -COIN / 2, 0)
            };
            let mut all = run_all(vec![there(4, COIN / 2), sent, raw(0, 2 * COIN, 0)]);
            let one = all.remove(&account(1)).unwrap();
            assert_eq!(
                text(&one),
                (COIN * 3 / 2, 0, "1500000.0".into(), "0.0".into())
            );
            assert_eq!(one.events[0].kind, Kind::Passed(true));
            let two = all.remove(&account(2)).unwrap();
            assert_eq!(text(&two), (COIN / 2, 0, "500000.0".into(), "0.0".into()));
            assert_eq!(two.events[0].kind, Kind::Inherited);
        }

        // Another quarter goes to a shop in the same transaction, for 5 million each.
        let mut all = run_all(vec![
            raw(0, 2 * COIN, 0),
            raw(4, -COIN, 0),
            there(4, COIN / 2),
        ]);
        let one = all.remove(&account(1)).unwrap();
        assert_eq!(
            text(&one),
            (COIN, 0, "1000000.0".into(), "2000000.0".into())
        );
        assert_eq!(all[&account(2)].cost.to_string(), "500000.0");

        // To an account that has no wallets yet: neither here nor sold.
        let sent = Raw {
            note: Some((Other::Account, None)),
            ..raw(4, -COIN, 0)
        };
        let one = run(vec![raw(0, 2 * COIN, 0), sent]);
        assert_eq!(text(&one), (COIN, 0, "1000000.0".into(), "0.0".into()));
    }

    #[test]
    fn says_when_a_price_is_missing() {
        let none = Prices(BTreeMap::new());
        let before = calculate(vec![raw(0, COIN, 0)], &none, None);
        let before = &before[&account(1)];
        assert!(before.lacks_prices && before.cost.is_zero());
        assert!(!run(vec![raw(0, COIN, 0)]).lacks_prices);
    }
}
