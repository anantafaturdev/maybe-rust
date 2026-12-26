//! Investment accounts: buying and selling, moving money in and out, and the securities that are left.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use jiff::civil::Date;
use rusqlite::Connection;

use super::access::missing;
use super::layout::show_dialog;
use super::request::{Current, Request, redirect};
use super::ui;
use crate::error::Result;
use crate::id::Id;
use crate::model::account::Account;
use crate::model::entry::{Entry, Kind, value};
use crate::model::portfolio::{self, Position};
use crate::model::series::Trend;
use crate::model::trade::{self, Action, Shares, with_decimal};
use crate::model::{options, sync, transfer, valuation};
use crate::money::{Amount, Currency, Rate};

const BREADCRUMBS: &[&str] = &["Home", "Accounts"];
const TYPES: [(&str, &str); 5] = [
    ("buy", "Buy"),
    ("sell", "Sell"),
    ("deposit", "Deposit"),
    ("withdrawal", "Withdrawal"),
    ("interest", "Interest"),
];
/// No real ticker comes close to this.
const MAX_TICKER: usize = 30;

#[derive(Template)]
#[template(path = "trades/new.html")]
struct NewDialog<'a> {
    request: &'a Request,
    account: &'a Account,
    /// One of `TYPES`.
    kind: &'static str,
    currency: Currency,
    today: Date,
    /// Ids and names of the others, for a transfer.
    accounts: Vec<(String, String)>,
    problem: &'a str,
}

/// The part of the drawer that changes when the form is saved.
#[derive(Template)]
#[template(path = "trades/header.html")]
struct Header {
    entry: Entry,
    currency: Currency,
    /// What a share costs today, if somebody looked it up.
    market: Option<(Amount, Currency)>,
}

#[derive(Template)]
#[template(path = "trades/drawer.html")]
struct Drawer<'a> {
    header: Header,
    today: Date,
    problem: &'a str,
}

#[derive(Template)]
#[template(path = "holdings/list.html")]
struct List<'a> {
    account: &'a Account,
    currency: Currency,
    positions: Vec<Position>,
}

#[derive(Template)]
#[template(path = "holdings/drawer.html")]
struct HoldingDrawer {
    account: Account,
    position: Position,
    currency: Currency,
    locale: String,
    /// The price of today. Empty if nobody looked it up.
    market: String,
    trades: Vec<Entry>,
}

impl NewDialog<'_> {
    /// What was already entered.
    fn typed(&self, field: &str) -> &str {
        self.request.text(&format!("model[{field}]"))
    }

    fn date(&self) -> String {
        let typed = self.request.param("model[date]");
        typed.map_or_else(|| self.today.to_string(), str::to_owned)
    }

    fn has_shares(&self) -> bool {
        matches!(self.kind, "buy" | "sell")
    }

    fn has_other_account(&self) -> bool {
        matches!(self.kind, "deposit" | "withdrawal")
    }
}

impl Header {
    fn load(db: &Connection, current: &Current, entry: Entry) -> Result<Self> {
        let locale = &current.family.locale;
        let market = match entry.kind {
            Kind::Trade { security, .. } => {
                trade::price_today(db, security, current.family.today())?
            }
            _ => None,
        };
        Ok(Self {
            currency: Currency::new(&entry.currency, locale),
            market: market.map(|(price, code)| (price, Currency::new(&code, locale))),
            entry,
        })
    }

    fn is_sale(&self) -> bool {
        matches!(self.entry.kind, Kind::Trade { shares: ..0, .. })
    }

    fn nature(&self) -> &'static str {
        if self.is_sale() { "inflow" } else { "outflow" }
    }

    fn ticker(&self) -> &str {
        match &self.entry.kind {
            Kind::Trade { ticker, .. } => ticker,
            _ => "",
        }
    }

    fn price(&self) -> Amount {
        match self.entry.kind {
            Kind::Trade { price, .. } => price,
            _ => Amount::ZERO,
        }
    }

    /// With all decimals, because saving the form writes it back.
    fn price_value(&self) -> String {
        let text = self.price().to_string();
        text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
    }

    /// A bank decides about its trades.
    fn disabled(&self) -> &'static str {
        if self.entry.is_linked { "disabled" } else { "" }
    }

    /// Since the purchase.
    fn gain(&self, market: &Amount) -> Result<Trend<'_>> {
        let Kind::Trade { shares, price, .. } = self.entry.kind else {
            return Err("not a trade".into());
        };
        let now = value(shares, *market)?;
        Ok(Trend::new(value(shares, price)?, now, &self.currency))
    }
}

/// A trend from what the shares of a position cost to what they are worth.
fn trend<'a>(position: &Position, currency: &'a Currency) -> Result<Trend<'a>> {
    Ok(Trend::new(position.cost()?, position.value, currency))
}

impl List<'_> {
    fn rows(&self) -> Result<Vec<(&Position, Trend<'_>)>> {
        let row = |position| Ok((position, trend(position, &self.currency)?));
        self.positions.iter().map(row).collect()
    }

    fn cash_weight(&self) -> f64 {
        portfolio::weight(self.account.cash, self.account)
    }

    /// The part of a circle with a radius of 7 that stays empty.
    fn rest_of_circle(&self, percent: &f64) -> String {
        format!("{:.2}", 43.98 * (1.0 - percent.clamp(0.0, 100.0) / 100.0))
    }
}

impl HoldingDrawer {
    fn trend(&self) -> Result<Trend<'_>> {
        trend(&self.position, &self.currency)
    }

    fn describe(&self, entry: &Entry) -> String {
        let Kind::Trade { shares, price, .. } = &entry.kind else {
            return String::new();
        };
        let sign = if *shares < 0 { "-" } else { "" };
        let price = price.format(&Currency::new(&entry.currency, &self.locale));
        let count = with_decimal(entry.shares());
        format!(
            "{sign}{count} shares of {} at {price}",
            self.position.ticker
        )
    }
}

fn status(problem: &str) -> StatusCode {
    if problem.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    }
}

/// An account of the household.
fn account(db: &Connection, current: &Current, id: &str) -> Result<Option<Account>> {
    match id.parse::<Id>() {
        Ok(id) => Account::find(db, current.family.id, id),
        Err(()) => Ok(None),
    }
}

/// The trade in the address.
fn find(db: &Connection, request: &Request, current: &Current) -> Result<Option<Entry>> {
    let Ok(id) = request.text("id").parse::<Id>() else {
        return Ok(None);
    };
    let entry = Entry::find(db, current.family.id, id)?;
    Ok(entry.filter(|entry| matches!(entry.kind, Kind::Trade { .. })))
}

fn show_new(
    request: &Request,
    current: &Current,
    account: &Account,
    problem: &str,
) -> Result<Response> {
    let family = &current.family;
    let others = request
        .app
        .db
        .read(|db| Account::visible_in(db, family.id))?;
    let others = others.into_iter().filter(|other| other.id != account.id);
    let none = (String::new(), String::new());
    let wanted = request.param("model[type]").unwrap_or(request.text("type"));
    let known = TYPES.iter().find(|(key, _)| *key == wanted);
    let currency = request
        .param("model[currency]")
        .unwrap_or(&account.currency);
    let dialog = NewDialog {
        request,
        account,
        kind: known.map_or("buy", |(key, _)| key),
        currency: Currency::new(currency, &family.locale),
        today: family.today(),
        accounts: [none]
            .into_iter()
            .chain(others.map(|other| (other.id.to_string(), other.name)))
            .collect(),
        problem,
    };
    show_dialog(request, current, status(problem), BREADCRUMBS, &dialog)
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    let id = request.text("account_id");
    match request.app.db.read(|db| account(db, current, id))? {
        Some(account) => show_new(request, current, &account, ""),
        None => missing(request, current),
    }
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let field = |name: &str| request.text(&format!("model[{name}]")).trim();
    let id = request.text("account_id");
    let (own, other) = request.app.db.read(|db| {
        let other = account(db, current, field("transfer_account_id"))?;
        Ok((account(db, current, id)?, other))
    })?;
    let Some(own) = own else {
        return missing(request, current);
    };
    let (date, action) = match typed(request, current, &own, other.as_ref()) {
        Ok(typed) => typed,
        Err(problem) => return show_new(request, current, &own, problem),
    };
    let currency = field("currency");
    request.app.db.write(|db| {
        trade::create(db, &own, date, currency, &action)?;
        sync::update(db, own.id, family.today())?;
        if let Some(other) = &other {
            sync::update(db, other.id, family.today())?;
        }
        transfer::match_all(db, family.id)
    })?;
    request.notice("Entry created");
    redirect(&request.page_behind_or(&format!("/accounts/{}", own.id)))
}

/// What was entered into the form for something new. `Err` says what is wrong with it.
fn typed<'a>(
    request: &'a Request,
    current: &Current,
    own: &Account,
    other: Option<&'a Account>,
) -> Result<(Date, Action<'a>), &'static str> {
    let field = |name: &str| request.text(&format!("model[{name}]")).trim();
    let date: Date = field("date").parse().map_err(|_| "Date is not valid")?;
    if valuation::is_too_old(date, current.family.today()) {
        return Err("Date must be within the last 30 years");
    }
    if !options::CURRENCIES
        .iter()
        .any(|(code, _)| code == field("currency"))
    {
        return Err("Currency is not valid");
    }
    let shares = || {
        let ticker = field("manual_ticker");
        if ticker.is_empty() {
            return Err("Ticker symbol can't be blank");
        }
        if ticker.chars().count() > MAX_TICKER {
            return Err("Ticker symbol is too long");
        }
        let (count, price) = shares_and_price(field("qty"), field("price"))?;
        Ok(Shares {
            ticker,
            count,
            price,
        })
    };
    let amount = || {
        let amount = Amount::plain(field("amount")).map(Amount::round);
        amount
            .filter(|amount| *amount > Amount::ZERO)
            .ok_or("Amount must be greater than 0")
    };
    let action = match field("type") {
        "buy" => Action::Buy(shares()?),
        "sell" => Action::Sell(shares()?),
        "deposit" => Action::Deposit(amount()?, other),
        "withdrawal" => Action::Withdrawal(amount()?, other),
        "interest" => Action::Interest(amount()?),
        _ => return Err("Type is not valid"),
    };
    if !field("transfer_account_id").is_empty() && other.is_none_or(|other| other.id == own.id) {
        return Err("Transfer account is not valid");
    }
    Ok((date, action))
}

fn shares_and_price(count: &str, price: &str) -> Result<(Rate, Amount), &'static str> {
    let count = Rate::parse(count).filter(|count| count.units(4).is_some_and(|units| units > 0));
    let count = count.ok_or("Quantity must be greater than 0")?;
    let price = Amount::plain(price).filter(|price| *price >= Amount::ZERO);
    Ok((count, price.ok_or("Price is not a number")?))
}

fn show_drawer(
    request: &Request,
    current: &Current,
    entry: Entry,
    problem: &str,
) -> Result<Response> {
    let drawer = Drawer {
        header: request.app.db.read(|db| Header::load(db, current, entry))?,
        today: current.family.today(),
        problem,
    };
    show_dialog(request, current, status(problem), BREADCRUMBS, &drawer)
}

pub fn show(request: &mut Request, current: &Current) -> Result<Response> {
    match request.app.db.read(|db| find(db, request, current))? {
        Some(entry) => show_drawer(request, current, entry, ""),
        None => missing(request, current),
    }
}

/// Changes only what was sent. The drawer saves each of its forms by itself.
pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let Some(entry) = request.app.db.read(|db| find(db, request, current))? else {
        return missing(request, current);
    };
    let field = |name| request.param(name).filter(|_| !entry.is_linked);
    let date = match field("entry[date]").map(str::parse::<Date>) {
        Some(Ok(date)) if !valuation::is_too_old(date, family.today()) => Some(date),
        Some(_) => return show_drawer(request, current, entry, "Date is not valid"),
        None => None,
    };
    let count = field("entry[entryable_attributes][qty]");
    let price = field("entry[entryable_attributes][price]");
    let shares = match count
        .zip(price)
        .map(|(count, price)| shares_and_price(count, price))
    {
        Some(Err(problem)) => return show_drawer(request, current, entry, problem),
        Some(Ok(shares)) => Some(shares),
        None => None,
    };
    let is_sale = request.text("entry[nature]") == "inflow";
    let excluded = request.param("entry[excluded]").map(|value| value == "1");
    request.app.db.write(|db| {
        entry.update(db, date, request.param("entry[notes]"), excluded)?;
        if let Some((count, price)) = shares {
            trade::change(db, &entry, count, price, is_sale)?;
        }
        if date.is_some() || shares.is_some() || excluded.is_some() {
            sync::update_and_match(db, entry.account, family)?;
        }
        Ok(())
    })?;
    if request.wants_stream() {
        let header = request
            .app
            .db
            .read(|db| match find(db, request, current)? {
                Some(entry) => Header::load(db, current, entry).map(Some),
                None => Ok(None),
            })?;
        let Some(header) = header else {
            return missing(request, current);
        };
        let id = header.entry.id;
        return Ok(ui::stream(&format!(
            r#"<turbo-stream action="replace" target="header_entry_{id}"><template>{}</template></turbo-stream>
<turbo-stream action="reload_on_close"></turbo-stream>"#,
            header.render()?
        )));
    }
    request.notice("Entry updated");
    redirect(&request.page_behind_or(&format!("/accounts/{}", entry.account)))
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    let entry = request.app.db.write(|db| {
        let entry = find(db, request, current)?;
        if let Some(entry) = entry.as_ref().filter(|entry| !entry.is_linked) {
            entry.delete(db)?;
            sync::update_and_match(db, entry.account, &current.family)?;
        }
        Ok(entry)
    })?;
    let Some(entry) = entry else {
        return missing(request, current);
    };
    if entry.is_linked {
        request.alert("You cannot delete this trade");
    } else {
        request.notice("Entry deleted");
    }
    redirect(&request.page_behind_or(&format!("/accounts/{}", entry.account)))
}

/// What an account has now. The page of the account loads this when its tab is opened.
pub fn holdings(request: &mut Request, current: &Current) -> Result<Response> {
    let id = request.text("account_id");
    let found = request.app.db.read(|db| {
        let Some(account) = account(db, current, id)? else {
            return Ok(None);
        };
        let positions = portfolio::load(db, &account)?;
        Ok(Some((account, positions)))
    })?;
    let Some((account, positions)) = found else {
        return missing(request, current);
    };
    let list = List {
        account: &account,
        currency: Currency::new(&account.currency, &current.family.locale),
        positions,
    };
    show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &list)
}

/// The security in the address, with its account.
fn position(
    db: &Connection,
    request: &Request,
    current: &Current,
) -> Result<Option<(Account, Position)>> {
    match request.text("id").parse::<Id>() {
        Ok(id) => Position::find(db, current.family.id, id),
        Err(()) => Ok(None),
    }
}

pub fn holding(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let drawer = request.app.db.read(|db| {
        let Some((account, position)) = position(db, request, current)? else {
            return Ok(None);
        };
        let market = trade::price_today(db, position.security, family.today())?;
        let market =
            market.map(|(price, code)| price.format(&Currency::new(&code, &family.locale)));
        Ok(Some(HoldingDrawer {
            trades: Entry::trades(db, account.id, position.security)?,
            currency: Currency::new(&account.currency, &family.locale),
            locale: family.locale.clone(),
            market: market.unwrap_or_default(),
            account,
            position,
        }))
    })?;
    match drawer {
        Some(drawer) => show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &drawer),
        None => missing(request, current),
    }
}

pub fn delete_holding(request: &mut Request, current: &Current) -> Result<Response> {
    let account = request.app.db.write(|db| {
        let Some((account, position)) = position(db, request, current)? else {
            return Ok(None);
        };
        if !account.is_linked {
            position.delete(db, account.id)?;
            sync::update_and_match(db, account.id, &current.family)?;
        }
        Ok(Some(account))
    })?;
    let Some(account) = account else {
        return missing(request, current);
    };
    if account.is_linked {
        request.alert("You cannot delete this holding");
    } else {
        request.notice("Holding deleted");
    }
    redirect(&request.page_behind_or(&format!("/accounts/{}", account.id)))
}
