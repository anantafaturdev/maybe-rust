//! Transfers between accounts: looking at one, confirming or rejecting one that was found, and making one of two
//! transactions by hand.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use jiff::civil::Date;
use rusqlite::Connection;

use super::access::missing;
use super::layout::show_dialog;
use super::request::{Current, Request, redirect};
use super::transaction_form::leave;
use super::transactions::choices;
use super::ui;
use crate::error::Result;
use crate::id::Id;
use crate::model::account::Account;
use crate::model::account::manual_accounts;
use crate::model::label::Choice;
use crate::model::sync;
use crate::model::transaction::is_possible;
use crate::model::transfer::{self, Side, Transfer};
use crate::money::{Amount, Currency};

const TRANSACTIONS: &str = "/transactions";
/// How the other half of a transfer is chosen.
pub const METHODS: [(&str, &str); 2] = [
    ("existing", "Match existing transaction (recommended)"),
    ("new", "Create new transaction"),
];

#[derive(Template)]
#[template(path = "transfers/drawer.html")]
struct Drawer<'a> {
    transfer: Transfer,
    locale: &'a str,
    /// Empty if this transfer has no category.
    categories: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "transfers/new.html")]
struct NewDialog<'a> {
    request: &'a Request,
    accounts: Vec<Choice>,
    /// Whether the field for the amount shows points between thousands, as people write rupiah.
    has_groups: bool,
    today: Date,
    problem: &'a str,
}

#[derive(Template)]
#[template(path = "transfers/match_dialog.html")]
struct MatchDialog {
    one: Side,
    /// This transaction in words.
    text: String,
    /// Ids and texts of the transactions that fit, the closest first.
    candidates: Vec<(String, String)>,
    /// Ids and names of the other accounts.
    accounts: Vec<(String, String)>,
}

impl NewDialog<'_> {
    fn typed(&self, field: &str) -> &str {
        self.request.text(&format!("transfer[{field}]"))
    }

    fn chosen(&self, field: &str) -> Vec<Id> {
        self.typed(field).parse().into_iter().collect()
    }

    fn date(&self) -> String {
        let typed = self.request.param("transfer[date]");
        typed.map_or_else(|| self.today.to_string(), str::to_owned)
    }
}

impl Drawer<'_> {
    /// Positive, unless the minus is asked for.
    fn money(&self, side: &Side, sign: &str) -> String {
        let currency = Currency::new(&side.currency, self.locale);
        format!("{sign}{}", side.amount.abs().shown(&currency))
    }

    fn date(&self, side: &Side) -> String {
        ui::long_date(side.date)
    }

    fn category(&self) -> String {
        let category = self.transfer.outflow.category;
        category.map(|id| id.to_string()).unwrap_or_default()
    }
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    show_new(request, current, "")
}

/// Shows the form, and again with what was entered if there is a problem.
fn show_new(request: &Request, current: &Current, problem: &str) -> Result<Response> {
    let accounts = request
        .app
        .db
        .read(|db| manual_accounts(db, current.family.id))?;
    let dialog = NewDialog {
        request,
        accounts: choices(accounts),
        has_groups: current.family.currency == "IDR",
        today: current.family.today(),
        problem,
    };
    let status = if problem.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    };
    show_dialog(request, current, status, &["Home", "Transactions"], &dialog)
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let accounts = request.app.db.read(|db| manual_accounts(db, family.id))?;
    let account = |field: &str| {
        let id = request
            .text(&format!("transfer[{field}]"))
            .parse::<Id>()
            .ok()?;
        accounts.iter().find(|account| account.id == id)
    };
    let (Some(from), Some(to)) = (account("from_account_id"), account("to_account_id")) else {
        return show_new(request, current, "Choose two accounts");
    };
    if from.id == to.id {
        return show_new(request, current, "Must be from different accounts");
    }
    let amount = Amount::typed(
        request.text("transfer[amount]"),
        &Currency::new(&from.currency, &family.locale),
    );
    let Some(amount) = amount.filter(|amount| *amount > Amount::ZERO) else {
        return show_new(request, current, "Enter an amount above zero");
    };
    let date = request.text("transfer[date]").parse::<Date>().ok();
    let Some(date) = date.filter(|date| is_possible(*date, family.today())) else {
        return show_new(request, current, "Enter a date within the last 30 years");
    };
    request.app.db.write(|db| {
        transfer::create(db, from, to, date, amount)?;
        for account in [from, to] {
            sync::update(db, account.id, family.today())?;
        }
        Ok(())
    })?;
    request.notice("Transfer created");
    leave(request, &request.page_behind_or(TRANSACTIONS))
}

pub fn show(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let id = request.text("id").parse::<Id>().ok();
    let found = request.app.db.read(|db| {
        let Some(transfer) = find(db, current, id)? else {
            return Ok(None);
        };
        let mut categories = Vec::new();
        if transfer.has_category() {
            categories.push((String::new(), "Uncategorized".to_owned()));
            categories.extend(transfer::expense_categories(db, family.id)?);
        }
        Ok(Some(Drawer {
            transfer,
            locale: &family.locale,
            categories,
        }))
    })?;
    match found {
        None => missing(request, current),
        Some(dialog) => {
            let path = &["Home", "Transfer"];
            show_dialog(request, current, StatusCode::OK, path, &dialog)
        }
    }
}

fn find(db: &Connection, current: &Current, id: Option<Id>) -> Result<Option<Transfer>> {
    match id {
        Some(id) => Transfer::find(db, current.family.id, id),
        None => Ok(None),
    }
}

/// Changes only what was sent. In Rails, confirming a transfer also empties its notes and category.
pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    let id = request.text("id").parse::<Id>().ok();
    let status = request.param("transfer[status]");
    let is_found = request.app.db.write(|db| {
        let Some(transfer) = find(db, current, id)? else {
            return Ok(false);
        };
        match status {
            Some("rejected") => {
                transfer.reject(db)?;
                return Ok(true);
            }
            Some("confirmed") => transfer.confirm(db)?,
            _ => {}
        }
        if let Some(notes) = request.param("transfer[notes]") {
            transfer.set_notes(db, notes)?;
        }
        if let Some(category) = request.param("transfer[category_id]") {
            // Neither empty nor an id: nobody chose that.
            match category.parse::<Id>() {
                Ok(category) => transfer.set_category(db, current.family.id, Some(category))?,
                Err(()) if category.is_empty() => {
                    transfer.set_category(db, current.family.id, None)?;
                }
                Err(()) => {}
            }
        }
        Ok(true)
    })?;
    if !is_found {
        return missing(request, current);
    }
    // The drawer saves by itself while somebody types, and has to stay open.
    if status.is_none() && request.wants_stream() {
        return Ok(ui::stream(""));
    }
    request.notice("Transfer updated");
    redirect(&request.back_or(TRANSACTIONS))
}

pub fn remove(request: &mut Request, current: &Current) -> Result<Response> {
    let id = request.text("id").parse::<Id>().ok();
    let is_found = request.app.db.write(|db| {
        let transfer = find(db, current, id)?;
        transfer.as_ref().map(|t| t.remove(db)).transpose()?;
        Ok(transfer.is_some())
    })?;
    if !is_found {
        return missing(request, current);
    }
    request.notice("Transfer removed");
    // The page of the transfer itself is gone.
    let back = request.back_or(TRANSACTIONS);
    redirect(if back == request.path {
        TRANSACTIONS
    } else {
        &back
    })
}

/// The transaction whose entry is in the address.
fn side(db: &Connection, current: &Current, entry: &str) -> Result<Option<Side>> {
    match entry.parse::<Id>() {
        Ok(entry) => Side::find(db, current.family.id, entry),
        Err(()) => Ok(None),
    }
}

fn describe(side: &Side, locale: &str) -> String {
    let money = side.amount.shown(&Currency::new(&side.currency, locale));
    let (date, account, name) = (side.date, &side.account.name, &side.name);
    format!("{date} • {money} • {account} • {name}")
}

pub fn match_page(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let found = request.app.db.read(|db| {
        let Some(one) = side(db, current, request.text("id"))? else {
            return Ok(None);
        };
        let mut candidates = Vec::new();
        for pair in transfer::candidates(db, family.id, Some(one.transaction))? {
            let other = if one.is_inflow() {
                pair.outflow
            } else {
                pair.inflow
            };
            if let Some(other) = Side::of_transaction(db, family.id, other)? {
                candidates.push((other.entry.to_string(), describe(&other, &family.locale)));
            }
        }
        let accounts = Account::visible_in(db, family.id)?.into_iter();
        let accounts = accounts.filter(|account| account.id != one.account.id);
        Ok(Some(MatchDialog {
            text: describe(&one, &family.locale),
            candidates,
            accounts: accounts.map(|a| (a.id.to_string(), a.name)).collect(),
            one,
        }))
    })?;
    match found {
        None => missing(request, current),
        Some(dialog) => {
            let path = &["Home", "Match transfer"];
            show_dialog(request, current, StatusCode::OK, path, &dialog)
        }
    }
}

pub fn create_match(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let result = request.app.db.write(|db| {
        let Some(one) = side(db, current, request.text("id"))? else {
            return Ok(None);
        };
        if request.text("transfer_match[method]") == "new" {
            let target = request.text("transfer_match[target_account_id]");
            let target = match target.parse::<Id>() {
                Ok(id) => Account::find(db, family, id)?,
                Err(()) => None,
            };
            let Some(target) = target else {
                return Ok(None);
            };
            let result = transfer::connect_new(db, &one, &target)?;
            if result.is_ok() {
                sync::update(db, target.id, current.family.today())?;
            }
            return Ok(Some(result));
        }
        // No balance changes when two transactions that exist belong together.
        match side(
            db,
            current,
            request.text("transfer_match[matched_entry_id]"),
        )? {
            Some(other) => transfer::connect(db, &one, &other).map(Some),
            None => Ok(None),
        }
    })?;
    match result {
        None => return missing(request, current),
        Some(Ok(())) => request.notice("Transfer created"),
        Some(Err(problem)) => request.alert(problem),
    }
    redirect(&request.back_or(TRANSACTIONS))
}
