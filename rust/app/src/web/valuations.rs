//! Balance updates: what an account is worth on a day. A preview comes before anything is saved.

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
use crate::model::entry::{Entry, Kind};
use crate::model::sync;
use crate::model::valuation::{self, Preview};
use crate::money::{Amount, Currency};

const BREADCRUMBS: &[&str] = &["Home", "Accounts"];

#[derive(Template)]
#[template(path = "valuations/new.html")]
struct NewDialog<'a> {
    account: &'a Account,
    currency: Currency,
    date: String,
    today: Date,
    amount: &'a str,
    problem: &'a str,
}

#[derive(Template)]
#[template(path = "valuations/confirm.html")]
struct Confirm<'a> {
    account: &'a Account,
    currency: Currency,
    date: Date,
    preview: Preview,
    /// The one that is changed, if it is not new.
    entry: Option<Id>,
}

/// Why a balance cannot be changed like that.
#[derive(Template)]
#[template(path = "valuations/problem.html")]
struct Problem {
    problem: &'static str,
}

#[derive(Template)]
#[template(path = "valuations/drawer.html")]
struct Drawer<'a> {
    entry: &'a Entry,
    currency: Currency,
    today: Date,
    problem: &'a str,
}

impl Confirm<'_> {
    fn title(&self) -> &'static str {
        if self.entry.is_some() {
            "Update balance"
        } else {
            "Confirm new balance"
        }
    }

    fn action(&self) -> String {
        self.entry
            .map_or_else(|| "/valuations".into(), |id| format!("/valuations/{id}"))
    }

    fn what(&self) -> &'static str {
        match self.account.kind.name {
            "Property" | "Vehicle" => "market value",
            "CreditCard" | "OtherLiability" => "debt balance",
            "Loan" => "remaining principal balance",
            "Depository" => "balance",
            _ => "account value",
        }
    }
}

/// The account that a new balance is for.
fn account(db: &Connection, current: &Current, id: &str) -> Result<Option<Account>> {
    match id.parse::<Id>() {
        Ok(id) => Account::find(db, current.family.id, id),
        Err(()) => Ok(None),
    }
}

/// The balance update in the address, with its account.
fn find(db: &Connection, request: &Request, current: &Current) -> Result<Option<(Entry, Account)>> {
    let family = current.family.id;
    let Ok(id) = request.text("id").parse::<Id>() else {
        return Ok(None);
    };
    let Some(entry) = Entry::find(db, family, id)? else {
        return Ok(None);
    };
    if !matches!(entry.kind, Kind::Valuation { .. }) {
        return Ok(None);
    }
    let account = Account::find(db, family, entry.account)?;
    Ok(account.map(|account| (entry, account)))
}

/// The day and the balance that were sent. `Err` says what is wrong with them.
fn typed(request: &Request) -> Result<(Date, Amount), &'static str> {
    let date = request.text("entry[date]").parse();
    let date = date.map_err(|_| "Date is not valid")?;
    let amount = Amount::plain(request.text("entry[amount]")).ok_or("Amount is not a number")?;
    Ok((date, amount))
}

fn currency(account: &Account, current: &Current) -> Currency {
    Currency::new(&account.currency, &current.family.locale)
}

fn show_new(
    request: &Request,
    current: &Current,
    account: &Account,
    problem: &str,
) -> Result<Response> {
    let today = current.family.today();
    let dialog = NewDialog {
        account,
        currency: currency(account, current),
        date: request
            .param("entry[date]")
            .map_or_else(|| today.to_string(), str::to_owned),
        today,
        amount: request.text("entry[amount]"),
        problem,
    };
    let status = status(problem);
    show_dialog(request, current, status, BREADCRUMBS, &dialog)
}

fn show_drawer(
    request: &Request,
    current: &Current,
    entry: &Entry,
    problem: &str,
) -> Result<Response> {
    let dialog = Drawer {
        entry,
        currency: Currency::new(&entry.currency, &current.family.locale),
        today: current.family.today(),
        problem,
    };
    show_dialog(request, current, status(problem), BREADCRUMBS, &dialog)
}

fn status(problem: &str) -> StatusCode {
    if problem.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    }
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    let id = request.text("account_id");
    match request.app.db.read(|db| account(db, current, id))? {
        Some(account) => show_new(request, current, &account, ""),
        None => missing(request, current),
    }
}

/// Asks before a new balance is saved.
pub fn confirm_new(request: &mut Request, current: &Current) -> Result<Response> {
    let id = request.text("entry[account_id]");
    let Some(account) = request.app.db.read(|db| account(db, current, id))? else {
        return missing(request, current);
    };
    match typed(request) {
        Ok((date, amount)) => confirm(request, current, &account, None, date, amount)?
            .or_else(|problem| show_new(request, current, &account, problem)),
        Err(problem) => show_new(request, current, &account, problem),
    }
}

/// Asks before a balance is changed.
pub fn confirm_change(request: &mut Request, current: &Current) -> Result<Response> {
    let found = request.app.db.read(|db| find(db, request, current))?;
    let Some((entry, account)) = found else {
        return missing(request, current);
    };
    let shown = match typed(request) {
        Ok((date, amount)) => confirm(request, current, &account, Some(entry.id), date, amount)?,
        Err(problem) => Err(problem),
    };
    // The answer is a dialog on top of the drawer, which still has the form.
    shown.or_else(|problem| {
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        show_dialog(request, current, status, BREADCRUMBS, &Problem { problem })
    })
}

fn confirm(
    request: &Request,
    current: &Current,
    account: &Account,
    entry: Option<Id>,
    date: Date,
    amount: Amount,
) -> Result<Result<Response, &'static str>> {
    let today = current.family.today();
    let preview = request.app.db.read(|db| {
        Ok(
            match valuation::problem(db, account.id, date, entry, today)? {
                Some(problem) => Err(problem),
                None => Ok(valuation::preview(db, account, date, amount)?),
            },
        )
    })?;
    let preview = match preview {
        Ok(preview) => preview,
        Err(problem) => return Ok(Err(problem)),
    };
    let dialog = Confirm {
        account,
        currency: currency(account, current),
        date,
        preview,
        entry,
    };
    show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &dialog).map(Ok)
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let id = request.text("entry[account_id]");
    let Some(account) = request.app.db.read(|db| account(db, current, id))? else {
        return missing(request, current);
    };
    let (date, amount) = match typed(request) {
        Ok(typed) => typed,
        Err(problem) => return show_new(request, current, &account, problem),
    };
    let problem = request.app.db.write(|db| {
        let problem = valuation::problem(db, account.id, date, None, family.today())?;
        if problem.is_none() {
            valuation::put(db, &account, date, amount)?;
            sync::update_and_match(db, account.id, family)?;
        }
        Ok(problem)
    })?;
    if let Some(problem) = problem {
        return show_new(request, current, &account, problem);
    }
    request.notice("Account updated");
    redirect(&request.page_behind_or(&format!("/accounts/{}", account.id)))
}

pub fn show(request: &mut Request, current: &Current) -> Result<Response> {
    match request.app.db.read(|db| find(db, request, current))? {
        Some((entry, _)) => show_drawer(request, current, &entry, ""),
        None => missing(request, current),
    }
}

pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let found = request.app.db.read(|db| find(db, request, current))?;
    let Some((entry, account)) = found else {
        return missing(request, current);
    };
    let has_balance = request.param("entry[amount]").is_some();
    let typed = match typed(request) {
        Err(problem) if has_balance => return show_drawer(request, current, &entry, problem),
        typed => typed.ok(),
    };
    let problem = request.app.db.write(|db| {
        if let Some((date, amount)) = typed {
            let problem = valuation::problem(db, account.id, date, Some(entry.id), family.today())?;
            if problem.is_some() {
                return Ok(problem);
            }
            valuation::change(db, entry.id, date, amount)?;
            sync::update_and_match(db, account.id, family)?;
        }
        if let Some(notes) = request.param("entry[notes]") {
            entry.save_notes(db, notes)?;
        }
        Ok(None)
    })?;
    if let Some(problem) = problem {
        return show_drawer(request, current, &entry, problem);
    }
    // The notes are saved while somebody types, and the drawer has to stay open.
    if !has_balance && request.wants_stream() {
        return Ok(ui::stream(""));
    }
    request.notice("Entry updated");
    redirect(&request.page_behind_or(&format!("/accounts/{}", account.id)))
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    let account = request.app.db.write(|db| {
        let Some((entry, account)) = find(db, request, current)? else {
            return Ok(None);
        };
        entry.delete(db)?;
        sync::update_and_match(db, account.id, &current.family)?;
        Ok(Some(account.id))
    })?;
    let Some(account) = account else {
        return missing(request, current);
    };
    request.notice("Entry deleted");
    redirect(&request.page_behind_or(&format!("/accounts/{account}")))
}
