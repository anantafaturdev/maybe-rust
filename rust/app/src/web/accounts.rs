//! The list of accounts, and the page of each one.

use std::borrow::Borrow;

use askama::Template;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use jiff::civil::Date;
use rusqlite::Connection;

use super::access::missing;
use super::layout::Layout;
use super::plaid::{self, State};
use super::request::{Current, Request, redirect};
use super::ui::{self, Page, Pages};
use crate::error::Result;
use crate::id::Id;
use crate::model::account::{Account, KINDS, Kind as AccountKind, Status};
use crate::model::activity::{self, Day};
use crate::model::details::{Address, Details};
use crate::model::entry::{self, Entry, Kind};
use crate::model::period::Period;
use crate::model::plaid::{self as bank, Item};
use crate::model::series::{Part, Series, Trend};
use crate::model::{exchange_rate, options, sync, valuation};
use crate::money::{Amount, Currency, Rate};

const LIST: &str = "/accounts";

#[derive(Template)]
#[template(path = "accounts/index.html")]
struct Index<'a> {
    page: Page<'a>,
    banks: Vec<Bank>,
    manual: Vec<Group>,
}

/// The accounts of one kind, with their balances.
struct Bank {
    id: Id,
    name: String,
    state: plaid::State,
    is_leaving: bool,
    groups: Vec<Group>,
}

struct Group {
    kind: &'static AccountKind,
    accounts: Vec<(Account, String)>,
    /// One for each currency.
    totals: String,
}

/// What a chart can show of an investment account.
const PARTS: [(&str, &str, Part); 3] = [
    ("balance", "Total value", Part::Balance),
    ("holdings_balance", "Holdings", Part::Holdings),
    ("cash_balance", "Cash", Part::Cash),
];

#[derive(Template)]
#[template(path = "accounts/show.html")]
struct Show<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
    account: &'a Account,
    currency: &'a Currency,
    address: String,
    series: Series,
    part: Part,
    period: Period,
    /// The balance in the currency of the household, if that is another one.
    converted: String,
    tab: &'static str,
    feed: Feed<'a>,
    cards: Vec<Card>,
}

/// Something that is known about the account.
struct Card {
    title: &'static str,
    text: String,
    color: &'static str,
}

#[derive(Template)]
#[template(path = "accounts/feed.html")]
struct Feed<'a> {
    account: &'a Account,
    currency: &'a Currency,
    locale: &'a str,
    search: &'a str,
    pages: Pages,
    days: Vec<Day>,
}

#[derive(Template)]
#[template(path = "entries/row.html")]
struct Row<'a> {
    entry: &'a Entry,
    account: &'a Account,
    locale: &'a str,
}

pub fn index(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let page = request.app.db.read(|db| {
        let mut accounts = Account::all_in(db, family.id)?;
        let mut banks = Vec::new();
        for item in Item::all_in(db, family.id)? {
            let ids = bank::account_ids(db, item.id)?;
            let (own, others) = accounts
                .into_iter()
                .partition(|account| ids.contains(&account.id));
            accounts = others;
            banks.push(Bank {
                id: item.id,
                state: plaid::state(db, &item)?,
                is_leaving: item.is_leaving,
                name: item.name,
                groups: groups(own, &family.locale),
            });
        }
        Ok(Index {
            page: request.page(Some(current)),
            banks,
            manual: groups(accounts, &family.locale),
        })
    })?;
    ui::show(&page)
}

fn groups(mut accounts: Vec<Account>, locale: &str) -> Vec<Group> {
    accounts.retain(|account| account.status != Status::Deleting);
    let mut groups = Vec::new();
    for kind in &KINDS {
        let (own, others): (Vec<_>, Vec<_>) = accounts
            .into_iter()
            .partition(|account| account.kind == kind);
        accounts = others;
        let mut totals: Vec<(Currency, Amount)> = Vec::new();
        for account in &own {
            match totals
                .iter_mut()
                .find(|(currency, _)| currency.code == account.currency)
            {
                Some((_, sum)) => *sum = *sum + account.balance,
                None => totals.push((Currency::new(&account.currency, locale), account.balance)),
            }
        }
        if own.is_empty() {
            continue;
        }
        let totals: Vec<_> = totals
            .iter()
            .map(|(currency, sum)| sum.format(currency))
            .collect();
        let balance = |account: Account| {
            let text = account
                .balance
                .format(&Currency::new(&account.currency, locale));
            (account, text)
        };
        groups.push(Group {
            kind,
            totals: totals.join(" | "),
            accounts: own.into_iter().map(balance).collect(),
        });
    }
    groups
}

/// The account in the address.
fn find(db: &Connection, request: &Request, current: &Current) -> Result<Option<Account>> {
    match request.text("id").parse::<Id>() {
        Ok(id) => Account::find(db, current.family.id, id),
        Err(()) => Ok(None),
    }
}

impl Show<'_> {
    fn chart_title(&self) -> &'static str {
        match (self.account.kind.name, self.part) {
            (_, Part::Holdings) => "Holdings value",
            (_, Part::Cash) => "Cash value",
            ("Investment" | "Crypto" | "Etf", _) => "Total account value",
            ("Property" | "Vehicle", _) => "Estimated value",
            ("CreditCard" | "OtherLiability", _) => "Debt balance",
            ("Loan", _) => "Remaining principal balance",
            _ => "Balance",
        }
    }

    fn shown_balance(&self) -> String {
        let account = self.account;
        let amount = match self.part {
            Part::Balance => account.balance,
            Part::Holdings => account.balance - account.cash,
            Part::Cash => account.cash,
        };
        amount.format(self.currency)
    }

    fn tabs(&self) -> &'static [(&'static str, &'static str)] {
        tabs(self.account.kind)
    }
}

fn tabs(kind: &AccountKind) -> &'static [(&'static str, &'static str)] {
    match kind.name {
        "Investment" => &[("activity", "Activity"), ("holdings", "Holdings")],
        "Property" | "Vehicle" | "Loan" | "CreditCard" => {
            &[("activity", "Activity"), ("overview", "Overview")]
        }
        _ => &[("activity", "Activity")],
    }
}

impl Feed<'_> {
    fn load<'a>(
        db: &Connection,
        request: &'a Request,
        current: &'a Current,
        account: &'a Account,
        currency: &'a Currency,
    ) -> Result<Feed<'a>> {
        let search = request.text("q[search]").trim();
        let mut address = format!("/accounts/{}?tab=activity", account.id);
        if !search.is_empty() {
            address.push_str("&q%5Bsearch%5D=");
            address.extend(form_urlencoded::byte_serialize(search.as_bytes()));
        }
        let mut pages = Pages::new(request.text("page"), request.text("per_page"), address);
        let mut found = entry::search(db, account.id, search, pages.skipped(), pages.limit)?;
        if !pages.end_at(found.total) {
            found = entry::search(db, account.id, search, pages.skipped(), pages.limit)?;
        }
        Ok(Feed {
            account,
            currency,
            locale: &current.family.locale,
            search,
            pages,
            days: activity::days(db, account, found.entries)?,
        })
    }

    fn balance(&self, day: &Day) -> String {
        let balance = day
            .balance
            .as_ref()
            .map_or(Amount::ZERO, |balance| balance.end);
        balance.format(self.currency)
    }

    fn row<'a>(&'a self, entry: &'a Entry) -> Row<'a> {
        Row {
            entry,
            account: self.account,
            locale: self.locale,
        }
    }
}

impl Row<'_> {
    fn transaction(&self) -> Option<super::transactions::Row<'_>> {
        super::transactions::Row::new(self.entry, self.account, self.locale, false)
    }

    fn money(&self, amount: impl Borrow<Amount>) -> String {
        amount
            .borrow()
            .format(&Currency::new(&self.entry.currency, self.locale))
    }
}

pub fn show(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let found = request.app.db.read(|db| {
        let Some(account) = find(db, request, current)? else {
            return Ok(None);
        };
        let currency = Currency::new(&account.currency, &family.locale);
        let feed = Feed::load(db, request, current, &account, &currency)?;
        if request.frame() == Some(&format!("entries_account_{}", account.id)) {
            return ui::show(&feed).map(Some);
        }
        let today = family.today();
        let period = request
            .param("period")
            .unwrap_or(&current.user.default_period);
        let period = Period::new(period, today);
        let view = request.text("chart_view");
        let known = PARTS
            .iter()
            .find(|(key, ..)| *key == view && account.kind.has_trades());
        let part = known.map_or(Part::Balance, |(.., part)| *part);
        let is_debt = account.kind.is_liability;
        let one = std::slice::from_ref(&account);
        let rate = if account.currency == family.currency {
            None
        } else {
            exchange_rate::on(db, &account.currency, &family.currency, today)?
        };
        let converted = match rate {
            Some(rate) => {
                let currency = Currency::new(&family.currency, &family.locale);
                account.balance.times(rate)?.format(&currency)
            }
            None => String::new(),
        };
        let tabs = tabs(account.kind).iter().map(|(key, _)| *key);
        let mut tabs = tabs.filter(|key| *key == request.text("tab"));
        let page = Show {
            page: request.page(Some(current)),
            layout: Layout::load(db, request, current, &["Home", "Accounts"])?,
            address: match account.kind.name {
                "Property" => Address::load(db, account.detail)?.text(),
                _ => String::new(),
            },
            series: Series::load_part(db, one, currency.clone(), &period, is_debt, part)?,
            part,
            period,
            converted,
            tab: tabs.next().unwrap_or("activity"),
            cards: cards(db, &account, &currency)?,
            feed,
            account: &account,
            currency: &currency,
        };
        ui::show(&page).map(Some)
    })?;
    match found {
        Some(page) => Ok(page),
        None => missing(request, current),
    }
}

fn cards(db: &Connection, account: &Account, currency: &Currency) -> Result<Vec<Card>> {
    let card = |title, text: String| Card {
        title,
        text: if text.is_empty() {
            "Unknown".into()
        } else {
            text
        },
        color: "",
    };
    let details = Details::load(db, account.kind, account.detail)?;
    let money = |amount: Amount| amount.format(currency);
    let known_money = |column| details.amount(column).map(money).unwrap_or_default();
    let percent = |column, decimals: u32| {
        let number = details.amount(column).map(|n| n.to_f64());
        number.map_or(String::new(), |n| format!("{n:.*}%", decimals as usize))
    };
    let with_unit = |value, unit| match details.get(value) {
        "" => String::new(),
        value => format!("{value} {}", details.get(unit)),
    };
    let now = money(account.balance);
    Ok(match account.kind.name {
        "Property" | "Vehicle" => {
            let first = valuation::first(db, account)?;
            let trend = Trend::new(first, account.balance, currency);
            let trend = Card {
                title: "Trend",
                text: format!("{} ({})", trend.value(), trend.percent_text()),
                color: trend.color(),
            };
            if account.kind.name == "Property" {
                vec![
                    card("Market Value", now),
                    card("Purchase Price", money(first)),
                    trend,
                    card("Year Built", details.get("year_built").into()),
                    card("Living Area", with_unit("area_value", "area_unit")),
                ]
            } else {
                let model = format!("{} {}", details.get("make"), details.get("model"));
                vec![
                    card("Make & Model", model.trim().into()),
                    card("Year", details.get("year").into()),
                    card("Mileage", with_unit("mileage_value", "mileage_unit")),
                    card("Purchase Price", money(first)),
                    card("Current Price", now),
                    trend,
                ]
            }
        }
        "Loan" => {
            let first = match details.amount("initial_balance") {
                Some(borrowed) => borrowed,
                None => valuation::first(db, account)?,
            };
            let months = details.get("term_months").parse::<u32>().ok();
            let rate = details.amount("interest_rate").map(Amount::to_f64);
            let payment = match (details.get("rate_type"), months, rate) {
                ("fixed", Some(months), Some(rate)) => {
                    monthly_payment(first, months, rate)?.format(currency)
                }
                ("" | "fixed", ..) => String::new(),
                _ => "N/A".into(),
            };
            let plural =
                |count: u32, unit| format!("{count} {unit}{}", if count == 1 { "" } else { "s" });
            let term = match months {
                None => String::new(),
                Some(months @ ..12) => plural(months, "month"),
                Some(months) => plural(months / 12, "year"),
            };
            let kind = match details.get("rate_type") {
                "fixed" => "Fixed",
                "variable" => "Variable",
                "adjustable" => "Adjustable",
                _ => "",
            };
            vec![
                card("Original Principal", money(first)),
                card("Remaining Principal", now),
                card("Interest Rate", percent("interest_rate", 3)),
                card("Monthly Payment", payment),
                card("Term", term),
                card("Type", kind.into()),
            ]
        }
        "CreditCard" => {
            let or_zero = |column| money(details.amount(column).unwrap_or(Amount::ZERO));
            let expires = details.get("expiration_date").parse::<Date>().ok();
            vec![
                card("Amount Owed", now),
                card("Available Credit", known_money("available_credit")),
                card("Minimum Payment", or_zero("minimum_payment")),
                card("APR", percent("apr", 2)),
                card(
                    "Expiration Date",
                    expires.map(ui::long_date).unwrap_or_default(),
                ),
                card("Annual Fee", or_zero("annual_fee")),
            ]
        }
        _ => Vec::new(),
    })
}

/// What has to be paid every month to pay back a loan with a fixed rate in time. A whole number, like in Rails.
fn monthly_payment(borrowed: Amount, months: u32, percent: f64) -> Result<Amount> {
    let Ok(count) = i32::try_from(months) else {
        return Ok(Amount::ZERO);
    };
    if months == 0 {
        return Ok(Amount::ZERO);
    }
    let rate = percent / 100.0 / 12.0;
    let part = if rate == 0.0 {
        1.0 / f64::from(months)
    } else {
        let growth = (1.0 + rate).powi(count);
        if growth.is_finite() {
            rate * growth / (growth - 1.0)
        } else {
            rate
        }
    };
    let part = Rate::parse(&format!("{part:.18}")).ok_or("no monthly payment")?;
    Ok(borrowed.times(part)?.round_to_whole())
}

pub fn sync(request: &mut Request, current: &Current) -> Result<Response> {
    let account = request.app.db.read(|db| find(db, request, current))?;
    match account {
        None => missing(request, current),
        Some(account) => {
            let family = current.family.id;
            // A linked account is brought up to date by asking its bank.
            match request.app.db.read(|db| bank::item_of(db, account.id))? {
                Some(item) => request.app.plaid_sync_later(family, item)?,
                None => request.app.sync_account_later(family, account.id)?,
            }
            redirect(&request.page_behind_or(&format!("{LIST}/{}", account.id)))
        }
    }
}

/// The page loads again by itself when the worker is done.
pub fn sync_all(request: &mut Request, current: &Current) -> Result<Response> {
    request.app.sync_family_later(current.family.id)?;
    request.notice("Syncing accounts");
    redirect(LIST)
}

pub fn toggle(request: &mut Request, current: &Current) -> Result<Response> {
    let is_found = request.app.db.write(|db| {
        let Some(account) = find(db, request, current)? else {
            return Ok(false);
        };
        match account.status {
            Status::Active => account.set_status(db, "disabled")?,
            Status::Disabled => {
                account.set_status(db, "active")?;
                sync::update_and_match(db, account.id, &current.family)?;
            }
            Status::Draft | Status::Deleting => {}
        }
        Ok(true)
    })?;
    if is_found {
        redirect(LIST)
    } else {
        missing(request, current)
    }
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    let account = request.app.db.write(|db| {
        let account = find(db, request, current)?;
        if let Some(account) = account.as_ref().filter(|account| !account.is_linked) {
            account.delete(db)?;
        }
        Ok(account)
    })?;
    match account {
        None => missing(request, current),
        Some(account) if account.is_linked => {
            request.alert("Cannot delete a linked account");
            redirect(&format!("{LIST}/{}", account.id))
        }
        Some(_) => {
            request.notice("Account deleted");
            redirect(LIST)
        }
    }
}

/// How amounts of a currency are typed. For money_field_controller.js, which asks for `/currencies/USD.json`.
pub fn currency(request: &mut Request, current: &Current) -> Result<Response> {
    let code = request.text("code").trim_end_matches(".json");
    let Some((code, name)) = options::CURRENCIES.iter().find(|(known, _)| *known == code) else {
        return missing(request, current);
    };
    let currency = Currency::new(code, &current.family.locale);
    let step: f64 = currency.step().parse().unwrap_or(0.01);
    let json = serde_json::json!({
        "iso_code": code,
        "name": name,
        "symbol": currency.symbol,
        "step": step,
        "default_precision": currency.precision(),
    });
    Ok(([(CONTENT_TYPE, "application/json")], json.to_string()).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monthly_payments() {
        let payment = |borrowed, months, percent| {
            let payment = monthly_payment(Amount::plain(borrowed).unwrap(), months, percent);
            payment.unwrap().to_string()
        };
        // The usual formula, as in every mortgage calculator.
        assert_eq!(payment("500000", 360, 3.5), "2245.0");
        assert_eq!(payment("1200", 12, 0.0), "100.0");
        assert_eq!(payment("0", 360, 3.5), "0.0");
        assert_eq!(payment("1000", 0, 3.5), "0.0");
        assert_eq!(payment("1000", u32::MAX, 12.0), "0.0");
        assert_eq!(payment("1000", 1_000_000_000, 12.0), "10.0");
    }
}
