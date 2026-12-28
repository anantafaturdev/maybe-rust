//! The list of accounts, and the page of each one.

use std::borrow::Borrow;

use askama::Template;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use jiff::civil::Date;
use rusqlite::Connection;

use super::access::missing;
use super::layout::Layout;
use super::request::{Current, Request, redirect};
use super::ui::{self, Page, Pages};
use super::{pluang, wallets};
use crate::error::Result;
use crate::id::Id;
use crate::model::account::{Account, KINDS, Kind as AccountKind, Status};
use crate::model::activity::{self, Day};
use crate::model::attachment;
use crate::model::details::Details;
use crate::model::entry::{self, Entry, Kind};
use crate::model::period::Period;
use crate::model::series::{Part, Series};
use crate::model::{bitcoin, exchange_rate, options, pluang as holdings, sync};
use crate::money::{Amount, Currency};

const LIST: &str = "/accounts";
/// Entries on a page of an account, until somebody chooses another number.
const PAGE_SIZE: &str = "30";

#[derive(Template)]
#[template(path = "accounts/index.html")]
struct Index<'a> {
    page: Page<'a>,
    manual: Vec<Group>,
}

/// The accounts of one kind, with their balances.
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

/// The chart of what the coins of an account gained, compared with what they cost.
const PROFIT: (&str, &str) = ("profit", "Profit or loss");

#[derive(Template)]
#[template(path = "accounts/show.html")]
struct Show<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
    account: &'a Account,
    currency: &'a Currency,
    series: Series,
    part: Part,
    /// What the chart can show, if there is a choice, and what it shows.
    views: Vec<(&'static str, &'static str)>,
    view: &'static str,
    period: Period,
    /// The balance in the currency of the household, if that is another one.
    converted: String,
    tab: &'static str,
    feed: Feed<'a>,
    cards: Vec<Card>,
    wallets: Option<wallets::Panel>,
    pluang: Option<pluang::Panel>,
}

/// Something that is known about the account.
struct Card {
    title: &'static str,
    text: String,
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
    today: Date,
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
        let accounts = Account::all_in(db, family.id)?;
        Ok(Index {
            page: request.page(Some(current)),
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
            .map(|(currency, sum)| sum.shown(currency))
            .collect();
        let balance = |account: Account| {
            let text = account
                .balance
                .shown(&Currency::new(&account.currency, locale));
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
        if self.is_profit() {
            return PROFIT.1;
        }
        match (self.account.kind.name, self.part) {
            (_, Part::Holdings) => "Holdings value",
            (_, Part::Cash) => "Cash value",
            ("Investment" | "Crypto" | "Etf", _) => "Total account value",
            _ if self.account.kind.is_liability => "Debt balance",
            _ => "Balance",
        }
    }

    fn is_profit(&self) -> bool {
        self.view == PROFIT.0
    }

    fn is_view(&self, key: &str) -> bool {
        self.view == key
    }

    fn comparison(&self) -> &'static str {
        match self.is_profit() {
            true => "vs. what it cost",
            false => self.period.comparison,
        }
    }

    fn shown_balance(&self) -> String {
        if self.is_profit() {
            return self.series.trend().value();
        }
        let account = self.account;
        let amount = match self.part {
            Part::Balance => account.balance,
            Part::Holdings => account.balance - account.cash,
            Part::Cash => account.cash,
        };
        amount.shown(self.currency)
    }

    fn tabs(&self) -> &'static [(&'static str, &'static str)] {
        tabs(self.account)
    }
}

fn tabs(account: &Account) -> &'static [(&'static str, &'static str)] {
    match account.kind.name {
        _ if wallets::has_wallets(account) => &[("activity", "Activity"), ("wallets", "Wallets")],
        _ if pluang::has_pluang(account) => &[("activity", "Activity"), ("pluang", "Pluang")],
        "CreditCard" => &[("activity", "Activity"), ("overview", "Overview")],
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
        let size = request.param("per_page").unwrap_or(PAGE_SIZE);
        let size = if size.is_empty() { PAGE_SIZE } else { size };
        let mut pages = Pages::new(request.text("page"), size, address);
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
            today: current.family.today(),
        })
    }

    /// For phones, as in the list of all transactions.
    fn title(&self, day: &Day) -> String {
        ui::short_date(day.date, self.today)
    }

    fn balance(&self, day: &Day) -> String {
        let balance = day
            .balance
            .as_ref()
            .map_or(Amount::ZERO, |balance| balance.end);
        balance.shown(self.currency)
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
            .shown(&Currency::new(&self.entry.currency, self.locale))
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
        let wallets = match wallets::has_wallets(&account) {
            true => Some(wallets::Panel::load(
                db,
                &account,
                family,
                request.app.config.okx.is_some(),
            )?),
            false => None,
        };
        let pluang = match pluang::has_pluang(&account) {
            true => Some(pluang::Panel::load(
                db,
                &account,
                family,
                &request.app.config.pluang_url,
            )?),
            false => None,
        };
        let shares = pluang.as_ref().filter(|panel| panel.is_following);
        let shares = shares.and_then(|panel| panel.position.as_ref());
        // Before that, the balance is not that of the wallets.
        let followed = wallets.as_ref().filter(|wallets| wallets.is_active);
        let views = match followed {
            Some(_) => vec![("balance", "Total value"), PROFIT],
            None if shares.is_some() => vec![("balance", "Total value"), PROFIT],
            None if account.kind.has_trades() => {
                PARTS.iter().map(|(key, label, _)| (*key, *label)).collect()
            }
            None => Vec::new(),
        };
        let shown = views.iter().find(|(key, _)| *key == view);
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
                account.balance.times(rate)?.shown(&currency)
            }
            None => String::new(),
        };
        let series = match followed.filter(|_| view == PROFIT.0) {
            Some(wallets) => bitcoin::profits(
                db,
                &wallets.position,
                currency.clone(),
                &period,
                account.balance,
            )?,
            None => match shares.filter(|_| view == PROFIT.0) {
                Some(position) => holdings::profits(
                    db,
                    &holdings::symbol(db, &account)?,
                    position,
                    currency.clone(),
                    &period,
                    account.balance,
                )?,
                None => Series::load_part(db, one, currency.clone(), &period, is_debt, part)?,
            },
        };
        let tabs = tabs(&account).iter().map(|(key, _)| *key);
        let mut tabs = tabs.filter(|key| *key == request.text("tab"));
        let page = Show {
            page: request.page(Some(current)),
            layout: Layout::load(db, request, current, &["Home", "Accounts"])?,
            series,
            part,
            view: shown.map_or("balance", |(key, _)| *key),
            views,
            period,
            converted,
            tab: tabs.next().unwrap_or("activity"),
            cards: cards(db, &account, &currency)?,
            wallets,
            pluang,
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
    };
    let details = Details::load(db, account.kind, account.detail)?;
    let money = |amount: Amount| amount.shown(currency);
    let known_money = |column| details.amount(column).map(money).unwrap_or_default();
    let percent = |column, decimals: u32| {
        let number = details.amount(column).map(|n| n.to_f64());
        number.map_or(String::new(), |n| format!("{n:.*}%", decimals as usize))
    };
    let now = money(account.balance);
    Ok(match account.kind.name {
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

pub fn sync(request: &mut Request, current: &Current) -> Result<Response> {
    let account = request.app.db.read(|db| find(db, request, current))?;
    match account {
        None => missing(request, current),
        Some(account) => {
            let family = current.family.id;
            request.app.sync_account_later(family, account.id)?;
            if wallets::has_wallets(&account) {
                request.app.read_wallets_later(family, account.id)?;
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
    let mut files = Vec::new();
    let account = request.app.db.write(|db| {
        let account = find(db, request, current)?;
        if let Some(account) = account.as_ref().filter(|account| !account.is_linked) {
            files = attachment::detach(db, "Account", account.id, None)?;
            account.delete(db)?;
        }
        Ok(account)
    })?;
    request.app.storage.delete_all(&files);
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
