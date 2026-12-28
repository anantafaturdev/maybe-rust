//! The budget of a month, its two setup pages, and several months next to each other.

use std::borrow::Borrow;

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use form_urlencoded::Serializer;
use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::Connection;

use super::access::missing;
use super::layout::{Layout, show_dialog};
use super::request::{Current, Request, redirect};
use super::ui::{self, Page};
use crate::error::Result;
use crate::id::Id;
use crate::model::budget::{Budget, Part, Range, month_name, month_named, percent};
use crate::model::cashflow::Total;
use crate::model::comparison::Comparison;
use crate::model::family::Family;
use crate::money::{Amount, Currency};

const LIST: &str = "/budgets";
const BREADCRUMBS: &[&str] = &["Home", "Budgets"];

/// A budget with the texts that its pages show.
struct View {
    budget: Budget,
}

struct Allocation {
    is_over: bool,
    has_any: bool,
    percent: f64,
    allocated: String,
    planned: String,
    left: String,
}

impl View {
    fn money(&self, amount: impl Borrow<Amount>) -> String {
        amount.borrow().shown(&self.budget.currency)
    }

    /// Without decimals.
    fn whole(&self, amount: impl Borrow<Amount>) -> String {
        amount.borrow().format_with(&self.budget.currency, 0)
    }

    fn positive(&self, amount: impl Borrow<Amount>) -> String {
        self.money(amount.borrow().abs())
    }

    fn field(&self, amount: impl Borrow<Amount>) -> String {
        amount.borrow().in_field(&self.budget.currency)
    }

    fn is_negative(&self, amount: impl Borrow<Amount>) -> bool {
        *amount.borrow() < Amount::ZERO
    }

    fn is_positive(&self, amount: impl Borrow<Amount>) -> bool {
        *amount.borrow() > Amount::ZERO
    }

    /// The most that a subcategory can have, for its field. Empty for others.
    fn most(&self, part: &Part) -> String {
        let most = self.budget.most_for(part);
        most.map(|most| self.field(most)).unwrap_or_default()
    }

    /// How much of the expected income came in, and how much more than that, in percent.
    fn earned_percent(&self) -> f64 {
        percent(self.budget.earned(), self.budget.expected_or_zero())
    }

    fn surplus_percent(&self) -> f64 {
        let over = -self.budget.left_to_earn();
        percent(over.max(Amount::ZERO), self.budget.expected_or_zero())
    }

    fn spent_percent(&self) -> f64 {
        percent(self.budget.spent(), self.budget.planned_or_zero())
    }

    fn overage_percent(&self) -> f64 {
        let over = -self.budget.left_to_spend();
        percent(over.max(Amount::ZERO), self.budget.spent())
    }

    fn shares<'a>(&self, totals: &'a [Total]) -> Vec<(&'a Total, f64)> {
        Budget::shares(totals)
    }

    fn allocation(&self) -> Allocation {
        let budget = &self.budget;
        let left = budget.left_to_allocate();
        Allocation {
            is_over: left < Amount::ZERO,
            has_any: budget.allocated() > Amount::ZERO,
            percent: percent(budget.allocated(), budget.planned_or_zero()),
            allocated: self.money(budget.allocated()),
            planned: self.money(budget.planned_or_zero()),
            left: self.positive(left),
        }
    }

    /// The categories by name, each with its subcategories. A ruler belongs before those that are not.
    fn rows(&self) -> &[Part] {
        self.budget.categories()
    }

    fn uncategorized(&self) -> Option<&Part> {
        self.budget.parts.last()
    }
}

struct Picker {
    year: i16,
    previous: Option<i16>,
    next: Option<i16>,
    /// With the address of those that can have a budget.
    months: Vec<(String, Option<String>)>,
}

impl Picker {
    fn new(range: &Range, year: i16) -> Result<Self> {
        let january = Date::new(year, 1, 1).map_err(|_| "no such year")?;
        let months = (0..12).map(|place| {
            let month = january.saturating_add(place.months());
            let path = range
                .has(month)
                .then(|| format!("{LIST}/{}", month_name(month)));
            (month.strftime("%b").to_string(), path)
        });
        Ok(Self {
            year,
            previous: range
                .has(january.saturating_sub(1.month()))
                .then(|| year - 1),
            next: range
                .has(january.saturating_add(1.year()))
                .then(|| year + 1),
            months: months.collect(),
        })
    }
}

#[derive(Template)]
#[template(path = "budgets/picker.html")]
struct PickerFrame {
    picker: Picker,
}

#[derive(Template)]
#[template(path = "budgets/show.html")]
struct Show<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
    view: View,
    picker: Picker,
    previous: Option<String>,
    next: Option<String>,
    /// The budget of this month, unless this is it.
    today: Option<String>,
}

impl Show<'_> {
    /// Phones have no space for the whole name of the month next to all buttons.
    fn short_name(&self) -> String {
        self.view.budget.start.strftime("%b %Y").to_string()
    }

    /// The class for the largest amount in the middle of the ring, so that long ones fit.
    fn size(&self, amount: &str) -> &'static str {
        match amount.chars().count() {
            ..=10 => "text-3xl",
            11..=14 => "text-2xl",
            15..=17 => "text-xl",
            _ => "text-base",
        }
    }
}

/// The two pages on which a budget is made.
struct Steps {
    /// Number, name, address, whether it is done.
    list: [(u8, &'static str, String, bool); 2],
}

impl Steps {
    fn new(budget: &Budget) -> Self {
        Self {
            list: [
                (1, "Setup", budget.edit_path(), budget.is_planned()),
                (
                    2,
                    "Categories",
                    budget.categories_path(),
                    budget.is_allocated(),
                ),
            ],
        }
    }
}

#[derive(Template)]
#[template(path = "budgets/edit.html")]
struct Edit<'a> {
    page: Page<'a>,
    view: View,
    steps: Steps,
    spending: String,
    income: String,
    /// What the fields get when they are filled from the usual months.
    suggested_income: String,
    suggested_spending: String,
}

#[derive(Template)]
#[template(path = "budgets/categories.html")]
struct Categories<'a> {
    page: Page<'a>,
    view: View,
    steps: Steps,
    has_categories: bool,
}

/// What changes on that page when the amount of one category is saved.
#[derive(Template)]
#[template(path = "budgets/saved.html")]
struct Saved {
    view: View,
    /// Those that depend on the saved one.
    others: Vec<Id>,
}

impl Saved {
    fn depends(&self, part: &Part) -> bool {
        part.id.is_some_and(|id| self.others.contains(&id))
    }
}

struct Latest {
    date: String,
    name: String,
    amount: String,
}

#[derive(Template)]
#[template(path = "budgets/drawer.html")]
struct Drawer {
    view: View,
    key: String,
    latest: Vec<Latest>,
    all: String,
}

impl Drawer {
    fn part(&self) -> Option<&Part> {
        self.view
            .budget
            .parts
            .iter()
            .find(|part| part.key() == self.key)
    }
}

/// Opening a budget makes it, so this writes.
fn open(db: &Connection, request: &Request, family: &Family) -> Result<Option<View>> {
    let Some(month) = month_named(request.text("month")) else {
        return Ok(None);
    };
    Ok(Budget::open(db, family, month)?.map(|budget| View { budget }))
}

pub fn index(_request: &mut Request, current: &Current) -> Result<Response> {
    let today = current.family.today();
    redirect(&format!("{LIST}/{}", month_name(today)))
}

pub fn picker(request: &mut Request, current: &Current) -> Result<Response> {
    let year = request.text("year").parse().ok();
    let picker = request.app.db.read(|db| {
        let range = Range::load(db, &current.family)?;
        let this_year = current.family.today().year();
        let year = year.filter(|year| (1900..=2200).contains(year));
        Picker::new(&range, year.unwrap_or(this_year))
    })?;
    ui::show(&PickerFrame { picker })
}

pub fn show(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let Some(view) = request.app.db.write(|db| open(db, request, family))? else {
        return missing(request, current);
    };
    let page = request.app.db.read(|db| {
        let range = Range::load(db, family)?;
        let start = view.budget.start;
        let today = family.today().first_of_month();
        let path = |month: Date| {
            range
                .has(month)
                .then(|| format!("{LIST}/{}", month_name(month)))
        };
        Ok(Show {
            page: request.page(Some(current)),
            layout: Layout::load(db, request, current, BREADCRUMBS)?,
            picker: Picker::new(&range, start.year())?,
            previous: path(start.saturating_sub(1.month())),
            next: path(start.saturating_add(1.month())).filter(|_| start < today),
            today: (start != today).then(|| format!("{LIST}/{}", month_name(today))),
            view,
        })
    })?;
    ui::show(&page)
}

pub fn edit(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(view) = request
        .app
        .db
        .write(|db| open(db, request, &current.family))?
    else {
        return missing(request, current);
    };
    let budget = &view.budget;
    let filled =
        |amount: Option<Amount>| amount.map(|amount| view.field(amount)).unwrap_or_default();
    let suggestion = |key: &str, amount: Amount| {
        serde_json::json!({ "key": key, "value": view.field(amount) }).to_string()
    };
    ui::show(&Edit {
        page: request.page(Some(current)),
        steps: Steps::new(budget),
        spending: filled(budget.planned),
        income: filled(budget.expected),
        suggested_income: suggestion("budget_expected_income", budget.usual_income),
        suggested_spending: suggestion("budget_budgeted_spending", budget.usual_spending),
        view,
    })
}

pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    let spending = Amount::plain(request.text("budget[budgeted_spending]"));
    let income = Amount::plain(request.text("budget[expected_income]"));
    let saved = request.app.db.write(|db| {
        let Some(view) = open(db, request, &current.family)? else {
            return Ok(None);
        };
        let amounts = spending.zip(income);
        if let Some((spending, income)) = amounts {
            view.budget.plan(db, spending, income)?;
        }
        Ok(Some((view, amounts.is_some())))
    })?;
    match saved {
        None => missing(request, current),
        Some((view, true)) => redirect(&view.budget.categories_path()),
        Some((view, false)) => {
            request.alert("Enter both amounts");
            redirect(&view.budget.edit_path())
        }
    }
}

pub fn categories(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(view) = request
        .app
        .db
        .write(|db| open(db, request, &current.family))?
    else {
        return missing(request, current);
    };
    let has_categories = request.app.db.read(|db| {
        Ok(db.query_row(
            "SELECT EXISTS (SELECT 1 FROM categories WHERE family_id = ?)",
            [current.family.id],
            |row| row.get(0),
        )?)
    })?;
    ui::show(&Categories {
        page: request.page(Some(current)),
        steps: Steps::new(&view.budget),
        has_categories,
        view,
    })
}

/// All categories without a budget get what they usually need.
pub fn use_averages(request: &mut Request, current: &Current) -> Result<Response> {
    let done = request.app.db.write(|db| {
        let Some(view) = open(db, request, &current.family)? else {
            return Ok(None);
        };
        let count = view.budget.plan_all_usual(db)?;
        Ok(Some((view.budget.categories_path(), count)))
    })?;
    let Some((path, count)) = done else {
        return missing(request, current);
    };
    match count {
        0 => request.notice("No empty category has a monthly average"),
        1 => request.notice("1 category got its monthly average"),
        _ => request.notice(&format!("{count} categories got their monthly average")),
    }
    redirect(&path)
}

pub fn update_category(request: &mut Request, current: &Current) -> Result<Response> {
    let key = request.text("id");
    let is_usual = request.text("average") == "1";
    let text = request.text("budget_category[budgeted_spending]");
    let amount = if text.trim().is_empty() {
        Some(Amount::ZERO)
    } else {
        Amount::plain(text)
    };
    let saved = request.app.db.write(|db| {
        let Some(view) = open(db, request, &current.family)? else {
            return Ok(None);
        };
        let parts = view.budget.categories();
        let Some(part) = parts.iter().find(|part| part.key() == key) else {
            return Ok(None);
        };
        let (Some(id), Some(category), parent) = (part.id, part.category, part.parent) else {
            return Ok(None);
        };
        if is_usual {
            view.budget.plan_usual(db, part)?;
        } else if let Some(amount) = amount.filter(|amount| *amount >= Amount::ZERO) {
            view.budget.plan_part(db, id, amount)?;
        }
        // Siblings of a subcategory, or the subcategories of a category.
        let others = parts.iter().filter(|other| match parent {
            Some(parent) if other.id != Some(id) => {
                other.parent == Some(parent) || is_usual && other.category == Some(parent)
            }
            Some(_) => is_usual,
            // The field of the category itself has what was typed, but not its average.
            None => other.parent == Some(category) || is_usual && other.id == Some(id),
        });
        let others: Vec<Id> = others.filter_map(|other| other.id).collect();
        let Some(view) = open(db, request, &current.family)? else {
            return Ok(None);
        };
        Ok(Some(Saved { view, others }))
    })?;
    match saved {
        None => missing(request, current),
        Some(saved) if request.wants_stream() => Ok(ui::stream(&saved.render()?)),
        Some(saved) => redirect(&saved.view.budget.categories_path()),
    }
}

pub fn category(request: &mut Request, current: &Current) -> Result<Response> {
    let key = request.text("id");
    let family = &current.family;
    let drawer = request.app.db.write(|db| {
        let Some(view) = open(db, request, family)? else {
            return Ok(None);
        };
        let budget = &view.budget;
        let Some(part) = budget.parts.iter().find(|part| part.key() == key) else {
            return Ok(None);
        };
        let latest = part.latest(db, family, budget)?.into_iter();
        let latest = latest.map(|(date, name, amount)| Latest {
            date: date.strftime("%b %d").to_string(),
            name,
            amount,
        });
        let latest = latest.collect();
        let mut all = Serializer::new(String::new());
        all.append_pair("q[categories][]", &part.name)
            .append_pair("q[start_date]", &budget.start.to_string())
            .append_pair("q[end_date]", &budget.end.to_string());
        let all = format!("/transactions?{}", all.finish());
        Ok(Some(Drawer {
            view,
            key: key.to_string(),
            latest,
            all,
        }))
    })?;
    match drawer {
        Some(drawer) => show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &drawer),
        None => missing(request, current),
    }
}

struct Cell {
    text: String,
    /// Of the bar, in percent of the largest amount.
    width: String,
}

struct Line {
    name: String,
    cells: Vec<Cell>,
    average: String,
    change: String,
    class: &'static str,
}

#[derive(Template)]
#[template(path = "budgets/compare.html")]
struct Compare<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
    back: String,
    months: Vec<String>,
    lines: Vec<Line>,
    total: Line,
    currency: String,
    missing: crate::model::exchange_rate::Missing,
}

/// Whole units, with a point between thousands.
fn thousands(amount: Amount, currency: &Currency) -> String {
    let digits = amount.round_to_whole().for_field(currency);
    let digits = digits.split('.').next().unwrap_or_default();
    let mut text = String::new();
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            text.push('.');
        }
        text.push(digit);
    }
    text
}

pub fn compare(request: &mut Request, current: &Current) -> Result<Response> {
    let count = match request.param("months") {
        Some(text) => text.parse::<i64>().unwrap_or(0).clamp(2, 12),
        None => 6,
    };
    let count = u8::try_from(count).unwrap_or(6);
    let family = &current.family;
    let currency = Currency::new(&family.currency, &family.locale);
    let page = request.app.db.read(|db| {
        let found = Comparison::load(db, family, count)?;
        let dash = |amount: Amount| match amount.is_zero() {
            true => "–".to_owned(),
            false => thousands(amount, &currency),
        };
        let line = |row: &crate::model::comparison::Row, is_total: bool| {
            let cells = row.amounts.iter().map(|&amount| Cell {
                text: match is_total {
                    true => thousands(amount, &currency),
                    false => dash(amount),
                },
                width: format!("{:.1}", percent(amount, found.largest)),
            });
            let (change, class) = row.change();
            Line {
                name: row.name.clone(),
                cells: cells.collect(),
                average: dash(row.average),
                change,
                class,
            }
        };
        let months = found.months.iter();
        Ok(Compare {
            page: request.page(Some(current)),
            layout: Layout::load(db, request, current, &["Home", "Budgets", "Compare"])?,
            back: format!("{LIST}/{}", month_name(family.today())),
            months: months
                .map(|month| month.strftime("%b %Y").to_string())
                .collect(),
            lines: found.rows.iter().map(|row| line(row, false)).collect(),
            total: line(&found.total, true),
            currency: family.currency.clone(),
            missing: found.missing,
        })
    })?;
    ui::show(&page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_amounts_with_points() {
        let currency = Currency::new("USD", "en");
        let text = |amount| thousands(Amount::plain(amount).unwrap(), &currency);
        assert_eq!(text("0"), "0");
        assert_eq!(text("999.4"), "999");
        assert_eq!(text("1234567.5"), "1.234.568");
    }
}
