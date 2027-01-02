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
use super::transaction_form::{OLD_DATE, leave, replace_dialog};
use super::transactions::{STILL_USED, is_still_used, recalculate};
use super::ui;
use crate::error::Result;
use crate::id::Id;
use crate::model::account::Account;
use crate::model::account::manual_accounts;
use crate::model::entry::Entry;
use crate::model::label::Choice;
use crate::model::transaction::is_possible;
use crate::model::transfer::{self, Side, Transfer};
use crate::model::{deleted, session, sync};
use crate::money::{Amount, Currency};

const TRANSACTIONS: &str = "/transactions";
const FIXED: &str = "The amount and the date come from your bank, so they cannot be changed";
const NO_AMOUNT: &str = "Enter an amount above zero";
/// Pairs of accounts that have a button in the form, at most.
const MAX_ROUTES: usize = 4;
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
    /// Whether the amount and the date stay as they are.
    is_fixed: bool,
    today: Date,
    /// Empty if this transfer has no category.
    categories: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "transfers/new.html")]
struct NewDialog<'a> {
    request: &'a Request,
    accounts: Vec<Account>,
    /// The account that the last transfer came from, if it can still be chosen.
    last_from: Option<Id>,
    /// Accounts that money often moves between, to start with two of them.
    routes: Vec<(Choice, Choice)>,
    currency: &'a str,
    locale: &'a str,
    /// Whether the field for the amount shows points between thousands, as people write rupiah.
    has_groups: bool,
    today: Date,
    problem: &'a str,
    /// The accounts and the amount of what was added a moment ago, if somebody goes on with another one.
    added: Option<(String, String)>,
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
        // The next one starts empty. Only its day and the account that it comes from stay.
        if self.added.is_some() {
            return "";
        }
        self.request.text(&format!("transfer[{field}]"))
    }

    /// Whether it is selected at the side "from" or "to".
    fn is_chosen(&self, side: &str, account: &Account) -> bool {
        let chosen = match side {
            "from" => self.chosen_from(),
            _ => self.typed("to_account_id").parse().ok(),
        };
        chosen == Some(account.id)
    }

    fn chosen_from(&self) -> Option<Id> {
        match self.request.param("transfer[from_account_id]") {
            Some(id) => id.parse().ok(),
            None => self.last_from,
        }
    }

    fn is_last_from(&self) -> bool {
        self.last_from.is_some() && self.request.param("transfer[from_account_id]").is_none()
    }

    fn symbol(&self) -> String {
        Currency::new(self.currency, self.locale).symbol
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

    fn in_field(&self) -> String {
        let side = &self.transfer.outflow;
        let currency = Currency::new(&side.currency, self.locale);
        side.amount.in_field(&currency)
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
    let dialog = new_dialog(request, current, problem, None)?;
    let status = if problem.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    };
    show_dialog(request, current, status, &["Home", "Transactions"], &dialog)
}

fn new_dialog<'a>(
    request: &'a Request,
    current: &'a Current,
    problem: &'a str,
    added: Option<(String, String)>,
) -> Result<NewDialog<'a>> {
    let family = &current.family;
    request.app.db.read(|db| {
        let accounts = manual_accounts(db, family.id)?;
        let find = |id: Id| {
            let account = accounts.iter().find(|account| account.id == id)?;
            let name = account.name.clone();
            Some(Choice { id, name })
        };
        let last = session::last_transfer_account(db, current.session)?;
        let routes = transfer::frequent(db, family.id, family.today())?;
        let routes = routes.into_iter();
        let routes = routes.filter_map(|(from, to)| Some((find(from)?, find(to)?)));
        Ok(NewDialog {
            request,
            last_from: last.filter(|last| find(*last).is_some()),
            routes: routes.take(MAX_ROUTES).collect(),
            accounts,
            currency: &family.currency,
            locale: &family.locale,
            has_groups: family.currency == "IDR",
            today: family.today(),
            problem,
            added,
        })
    })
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
    let currency = Currency::new(&from.currency, &family.locale);
    let amount = Amount::typed(request.text("transfer[amount]"), &currency);
    let Some(amount) = amount.filter(|amount| *amount > Amount::ZERO) else {
        return show_new(request, current, NO_AMOUNT);
    };
    let date = request.text("transfer[date]").parse::<Date>().ok();
    let Some(date) = date.filter(|date| is_possible(*date, family.today())) else {
        return show_new(request, current, OLD_DATE);
    };
    let notes = request.text("transfer[notes]");
    let result = request.app.db.write(|db| {
        let result = transfer::create(db, from, to, date, amount, notes)?;
        if result.is_ok() {
            for account in [from, to] {
                sync::update(db, account.id, family.today())?;
            }
            session::set_last_transfer_account(db, current.session, from.id)?;
        }
        Ok(result)
    })?;
    if let Err(problem) = result {
        return show_new(request, current, &problem);
    }
    if request.param("another").is_some() {
        if request.frame().is_some() && request.wants_stream() {
            // The messages of the page are behind the dialog, so it says itself what was added.
            let amount = amount.shown(&currency);
            let accounts = format!("{} → {}", from.name, to.name);
            return replace_dialog(&new_dialog(request, current, "", Some((accounts, amount)))?);
        }
        request.notice("Transfer created");
        return redirect("/transfers/new");
    }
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
            is_fixed: transfer.is_fixed(db)?,
            today: family.today(),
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
    if request.param("transfer[amount]").is_some() {
        return change(request, current);
    }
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
    request.notice(match status {
        Some("rejected") => "Not a transfer anymore",
        _ => "Transfer updated",
    });
    redirect(&request.back_or(TRANSACTIONS))
}

/// The amount and the date, of both halves at once.
fn change(request: &mut Request, current: &Current) -> Result<Response> {
    enum Done {
        Saved(Option<Id>),
        Problem(&'static str),
        Missing,
    }
    let family = &current.family;
    let id = request.text("id").parse::<Id>().ok();
    let done = request.app.db.write(|db| {
        let Some(transfer) = find(db, current, id)? else {
            return Ok(Done::Missing);
        };
        if transfer.is_fixed(db)? {
            return Ok(Done::Problem(FIXED));
        }
        let currency = Currency::new(&transfer.outflow.currency, &family.locale);
        let amount = Amount::typed(request.text("transfer[amount]"), &currency);
        let Some(amount) = amount.filter(|amount| *amount > Amount::ZERO) else {
            return Ok(Done::Problem(NO_AMOUNT));
        };
        let date = request.text("transfer[date]").parse::<Date>().ok();
        let Some(date) = date.filter(|date| is_possible(*date, family.today())) else {
            return Ok(Done::Problem(OLD_DATE));
        };
        let kept = transfer.change(db, family.id, amount, date)?;
        if kept.is_some() {
            let accounts = [transfer.outflow.account.id, transfer.inflow.account.id];
            recalculate(db, current, accounts)?;
        }
        Ok(Done::Saved(kept))
    })?;
    match done {
        Done::Missing => return missing(request, current),
        Done::Problem(problem) => request.alert(problem),
        Done::Saved(Some(kept)) => request.notice_with_undo("Transfer updated", kept),
        Done::Saved(None) => {}
    }
    redirect(&request.page_behind_or(TRANSACTIONS))
}

/// Deletes both transactions. To keep them, somebody says that they are no transfer: see `update`.
pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    let id = request.text("id").parse::<Id>().ok();
    let family = current.family.id;
    let deleted = request.app.db.write(|db| {
        let Some(transfer) = find(db, current, id)? else {
            return Ok(None);
        };
        let mut entries = Vec::new();
        for side in [&transfer.outflow, &transfer.inflow] {
            entries.extend(Entry::find(db, family, side.entry)?);
        }
        let kept = deleted::delete(db, family, &entries)?;
        recalculate(db, current, entries.iter().map(|entry| entry.account))?;
        Ok(Some(kept))
    });
    match deleted {
        Ok(Some(kept)) => request.notice_with_undo("Transfer deleted", kept),
        Ok(None) => return missing(request, current),
        Err(error) if is_still_used(&error) => request.alert(STILL_USED),
        Err(error) => return Err(error),
    }
    redirect(&request.page_behind_or(TRANSACTIONS))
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
