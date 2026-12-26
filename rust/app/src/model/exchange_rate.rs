//! Exchange rates that were fetched earlier.

use std::collections::BTreeSet;

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::to_date;
use crate::error::Result;
use crate::money::Rate;

/// Currencies that had no rate where one was needed. Their amounts count as if they were in the other currency,
/// like in the Rails app, so the page has to say it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Missing(BTreeSet<String>);

impl Missing {
    pub fn add(&mut self, currency: &str) {
        if !self.0.contains(currency) {
            self.0.insert(currency.to_owned());
        }
    }

    pub fn with(&self, other: &Self) -> Self {
        Self(&self.0 | &other.0)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn currencies(&self) -> Vec<&str> {
        self.0.iter().map(String::as_str).collect()
    }
}

/// The rate of exactly this day.
pub fn on(db: &Connection, from: &str, to: &str, date: Date) -> Result<Option<Rate>> {
    if from == to {
        return Ok(Some(Rate::ONE));
    }
    Ok(db
        .query_row(
            "SELECT rate FROM exchange_rates WHERE from_currency = ? AND to_currency = ? AND date = ?",
            params![from, to, date.to_string()],
            |row| row.get(0),
        )
        .optional()?)
}

/// The rates that are needed to know the latest one on every day of a period.
pub fn during(
    db: &Connection,
    from: &str,
    to: &str,
    start: Date,
    end: Date,
) -> Result<Vec<(Date, Rate)>> {
    if from == to {
        return Ok(Vec::new());
    }
    let mut statement = db.prepare(
        "SELECT date, rate FROM exchange_rates
         WHERE from_currency = ?1 AND to_currency = ?2 AND date <= ?4 AND date >= coalesce(
             (SELECT max(date) FROM exchange_rates WHERE from_currency = ?1 AND to_currency = ?2 AND date <= ?3), ?3)
         ORDER BY date",
    )?;
    let rows = statement.query_map(
        params![from, to, start.to_string(), end.to_string()],
        |row| Ok((to_date(row, 0)?, row.get(1)?)),
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::super::account::Account;
    use super::super::balance_sheet::BalanceSheet;
    use super::super::cashflow::{Cashflow, Total};
    use super::super::family::Family;
    use super::super::period::Period;
    use super::super::series::Series;
    use super::super::typical_month::{Months, Typical};
    use super::*;
    use crate::id::Id;
    use crate::money::{Amount, Currency};

    fn family_id() -> Id {
        "00000000-0000-0000-0000-000000000001".parse().unwrap()
    }

    /// A household with dollars, and an account with 100 euros. A euro is 2 dollars on January 2, and 3 on January 4.
    fn database() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../schema.sql")).unwrap();
        let id = |number: u32| format!("unhex(printf('%032x', {number}))");
        db.execute_batch(&format!(
            "INSERT INTO families (id, currency, created_at, updated_at) VALUES ({family}, 'USD', '', '');
             INSERT INTO accounts (id, family_id, name, accountable_type, currency, balance, status, created_at, updated_at)
                 VALUES ({account}, {family}, 'Euros', 'Depository', 'EUR', 1000000, 'active', '', '');
             INSERT INTO balances (account_id, date, balance, start_cash_balance, cash_inflows, flows_factor, created_at, updated_at) VALUES
                 ({account}, '2026-01-01', 0, 1000000, 0, 1, '', '');
             INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at) VALUES
                 ('EUR', 'USD', '2026-01-02', '2', '', ''), ('EUR', 'USD', '2026-01-04', '3', '', ''),
                 ('USD', 'EUR', '2026-01-03', '0.5', '', '');",
            family = id(1),
            account = id(2),
        ))
        .unwrap();
        db
    }

    fn spend(db: &Connection, date: &str, amount: i64, currency: &str) {
        db.execute_batch(&format!(
            "INSERT INTO transactions (id, kind, created_at, updated_at) VALUES (randomblob(16), 'standard', '', '');
             INSERT INTO entries (account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
             SELECT unhex(printf('%032x', 2)), 'Transaction', id, {amount}0000, '{currency}', '{date}', '', '', ''
             FROM transactions ORDER BY rowid DESC LIMIT 1;",
        ))
        .unwrap();
    }

    fn date(text: &str) -> Date {
        text.parse().unwrap()
    }

    fn amounts(amounts: &[Amount]) -> Vec<String> {
        amounts.iter().map(Amount::to_string).collect()
    }

    fn period(start: &str, end: &str) -> Period {
        Period {
            start: date(start),
            end: date(end),
            ..Period::new("last_day", date(end))
        }
    }

    #[test]
    fn today_needs_the_rate_of_today() {
        let db = database();
        let family = Family::find(&db, family_id()).unwrap();
        for (today, worth, missing) in [
            ("2026-01-02", "200.0", vec![]),
            // Neither the rate of the day before nor the opposite one.
            ("2026-01-03", "100.0", vec!["EUR"]),
            ("2026-01-04", "300.0", vec![]),
        ] {
            let sheet = BalanceSheet::load(&db, &family, date(today)).unwrap();
            assert_eq!(sheet.net_worth().to_string(), worth, "{today}");
            assert_eq!(sheet.missing.currencies(), missing, "{today}");
        }
        // Nothing is wrong with nothing.
        db.execute("UPDATE accounts SET balance = 0", []).unwrap();
        let sheet = BalanceSheet::load(&db, &family, date("2026-01-03")).unwrap();
        assert!(sheet.missing.is_empty());
    }

    #[test]
    fn charts_use_the_latest_rate() {
        let db = database();
        let accounts = Account::visible_in(&db, family_id()).unwrap();
        let load = |start, currency| {
            let currency = Currency::new(currency, "en");
            Series::load(
                &db,
                &accounts,
                currency,
                &period(start, "2026-01-05"),
                false,
            )
            .unwrap()
        };
        let ends = |series: &Series| {
            let ends: Vec<_> = series.points.iter().map(|point| point.end).collect();
            amounts(&ends)
        };
        let series = load("2025-12-31", "USD");
        assert_eq!(
            ends(&series),
            ["0.0", "100.0", "200.0", "200.0", "300.0", "300.0"]
        );
        assert_eq!(series.missing.currencies(), ["EUR"]);
        let series = load("2026-01-03", "USD");
        assert_eq!(ends(&series), ["200.0", "300.0", "300.0"]);
        assert!(series.missing.is_empty());
        assert!(load("2025-12-31", "EUR").missing.is_empty());
    }

    #[test]
    fn transactions_use_the_rate_of_their_day() {
        let db = database();
        for (day, amount, currency) in [
            ("2026-01-02", 10, "EUR"),
            ("2026-01-04", 10, "EUR"),
            ("2026-01-04", 5, "USD"),
            ("2026-02-01", 1, "USD"),
            ("2026-02-01", -8, "USD"),
            ("2026-03-01", 6, "USD"),
            ("2026-03-02", 4, "USD"),
        ] {
            spend(&db, day, amount, currency);
        }
        let family = Family::find(&db, family_id()).unwrap();
        let load = |start, end| Cashflow::load(&db, &family, &period(start, end)).unwrap();
        let totals = |totals: &[Total]| {
            let totals: Vec<_> = totals.iter().map(|total| total.amount).collect();
            amounts(&totals)
        };
        let january = load("2026-01-01", "2026-01-31");
        assert_eq!(totals(&january.expense), ["55.0"]);
        assert!(january.missing.is_empty());

        // 55, 1 and 10 dollars.
        let expense = Months::load(&db, &family).unwrap().all(false);
        assert_eq!(
            amounts(&[expense.median, expense.average]),
            ["10.0", "22.0"]
        );

        // A day without a rate, and a currency without any.
        spend(&db, "2026-01-03", 7, "EUR");
        spend(&db, "2026-04-01", 20, "GBP");
        let january = load("2026-01-01", "2026-01-31");
        assert_eq!(totals(&january.expense), ["62.0"]);
        assert_eq!(january.missing.currencies(), ["EUR"]);
        assert_eq!(
            load("2026-01-01", "2026-04-30").missing.currencies(),
            ["EUR", "GBP"]
        );
        let months = Months::load(&db, &family).unwrap();
        assert_eq!(
            amounts(&[months.all(false).median]),
            ["15.0"],
            "between 10 and 20"
        );
        assert_eq!(amounts(&[months.all(true).median]), ["8.0"]);
        assert_eq!(months.of(Some(family_id()), false), Typical::default());
    }
}
