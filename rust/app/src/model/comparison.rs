//! What was spent on each category in several months next to each other.

use std::collections::BTreeMap;

use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, params};

use super::exchange_rate::Missing;
use super::family::Family;
use crate::error::Result;
use crate::money::{Amount, Rate};

pub struct Comparison {
    /// The first day of each. The last one is the current month.
    pub months: Vec<Date>,
    /// The category with the largest total first.
    pub rows: Vec<Row>,
    pub total: Row,
    /// Of all amounts in `rows`.
    pub largest: Amount,
    pub missing: Missing,
}

pub struct Row {
    pub name: String,
    /// One for each month.
    pub amounts: Vec<Amount>,
    /// Of the months before the current one. A month without anything counts as zero.
    pub average: Amount,
}

impl Row {
    fn new(name: String, amounts: Vec<Amount>) -> Self {
        let before = amounts.split_last().map_or(&[][..], |(_, before)| before);
        let average = before.iter().copied().sum::<Amount>();
        let average = average.divided_by(before.len());
        Self {
            name,
            amounts,
            average,
        }
    }

    /// The current month in percent of the average, and a class for its colour.
    pub fn change(&self) -> (String, &'static str) {
        let now = self.amounts.last().copied().unwrap_or_default();
        if self.average.is_zero() {
            let text = if now.is_zero() { "–" } else { "new" };
            return (text.into(), "");
        }
        let ratio = now.to_f64() / self.average.to_f64();
        let class = match ratio {
            _ if now.is_zero() => "",
            ratio if ratio > 1.2 => "text-red-600",
            ratio if ratio < 0.8 => "text-green-600",
            _ => "",
        };
        (format!("{}%", (ratio * 100.0).round()), class)
    }
}

impl Comparison {
    /// All accounts, also those that are disabled. Loan payments do not count, unlike in budgets.
    pub fn load(db: &Connection, family: &Family, count: u8) -> Result<Self> {
        let current = family.today().first_of_month();
        let months: Vec<Date> = (0..count)
            .rev()
            .map(|back| current.saturating_sub(i64::from(back).months()))
            .collect();
        let mut statement = db.prepare(
            "SELECT coalesce(c.name, 'Uncategorized'), substr(e.date, 1, 7), sum(e.amount), r.rate,
                    CASE WHEN r.rate IS NULL AND e.currency <> ?4 THEN e.currency END
             FROM accounts a
             JOIN entries e ON e.account_id = a.id AND e.entryable_type = 'Transaction'
             JOIN transactions t ON t.id = e.entryable_id
             LEFT JOIN categories c ON c.id = t.category_id
             LEFT JOIN exchange_rates r ON r.date = e.date AND r.from_currency = e.currency AND r.to_currency = ?4
             WHERE a.family_id = ?1 AND e.date BETWEEN ?2 AND ?3 AND e.excluded = 0 AND e.amount > 0
               AND t.kind NOT IN ('funds_movement', 'cc_payment', 'loan_payment')
               AND (c.id IS NULL OR c.classification = 'expense')
             GROUP BY 1, 2, 4, 5",
        )?;
        let start = months.first().copied().unwrap_or(current).to_string();
        let end = current.last_of_month().to_string();
        let mut found = statement.query(params![family.id, start, end, family.currency])?;
        let mut sums: BTreeMap<String, Vec<Amount>> = BTreeMap::new();
        let mut total = vec![Amount::ZERO; months.len()];
        let mut missing = Missing::default();
        while let Some(row) = found.next()? {
            let month: String = row.get(1)?;
            let Some(place) = months
                .iter()
                .position(|known| known.to_string().starts_with(&month))
            else {
                continue;
            };
            if let Some(currency) = row.get::<_, Option<String>>(4)? {
                missing.add(&currency);
            }
            let rate: Option<Rate> = row.get(3)?;
            let amount = row.get::<_, Amount>(2)?;
            let amount = amount.times(rate.unwrap_or(Rate::ONE))?;
            let amounts = sums
                .entry(row.get(0)?)
                .or_insert_with(|| vec![Amount::ZERO; months.len()]);
            for sum in [amounts.get_mut(place), total.get_mut(place)]
                .into_iter()
                .flatten()
            {
                *sum = *sum + amount;
            }
        }
        let largest = sums.values().flatten().max().copied().unwrap_or_default();
        let mut rows: Vec<_> = sums
            .into_iter()
            .map(|(name, amounts)| Row::new(name, amounts))
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.amounts.iter().copied().sum::<Amount>()));
        Ok(Self {
            months,
            rows,
            total: Row::new("Total".into(), total),
            largest,
            missing,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_current_month_against_the_average() {
        let change = |amounts: &[&str]| {
            let amounts = amounts.iter().map(|text| Amount::plain(text).unwrap());
            let (text, class) = Row::new(String::new(), amounts.collect()).change();
            format!("{text} {class}")
        };
        assert_eq!(change(&["100", "0", "50"]), "100% ");
        assert_eq!(change(&["100", "100", "121"]), "121% text-red-600");
        assert_eq!(change(&["100", "100", "120"]), "120% ");
        assert_eq!(change(&["100", "100", "79"]), "79% text-green-600");
        assert_eq!(change(&["100", "100", "0"]), "0% ");
        assert_eq!(change(&["0", "0", "5"]), "new ");
        assert_eq!(change(&["0", "0"]), "– ");
    }
}
