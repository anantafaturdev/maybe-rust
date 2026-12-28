//! The home page, and the small charts in the list of accounts, which the browser asks for when they are visible.

use askama::Template;
use axum::response::Response;
use jiff::civil::Date;
use rusqlite::Connection;
use serde_json::Value;
use std::fmt::Write;

use super::access::missing;
use super::layout::Layout;
use super::request::{Current, Request};
use super::transactions::{self, Row};
use super::ui::{Page, show};
use crate::error::Result;
use crate::id::Id;
use crate::model::account::{Account, Kind};
use crate::model::budget::{self, Plan};
use crate::model::cashflow::{Cashflow, Total};
use crate::model::exchange_rate::Missing;
use crate::model::family::Family;
use crate::model::period::{self, Period};
use crate::model::series::{Escaped, Series};
use crate::model::transaction::{self, CATEGORIES, Filter, UNCATEGORIZED};
use crate::money::{Amount, Currency};

const CASHFLOW: &str = "cashflow_sankey_section";
/// Rows in a list on the home page.
const LATEST: usize = 5;

#[derive(Template)]
#[template(path = "dashboard/home.html")]
struct Home<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
    /// Also counts accounts that are not in use.
    has_accounts: bool,
    net_worth: Series,
    period: Period,
    today: Date,
    spending: Spending,
    budget: Option<MonthBudget>,
    new_budget_path: String,
    /// The newest transactions without a category, and how many there are.
    uncategorized: Vec<Row<'a>>,
    uncategorized_count: usize,
    uncategorized_path: String,
    recent: Vec<Row<'a>>,
    cashflow: Sankey,
}

/// What was spent from the 1st until today, and until the same day of last month.
struct Spending {
    now: Amount,
    before: Amount,
    /// That day of last month.
    until: Date,
    currency: Currency,
    missing: Missing,
}

/// What is left of the budget of this month.
struct MonthBudget {
    plan: Plan,
    path: String,
    days_left: String,
}

/// Only the part that changes with its own period.
#[derive(Template)]
#[template(path = "dashboard/cashflow.html")]
struct CashflowSection {
    cashflow: Sankey,
}

struct Sankey {
    period: Period,
    is_empty: bool,
    /// How the chart writes amounts, as JSON.
    format: String,
    /// The currency of the household.
    currency: String,
    missing: Missing,
    data: Value,
    /// The same for phones, which have no space for the chart.
    sides: Vec<Side>,
    /// What is left of the income, or what is missing.
    left: Amount,
    left_text: String,
}

/// Where money went, or where it came from. The largest category is the first.
struct Side {
    title: &'static str,
    total: String,
    bars: Vec<Bar>,
}

struct Bar {
    name: String,
    color: String,
    path: String,
    amount: String,
    /// Of the whole side, such as "12%".
    share: String,
    /// In percent of the largest one.
    width: f64,
}

/// How many categories of a side are open at first.
const SHOWN_BARS: usize = 6;

#[derive(Template)]
#[template(path = "dashboard/sparkline.html")]
struct Sparkline {
    frame: String,
    chart: String,
    height: &'static str,
    series: Series,
}

pub fn home(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let today = family.today();
    let cashflow_period = Period::new(request.text("cashflow_period"), today);
    let cashflow = |db: &_| {
        let cashflow = Cashflow::load(db, family, &cashflow_period)?;
        let (left, currency) = (cashflow.left(), &cashflow.currency);
        Ok(Sankey {
            sides: [
                ("Spent on", &cashflow.expense),
                ("Income", &cashflow.income),
            ]
            .into_iter()
            .filter(|(_, totals)| !totals.is_empty())
            .map(|(title, totals)| Side::new(title, totals, currency))
            .collect(),
            left,
            left_text: left.abs().shown(currency),
            period: cashflow_period,
            is_empty: cashflow.is_empty(),
            data: cashflow.sankey(),
            format: cashflow.currency.for_scripts(),
            currency: cashflow.currency.code,
            missing: cashflow.missing,
        })
    };
    if request.frame() == Some(CASHFLOW) {
        let cashflow = request.app.db.read(cashflow)?;
        return show(&CashflowSection { cashflow });
    }

    let key = request
        .param("period")
        .unwrap_or(&current.user.default_period);
    let period = Period::new(key, today);
    request.app.db.read(|db| {
        let accounts = Account::visible_in(db, family.id)?;
        let currency = Currency::new(&family.currency, &family.locale);
        let list = |filter: &Filter, limit| transaction::list(db, family.id, filter, 0, limit);
        let uncategorized = Filter::of(vec![(CATEGORIES, UNCATEGORIZED.to_owned())]);
        let uncategorized_entries = list(&uncategorized, LATEST)?;
        // Both halves of a transfer are one row.
        let recent_entries = list(&Filter::default(), LATEST * 2)?;
        let mut recent = transactions::rows(&recent_entries, &accounts, &family.locale);
        recent.truncate(LATEST);
        let budget_path = format!("/budgets/{}", budget::month_name(today));
        show(&Home {
            page: request.page(Some(current)),
            layout: Layout::load(db, request, current, &["Home", "Dashboard"])?,
            has_accounts: Account::any(db, family.id)?,
            net_worth: Series::load(db, &accounts, currency, &period, false)?,
            period,
            today,
            spending: Spending::load(db, family, today)?,
            new_budget_path: format!("{budget_path}/edit"),
            budget: MonthBudget::load(db, family, today, budget_path)?,
            uncategorized: transactions::rows(&uncategorized_entries, &accounts, &family.locale),
            uncategorized_count: transaction::count(db, family.id, &uncategorized)?,
            uncategorized_path: uncategorized.path(),
            recent,
            cashflow: cashflow(db)?,
        })
    })
}

impl Side {
    fn new(title: &'static str, totals: &[Total], currency: &Currency) -> Self {
        let mut totals: Vec<&Total> = totals.iter().collect();
        totals.sort_by_key(|total| std::cmp::Reverse(total.amount));
        let sum: Amount = totals.iter().map(|total| total.amount).sum();
        let largest = totals.first().map_or(Amount::ZERO, |total| total.amount);
        let percent = |part: Amount, whole: Amount| part.to_f64() / whole.to_f64() * 100.0;
        Self {
            title,
            total: sum.shown(currency),
            bars: totals
                .into_iter()
                .map(|total| Bar {
                    name: total.name.clone(),
                    color: total.color.clone(),
                    path: total.path.clone(),
                    amount: total.amount.shown(currency),
                    share: match percent(total.amount, sum) {
                        share if share < 1.0 => "<1%".to_owned(),
                        share => format!("{share:.0}%"),
                    },
                    width: percent(total.amount, largest).max(1.0),
                })
                .collect(),
        }
    }
}

impl Spending {
    fn load(db: &Connection, family: &Family, today: Date) -> Result<Self> {
        let [this, last] = Period::months_to_date(today);
        let now = Cashflow::load(db, family, &this)?;
        let before = Cashflow::load(db, family, &last)?;
        Ok(Self {
            now: now.spent(),
            before: before.spent(),
            until: last.end,
            missing: now.missing.with(&before.missing),
            currency: now.currency,
        })
    }

    fn amount(&self) -> String {
        self.now.shown(&self.currency)
    }

    fn difference(&self) -> String {
        (self.now - self.before).abs().shown(&self.currency)
    }

    /// Such as "Nov 28".
    fn day(&self) -> String {
        self.until.strftime("%b %-d").to_string()
    }
}

impl MonthBudget {
    fn load(db: &Connection, family: &Family, today: Date, path: String) -> Result<Option<Self>> {
        let Some(plan) = Plan::load(db, family, today)? else {
            return Ok(None);
        };
        let days_left = match today.last_of_month().day() - today.day() {
            0 => "Last day of the month".to_owned(),
            1 => "1 day left".to_owned(),
            days => format!("{days} days left"),
        };
        Ok(Some(Self {
            plan,
            path,
            days_left,
        }))
    }

    fn is_over(&self) -> bool {
        self.plan.left() < Amount::ZERO
    }

    /// Or how much more than planned was spent.
    fn left(&self) -> String {
        self.plan.left().abs().shown(&self.plan.currency)
    }

    fn planned(&self) -> String {
        self.plan.planned.shown(&self.plan.currency)
    }

    /// The width of the bar. It is full if too much was spent, also of nothing.
    fn percent(&self) -> f64 {
        if self.is_over() {
            return 100.0;
        }
        budget::percent(self.plan.spent, self.plan.planned)
    }
}

pub fn kind_sparkline(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(kind) = Kind::by_key(request.text("kind")) else {
        return missing(request, current);
    };
    let family = &current.family;
    let period = Period::new(period::DEFAULT, family.today());
    let currency = Currency::new(&family.currency, &family.locale);
    let series = request.app.db.read(|db| {
        let mut accounts = Account::visible_in(db, family.id)?;
        accounts.retain(|account| account.kind == kind);
        Series::load(db, &accounts, currency, &period, kind.is_liability)
    })?;
    show(&Sparkline {
        frame: format!("{}_sparkline", kind.key),
        chart: format!("sparkline_chart_{}", kind.key),
        height: "h-3",
        series,
    })
}

pub fn account_sparkline(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let period = Period::new(period::DEFAULT, family.today());
    let series = request.app.db.read(|db| {
        let id = request.text("id").parse::<Id>().ok();
        let account = match id {
            Some(id) => Account::find(db, family.id, id)?,
            None => None,
        };
        let Some(account) = account else {
            return Ok(None);
        };
        let currency = Currency::new(&account.currency, &family.locale);
        let is_liability = account.kind.is_liability;
        let id = account.id;
        let series = Series::load(db, &[account], currency, &period, is_liability)?;
        Ok(Some((id, series)))
    })?;
    let Some((id, series)) = series else {
        return missing(request, current);
    };
    show(&Sparkline {
        frame: format!("sparkline_account_{id}"),
        chart: format!("sparkline_chart_account_{id}"),
        height: "h-5",
        series,
    })
}

impl Sankey {
    /// For an attribute in single quotes.
    fn json(&self) -> Result<String, std::fmt::Error> {
        let mut text = String::new();
        write!(Escaped(&mut text), "{}", self.data)?;
        Ok(text)
    }
}
