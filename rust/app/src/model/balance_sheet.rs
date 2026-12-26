//! What a household owns and owes today, by kind of account.

use jiff::civil::Date;
use rusqlite::Connection;

use super::account::{Account, KINDS, Kind};
use super::exchange_rate::{self, Missing};
use super::family::Family;
use crate::error::Result;
use crate::money::{Amount, Currency, Rate};

pub struct BalanceSheet {
    pub currency: Currency,
    pub assets: Side,
    pub liabilities: Side,
    /// Currencies of accounts that have no rate today.
    pub missing: Missing,
}

/// Everything that a household owns, or everything that it owes.
pub struct Side {
    pub total: Amount,
    pub groups: Vec<Group>,
}

pub struct Group {
    pub kind: &'static Kind,
    /// In the currency of the household.
    pub total: Amount,
    pub total_text: String,
    /// Share of its side.
    pub weight: Weight,
    pub accounts: Vec<Row>,
}

pub struct Row {
    pub account: Account,
    /// In its own currency.
    pub balance: String,
    pub weight: Weight,
}

/// A share in percent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Weight(pub f64);

impl Weight {
    fn new(part: Amount, whole: Amount) -> Self {
        if whole.is_zero() {
            Self(0.0)
        } else {
            Self(part.to_f64() / whole.to_f64() * 100.0)
        }
    }

    pub fn format(self, precision: i32) -> String {
        // Rust alone would round a half to the nearest even digit.
        let unit = 10f64.powi(precision);
        let rounded = (self.0 * unit).round() / unit;
        format!("{rounded:.width$}%", width = precision as usize)
    }

    /// Whether each of the ten small bars is lit.
    pub fn bars(self) -> impl Iterator<Item = bool> {
        (0..10).map(move |bar| f64::from(bar) < (self.0 / 10.0).ceil())
    }
}

impl BalanceSheet {
    pub fn load(db: &Connection, family: &Family, today: Date) -> Result<Self> {
        let mut owned = Vec::new();
        let mut missing = Missing::default();
        for account in Account::visible_in(db, family.id)? {
            let rate = exchange_rate::on(db, &account.currency, &family.currency, today)?;
            if rate.is_none() && !account.balance.is_zero() {
                missing.add(&account.currency);
            }
            let converted = account.balance.times(rate.unwrap_or(Rate::ONE))?;
            owned.push((converted, account));
        }
        let (liabilities, assets) = owned
            .into_iter()
            .partition(|(_, account)| account.kind.is_liability);
        Ok(Self {
            currency: Currency::new(&family.currency, &family.locale),
            assets: Side::new(assets, family),
            liabilities: Side::new(liabilities, family),
            missing,
        })
    }

    pub fn net_worth(&self) -> Amount {
        self.assets.total - self.liabilities.total
    }

    pub fn sides(&self) -> [(&'static str, &'static str, &Side); 2] {
        [
            ("Assets", "plus", &self.assets),
            ("Liabilities", "minus", &self.liabilities),
        ]
    }
}

impl Side {
    fn new(mut accounts: Vec<(Amount, Account)>, family: &Family) -> Self {
        let sum = |accounts: &[(Amount, Account)]| accounts.iter().map(|(amount, _)| *amount).sum();
        let total = sum(&accounts);
        let mut groups = Vec::new();
        for kind in &KINDS {
            let (matching, others) = accounts
                .into_iter()
                .partition::<Vec<_>, _>(|(_, account)| account.kind == kind);
            accounts = others;
            if matching.is_empty() {
                continue;
            }
            let group_total: Amount = sum(&matching);
            let rows = matching.into_iter().map(|(converted, account)| {
                let currency = Currency::new(&account.currency, &family.locale);
                Row {
                    balance: account.balance.format(&currency),
                    weight: Weight::new(converted, total),
                    account,
                }
            });
            groups.push(Group {
                kind,
                total: group_total,
                total_text: group_total.format(&Currency::new(&family.currency, &family.locale)),
                weight: Weight::new(group_total, total),
                accounts: rows.collect(),
            });
        }
        Self { total, groups }
    }
}

impl Group {
    /// Whether this is the page of one of its accounts.
    pub fn contains(&self, path: &str) -> bool {
        let mut accounts = self.accounts.iter();
        accounts.any(|row| path.starts_with(&format!("/accounts/{}", row.account.id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights() {
        assert_eq!(Weight(15.346928).format(2), "15.35%");
        assert_eq!(Weight(12.5).format(0), "13%");
        assert_eq!(Weight(0.0).format(2), "0.00%");
        let lit = |weight| Weight(weight).bars().filter(|lit| *lit).count();
        assert_eq!([0.0, 0.1, 10.0, 10.1, 100.0].map(lit), [0, 1, 1, 2, 10]);
        // A negative account in a positive group.
        assert_eq!(lit(-5.0), 0);
    }
}
