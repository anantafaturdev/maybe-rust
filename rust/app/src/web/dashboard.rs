//! The home page, and the small charts in the list of accounts, which the browser asks for when they are visible.

use super::{pluang, wallets};
use crate::model::{bitcoin, pluang as holdings};
use askama::Template;
use axum::response::Response;
use jiff::civil::Date;
use rusqlite::Connection;
use serde_json::Value;
use std::fmt::Write;

use super::access::missing;
use super::bills;
use super::categorize;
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
use crate::model::series::{Escaped, Series, Trend};
use crate::model::transaction::{self, Filter};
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
    /// The card about coins and funds, if the cost of any of them is known.
    investments: Option<Investments>,
    spending: Spending,
    budget: Option<MonthBudget>,
    new_budget_path: String,
    bills: String,
    /// The card for the transactions without a category, if there are any.
    categorize: Option<String>,
    recent: Vec<Row<'a>>,
    cashflow: Sankey,
}

/// What the coins and funds with a known cost are worth, compared with that.
struct Investments {
    currency: Currency,
    total: Invested,
    kinds: Vec<Invested>,
}

struct Invested {
    name: &'static str,
    /// The account, or the list of accounts if there are several.
    path: String,
    cost: Amount,
    value: Amount,
}

impl Investments {
    fn load(db: &Connection, accounts: &[Account], family: &Family) -> Result<Option<Self>> {
        let mut kinds = Vec::new();
        for (name, kind, tab) in [("Bitcoin", "Crypto", "wallets"), ("ETF", "Etf", "pluang")] {
            let (mut ids, mut spent, mut value) = (Vec::new(), Amount::ZERO, Amount::ZERO);
            for account in accounts.iter().filter(|account| account.kind.name == kind) {
                if let Some(cost) = cost(db, account, family)? {
                    ids.push(account.id);
                    spent = spent + cost;
                    value = value + account.balance;
                }
            }
            // Nothing is there, and nothing was paid for it.
            if spent.is_zero() && value.is_zero() {
                continue;
            }
            let path = match ids[..] {
                [id] => format!("/accounts/{id}?tab={tab}"),
                _ => "/accounts".to_owned(),
            };
            kinds.push(Invested {
                name,
                path,
                cost: spent,
                value,
            });
        }
        if kinds.is_empty() {
            return Ok(None);
        }
        let total = Invested {
            name: "Investments",
            path: "/accounts".to_owned(),
            cost: kinds.iter().map(|one| one.cost).sum(),
            value: kinds.iter().map(|one| one.value).sum(),
        };
        // Only accounts in rupiah have a cost.
        let currency = Currency::new(bitcoin::CURRENCY, &family.locale);
        Ok(Some(Self {
            currency,
            total,
            kinds,
        }))
    }

    fn gain<'a>(&'a self, one: &Invested) -> Trend<'a> {
        Trend::new(one.cost, one.value, &self.currency)
    }

    fn money(&self, amount: &Amount) -> String {
        amount.round_to_whole().shown(&self.currency)
    }
}

/// What an account that follows wallets or Pluang cost. Its balance is what it is worth.
fn cost(db: &Connection, account: &Account, family: &Family) -> Result<Option<Amount>> {
    if wallets::has_wallets(account) && bitcoin::is_active(db, account.id)? {
        return Ok(Some(bitcoin::position(db, account.id, family)?.cost));
    }
    if pluang::has_pluang(account) && holdings::is_following(db, account.id)? {
        let symbol = holdings::symbol(db, account)?;
        return Ok(holdings::position(db, family, &symbol)?.map(|position| position.cost));
    }
    Ok(None)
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
        // Both halves of a transfer are one row.
        let recent_entries = transaction::list(db, family.id, &Filter::default(), 0, LATEST * 2)?;
        let mut recent = transactions::rows(&recent_entries, &accounts, &family.locale);
        recent.truncate(LATEST);
        let budget_path = format!("/budgets/{}", budget::month_name(today));
        show(&Home {
            page: request.page(Some(current)),
            layout: Layout::load(db, request, current, &["Home", "Dashboard"])?,
            has_accounts: Account::any(db, family.id)?,
            net_worth: Series::load(db, &accounts, currency, &period, false)?,
            period,
            investments: Investments::load(db, &accounts, family)?,
            spending: Spending::load(db, family, today)?,
            new_budget_path: format!("{budget_path}/edit"),
            budget: MonthBudget::load(db, family, today, budget_path)?,
            bills: bills::card(db, family, today)?,
            categorize: categorize::card(db, current, 0, None)?,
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

/// The time that the little chart of an account or of a kind of account covers. Coins and funds are held for long.
fn sparkline_period(kind: &Kind, today: Date) -> Period {
    let key = match kind.name {
        "Crypto" => "last_365_days",
        "Etf" => "last_90_days",
        _ => period::DEFAULT,
    };
    Period::new(key, today)
}

/// What an account gained compared with what it cost, if that is known: for one that follows wallets or Pluang.
fn gains(
    db: &Connection,
    account: &Account,
    family: &Family,
    period: &Period,
) -> Result<Option<Series>> {
    let currency = Currency::new(&account.currency, &family.locale);
    if wallets::has_wallets(account) && bitcoin::is_active(db, account.id)? {
        let position = bitcoin::position(db, account.id, family)?;
        let series = bitcoin::profits(db, &position, currency, period, account.balance)?;
        return Ok(Some(series));
    }
    if pluang::has_pluang(account) && holdings::is_following(db, account.id)? {
        let symbol = holdings::symbol(db, account)?;
        if let Some(position) = holdings::position(db, family, &symbol)? {
            let balance = account.balance;
            let series = holdings::profits(db, &symbol, &position, currency, period, balance)?;
            return Ok(Some(series));
        }
    }
    Ok(None)
}

/// The gains of all accounts that have them, added up. All of those are in rupiah.
fn all_gains(
    db: &Connection,
    accounts: &[Account],
    family: &Family,
    period: &Period,
) -> Result<Option<Series>> {
    let mut sum: Option<Series> = None;
    for account in accounts {
        let Some(series) = gains(db, account, family, period)? else {
            continue;
        };
        match &mut sum {
            // All cover the same days.
            Some(sum) => {
                for (all, one) in sum.points.iter_mut().zip(series.points) {
                    all.start = all.start + one.start;
                    all.end = all.end + one.end;
                }
            }
            None => sum = Some(series),
        }
    }
    Ok(sum)
}

pub fn kind_sparkline(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(kind) = Kind::by_key(request.text("kind")) else {
        return missing(request, current);
    };
    let family = &current.family;
    let period = sparkline_period(kind, family.today());
    let currency = Currency::new(&family.currency, &family.locale);
    let series = request.app.db.read(|db| {
        let mut accounts = Account::visible_in(db, family.id)?;
        accounts.retain(|account| account.kind == kind);
        match all_gains(db, &accounts, family, &period)? {
            Some(series) => Ok(series),
            None => Series::load(db, &accounts, currency, &period, kind.is_liability),
        }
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
    let series = request.app.db.read(|db| {
        let id = request.text("id").parse::<Id>().ok();
        let account = match id {
            Some(id) => Account::find(db, family.id, id)?,
            None => None,
        };
        let Some(account) = account else {
            return Ok(None);
        };
        let period = sparkline_period(account.kind, family.today());
        let series = match gains(db, &account, family, &period)? {
            Some(series) => series,
            None => {
                let currency = Currency::new(&account.currency, &family.locale);
                let is_liability = account.kind.is_liability;
                let one = std::slice::from_ref(&account);
                Series::load(db, one, currency, &period, is_liability)?
            }
        };
        Ok(Some((account.id, series)))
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
