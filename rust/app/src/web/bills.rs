//! What is paid every month: the page of bills, their form, and the card on the home page.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use jiff::civil::Date;
use rusqlite::Connection;

use super::access::missing;
use super::layout::{Layout, show_dialog};
use super::request::{Current, Request, redirect};
use super::transaction_form::leave;
use super::transactions::choices;
use super::ui::{self, Page};
use crate::error::Result;
use crate::id::Id;
use crate::model::bill::{self, Bill, Payment, State, Suggestion};
use crate::model::family::Family;
use crate::model::label::{self, Choice};
use crate::money::{Amount, Currency};

const LIST: &str = "/bills";
const BREADCRUMBS: &[&str] = &["Home", "Bills"];
/// The home page shows what is due in this many days, and at most this many bills.
const SOON: i32 = 14;
const ON_HOME: usize = 4;

fn days_until(due: Date, today: Date) -> i32 {
    today.until(due).map_or(0, |span| span.get_days())
}

/// Such as "in 3 days".
pub fn when(due: Date, today: Date) -> String {
    match days_until(due, today) {
        days @ ..=-2 => format!("{} days late", -days),
        -1 => "1 day late".into(),
        0 => "today".into(),
        1 => "tomorrow".into(),
        days => format!("in {days} days"),
    }
}

/// A bill that is not paid yet, in a list.
struct Open<'a> {
    bill: &'a Bill,
    due: Date,
    today: Date,
}

impl Open<'_> {
    fn when(&self) -> String {
        when(self.due, self.today)
    }

    fn class(&self) -> &'static str {
        match days_until(self.due, self.today) {
            ..=-1 => "px-2 bg-red-tint-10 text-destructive",
            0..=2 => "px-2 bg-orange-tint-10 text-orange-500",
            _ => "text-secondary",
        }
    }

    /// The button is next to the bill then, instead of in its menu.
    fn is_urgent(&self) -> bool {
        days_until(self.due, self.today) <= 2
    }

    fn day(&self) -> String {
        day(&self.due)
    }

    /// The mark says that it is another amount every month.
    fn amount(&self) -> String {
        let mark = if self.bill.is_estimate { "±" } else { "" };
        format!("{mark}{}", self.bill.amount())
    }
}

/// Such as "Jan 5".
fn day(date: &Date) -> String {
    date.strftime("%b %-d").to_string()
}

fn open(states: &[State], today: Date) -> Vec<Open<'_>> {
    let open = states.iter().filter_map(|state| {
        Some(Open {
            bill: &state.bill,
            due: state.due?,
            today,
        })
    });
    open.collect()
}

/// Of the bills in one currency. Others only exist after a household changed its own.
fn sum<'a>(amounts: impl Iterator<Item = (&'a Bill, Amount)>, currency: &Currency) -> String {
    let own = amounts.filter(|(bill, _)| bill.currency.code == currency.code);
    let sum: Amount = own.map(|(_, amount)| amount).sum();
    sum.shown(currency)
}

/// The card on the home page.
#[derive(Template)]
#[template(path = "bills/card.html")]
struct Card<'a> {
    has_bills: bool,
    /// How many payments look like bills. Only counted if there are no bills yet.
    found: usize,
    soon: Vec<Open<'a>>,
    more: usize,
    total: String,
    /// The first one after that.
    later: Option<Open<'a>>,
}

pub fn card(db: &Connection, family: &Family, today: Date) -> Result<String> {
    let states = bill::load(db, family, today)?;
    let found = match states.is_empty() {
        true => bill::suggestions(db, family, today)?.len(),
        false => 0,
    };
    let (mut soon, later): (Vec<_>, Vec<_>) = open(&states, today)
        .into_iter()
        .partition(|one| days_until(one.due, today) <= SOON);
    let currency = Currency::new(&family.currency, &family.locale);
    let total = sum(
        soon.iter().map(|one| (one.bill, one.bill.amount)),
        &currency,
    );
    let more = soon.len().saturating_sub(ON_HOME);
    soon.truncate(ON_HOME);
    let card = Card {
        has_bills: !states.is_empty(),
        found,
        soon,
        more,
        total,
        later: later.into_iter().next(),
    };
    Ok(card.render()?)
}

#[derive(Template)]
#[template(path = "bills/index.html")]
struct Index<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
    /// One at a time.
    suggestion: Option<Suggestion>,
    currency: Currency,
    has_bills: bool,
    open: Vec<Open<'a>>,
    open_total: String,
    paid: Vec<(&'a Bill, &'a Payment)>,
    paid_total: String,
    month: String,
}

impl Index<'_> {
    fn paid_day(&self, payment: &Payment) -> String {
        day(&payment.date)
    }

    fn paid_amount(&self, bill: &Bill, payment: &Payment) -> String {
        payment.amount.shown(&bill.currency)
    }
}

pub fn index(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let today = family.today();
    request.app.db.read(|db| {
        let states = bill::load(db, family, today)?;
        let currency = Currency::new(&family.currency, &family.locale);
        let open = open(&states, today);
        let paid = states
            .iter()
            .flat_map(|state| state.paid.iter().map(move |payment| (&state.bill, payment)));
        let mut paid: Vec<_> = paid.collect();
        paid.sort_by_key(|(_, payment)| std::cmp::Reverse(payment.date));
        ui::show(&Index {
            page: request.page(Some(current)),
            layout: Layout::load(db, request, current, BREADCRUMBS)?,
            suggestion: bill::suggestions(db, family, today)?.into_iter().next(),
            has_bills: !states.is_empty(),
            open_total: sum(
                open.iter().map(|one| (one.bill, one.bill.amount)),
                &currency,
            ),
            paid_total: sum(
                paid.iter().map(|(bill, one)| (*bill, one.amount)),
                &currency,
            ),
            month: today.strftime("%B").to_string(),
            open,
            paid,
            currency,
        })
    })
}

#[derive(Template)]
#[template(path = "bills/form.html")]
struct Form {
    /// None for a new one.
    id: Option<Id>,
    name: String,
    words: String,
    amount: String,
    is_estimate: bool,
    day: String,
    category: Vec<Id>,
    remind: bool,
    categories: Vec<Choice>,
    currency: Currency,
    problem: &'static str,
}

impl Form {
    fn title(&self) -> &'static str {
        match self.id {
            None => "New bill",
            Some(_) => "Edit bill",
        }
    }

    fn action(&self) -> String {
        match self.id {
            None => LIST.into(),
            Some(id) => format!("{LIST}/{id}"),
        }
    }
}

fn find(db: &Connection, request: &Request, family: &Family) -> Result<Option<Bill>> {
    match request.text("id").parse() {
        Ok(id) => bill::find(db, family, id),
        Err(()) => Ok(None),
    }
}

fn expenses(db: &Connection, family: Id) -> Result<Vec<Choice>> {
    let mut categories = label::categories(db, family)?;
    categories.retain(|category| !category.is_income);
    Ok(choices(categories))
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let categories = request.app.db.read(|db| expenses(db, family.id))?;
    let form = Form {
        id: None,
        name: String::new(),
        words: String::new(),
        amount: String::new(),
        is_estimate: false,
        day: String::new(),
        category: Vec::new(),
        remind: true,
        categories,
        currency: Currency::new(&family.currency, &family.locale),
        problem: "",
    };
    show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &form)
}

pub fn edit(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let form = request.app.db.read(|db| {
        let Some(bill) = find(db, request, family)? else {
            return Ok(None);
        };
        Ok(Some(Form {
            id: Some(bill.id),
            // Only if it is not simply the name.
            words: match bill.words == bill::words(&bill.name) {
                true => String::new(),
                false => bill.words,
            },
            name: bill.name,
            amount: bill.amount.in_field(&bill.currency),
            is_estimate: bill.is_estimate,
            day: bill.day.to_string(),
            category: bill.category.into_iter().collect(),
            remind: bill.remind,
            categories: expenses(db, family.id)?,
            currency: bill.currency,
            problem: "",
        }))
    })?;
    match form {
        Some(form) => show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &form),
        None => missing(request, current),
    }
}

fn save(request: &mut Request, current: &Current, is_new: bool) -> Result<Response> {
    let family = &current.family;
    let category = request.text("bill[category_id]").parse().ok();
    let typed = bill::Form {
        name: request.text("bill[name]"),
        words: request.text("bill[words]"),
        amount: Amount::plain(request.text("bill[amount]")),
        is_estimate: request.text("bill[is_estimate]") == "1",
        category,
        day: request.text("bill[day]").trim().parse().ok(),
        remind: request.text("bill[remind]") == "1",
    };
    let done = request.app.db.write(|db| {
        let old = find(db, request, family)?;
        if old.is_none() && !is_new {
            return Ok(None);
        }
        let Err(problem) = bill::save(db, family, old.as_ref(), &typed, family.today())? else {
            return Ok(Some(None));
        };
        Ok(Some(Some(Form {
            id: old.map(|old| old.id),
            name: typed.name.into(),
            words: typed.words.into(),
            amount: request.text("bill[amount]").into(),
            is_estimate: typed.is_estimate,
            day: request.text("bill[day]").into(),
            category: category.into_iter().collect(),
            remind: typed.remind,
            categories: expenses(db, family.id)?,
            currency: Currency::new(&family.currency, &family.locale),
            problem,
        })))
    })?;
    match done {
        None => missing(request, current),
        Some(Some(form)) => {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            show_dialog(request, current, status, BREADCRUMBS, &form)
        }
        Some(None) => {
            request.notice(if is_new { "Bill added" } else { "Bill updated" });
            leave(request, LIST)
        }
    }
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    save(request, current, true)
}

pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    save(request, current, false)
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    let deleted = request.app.db.write(|db| {
        let found = find(db, request, &current.family)?;
        if let Some(bill) = &found {
            bill::delete(db, bill)?;
        }
        Ok(found)
    })?;
    if deleted.is_none() {
        return missing(request, current);
    }
    request.notice("Bill deleted. Its transactions are still there");
    redirect(LIST)
}

fn mark(request: &mut Request, current: &Current, is_paid: bool) -> Result<Response> {
    let family = &current.family;
    let due = request.text("due").parse::<Date>().ok();
    let marked = request.app.db.write(|db| {
        let (Some(bill), Some(due)) = (find(db, request, family)?, due) else {
            return Ok(None);
        };
        let is_done = bill::mark(db, &bill, due, is_paid, family.today())?;
        Ok(is_done.then_some(bill.name))
    })?;
    let Some(name) = marked else {
        return missing(request, current);
    };
    request.notice(&match is_paid {
        true => format!("{name} is marked as paid. No transaction was added"),
        false => format!("{name} is not marked as paid any more"),
    });
    redirect(LIST)
}

pub fn pay(request: &mut Request, current: &Current) -> Result<Response> {
    mark(request, current, true)
}

pub fn unpay(request: &mut Request, current: &Current) -> Result<Response> {
    mark(request, current, false)
}

/// The answer to whether something that looks like a bill is one.
pub fn answer(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let words = request.text("words");
    let is_bill = request.text("answer") == "yes";
    let today = family.today();
    let added = request.app.db.write(|db| {
        let found = bill::suggestions(db, family, today)?;
        // Answered before, on another device.
        let Some(found) = found.into_iter().find(|one| one.words == words) else {
            return Ok(None);
        };
        if !is_bill {
            bill::refuse(db, family.id, words)?;
            return Ok(None);
        }
        let form = bill::Form {
            name: &found.name,
            words: &found.words,
            amount: Some(found.amount),
            is_estimate: found.is_estimate,
            category: found.category,
            day: Some(found.day),
            remind: true,
        };
        let is_saved = bill::save(db, family, None, &form, today)?.is_ok();
        Ok(is_saved.then_some(found.name))
    })?;
    if let Some(name) = added {
        request.notice(&format!("{name} is a bill now"));
    }
    redirect(LIST)
}
