//! The home page, and the small charts in the list of accounts, which the browser asks for when they are visible.

use askama::Template;
use axum::response::Response;
use serde_json::Value;
use std::fmt::Write;

use super::access::missing;
use super::layout::Layout;
use super::request::{Current, Request};
use super::ui::{Page, show};
use crate::error::Result;
use crate::id::Id;
use crate::model::account::{Account, Kind};
use crate::model::cashflow::Cashflow;
use crate::model::exchange_rate::Missing;
use crate::model::period::{self, Period};
use crate::model::series::{Escaped, Series};
use crate::money::Currency;

const CASHFLOW: &str = "cashflow_sankey_section";

#[derive(Template)]
#[template(path = "dashboard/home.html")]
struct Home<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
    /// Also counts accounts that are not in use.
    has_accounts: bool,
    net_worth: Series,
    period: Period,
    cashflow: Sankey,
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
    symbol: String,
    /// The currency of the household.
    currency: String,
    missing: Missing,
    data: Value,
}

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
        Ok(Sankey {
            period: cashflow_period,
            is_empty: cashflow.is_empty(),
            data: cashflow.sankey(),
            symbol: cashflow.currency.symbol,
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
    let page = request.app.db.read(|db| {
        let accounts = Account::visible_in(db, family.id)?;
        let currency = Currency::new(&family.currency, &family.locale);
        Ok(Home {
            page: request.page(Some(current)),
            layout: Layout::load(db, request, current, &["Home", "Dashboard"])?,
            has_accounts: Account::any(db, family.id)?,
            net_worth: Series::load(db, &accounts, currency, &period, false)?,
            period,
            cashflow: cashflow(db)?,
        })
    })?;
    show(&page)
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
