//! Where money came from and where it went in a period, by category.

use std::collections::HashMap;

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::exchange_rate::Missing;
use super::family::Family;
use super::period::Period;
use super::transaction::{self, Filter, UNCATEGORIZED};
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Currency, Rate};

const GREEN: &str = "var(--color-success)";

pub struct Cashflow {
    /// By category, without those that have nothing.
    pub income: Vec<Total>,
    pub expense: Vec<Total>,
    /// Every (category_id, is_income, amount) triple.
    pub sums: Vec<(Option<Id>, bool, Amount)>,
    pub currency: Currency,
    /// Currencies of transactions that have no rate on their day.
    pub missing: Missing,
}

/// A category with everything in its subcategories.
#[derive(Clone)]
pub struct Total {
    pub name: String,
    pub color: String,
    pub amount: Amount,
    /// The address of the list with its transactions.
    pub path: String,
}

struct Category {
    id: Option<Id>,
    parent: Option<Id>,
    name: String,
    color: String,
}

impl Cashflow {
    pub fn load(db: &Connection, family: &Family, period: &Period) -> Result<Self> {
        let mut statement = db.prepare(
            "SELECT id, parent_id, name, color FROM categories WHERE family_id = ? ORDER BY created_at, id",
        )?;
        let rows = statement.query_map([family.id], |row| {
            Ok(Category {
                id: row.get(0)?,
                parent: row.get(1)?,
                name: row.get(2)?,
                color: row.get(3)?,
            })
        })?;
        let mut categories: Vec<Category> = rows.collect::<rusqlite::Result<_>>()?;
        categories.push(Category {
            id: None,
            parent: None,
            name: UNCATEGORIZED.into(),
            color: "#737373".into(),
        });

        // Transfers between own accounts are neither income nor an expense. Money that comes in is negative.
        let mut statement = db.prepare(
            "SELECT c.id, e.amount < 0, abs(sum(e.amount)), r.rate,
                    CASE WHEN r.rate IS NULL AND e.currency <> ?4 THEN e.currency END,
                    max(t.kind = 'loan_payment')
             FROM accounts a
             JOIN entries e ON e.account_id = a.id AND e.entryable_type = 'Transaction'
             JOIN transactions t ON t.id = e.entryable_id
             LEFT JOIN categories c ON c.id = t.category_id
             LEFT JOIN exchange_rates r ON r.date = e.date AND r.from_currency = e.currency AND r.to_currency = ?4
             WHERE a.family_id = ?1 AND a.status IN ('draft', 'active') AND e.date BETWEEN ?2 AND ?3
               AND e.excluded = 0 AND t.kind NOT IN ('funds_movement', 'one_time', 'cc_payment')
             GROUP BY 1, 2, 4, 5",
        )?;
        let mut sums: Vec<(Option<Id>, bool, Amount)> = Vec::new();
        let mut with_loans: Vec<(Option<Id>, bool)> = Vec::new();
        let mut missing = Missing::default();
        let mut rows = statement.query(params![
            family.id,
            period.start.to_string(),
            period.end.to_string(),
            family.currency
        ])?;
        while let Some(row) = rows.next()? {
            let (id, is_income): (Option<Id>, bool) = (row.get(0)?, row.get(1)?);
            let (amount, rate): (Amount, Option<Rate>) = (row.get(2)?, row.get(3)?);
            if let Some(currency) = row.get::<_, Option<String>>(4)? {
                missing.add(&currency);
            }
            if row.get(5)? {
                with_loans.push((id, is_income));
            }
            sums.push((id, is_income, amount.times(rate.unwrap_or(Rate::ONE))?));
        }

        // What is in a subcategory counts for its main category.
        let mut mains: HashMap<Option<Id>, Option<Id>> = HashMap::new();
        for category in &categories {
            mains.insert(category.id, category.parent.or(category.id));
        }
        let mut amounts: HashMap<(Option<Id>, bool), Amount> = HashMap::new();
        for (id, is_income, amount) in &sums {
            if let Some(main) = mains.get(id) {
                let total = amounts.entry((*main, *is_income)).or_default();
                *total = *total + *amount;
            }
        }
        // The list finds a category by its own name only, so the link has those of the subcategories too.
        let path = |main: Option<Id>, is_income: bool| {
            let parts = || {
                categories
                    .iter()
                    .filter(|c| mains.get(&c.id) == Some(&main))
            };
            let kind = if is_income { "income" } else { "expense" };
            let mut fields = vec![
                (transaction::START, period.start.to_string()),
                (transaction::END, period.end.to_string()),
                (transaction::TYPES, kind.to_owned()),
            ];
            // Payments of a loan are spent money here, but transfers in the list.
            if parts().any(|part| with_loans.contains(&(part.id, is_income))) {
                fields.push((transaction::TYPES, "transfer".to_owned()));
            }
            fields.extend(parts().map(|part| (transaction::CATEGORIES, part.name.clone())));
            Filter::of(fields).path()
        };
        let totals = |wanted: bool| {
            let mains = categories.iter().filter(|c| c.parent.is_none());
            let totals = mains.filter_map(|main| {
                let amount = *amounts.get(&(main.id, wanted))?;
                Some(Total {
                    name: main.name.clone(),
                    color: main.color.clone(),
                    amount,
                    path: path(main.id, wanted),
                })
            });
            totals.filter(|total| !total.amount.is_zero()).collect()
        };
        Ok(Self {
            income: totals(true),
            expense: totals(false),
            sums,
            currency: Currency::new(&family.currency, &family.locale),
            missing,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.income.is_empty() && self.expense.is_empty()
    }

    pub fn spent(&self) -> Amount {
        self.expense.iter().map(|total| total.amount).sum()
    }

    /// What is left of the income. Negative if more was spent.
    pub fn left(&self) -> Amount {
        self.income.iter().map(|total| total.amount).sum::<Amount>() - self.spent()
    }

    pub fn spent_on(&self, category: Option<Id>) -> Amount {
        self.sums
            .iter()
            .filter(|(id, is_income, _)| *id == category && !is_income)
            .map(|(.., amount)| *amount)
            .sum()
    }

    /// For sankey_chart_controller.js: income flows into the first node, and out of it into expenses and what is
    /// left. Categories have the address that they open.
    pub fn sankey(&self) -> Value {
        let sum =
            |totals: &[Total]| round(totals.iter().map(|t| t.amount).sum::<Amount>().to_f64(), 2);
        let (income, expense) = (sum(&self.income), sum(&self.expense));
        let node = |name: &str, value: f64, percentage: f64, color: &str, path: Option<&str>| json!({ "name": name, "value": value, "percentage": percentage, "color": color, "path": path });
        let mut nodes = vec![node("Cash Flow", income, 100.0, GREEN, None)];
        let mut links = Vec::new();
        let mut add = |name: &str,
                       value: f64,
                       whole: f64,
                       color: &str,
                       path: Option<&str>,
                       is_income: bool| {
            if value == 0.0 {
                return;
            }
            let percentage = if whole == 0.0 {
                0.0
            } else {
                round(value / whole * 100.0, 1)
            };
            let (source, target) = if is_income {
                (nodes.len(), 0)
            } else {
                (0, nodes.len())
            };
            nodes.push(node(name, value, percentage, color, path));
            links.push(json!({
                "source": source, "target": target, "value": value, "color": color, "percentage": percentage
            }));
        };
        for (totals, whole, is_income) in [
            (&self.income, income, true),
            (&self.expense, expense, false),
        ] {
            for total in totals {
                let value = round(total.amount.to_f64(), 2);
                let path = Some(total.path.as_str());
                add(&total.name, value, whole, &total.color, path, is_income);
            }
        }
        let surplus = round(income - expense, 2);
        if surplus > 0.0 {
            add("Surplus", surplus, income, GREEN, None, false);
        }
        json!({ "nodes": nodes, "links": links, "currency_symbol": self.currency.symbol })
    }
}

fn round(value: f64, digits: i32) -> f64 {
    let unit = 10f64.powi(digits);
    (value * unit).round() / unit
}
