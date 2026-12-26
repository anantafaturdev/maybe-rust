//! How many shares of each security an account has at the end of every day, and what they are worth. Calculated from
//! trades and prices, with the same result as `Holding::Materializer` in the Rails app.
//!
//! An account that is kept by hand starts with nothing, and its trades are added up. For a linked account, the bank
//! reports what is there today, and often not all trades that led to it. So there the first day is what remains
//! when all trades are undone.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::AddAssign;

use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::{account, now, to_date};
use crate::db::Pool;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Rate};

/// What is known about a security on a day.
#[derive(Default)]
struct Day {
    /// Shares that were bought, less those that were sold, in ten-thousandths.
    traded: i64,
    /// In the currency of the account.
    price: Option<Amount>,
}

/// What an account has of a security at the end of a day.
#[derive(Clone, Copy)]
struct Holding {
    shares: i64,
    price: Amount,
    value: Amount,
}

struct Account {
    id: Id,
    currency: String,
    is_linked: bool,
    /// The day before the first entry.
    start: Date,
    today: Date,
}

/// What an update did.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    pub accounts: usize,
    /// All calculated rows: one for each security and day. Those that were already right are left alone.
    pub rows: usize,
    pub new: usize,
    pub changed: usize,
    pub removed: usize,
}

/// Calculates and stores the holdings of one account until `today`. Its balances depend on them.
pub fn update(db: &Connection, account: Id, today: Date) -> Result<Changes> {
    let account = Account::load(db, account, today)?;
    let count = || {
        let sql = "SELECT count(*) FROM holdings WHERE account_id = ?";
        db.query_row(sql, [account.id], |row| row.get::<_, u32>(0))
            .map(|count| count as usize)
    };
    let before = count()?;
    let now = now();
    let mut statement = db.prepare(
        "INSERT INTO holdings (account_id, security_id, date, currency, qty, price, amount, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
         ON CONFLICT (account_id, security_id, date, currency) DO UPDATE SET qty = excluded.qty, price = excluded.price,
             amount = excluded.amount, updated_at = excluded.updated_at
         WHERE (qty, price, amount) IS NOT (excluded.qty, excluded.price, excluded.amount)",
    )?;
    let mut changes = Changes {
        accounts: 1,
        ..Changes::default()
    };
    let mut written = 0;
    for security in account.securities(db)? {
        account.calculate(db, security, |date, holding| {
            changes.rows += 1;
            written += statement.execute(params![
                account.id,
                security,
                date.to_string(),
                account.currency,
                holding.shares,
                holding.price,
                holding.value,
                now,
            ])?;
            Ok(())
        })?;
    }
    changes.new = count()? - before;
    changes.changed = written - changes.new;

    // The bank may know securities of a linked account without any trades.
    if !account.is_linked {
        changes.removed = db.execute(
            "DELETE FROM holdings WHERE account_id = ?1 AND (date < ?2 OR security_id NOT IN (
                 SELECT t.security_id FROM entries e JOIN trades t ON t.id = e.entryable_id
                 WHERE e.account_id = ?1 AND e.entryable_type = 'Trade'))",
            params![account.id, account.start.to_string()],
        )?;
    }
    Ok(changes)
}

/// Every account, each saved on its own.
pub fn update_all(db: &Pool, today: Date) -> Result<Changes> {
    let mut changes = Changes::default();
    for account in db.read(account::ids)? {
        changes += db.write(|db| update(db, account, today))?;
    }
    Ok(changes)
}

impl Account {
    fn load(db: &Connection, id: Id, today: Date) -> Result<Self> {
        let (currency, is_linked) = db.query_row(
            "SELECT coalesce(currency, 'USD'), plaid_account_id IS NOT NULL FROM accounts WHERE id = ?",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let sql = "SELECT date FROM entries WHERE account_id = ? AND date IS NOT NULL ORDER BY date LIMIT 1";
        let first = db.query_row(sql, [id], |row| to_date(row, 0)).optional()?;
        Ok(Self {
            id,
            currency,
            is_linked,
            start: first.unwrap_or(today).saturating_sub(1.day()),
            today,
        })
    }

    fn securities(&self, db: &Connection) -> Result<Vec<Id>> {
        let mut statement = db.prepare(
            "SELECT t.security_id FROM entries e JOIN trades t ON t.id = e.entryable_id
             WHERE e.account_id = ?1 AND e.entryable_type = 'Trade'
             UNION
             SELECT security_id FROM holdings WHERE account_id = ?1 AND ?2",
        )?;
        let rows = statement.query_map(params![self.id, self.is_linked], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Passes on one row for each day, from the first with a price until today.
    fn calculate(
        &self,
        db: &Connection,
        security: Id,
        mut save: impl FnMut(Date, Holding) -> Result<()>,
    ) -> Result<()> {
        let days = self.days(db, security)?;
        let mut shares = 0;
        if self.is_linked {
            shares = self.reported(db, security)?;
            for (_, day) in days.range(self.start..=self.today) {
                shares = add(shares, day.traded.checked_neg())?;
            }
        }
        let mut last = None;
        let mut date = self.start;
        while date <= self.today {
            if let Some(day) = days.get(&date) {
                shares = add(shares, Some(day.traded))?;
                if let Some(price) = day.price {
                    let value = price.times(Rate::of_shares(shares))?.round();
                    last = Some(Holding {
                        shares,
                        price,
                        value,
                    });
                }
            }
            // A day without a price is a copy of the day before.
            if let Some(holding) = last {
                save(date, holding)?;
            }
            date = date.saturating_add(1.day());
        }
        Ok(())
    }

    /// The best price of a day is that of the market, then that of the first trade, and for a linked account that of
    /// the bank. Today, the bank is the only one that counts, so that the total is the one it reports.
    fn days(&self, db: &Connection, security: Id) -> Result<BTreeMap<Date, Day>> {
        const BANK: i64 = 3;
        // Rails takes the exchange rate of today for the prices of all days, and 1 if there is none.
        // CROSS JOIN makes SQLite start with the entries of the account, not with every trade of the security.
        let mut statement = db.prepare(
            "SELECT p.date, p.source, p.qty, p.price, r.rate
             FROM (SELECT date, 1 AS source, 0 AS qty, price, currency, created_at, id FROM security_prices
                   WHERE security_id = ?1 AND date BETWEEN ?4 AND ?5
                   UNION ALL
                   SELECT e.date, 2, coalesce(t.qty, 0), t.price, t.currency, e.created_at, e.id
                   FROM entries e CROSS JOIN trades t ON t.id = e.entryable_id
                   WHERE e.account_id = ?2 AND e.entryable_type = 'Trade' AND t.security_id = ?1
                   UNION ALL
                   SELECT date, 3, 0, price, currency, created_at, id FROM holdings
                   WHERE account_id = ?2 AND security_id = ?1 AND ?6) p
             LEFT JOIN exchange_rates r ON r.from_currency = p.currency AND r.to_currency = ?3 AND r.date = ?5
                 AND p.currency <> ?3
             ORDER BY p.date, p.source, p.created_at, p.id",
        )?;
        let mut rows = statement.query(params![
            security,
            self.id,
            self.currency,
            self.start.to_string(),
            self.today.to_string(),
            self.is_linked,
        ])?;
        let mut days = BTreeMap::<Date, Day>::new();
        while let Some(row) = rows.next()? {
            let date = to_date(row, 0)?;
            let (price, rate): (Option<Amount>, Option<Rate>) = (row.get(3)?, row.get(4)?);
            let day = days.entry(date).or_default();
            day.traded = add(day.traded, row.get(2)?)?;
            let counts = !self.is_linked || date != self.today || row.get::<_, i64>(1)? == BANK;
            if let (true, None, Some(price)) = (counts, day.price, price) {
                day.price = Some(price.times(rate.unwrap_or(Rate::ONE))?.round());
            }
        }
        Ok(days)
    }

    /// The shares that the bank reported last.
    fn reported(&self, db: &Connection, security: Id) -> Result<i64> {
        let sql = "SELECT qty FROM holdings WHERE account_id = ? AND security_id = ?
                   ORDER BY date DESC, created_at, id LIMIT 1";
        let found = db.query_row(sql, params![self.id, security], |row| row.get(0));
        Ok(found.optional()?.unwrap_or(0))
    }
}

fn add(shares: i64, more: Option<i64>) -> Result<i64> {
    let sum = more.and_then(|more| shares.checked_add(more));
    Ok(sum.ok_or("an account has too many shares")?)
}

impl AddAssign for Changes {
    fn add_assign(&mut self, more: Self) {
        self.accounts += more.accounts;
        self.rows += more.rows;
        self.new += more.new;
        self.changed += more.changed;
        self.removed += more.removed;
    }
}

/// Only numbers, never contents.
impl fmt::Display for Changes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} accounts, {} rows calculated: {} new, {} changed, {} removed",
            self.accounts, self.rows, self.new, self.changed, self.removed
        )
    }
}

/// The cases of the Rails tests for `Holding::ForwardCalculator`, `Holding::ReverseCalculator`,
/// `Holding::PortfolioCache`, `Holding::PortfolioSnapshot` and `Holding::Materializer`, and a few that those leave
/// out. Today is January 10th.
#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: Date = jiff::civil::date(2026, 1, 10);
    const DATE: &str = "date('2026-01-01', (?1 - 1) || ' days')";

    struct Book {
        db: Connection,
        account: Id,
    }

    /// The day, shares, price and value.
    type Row = (i64, f64, f64, f64);

    impl Book {
        fn new(is_linked: bool) -> Self {
            let db = Connection::open_in_memory().unwrap();
            db.execute_batch(include_str!("../schema.sql")).unwrap();
            db.pragma_update(None, "foreign_keys", false).unwrap();
            let account = db
                .query_row(
                    "INSERT INTO accounts (family_id, accountable_type, currency, balance, plaid_account_id, created_at, updated_at)
                     VALUES (randomblob(16), 'Investment', 'USD', 0, iif(?, randomblob(16), NULL), '', '') RETURNING id",
                    [is_linked],
                    |row| row.get(0),
                )
                .unwrap();
            Self { db, account }
        }

        /// Securities are numbered.
        fn trade(self, security: i64, day: i64, shares: f64, price: f64, currency: &str) -> Self {
            self.db
                .execute(
                    "INSERT INTO trades (security_id, qty, price, currency, created_at, updated_at)
                     VALUES (unhex(printf('%032x', ?)), CAST(round(? * 10000) AS INTEGER),
                             CAST(round(? * 10000) AS INTEGER), ?, '', '')",
                    params![security, shares, price, currency],
                )
                .unwrap();
            let sql = format!(
                "INSERT INTO entries (date, account_id, entryable_type, entryable_id, amount, currency, name, created_at, updated_at)
                 VALUES ({DATE}, ?2, 'Trade', (SELECT id FROM trades ORDER BY rowid DESC LIMIT 1), 0, 'USD', '',
                         (SELECT printf('%09d', max(rowid)) FROM trades), '')"
            );
            self.db.execute(&sql, params![day, self.account]).unwrap();
            self
        }

        fn buy(self, day: i64, shares: f64, price: f64) -> Self {
            self.trade(1, day, shares, price, "USD")
        }

        fn price(self, day: i64, price: f64, currency: &str) -> Self {
            let sql = format!(
                "INSERT INTO security_prices (date, security_id, price, currency, created_at, updated_at)
                 VALUES ({DATE}, unhex(printf('%032x', 1)), CAST(round(?2 * 10000) AS INTEGER), ?3, '', '')"
            );
            self.db
                .execute(&sql, params![day, price, currency])
                .unwrap();
            self
        }

        fn holding(self, security: i64, day: i64, shares: f64, price: f64) -> Self {
            let sql = format!(
                "INSERT INTO holdings (date, account_id, security_id, qty, price, amount, currency, created_at, updated_at)
                 VALUES ({DATE}, ?2, unhex(printf('%032x', ?3)), CAST(round(?4 * 10000) AS INTEGER),
                         CAST(round(?5 * 10000) AS INTEGER), 7, 'USD', 'old', 'old')"
            );
            let values = params![day, self.account, security, shares, price];
            self.db.execute(&sql, values).unwrap();
            self
        }

        fn rate(self, day: i64, rate: &str) -> Self {
            let sql = format!(
                "INSERT INTO exchange_rates (date, from_currency, to_currency, rate, created_at, updated_at)
                 VALUES ({DATE}, 'EUR', 'USD', ?2, '', '')"
            );
            self.db.execute(&sql, params![day, rate]).unwrap();
            self
        }

        fn update(&self) -> Changes {
            update(&self.db, self.account, TODAY).unwrap()
        }

        fn rows(&self, security: i64) -> Vec<Row> {
            let mut statement = self
                .db
                .prepare(
                    "SELECT julianday(date) - julianday('2025-12-31'), qty / 10000.0, price / 10000.0, amount / 10000.0
                     FROM holdings WHERE security_id = unhex(printf('%032x', ?)) ORDER BY date",
                )
                .unwrap();
            let rows = statement.query_map([security], |row| {
                let day: f64 = row.get(0)?;
                Ok((day as i64, row.get(1)?, row.get(2)?, row.get(3)?))
            });
            rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
        }

        #[track_caller]
        fn gives(self, expected: &[Row]) -> Self {
            self.update();
            assert_eq!(self.rows(1), expected);
            self
        }

        /// Market prices of the days 6 to 10.
        fn market(self) -> Self {
            (6..=10).fold(self, |book, day| {
                book.price(day, 400.0 + 10.0 * day as f64, "USD")
            })
        }
    }

    #[test]
    fn forward() {
        assert_eq!(Book::new(false).update().rows, 0);
        let book = Book::new(false)
            .market()
            .buy(7, 20.0, 1.0)
            .buy(8, -15.0, 1.0)
            .buy(9, 5.0, 1.0)
            .trade(2, 8, 1.0, 200.0, "USD")
            .trade(2, 9, -1.0, 200.0, "USD")
            .gives(&[
                (6, 0.0, 460.0, 0.0),
                (7, 20.0, 470.0, 9400.0),
                (8, 5.0, 480.0, 2400.0),
                (9, 10.0, 490.0, 4900.0),
                (10, 10.0, 500.0, 5000.0),
            ]);
        // Sold completely, but still in the history.
        let sold = [
            (8, 1.0, 200.0, 200.0),
            (9, 0.0, 200.0, 0.0),
            (10, 0.0, 200.0, 0.0),
        ];
        assert_eq!(book.rows(2), sold);
    }

    #[test]
    fn days_without_a_price() {
        // The price of the last trade counts until the next, and that of the first trade of a day for the whole day.
        Book::new(false)
            .buy(7, 1.0, 90.0)
            .buy(9, 1.0, 100.0)
            .buy(9, 1.0, 130.0)
            .gives(&[
                (7, 1.0, 90.0, 90.0),
                (8, 1.0, 90.0, 90.0),
                (9, 3.0, 100.0, 300.0),
                (10, 3.0, 100.0, 300.0),
            ]);
        // A price from before the account began does not count, nor does a trade in the future.
        Book::new(false)
            .price(7, 5.0, "USD")
            .buy(9, 2.0, 6.0)
            .buy(12, 9.0, 9.0)
            .gives(&[(9, 2.0, 6.0, 12.0), (10, 2.0, 6.0, 12.0)]);
    }

    #[test]
    fn other_currencies_use_the_rate_of_today() {
        Book::new(false)
            .price(9, 10.0, "EUR")
            .trade(1, 10, 3.0, 0.3333, "EUR")
            .rate(9, "9")
            .rate(10, "1.5")
            // 0.49995 is rounded before it is multiplied.
            .gives(&[(9, 0.0, 15.0, 0.0), (10, 3.0, 0.5, 1.5)]);
        // Without a rate, one euro counts as one dollar.
        Book::new(false)
            .trade(1, 10, 3.0, 7.0, "EUR")
            .rate(9, "9")
            .gives(&[(10, 3.0, 7.0, 21.0)]);
    }

    #[test]
    fn backward() {
        assert_eq!(Book::new(true).update().rows, 0);
        // Today the price is that of the bank, before that the one of the market.
        Book::new(true)
            .market()
            .buy(7, 20.0, 1.0)
            .buy(8, -15.0, 1.0)
            .buy(9, 5.0, 1.0)
            .holding(1, 10, 10.0, 501.0)
            .gives(&[
                (6, 0.0, 460.0, 0.0),
                (7, 20.0, 470.0, 9400.0),
                (8, 5.0, 480.0, 2400.0),
                (9, 10.0, 490.0, 4900.0),
                (10, 10.0, 501.0, 5010.0),
            ]);
        // Without a report there is nothing today, so there was something before a sale, and less than nothing before a
        // purchase. A day without a price of its own is a copy, also today.
        Book::new(true)
            .buy(9, -10.0, 470.0)
            .gives(&[(9, 0.0, 470.0, 0.0), (10, 0.0, 470.0, 0.0)]);
        Book::new(true)
            .market()
            .buy(10, 10.0, 470.0)
            .gives(&[(9, -10.0, 490.0, -4900.0), (10, -10.0, 490.0, -4900.0)]);
    }

    #[test]
    fn backward_without_trades() {
        let book = Book::new(true)
            .trade(2, 9, 1.0, 1.0, "USD")
            .holding(1, 7, 3.0, 100.0)
            .holding(1, 9, 4.0, 110.0)
            .gives(&[
                // Older than the account, and not touched.
                (7, 3.0, 100.0, 0.0007),
                (9, 4.0, 110.0, 440.0),
                // The last report counts, and its price as long as there is no other.
                (10, 4.0, 110.0, 440.0),
            ]);
        assert_eq!(book.rows(2).len(), 2);
    }

    #[test]
    fn stored_rows() {
        let book = Book::new(false)
            .buy(8, 1.0, 90.0)
            // Too old, wrong, in the future, and of a security without trades.
            .holding(1, 6, 1.0, 90.0)
            .holding(1, 9, 2.0, 90.0)
            .holding(1, 12, 1.0, 90.0)
            .holding(2, 9, 1.0, 90.0);
        let expected = Changes {
            accounts: 1,
            rows: 3,
            new: 2,
            changed: 1,
            removed: 2,
        };
        assert_eq!(book.update(), expected);
        let days: Vec<_> = book.rows(1).iter().map(|row| row.0).collect();
        assert_eq!(days, [8, 9, 10, 12]);
        assert!(book.rows(2).is_empty());
        let kept = "SELECT count(*) FROM holdings WHERE created_at = 'old' AND updated_at <> 'old'";
        let kept: i64 = book.db.query_row(kept, [], |row| row.get(0)).unwrap();
        assert_eq!(kept, 1);

        // Nothing is written when everything is right.
        let expected = Changes {
            accounts: 1,
            rows: 3,
            ..Changes::default()
        };
        assert_eq!(book.update(), expected);
    }
}
