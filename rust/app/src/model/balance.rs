//! What an account holds at the start and at the end of every day, calculated from its entries and its holdings.
//! The charts read these rows. The result is the same as that of `Balance::Materializer` in the Rails app.
//!
//! The balance of an account that is kept by hand is calculated forward from its opening balance, and valuations on
//! the way replace it. For an account that is linked to a bank, the bank knows today's balance, so it is calculated
//! backward from there, and other valuations do not count.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::AddAssign;

use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::{account, bitcoin, now, pluang, to_date};
use crate::db::Pool;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Rate};

/// What an account can hold.
#[derive(Clone, Copy, PartialEq)]
enum Holds {
    Cash,
    /// Securities, and cash that is not invested.
    Investments,
    /// No cash, but payments change what is owed.
    Debt,
    /// No cash. Only valuations change what it is worth.
    Things,
}

impl Holds {
    fn new(kind: &str) -> Result<Self> {
        Ok(match kind {
            "Depository" | "CreditCard" => Self::Cash,
            "Investment" | "Crypto" | "Etf" => Self::Investments,
            "Loan" => Self::Debt,
            "Property" | "Vehicle" | "OtherAsset" | "OtherLiability" => Self::Things,
            _ => return Err("an account is of an unknown kind".into()),
        })
    }
}

/// A balance in its two parts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Parts {
    cash: Amount,
    other: Amount,
}

/// Both are positive.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Flows {
    into: Amount,
    out: Amount,
}

impl Flows {
    /// An entry that brings money in has a negative amount.
    fn add(&mut self, amount: Amount) {
        if amount < Amount::ZERO {
            self.into = self.into - amount;
        } else {
            self.out = self.out + amount;
        }
    }

    fn net(self) -> Amount {
        self.into - self.out
    }
}

/// What is known about a day, in the currency of the account.
#[derive(Clone, Copy, Default)]
struct Day {
    valuation: Option<Amount>,
    transactions: Flows,
    trades: Flows,
    /// The value of all securities at the end of the day.
    holdings: Amount,
}

/// A calculated row.
#[derive(Debug, PartialEq)]
struct Balance {
    date: Date,
    start: Parts,
    end: Parts,
    cash: Flows,
    /// Buying a security moves cash into this part.
    other: Flows,
    /// Change in the value of the securities that is not explained by trades.
    market: Amount,
    /// What is missing between the start and the end when a valuation sets the balance.
    adjustments: Parts,
}

struct Anchor {
    date: Date,
    balance: Amount,
}

/// Everything about an account that its balances depend on.
struct Ledger {
    currency: String,
    holds: Holds,
    is_liability: bool,
    is_linked: bool,
    opening: Anchor,
    /// Whether the opening balance was entered, or follows from the first entry.
    is_opening_known: bool,
    /// The last day, and for a linked account its balance.
    closing: Anchor,
    days: BTreeMap<Date, Day>,
}

/// What an update did.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    pub accounts: usize,
    /// All calculated rows. Those that were already right are left alone.
    pub days: usize,
    pub new: usize,
    pub changed: usize,
    pub removed: usize,
    /// Accounts with another current balance than before.
    pub totals: usize,
}

/// Calculates and stores the balances of one account. `today` only matters for an account without entries, or a
/// linked one without a balance from the bank.
pub fn update(db: &Connection, account: Id, today: Date) -> Result<Changes> {
    let ledger = Ledger::load(db, account, today)?;
    let count = || {
        let sql = "SELECT count(*) FROM balances WHERE account_id = ?";
        db.query_row(sql, [account], |row| row.get::<_, u32>(0))
            .map(|count| count as usize)
    };
    let before = count()?;
    let now = now();

    let mut statement = db.prepare(
        "INSERT INTO balances (account_id, date, currency, balance, cash_balance, start_cash_balance, start_non_cash_balance,
             cash_inflows, cash_outflows, non_cash_inflows, non_cash_outflows, net_market_flows, cash_adjustments,
             non_cash_adjustments, flows_factor, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16)
         ON CONFLICT (account_id, date, currency) DO UPDATE SET balance = excluded.balance,
             cash_balance = excluded.cash_balance, start_cash_balance = excluded.start_cash_balance,
             start_non_cash_balance = excluded.start_non_cash_balance, cash_inflows = excluded.cash_inflows,
             cash_outflows = excluded.cash_outflows, non_cash_inflows = excluded.non_cash_inflows,
             non_cash_outflows = excluded.non_cash_outflows, net_market_flows = excluded.net_market_flows,
             cash_adjustments = excluded.cash_adjustments, non_cash_adjustments = excluded.non_cash_adjustments,
             flows_factor = excluded.flows_factor, updated_at = excluded.updated_at
         WHERE (balance, cash_balance, start_cash_balance, start_non_cash_balance, cash_inflows, cash_outflows,
                non_cash_inflows, non_cash_outflows, net_market_flows, cash_adjustments, non_cash_adjustments, flows_factor)
             IS NOT (excluded.balance, excluded.cash_balance, excluded.start_cash_balance, excluded.start_non_cash_balance,
                excluded.cash_inflows, excluded.cash_outflows, excluded.non_cash_inflows, excluded.non_cash_outflows,
                excluded.net_market_flows, excluded.cash_adjustments, excluded.non_cash_adjustments, excluded.flows_factor)",
    )?;
    let mut changes = Changes {
        accounts: 1,
        ..Changes::default()
    };
    let mut written = 0;
    ledger.calculate(|balance| {
        changes.days += 1;
        written += statement.execute(params![
            account,
            balance.date.to_string(),
            ledger.currency,
            balance.end.cash + balance.end.other,
            balance.end.cash,
            balance.start.cash,
            balance.start.other,
            balance.cash.into,
            balance.cash.out,
            balance.other.into,
            balance.other.out,
            balance.market,
            balance.adjustments.cash,
            balance.adjustments.other,
            if ledger.is_liability { -1 } else { 1 },
            now,
        ])?;
        Ok(())
    })?;
    changes.new = count()? - before;
    changes.changed = written - changes.new;

    // Without a single day Rails removes nothing.
    if changes.days > 0 {
        let (first, last) = (ledger.opening.date, ledger.closing.date);
        changes.removed = db.execute(
            "DELETE FROM balances WHERE account_id = ? AND (date < ? OR date > ?)",
            params![account, first.to_string(), last.to_string()],
        )?;
    }
    // The bank decides about the balance of a linked account.
    if !ledger.is_linked {
        changes.totals = update_total(db, account, &ledger.currency, &now)?;
    }
    Ok(changes)
}

/// Every account, each saved on its own. Reads the holdings as they are.
pub fn update_all(db: &Pool, today: Date) -> Result<Changes> {
    let mut changes = Changes::default();
    for account in db.read(account::ids)? {
        changes += db.write(|db| update(db, account, today))?;
    }
    Ok(changes)
}

/// Copies the last balance to the account itself.
fn update_total(db: &Connection, account: Id, currency: &str, now: &str) -> Result<usize> {
    let (total, cash) = db
        .query_row(
            "SELECT end_balance, end_cash_balance FROM balances WHERE account_id = ? AND currency = ?
             ORDER BY date DESC LIMIT 1",
            params![account, currency],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .unwrap_or((Amount::ZERO, Amount::ZERO));
    Ok(db.execute(
        "UPDATE accounts SET balance = ?2, cash_balance = ?3, updated_at = ?4
         WHERE id = ?1 AND (balance, cash_balance) IS NOT (?2, ?3)",
        params![account, total, cash, now],
    )?)
}

impl Ledger {
    fn load(db: &Connection, id: Id, today: Date) -> Result<Self> {
        let account = id;
        let (kind, currency, balance, is_liability, is_linked) = db.query_row(
            "SELECT coalesce(accountable_type, ''), coalesce(currency, 'USD'), coalesce(balance, 0),
                    classification = 'liability', plaid_account_id IS NOT NULL
             FROM accounts WHERE id = ?",
            [account],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?;

        let mut days = BTreeMap::<Date, Day>::new();
        // The first day that has a valuation, and the day before the first other entry.
        let mut first: Option<Date> = None;
        // Without a rate for exactly that day, an amount counts as if it were in the currency of the account.
        let mut statement = db.prepare(
            "SELECT i.date, i.type, i.amount, r.rate
             FROM (SELECT date, entryable_type AS type, amount, currency FROM entries WHERE account_id = ?1
                   UNION ALL
                   SELECT date, 'Holding', amount, currency FROM holdings WHERE account_id = ?1) i
             LEFT JOIN exchange_rates r ON r.from_currency = i.currency AND r.to_currency = ?2 AND r.date = i.date
                 AND i.currency <> ?2",
        )?;
        let mut rows = statement.query(params![account, currency])?;
        while let Some(row) = rows.next()? {
            let date = to_date(row, 0)?;
            let (amount, rate): (Amount, Option<Rate>) = (row.get(2)?, row.get(3)?);
            // Rounded one by one, like in Rails.
            let amount = rate.map_or(Ok(amount), |rate| amount.times(rate).map(Amount::round))?;
            let day = days.entry(date).or_default();
            let starts = match row.get_ref(1)?.as_str().map_err(rusqlite::Error::from)? {
                "Holding" => {
                    day.holdings = day.holdings + amount;
                    continue;
                }
                "Valuation" => {
                    day.valuation.get_or_insert(amount);
                    date
                }
                "Trade" => {
                    day.trades.add(amount);
                    yesterday(date)
                }
                _ => {
                    day.transactions.add(amount);
                    yesterday(date)
                }
            };
            first = Some(first.map_or(starts, |first| first.min(starts)));
        }

        let mut opening = Anchor::find(db, account, "opening_anchor")?;
        let closing = if is_linked {
            Anchor::find(db, account, "current_anchor")?
        } else {
            let last = days.last_key_value().map(|(date, _)| *date);
            last.map(|date| Anchor { date, balance })
        };
        let is_opening_known = opening.is_some();
        // The past of an account that follows wallets is what they held.
        // The same for one whose shares are those at Pluang.
        if matches!(kind.as_str(), "Crypto" | "Etf") && !is_linked && currency == bitcoin::CURRENCY
        {
            let values = match kind.as_str() {
                "Crypto" => bitcoin::past_values(db, id, today)?,
                _ => pluang::past_values(db, id, today)?,
            };
            if let Some((&first, _)) = values.first_key_value() {
                let start = opening.map_or(first, |opening| opening.date.min(first));
                let balance = values.get(&start).copied().unwrap_or(Amount::ZERO);
                opening = Some(Anchor {
                    date: start,
                    balance,
                });
                let last = closing.as_ref().map(|closing| closing.date);
                // Before the first coins there was nothing.
                let empty = start.series(jiff::Span::new().days(1));
                let empty = empty.take_while(|date| *date < first);
                for (date, value) in empty.map(|date| (date, Amount::ZERO)).chain(values) {
                    if last.is_some_and(|last| date <= last) {
                        days.entry(date).or_default().valuation = Some(value);
                    }
                }
            }
        }
        Ok(Self {
            currency,
            holds: Holds::new(&kind)?,
            is_liability,
            is_linked,
            is_opening_known,
            opening: opening.unwrap_or(Anchor {
                date: first.unwrap_or(today),
                balance: Amount::ZERO,
            }),
            closing: closing.unwrap_or(Anchor {
                date: today,
                balance,
            }),
            days,
        })
    }

    /// Passes on one row for each day, in the order in which they are calculated.
    fn calculate(&self, save: impl FnMut(Balance) -> Result<()>) -> Result<()> {
        if self.is_linked {
            self.backward(save)
        } else {
            self.forward(save)
        }
    }

    fn forward(&self, mut save: impl FnMut(Balance) -> Result<()>) -> Result<()> {
        let mut date = self.opening.date;
        let mut start = self.split(self.opening.balance, date);
        while date <= self.closing.date {
            let day = self.day(date);
            let (cash, other) = self.flows(&day);
            let end = match day.valuation {
                Some(total) => self.split(total, date),
                None => self.moved(start, self.change(&day), date),
            };
            let mut adjustments = Parts::default();
            match self.holds {
                Holds::Cash | Holds::Investments => {
                    adjustments.cash = end.cash - start.cash - self.signed(cash.net());
                }
                Holds::Debt | Holds::Things => {
                    adjustments.other = end.other - start.other - self.signed(other.net());
                }
            }
            save(Balance {
                date,
                start,
                end,
                cash,
                other,
                market: self.market(date, other),
                adjustments,
            })?;
            start = end;
            date = date.saturating_add(1.day());
        }
        Ok(())
    }

    fn backward(&self, mut save: impl FnMut(Balance) -> Result<()>) -> Result<()> {
        let mut date = self.closing.date;
        let mut end = self.split(self.closing.balance, date);
        while date >= self.opening.date {
            let day = self.day(date);
            let (cash, other) = self.flows(&day);
            let (start, market);
            if self.is_opening_known && date == self.opening.date {
                // Entries may be missing in between, so the balance can jump here.
                end = self.split(self.opening.balance, date);
                (start, market) = (end, Amount::ZERO);
            } else {
                start = self.moved(end, -self.change(&day), yesterday(date));
                market = self.market(date, other);
            }
            save(Balance {
                date,
                start,
                end,
                cash,
                other,
                market,
                adjustments: Parts::default(),
            })?;
            end = start;
            date = yesterday(date);
        }
        Ok(())
    }

    fn day(&self, date: Date) -> Day {
        self.days.get(&date).copied().unwrap_or_default()
    }

    /// The parts of a total balance at the end of a day.
    fn split(&self, total: Amount, date: Date) -> Parts {
        let other = match self.holds {
            Holds::Cash => Amount::ZERO,
            Holds::Investments => self.day(date).holdings,
            Holds::Debt | Holds::Things => total,
        };
        Parts {
            cash: total - other,
            other,
        }
    }

    /// The balance after a change. Securities are not added up, but have their value of the given day.
    fn moved(&self, from: Parts, change: Amount, date: Date) -> Parts {
        let Parts { cash, other } = from;
        match self.holds {
            Holds::Cash => Parts {
                cash: cash + change,
                other,
            },
            Holds::Investments => Parts {
                cash: cash + change,
                other: self.day(date).holdings,
            },
            Holds::Debt => Parts {
                cash,
                other: other + change,
            },
            Holds::Things => from,
        }
    }

    /// How much the entries of a day add to the balance.
    fn change(&self, day: &Day) -> Amount {
        self.signed(day.transactions.net() + day.trades.net())
    }

    /// Money that comes in makes a debt smaller.
    fn signed(&self, amount: Amount) -> Amount {
        if self.is_liability { -amount } else { amount }
    }

    /// Of cash, and of everything else.
    fn flows(&self, day: &Day) -> (Flows, Flows) {
        let (transactions, trades) = (day.transactions, day.trades);
        match self.holds {
            Holds::Cash | Holds::Investments => (
                Flows {
                    into: transactions.into + trades.into,
                    out: transactions.out + trades.out,
                },
                Flows {
                    into: trades.out,
                    out: trades.into,
                },
            ),
            Holds::Debt => (Flows::default(), transactions),
            Holds::Things => (Flows::default(), Flows::default()),
        }
    }

    fn market(&self, date: Date, trades: Flows) -> Amount {
        if self.holds != Holds::Investments {
            return Amount::ZERO;
        }
        self.day(date).holdings - self.day(yesterday(date)).holdings - trades.net()
    }
}

impl Anchor {
    /// Not converted if it is in another currency than the account, like in Rails.
    fn find(db: &Connection, account: Id, kind: &str) -> Result<Option<Self>> {
        let found = db.query_row(
            "SELECT e.date, e.amount FROM entries e JOIN valuations v ON v.id = e.entryable_id
             WHERE e.account_id = ? AND e.entryable_type = 'Valuation' AND v.kind = ? ORDER BY v.id LIMIT 1",
            params![account, kind],
            |row| {
                Ok(Self {
                    date: to_date(row, 0)?,
                    balance: row.get(1)?,
                })
            },
        );
        Ok(found.optional()?)
    }
}

fn yesterday(date: Date) -> Date {
    date.saturating_sub(1.day())
}

impl AddAssign for Changes {
    fn add_assign(&mut self, more: Self) {
        self.accounts += more.accounts;
        self.days += more.days;
        self.new += more.new;
        self.changed += more.changed;
        self.removed += more.removed;
        self.totals += more.totals;
    }
}

/// Only numbers, never contents.
impl fmt::Display for Changes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} accounts, {} days calculated: {} new, {} changed, {} removed; current balance changed in {} accounts",
            self.accounts, self.days, self.new, self.changed, self.removed, self.totals
        )
    }
}

/// The cases of the Rails tests for `Balance::ForwardCalculator`, `Balance::ReverseCalculator` and
/// `Balance::Materializer`, and a few that those leave out. Today is January 10th.
#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: Date = jiff::civil::date(2026, 1, 10);

    struct Book {
        db: Connection,
        account: Id,
    }

    /// The day; cash and the rest at the start; what came in and went out, of both; change in market value;
    /// adjustments of both; cash and the rest at the end.
    type Row = (i64, [i64; 2], [i64; 4], i64, [i64; 2], [i64; 2]);
    const STILL: [i64; 4] = [0; 4];
    const NONE: [i64; 2] = [0; 2];

    impl Book {
        fn new(kind: &str, is_linked: bool, balance: i64) -> Self {
            let db = Connection::open_in_memory().unwrap();
            db.execute_batch(include_str!("../schema.sql")).unwrap();
            db.pragma_update(None, "foreign_keys", false).unwrap();
            let account = db
                .query_row(
                    "INSERT INTO accounts (family_id, accountable_type, currency, balance, plaid_account_id, created_at, updated_at)
                     VALUES (randomblob(16), ?, 'USD', ? * 10000, iif(?, randomblob(16), NULL), '', '') RETURNING id",
                    params![kind, balance, is_linked],
                    |row| row.get(0),
                )
                .unwrap();
            Self { db, account }
        }

        fn entry(self, kind: &str, day: i64, amount: i64) -> Self {
            self.foreign(kind, day, amount, "USD")
        }

        /// `kind` is that of the entry, or of a valuation.
        fn foreign(self, kind: &str, day: i64, amount: i64, currency: &str) -> Self {
            let is_valuation = !matches!(kind, "Transaction" | "Trade");
            if is_valuation {
                let sql =
                    "INSERT INTO valuations (kind, created_at, updated_at) VALUES (?, '', '')";
                self.db.execute(sql, [kind]).unwrap();
            }
            self.db
                .execute(
                    "INSERT INTO entries (account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
                     VALUES (?1, iif(?2, 'Valuation', ?3), iif(?2, (SELECT id FROM valuations ORDER BY rowid DESC LIMIT 1), randomblob(16)),
                             ?4 * 10000, ?5, date('2026-01-01', (?6 - 1) || ' days'), '', '', '')",
                    params![self.account, is_valuation, kind, amount, currency, day],
                )
                .unwrap();
            self
        }

        fn holding(self, day: i64, amount: i64) -> Self {
            self.db
                .execute(
                    "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, created_at, updated_at)
                     VALUES (?, randomblob(16), date('2026-01-01', (? - 1) || ' days'), 0, 0, ? * 10000, 'USD', '', '')",
                    params![self.account, day, amount],
                )
                .unwrap();
            self
        }

        fn rate(self, day: i64, rate: &str) -> Self {
            self.db
                .execute(
                    "INSERT INTO exchange_rates (from_currency, to_currency, rate, date, created_at, updated_at)
                     VALUES ('EUR', 'USD', ?, date('2026-01-01', (? - 1) || ' days'), '', '')",
                    params![rate, day],
                )
                .unwrap();
            self
        }

        fn update(&self) -> Changes {
            update(&self.db, self.account, TODAY).unwrap()
        }

        fn rows(&self) -> Vec<Row> {
            let mut statement = self
                .db
                .prepare(
                    "SELECT julianday(date) - julianday('2025-12-31'), start_cash_balance, start_non_cash_balance, cash_inflows, cash_outflows,
                            non_cash_inflows, non_cash_outflows, net_market_flows, cash_adjustments, non_cash_adjustments,
                            cash_balance, balance - cash_balance
                     FROM balances WHERE account_id = ? ORDER BY date",
                )
                .unwrap();
            let rows = statement.query_map([self.account], |row| {
                let units = |column| -> rusqlite::Result<i64> {
                    let units: i64 = row.get(column)?;
                    assert_eq!(units % 10_000, 0);
                    Ok(units / 10_000)
                };
                Ok((
                    row.get::<_, f64>(0)? as i64,
                    [units(1)?, units(2)?],
                    [units(3)?, units(4)?, units(5)?, units(6)?],
                    units(7)?,
                    [units(8)?, units(9)?],
                    [units(10)?, units(11)?],
                ))
            });
            rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
        }

        fn one(&self, sql: &str) -> i64 {
            self.db.query_row(sql, [], |row| row.get(0)).unwrap()
        }

        #[track_caller]
        fn gives(self, expected: &[Row]) -> Self {
            self.update();
            assert_eq!(self.rows(), expected);
            self
        }
    }

    fn manual(kind: &str) -> Book {
        Book::new(kind, false, 777)
    }

    #[test]
    fn forward_without_an_opening_balance() {
        manual("Depository").gives(&[(10, NONE, STILL, 0, NONE, NONE)]);
        manual("Depository").entry("Transaction", 8, -1000).gives(&[
            (7, NONE, STILL, 0, NONE, NONE),
            (8, NONE, [1000, 0, 0, 0], 0, NONE, [1000, 0]),
        ]);
        manual("Depository")
            .entry("reconciliation", 7, 18_000)
            .entry("Transaction", 8, -1000)
            .gives(&[
                (7, NONE, STILL, 0, [18_000, 0], [18_000, 0]),
                (8, [18_000, 0], [1000, 0, 0, 0], 0, NONE, [19_000, 0]),
            ]);
        // Earlier than the first valuation, and the day before that counts.
        manual("Depository")
            .entry("reconciliation", 8, 50)
            .entry("Transaction", 8, 5)
            .gives(&[
                (7, NONE, STILL, 0, NONE, NONE),
                (8, NONE, [0, 5, 0, 0], 0, [55, 0], [50, 0]),
            ]);
    }

    #[test]
    fn forward_with_valuations() {
        for kind in ["Depository", "CreditCard", "Investment", "Crypto", "Etf"] {
            manual(kind)
                .entry("opening_anchor", 7, 17_000)
                .entry("reconciliation", 8, 18_000)
                .gives(&[
                    (7, [17_000, 0], STILL, 0, NONE, [17_000, 0]),
                    (8, [17_000, 0], STILL, 0, [1000, 0], [18_000, 0]),
                ]);
        }
        for kind in ["Property", "Loan"] {
            manual(kind)
                .entry("opening_anchor", 7, 17_000)
                .entry("reconciliation", 8, 18_000)
                .gives(&[
                    (7, [0, 17_000], STILL, 0, NONE, [0, 17_000]),
                    (8, [0, 17_000], STILL, 0, [0, 1000], [0, 18_000]),
                ]);
        }
        manual("Depository")
            .entry("opening_anchor", 6, 20_000)
            .entry("Transaction", 7, -5000)
            .entry("reconciliation", 8, 17_000)
            .entry("Transaction", 9, -500)
            .gives(&[
                (6, [20_000, 0], STILL, 0, NONE, [20_000, 0]),
                (7, [20_000, 0], [5000, 0, 0, 0], 0, NONE, [25_000, 0]),
                (8, [25_000, 0], STILL, 0, [-8000, 0], [17_000, 0]),
                (9, [17_000, 0], [500, 0, 0, 0], 0, NONE, [17_500, 0]),
            ]);
    }

    #[test]
    fn forward_with_transactions() {
        manual("Depository")
            .entry("opening_anchor", 5, 20_000)
            .entry("Transaction", 6, -500)
            .entry("Transaction", 8, 100)
            .gives(&[
                (5, [20_000, 0], STILL, 0, NONE, [20_000, 0]),
                (6, [20_000, 0], [500, 0, 0, 0], 0, NONE, [20_500, 0]),
                (7, [20_500, 0], STILL, 0, NONE, [20_500, 0]),
                (8, [20_500, 0], [0, 100, 0, 0], 0, NONE, [20_400, 0]),
            ]);
        let card = manual("CreditCard")
            .entry("opening_anchor", 6, 1000)
            .entry("Transaction", 7, -500)
            .entry("Transaction", 8, 100)
            .gives(&[
                (6, [1000, 0], STILL, 0, NONE, [1000, 0]),
                (7, [1000, 0], [500, 0, 0, 0], 0, NONE, [500, 0]),
                (8, [500, 0], [0, 100, 0, 0], 0, NONE, [600, 0]),
            ]);
        // SQLite calculates the same end from the parts.
        assert_eq!(
            card.one("SELECT count(*) FROM balances WHERE flows_factor = -1 AND end_balance = balance AND end_cash_balance = cash_balance"),
            3
        );
        manual("Loan")
            .entry("opening_anchor", 8, 20_000)
            .entry("Transaction", 9, -2000)
            .gives(&[
                (8, [0, 20_000], STILL, 0, NONE, [0, 20_000]),
                (9, [0, 20_000], [0, 0, 2000, 0], 0, NONE, [0, 18_000]),
            ]);
        for kind in ["Property", "Vehicle", "OtherAsset", "OtherLiability"] {
            manual(kind)
                .entry("opening_anchor", 7, 500_000)
                .entry("Transaction", 8, -50_000)
                .gives(&[
                    (7, [0, 500_000], STILL, 0, NONE, [0, 500_000]),
                    (8, [0, 500_000], STILL, 0, NONE, [0, 500_000]),
                ]);
        }
    }

    #[test]
    fn forward_with_other_currencies() {
        manual("Depository")
            .entry("opening_anchor", 7, 100)
            .entry("Transaction", 8, -300)
            .foreign("Transaction", 9, -500, "EUR")
            .foreign("Transaction", 10, -500, "EUR")
            .rate(9, "1.2")
            .gives(&[
                (7, [100, 0], STILL, 0, NONE, [100, 0]),
                (8, [100, 0], [300, 0, 0, 0], 0, NONE, [400, 0]),
                (9, [400, 0], [600, 0, 0, 0], 0, NONE, [1000, 0]),
                // Without a rate for this very day, one euro counts as one dollar.
                (10, [1000, 0], [500, 0, 0, 0], 0, NONE, [1500, 0]),
            ]);
        // Each entry is rounded to four decimals before they are added up: twice 0.33335.
        let book = manual("Depository")
            .foreign("Transaction", 9, 1, "EUR")
            .foreign("Transaction", 9, 1, "EUR")
            .rate(9, "0.33335");
        book.update();
        assert_eq!(book.one("SELECT max(cash_outflows) FROM balances"), 6668);
    }

    #[test]
    fn forward_with_securities() {
        manual("Investment")
            .entry("opening_anchor", 7, 5000)
            .entry("Trade", 9, 1000)
            .holding(9, 1000)
            .holding(10, 1100)
            .gives(&[
                (7, [5000, 0], STILL, 0, NONE, [5000, 0]),
                (8, [5000, 0], STILL, 0, NONE, [5000, 0]),
                (9, [5000, 0], [0, 1000, 1000, 0], 0, NONE, [4000, 1000]),
                (10, [4000, 1000], STILL, 100, NONE, [4000, 1100]),
            ]);
        manual("Investment")
            .entry("opening_anchor", 8, 5000)
            .entry("reconciliation", 9, 10_000)
            .holding(8, 1000)
            .holding(9, 1100)
            .holding(10, 1200)
            .gives(&[
                // The securities appear on the first day, although they are already part of its start.
                (8, [4000, 1000], STILL, 1000, NONE, [4000, 1000]),
                (9, [4000, 1000], STILL, 100, [4900, 0], [8900, 1100]),
                (10, [8900, 1100], STILL, 100, NONE, [8900, 1200]),
            ]);
    }

    fn linked(kind: &str, balance: i64) -> Book {
        Book::new(kind, true, balance)
    }

    #[test]
    fn backward_with_valuations() {
        linked("Depository", 20_000).gives(&[(10, [20_000, 0], STILL, 0, NONE, [20_000, 0])]);
        let still = |day| (day, [20_000, 0], STILL, 0, NONE, [20_000, 0]);
        linked("Depository", 777)
            .entry("current_anchor", 10, 20_000)
            .entry("reconciliation", 9, 17_000)
            .entry("reconciliation", 8, 17_000)
            .entry("opening_anchor", 6, 15_000)
            .gives(&[
                (6, [15_000, 0], STILL, 0, NONE, [15_000, 0]),
                still(7),
                still(8),
                still(9),
                still(10),
            ]);
    }

    #[test]
    fn backward_with_transactions() {
        linked("Depository", 777)
            .entry("current_anchor", 10, 20_000)
            .entry("Transaction", 9, 100)
            .entry("Transaction", 8, -500)
            .gives(&[
                (7, [19_600, 0], STILL, 0, NONE, [19_600, 0]),
                (8, [19_600, 0], [500, 0, 0, 0], 0, NONE, [20_100, 0]),
                (9, [20_100, 0], [0, 100, 0, 0], 0, NONE, [20_000, 0]),
                (10, [20_000, 0], STILL, 0, NONE, [20_000, 0]),
            ]);
        linked("CreditCard", 777)
            .entry("current_anchor", 10, 2000)
            .entry("Transaction", 9, 100)
            .entry("Transaction", 8, -500)
            .gives(&[
                (7, [2400, 0], STILL, 0, NONE, [2400, 0]),
                (8, [2400, 0], [500, 0, 0, 0], 0, NONE, [1900, 0]),
                (9, [1900, 0], [0, 100, 0, 0], 0, NONE, [2000, 0]),
                (10, [2000, 0], STILL, 0, NONE, [2000, 0]),
            ]);
        linked("Loan", 777)
            .entry("current_anchor", 10, 198_000)
            .entry("Transaction", 9, -2000)
            .gives(&[
                (8, [0, 200_000], STILL, 0, NONE, [0, 200_000]),
                (9, [0, 200_000], [0, 0, 2000, 0], 0, NONE, [0, 198_000]),
                (10, [0, 198_000], STILL, 0, NONE, [0, 198_000]),
            ]);
        for kind in ["Property", "Vehicle", "OtherAsset", "OtherLiability"] {
            let still = |day| (day, [0, 1000], STILL, 0, NONE, [0, 1000]);
            linked(kind, 777)
                .entry("current_anchor", 10, 1000)
                .entry("Transaction", 9, -100)
                .gives(&[still(8), still(9), still(10)]);
        }
    }

    #[test]
    fn backward_with_securities() {
        linked("Investment", 777)
            .entry("current_anchor", 10, 20_000)
            .entry("Trade", 9, 500)
            // The bank does not know when the second one was bought.
            .holding(10, 500)
            .holding(9, 500)
            .holding(10, 500)
            .holding(9, 500)
            .holding(8, 500)
            .gives(&[
                (8, [19_500, 0], STILL, 500, NONE, [19_500, 500]),
                (9, [19_500, 500], [0, 500, 500, 0], 0, NONE, [19_000, 1000]),
                (10, [19_000, 1000], STILL, 0, NONE, [19_000, 1000]),
            ]);
        linked("Investment", 777)
            .entry("current_anchor", 10, 20_000)
            .entry("opening_anchor", 9, 15_000)
            .holding(10, 10_000)
            .holding(9, 10_000)
            .gives(&[
                (9, [5000, 10_000], STILL, 0, NONE, [5000, 10_000]),
                (10, [10_000, 10_000], STILL, 0, NONE, [10_000, 10_000]),
            ]);
    }

    #[test]
    fn stored_rows() {
        let book = manual("Depository")
            .entry("opening_anchor", 7, 100)
            .entry("Transaction", 9, 30);
        // Outside of the calculated days, a wrong one that keeps its id, and one in an old currency.
        book.db
            .execute(
                "INSERT INTO balances (account_id, date, balance, currency, created_at, updated_at)
                 SELECT ?, value ->> 0, 5, value ->> 1, 'old', 'old'
                 FROM json_each('[[\"2026-01-06\",\"USD\"], [\"2026-01-10\",\"USD\"], [\"2026-01-08\",\"USD\"], [\"2026-01-08\",\"EUR\"]]')",
                [book.account],
            )
            .unwrap();
        let ids = "SELECT count(*) FROM balances WHERE created_at = 'old' AND updated_at <> 'old'";
        let expected = Changes {
            accounts: 1,
            days: 3,
            new: 2,
            changed: 1,
            removed: 2,
            totals: 1,
        };
        assert_eq!(book.update(), expected);
        assert_eq!(book.one(ids), 1);
        assert_eq!(book.one("SELECT count(*) FROM balances"), 4);
        assert_eq!(book.one("SELECT balance FROM accounts"), 700_000);
        assert_eq!(book.one("SELECT cash_balance FROM accounts"), 700_000);

        // Nothing is written when everything is right.
        let expected = Changes {
            accounts: 1,
            days: 3,
            ..Changes::default()
        };
        assert_eq!(book.update(), expected);

        // The bank decides about a linked account.
        let book = linked("Depository", 777).entry("current_anchor", 10, 5);
        assert_eq!(book.update().totals, 0);
        assert_eq!(book.one("SELECT balance FROM accounts"), 7_770_000);
    }
}
