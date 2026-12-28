//! What a household usually earns and spends in a month, for budgets and the assistant.

use std::collections::BTreeMap;

use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, params};

use super::family::Family;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Rate};

/// The sums of every month that has any, also of accounts that are disabled now, like in the Rails app.
pub struct Months(Vec<Month>);

struct Month {
    /// Such as "2026-12".
    month: String,
    category: Option<Id>,
    is_income: bool,
    amount: Amount,
}

/// Zero without any month.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Typical {
    pub median: Amount,
    pub average: Amount,
}

impl Months {
    pub fn load(db: &Connection, family: &Family) -> Result<Self> {
        let mut statement = db.prepare(
            "SELECT substr(e.date, 1, 7), c.id, e.amount < 0, sum(e.amount), r.rate
             FROM accounts a
             JOIN entries e ON e.account_id = a.id AND e.entryable_type = 'Transaction'
             JOIN transactions t ON t.id = e.entryable_id
             LEFT JOIN categories c ON c.id = t.category_id
             LEFT JOIN exchange_rates r ON r.date = e.date AND r.from_currency = e.currency AND r.to_currency = ?2
             WHERE a.family_id = ?1 AND e.excluded = 0 AND t.kind NOT IN ('funds_movement', 'one_time', 'cc_payment')
             GROUP BY 1, 2, 3, 5",
        )?;
        let mut rows = statement.query(params![family.id, family.currency])?;
        let mut months = Vec::new();
        while let Some(row) = rows.next()? {
            let rate: Option<Rate> = row.get(4)?;
            months.push(Month {
                month: row.get(0)?,
                category: row.get(1)?,
                is_income: row.get(2)?,
                amount: row.get::<_, Amount>(3)?.times(rate.unwrap_or(Rate::ONE))?,
            });
        }
        Ok(Self(months))
    }

    pub fn all(&self, is_income: bool) -> Typical {
        typical(self.0.iter().filter(|m| m.is_income == is_income))
    }

    /// Without its subcategories. Months in which it has nothing do not count.
    pub fn of(&self, category: Option<Id>, is_income: bool) -> Typical {
        let belongs = |m: &&Month| m.is_income == is_income && m.category == category;
        typical(self.0.iter().filter(belongs))
    }
}

/// For budgets: only the last months, because what somebody spent years ago says little about the next month.
const RECENT: i64 = 3;

/// The three whole months before another one. Those before the first transaction of the household do not count, but
/// others do, also if a category has nothing in them.
pub struct Recent<'a> {
    months: &'a Months,
    /// Such as "2026-12".
    names: Vec<String>,
}

impl Months {
    pub fn before(&self, month: Date) -> Recent<'_> {
        let first = self.0.iter().map(|m| m.month.as_str()).min();
        let names = (1..=RECENT).map(|back| {
            let month = month.first_of_month().saturating_sub(back.months());
            month.strftime("%Y-%m").to_string()
        });
        let names = names.filter(|name| first.is_some_and(|first| name.as_str() >= first));
        Recent {
            months: self,
            names: names.collect(),
        }
    }
}

impl Recent<'_> {
    pub fn all(&self, is_income: bool) -> Amount {
        self.average(|m| m.is_income == is_income)
    }

    /// Without its subcategories.
    pub fn of(&self, category: Option<Id>, is_income: bool) -> Amount {
        self.average(|m| m.is_income == is_income && m.category == category)
    }

    /// In whole units, because nobody plans cents.
    fn average(&self, belongs: impl Fn(&Month) -> bool) -> Amount {
        let months = self.months.0.iter();
        let months = months.filter(|m| belongs(m) && self.names.contains(&m.month));
        let sum: Amount = months.map(|m| m.amount).sum();
        sum.divided_by(self.names.len()).abs().round_to_whole()
    }
}

fn typical<'a>(months: impl Iterator<Item = &'a Month>) -> Typical {
    let mut sums: BTreeMap<&str, Amount> = BTreeMap::new();
    for month in months {
        let sum = sums.entry(&month.month).or_default();
        *sum = *sum + month.amount;
    }
    let mut sums: Vec<Amount> = sums.into_values().collect();
    sums.sort_unstable();
    let count = sums.len();
    // The one in the middle, or halfway between the two in the middle.
    let middle = sums.iter().skip(count.saturating_sub(1) / 2);
    let middle: Amount = middle.take(2 - count % 2).copied().sum();
    Typical {
        median: middle.divided_by(2 - count % 2).abs(),
        average: sums.into_iter().sum::<Amount>().divided_by(count).abs(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_three_whole_months() {
        let month = |month: &str, amount| Month {
            month: month.into(),
            category: None,
            is_income: false,
            amount: Amount::plain(amount).unwrap(),
        };
        let average = |months: Vec<Month>| {
            let average = Months(months)
                .before("2026-02-01".parse().unwrap())
                .all(false);
            average.to_f64()
        };
        // Neither older months nor the one of the budget, and also over the new year.
        let old = || month("2025-10", "9000");
        let recent = || month("2025-11", "100");
        assert_eq!(
            average(vec![
                old(),
                recent(),
                month("2026-01", "50"),
                month("2026-02", "700")
            ]),
            50.0
        );
        assert_eq!(average(vec![old()]), 0.0);
        // Somebody who started last month has only that one.
        assert_eq!(average(vec![month("2026-01", "50")]), 50.0);
        assert_eq!(average(vec![month("2025-12", "50")]), 25.0);
        assert_eq!(average(vec![month("2026-02", "700")]), 0.0);
        assert_eq!(average(vec![]), 0.0);
    }
}
