//! What a household usually earns and spends in a month, for budgets and the assistant.

use std::collections::BTreeMap;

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
