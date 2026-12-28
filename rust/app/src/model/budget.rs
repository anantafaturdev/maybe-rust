//! The budget of a month: how much may be spent, on what, and how much was.

use std::borrow::Borrow;

use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::cashflow::{Cashflow, Total};
use super::family::Family;
use super::period::Period;
use super::transaction::UNCATEGORIZED;
use super::typical_month::Months;
use super::{label, now, to_date};
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Currency};

const UNUSED: &str = "var(--budget-unallocated-fill)";

pub struct Budget {
    id: Id,
    pub start: Date,
    pub end: Date,
    /// Nobody made a plan for this month if there is none.
    pub planned: Option<Amount>,
    pub expected: Option<Amount>,
    pub currency: Currency,
    /// By name, each one followed by its subcategories.
    pub parts: Vec<Part>,
    pub actual: Cashflow,
    /// All categories together, in a month before this one.
    pub usual_income: Amount,
    pub usual_spending: Amount,
}

/// The part of a budget for one category, or for everything without one.
pub struct Part {
    /// None if it is not in the database, because it is what is left.
    pub id: Option<Id>,
    pub category: Option<Id>,
    /// The category that this one is a part of.
    pub parent: Option<Id>,
    pub name: String,
    pub color: String,
    pub icon: String,
    pub planned: Amount,
    /// With subcategories.
    pub spent: Amount,
    /// Without subcategories.
    pub usual: Amount,
}

/// The months that can have a budget: from the first transaction, but at least two years, until now.
pub struct Range {
    first: Date,
    last: Date,
}

impl Range {
    pub fn load(db: &Connection, family: &Family) -> Result<Self> {
        let today = family.today();
        let oldest: Option<String> = db.query_row(
            "SELECT min(e.date) FROM accounts a JOIN entries e ON e.account_id = a.id WHERE a.family_id = ?",
            [family.id],
            |row| row.get(0),
        )?;
        let oldest = oldest.and_then(|date| date.parse::<Date>().ok());
        let two_years = today.saturating_sub(2.years());
        Ok(Self {
            first: oldest.unwrap_or(today).min(two_years).first_of_month(),
            last: today.first_of_month(),
        })
    }

    pub fn has(&self, month: Date) -> bool {
        (self.first..=self.last).contains(&month.first_of_month())
    }
}

/// The way a month is written in an address, such as "nov-2026".
pub fn month_name(month: Date) -> String {
    month.strftime("%b-%Y").to_string().to_lowercase()
}

pub fn month_named(name: &str) -> Option<Date> {
    Date::strptime("%d-%b-%Y", format!("01-{name}")).ok()
}

/// What the database has of a budget: its id, the planned spending, the expected income, and the currency.
type Saved = (Id, Option<Amount>, Option<Amount>, String);

fn saved(db: &Connection, family: Id, month: Date) -> Result<Option<Saved>> {
    let (start, end) = (month.first_of_month(), month.last_of_month());
    Ok(db
        .query_row(
            "SELECT id, budgeted_spending, expected_income, currency FROM budgets
             WHERE family_id = ? AND start_date = ? AND end_date = ?",
            params![family, start.to_string(), end.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?)
}

fn whole_month(month: Date) -> Period {
    let start = month.first_of_month();
    Period {
        start,
        end: month.last_of_month(),
        ..Period::new("current_month", start)
    }
}

/// How much of the plan for a month is spent, for the home page. Unlike `Budget::open`, this only reads.
pub struct Plan {
    pub planned: Amount,
    pub spent: Amount,
    pub currency: Currency,
}

impl Plan {
    /// None if nobody made a plan.
    pub fn load(db: &Connection, family: &Family, month: Date) -> Result<Option<Self>> {
        let Some((_, Some(planned), _, currency)) = saved(db, family.id, month)? else {
            return Ok(None);
        };
        let actual = Cashflow::load(db, family, &whole_month(month))?;
        Ok(Some(Self {
            planned,
            spent: actual.spent(),
            currency: Currency::new(&currency, &family.locale),
        }))
    }

    /// Less than zero if too much was spent.
    pub fn left(&self) -> Amount {
        self.planned - self.spent
    }
}

/// How many percent of the whole a part is. Zero if there is no whole.
pub fn percent(part: impl Borrow<Amount>, whole: impl Borrow<Amount>) -> f64 {
    let (part, whole) = (*part.borrow(), *whole.borrow());
    if whole <= Amount::ZERO {
        return 0.0;
    }
    part.to_f64() / whole.to_f64() * 100.0
}

impl Budget {
    /// Makes one if there is none, and has all expense categories in it. None if the month cannot have one.
    pub fn open(db: &Connection, family: &Family, month: Date) -> Result<Option<Self>> {
        if !Range::load(db, family)?.has(month) {
            return Ok(None);
        }
        let period = whole_month(month);
        let (start, end) = (period.start, period.end);
        let found = match saved(db, family.id, month)? {
            Some(found) => Some(found),
            None => {
                db.execute(
                    "INSERT INTO budgets (family_id, start_date, end_date, currency, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                    params![family.id, start.to_string(), end.to_string(), family.currency, now()],
                )?;
                saved(db, family.id, month)?
            }
        };
        let (id, planned, expected, currency) = found.ok_or("the new budget is gone")?;
        db.execute(
            "INSERT INTO budget_categories (budget_id, category_id, budgeted_spending, currency, created_at, updated_at)
             SELECT ?1, id, 0, ?3, ?4, ?4 FROM categories c WHERE family_id = ?2 AND classification = 'expense'
             AND NOT EXISTS (SELECT 1 FROM budget_categories WHERE budget_id = ?1 AND category_id = c.id)",
            params![id, family.id, family.currency, now()],
        )?;
        db.execute(
            "DELETE FROM budget_categories WHERE budget_id = ?1
             AND category_id NOT IN (SELECT id FROM categories WHERE family_id = ?2 AND classification = 'expense')",
            params![id, family.id],
        )?;

        let actual = Cashflow::load(db, family, &period)?;
        let months = Months::load(db, family)?;
        let usual = months.before(start);
        let mut categories = label::categories(db, family.id)?;
        categories.retain(|category| !category.is_income);
        let mut statement = db.prepare(
            "SELECT category_id, id, budgeted_spending FROM budget_categories WHERE budget_id = ?",
        )?;
        let rows = statement.query_map([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        let rows: Vec<(Id, Id, Amount)> = rows.collect::<rusqlite::Result<_>>()?;
        let parts = rows.into_iter().filter_map(|(category, id, planned)| {
            let mut numbered = categories.iter().enumerate();
            let (position, category) = numbered.find(|(_, c)| c.id == category)?;
            let children = categories.iter().filter(|c| c.parent == Some(category.id));
            let children = children.map(|child| actual.spent_on(Some(child.id)));
            let part = Part {
                id: Some(id),
                category: Some(category.id),
                parent: category.parent,
                name: category.name.clone(),
                color: category.color.clone(),
                icon: category.icon.clone(),
                planned,
                spent: actual.spent_on(Some(category.id)) + children.sum(),
                usual: usual.of(Some(category.id), false),
            };
            Some((position, part))
        });
        let mut parts: Vec<_> = parts.collect();
        parts.sort_by_key(|(position, _)| *position);
        let mut budget = Self {
            id,
            start,
            end,
            planned,
            expected,
            currency: Currency::new(&currency, &family.locale),
            parts: parts.into_iter().map(|(_, part)| part).collect(),
            actual,
            usual_income: usual.all(true),
            usual_spending: usual.all(false),
        };
        budget.parts.push(Part {
            id: None,
            category: None,
            parent: None,
            name: UNCATEGORIZED.into(),
            color: "#737373".into(),
            icon: "circle-dashed".into(),
            planned: budget.left_to_allocate().max(Amount::ZERO),
            spent: budget.actual.spent_on(None),
            usual: usual.of(None, false),
        });
        Ok(Some(budget))
    }

    pub fn name(&self) -> String {
        self.start.strftime("%B %Y").to_string()
    }

    pub fn path(&self) -> String {
        format!("/budgets/{}", month_name(self.start))
    }

    /// Where to change how much there is.
    pub fn edit_path(&self) -> String {
        format!("{}/edit", self.path())
    }

    /// Where to change what the categories have.
    pub fn categories_path(&self) -> String {
        format!("{}/budget_categories", self.path())
    }

    /// Those with a category.
    pub fn categories(&self) -> &[Part] {
        self.parts.split_last().map_or(&[], |(_, parts)| parts)
    }

    pub fn is_planned(&self) -> bool {
        self.planned.is_some()
    }

    pub fn planned_or_zero(&self) -> Amount {
        self.planned.unwrap_or_default()
    }

    pub fn expected_or_zero(&self) -> Amount {
        self.expected.unwrap_or_default()
    }

    /// What categories have. Subcategories are a part of theirs.
    pub fn allocated(&self) -> Amount {
        let parents = self.parts.iter().filter(|part| part.parent.is_none());
        let parents = parents.filter(|part| part.id.is_some());
        parents.map(|part| part.planned).sum()
    }

    /// Less than zero if the categories have more than there is.
    pub fn left_to_allocate(&self) -> Amount {
        self.planned_or_zero() - self.allocated()
    }

    pub fn is_allocated(&self) -> bool {
        self.is_planned()
            && self.left_to_allocate() >= Amount::ZERO
            && self.allocated() > Amount::ZERO
    }

    pub fn spent(&self) -> Amount {
        self.actual.spent()
    }

    pub fn left_to_spend(&self) -> Amount {
        self.planned_or_zero() - self.spent()
    }

    pub fn earned(&self) -> Amount {
        self.actual.income.iter().map(|total| total.amount).sum()
    }

    /// Less than zero if more came in than expected.
    pub fn left_to_earn(&self) -> Amount {
        self.expected_or_zero() - self.earned()
    }

    /// Totals with their percentages, the largest first.
    pub fn shares(totals: &[Total]) -> Vec<(&Total, f64)> {
        let whole: Amount = totals.iter().map(|total| total.amount).sum();
        let mut shares: Vec<_> = totals
            .iter()
            .map(|total| (total, percent(total.amount, whole)))
            .collect();
        shares.sort_by_key(|(total, _)| std::cmp::Reverse(total.amount));
        shares
    }

    /// For donut_chart_controller.js.
    pub fn segments(&self) -> Value {
        if !self.is_allocated() {
            return json!([segment("unused", UNUSED, 1.0)]);
        }
        let parts = self.categories().iter();
        let mut segments: Vec<_> = parts
            .map(|part| segment(&part.key(), &part.color, part.spent.to_f64()))
            .collect();
        if self.left_to_spend() > Amount::ZERO {
            segments.push(segment("unused", UNUSED, self.left_to_spend().to_f64()));
        }
        json!(segments)
    }

    /// The most that a subcategory can have: what its parent has, without the others in it.
    pub fn most_for(&self, part: &Part) -> Option<Amount> {
        let parent = part.parent?;
        let with_parent = self
            .parts
            .iter()
            .find(|other| other.category == Some(parent));
        let others = self
            .parts
            .iter()
            .filter(|other| other.parent == Some(parent) && other.id != part.id);
        let left = with_parent?.planned - others.map(|other| other.planned).sum();
        Some(left.max(Amount::ZERO))
    }

    /// What a category usually needs, in whole units: with its subcategories, because its budget has theirs in it.
    pub fn usual_for(&self, part: &Part) -> Amount {
        let own = part.usual;
        own + self.children(part).map(|child| child.usual).sum()
    }

    fn children(&self, part: &Part) -> impl Iterator<Item = &Part> {
        let parent = part.category;
        let parts = self.categories().iter();
        parts.filter(move |other| other.parent.is_some() && other.parent == parent)
    }

    /// Gives a category what it usually needs. If it is a subcategory, the category above it gets more if it has
    /// too little for all of its subcategories.
    pub fn plan_usual(&self, db: &Connection, part: &Part) -> Result<()> {
        let amount = self.usual_for(part);
        if let Some(id) = part.id {
            self.plan_part(db, id, amount)?;
        }
        let mut parts = self.categories().iter();
        let Some(above) =
            parts.find(|other| part.parent.is_some() && other.category == part.parent)
        else {
            return Ok(());
        };
        let others = self.children(above).filter(|other| other.id != part.id);
        let needed = amount + others.map(|other| other.planned).sum();
        match above.id {
            Some(id) if above.planned < needed => self.plan_part(db, id, needed),
            _ => Ok(()),
        }
    }

    /// Gives what they usually need to all categories that have no budget yet, and says to how many. Nothing
    /// changes below a category that has one, because its subcategories could become too large for it.
    pub fn plan_all_usual(&self, db: &Connection) -> Result<usize> {
        let mut count = 0;
        let mut plan = |part: &Part, amount: Amount| match part.id {
            Some(id) if amount > Amount::ZERO => {
                count += 1;
                self.plan_part(db, id, amount)
            }
            _ => Ok(()),
        };
        let parts = self.categories().iter();
        for part in parts.filter(|part| part.parent.is_none() && part.planned.is_zero()) {
            let mut amount = part.usual;
            for child in self.children(part) {
                if child.planned.is_zero() {
                    let usual = self.usual_for(child);
                    plan(child, usual)?;
                    amount = amount + usual;
                } else {
                    amount = amount + child.planned;
                }
            }
            plan(part, amount)?;
        }
        Ok(count)
    }

    pub fn plan(&self, db: &Connection, spending: Amount, income: Amount) -> Result<()> {
        db.execute(
            "UPDATE budgets SET budgeted_spending = ?2, expected_income = ?3, updated_at = ?4 WHERE id = ?1",
            params![self.id, spending, income, now()],
        )?;
        Ok(())
    }

    pub fn plan_part(&self, db: &Connection, part: Id, amount: Amount) -> Result<()> {
        db.execute(
            "UPDATE budget_categories SET budgeted_spending = ?3, updated_at = ?4 WHERE id = ?1 AND budget_id = ?2",
            params![part, self.id, amount, now()],
        )?;
        Ok(())
    }
}

fn segment(id: &str, color: &str, amount: f64) -> Value {
    json!({ "id": id, "color": color, "amount": amount })
}

impl Part {
    /// In addresses and on the page.
    pub fn key(&self) -> String {
        self.id
            .map_or_else(|| "uncategorized".into(), |id| id.to_string())
    }

    /// Less than zero if too much was spent.
    pub fn left(&self) -> Amount {
        self.planned - self.spent
    }

    /// For donut_chart_controller.js.
    pub fn segments(&self) -> Value {
        if self.spent <= Amount::ZERO {
            return json!([segment("unused", UNUSED, 1.0)]);
        }
        let (id, color) = if self.left() < Amount::ZERO {
            ("overage", "var(--color-destructive)")
        } else {
            ("unused", UNUSED)
        };
        json!([
            segment(&self.key(), &self.color, self.spent.to_f64()),
            segment(id, color, self.left().abs().to_f64()),
        ])
    }

    /// The last transactions of a month that count for it: date, name and amount.
    pub fn latest(
        &self,
        db: &Connection,
        family: &Family,
        budget: &Budget,
    ) -> Result<Vec<(Date, String, String)>> {
        let mut statement = db.prepare(
            "SELECT e.date, e.name, e.amount, e.currency FROM accounts a
             JOIN entries e ON e.account_id = a.id AND e.entryable_type = 'Transaction'
             JOIN transactions t ON t.id = e.entryable_id
             LEFT JOIN categories c ON c.id = t.category_id
             WHERE a.family_id = ?1 AND a.status IN ('draft', 'active') AND e.date BETWEEN ?2 AND ?3 AND e.excluded = 0
               AND t.kind NOT IN ('funds_movement', 'one_time', 'cc_payment')
               AND (c.id IS ?4 OR (?4 IS NOT NULL AND c.parent_id = ?4))
             ORDER BY e.date DESC, abs(e.amount) DESC, e.id LIMIT 3",
        )?;
        let (start, end) = (budget.start.to_string(), budget.end.to_string());
        let rows = statement.query_map(params![family.id, start, end, self.category], |row| {
            let amount: Amount = row.get(2)?;
            let currency: Option<String> = row.get(3)?;
            let currency = currency.as_deref().unwrap_or(&family.currency);
            let currency = Currency::new(currency, &family.locale);
            Ok((to_date(row, 0)?, row.get(1)?, amount.shown(&currency)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_in_addresses() {
        let month: Date = "2026-11-01".parse().unwrap();
        assert_eq!(month_name(month), "nov-2026");
        assert_eq!(month_named("nov-2026"), Some(month));
        assert_eq!(month_named("Feb-2024"), "2024-02-01".parse().ok());
        for wrong in [
            "",
            "2026",
            "nov",
            "nov-",
            "xyz-2026",
            "nov-2026-1",
            "11-2026",
        ] {
            assert_eq!(month_named(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn percentages() {
        let amount = |text| Amount::plain(text).unwrap();
        assert_eq!(percent(amount("5"), amount("20")), 25.0);
        assert_eq!(percent(amount("5"), Amount::ZERO), 0.0);
        assert_eq!(percent(Amount::ZERO, amount("20")), 0.0);
    }
}
