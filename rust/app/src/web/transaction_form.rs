//! One transaction: adding it, and the drawer and the small menu that change it.

use std::borrow::Borrow;

use askama::Template;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use jiff::civil::Date;
use rusqlite::Connection;

use super::access::missing;
use super::layout::show_dialog;
use super::request::{Current, Flash, Request, redirect};
use super::transactions::{LIST, Row, STILL_USED, choices, ids, is_still_used};
use super::ui;
use crate::auth::{random, to_hex};
use crate::error::Result;
use crate::id::Id;
use crate::model::account::{Account, Status, manual_accounts};
use crate::model::edited::{self, Kept};
use crate::model::entry::{self, Entry, Kind};
use crate::model::label::{self, Category, Choice};
use crate::model::options::CURRENCIES;
use crate::model::transaction::{self, Changes, is_possible};
use crate::model::{deleted, session, sync};
use crate::money::{Amount, Currency};

const BREADCRUMBS: &[&str] = &["Home", "Transactions"];
const NATURES: [(&str, &str); 2] = [("outflow", "Expense"), ("inflow", "Income")];
/// The form for new transactions is always in rupiah, in every household and also for an account in another currency.
/// This is on purpose, and the field says so. It is one of the custom changes of the live Rails app.
/// Amounts in other currencies come from the Rails app.
const FORM_CURRENCY: &str = "IDR";
pub const OLD_DATE: &str = "Enter a date within the last 30 years";

#[derive(Template)]
#[template(path = "transactions/new.html")]
struct NewDialog<'a> {
    request: &'a Request,
    is_income: bool,
    /// Given by the page of an account. Otherwise it is chosen in the form.
    account: Option<Account>,
    accounts: Vec<Choice>,
    /// The account of the last transaction, if it can still be chosen.
    last_account: Option<Id>,
    categories: Vec<Choice>,
    today: Date,
    locale: String,
    problem: &'a str,
    /// What was added a moment ago, if somebody goes on with another one.
    added: Option<String>,
    /// Transactions that somebody adds often, to start with one of them.
    frequent: Vec<transaction::Frequent>,
}

/// The part of the drawer that changes when a form in it is saved.
#[derive(Template)]
#[template(path = "transactions/header.html")]
struct Header<'a> {
    entry: &'a Entry,
    currency: &'a Currency,
}

#[derive(Template)]
#[template(path = "transactions/drawer.html")]
struct Drawer<'a> {
    entry: &'a Entry,
    account: Account,
    currency: &'a Currency,
    today: Date,
    is_transfer: bool,
    is_one_time: bool,
    /// The chosen one, or none.
    category: Vec<Id>,
    categories: Vec<Choice>,
    merchant: Vec<Id>,
    merchants: Vec<Choice>,
    problem: &'a str,
    /// Another one each time the drawer is opened, so that all that was changed in it is undone at once.
    opening: String,
}

/// The message with the button "Undo".
#[derive(Template)]
#[template(path = "layouts/flash.html")]
struct UndoMessage {
    flash: Flash,
}

/// The list that opens when somebody clicks on the category in a row.
#[derive(Template)]
#[template(path = "transactions/category_menu.html")]
struct CategoryMenu<'a> {
    entry: &'a Entry,
    chosen: Option<Id>,
    is_transfer: bool,
    is_one_time: bool,
    categories: Vec<Category>,
}

/// Offers a rule after somebody changed a category.
#[derive(Template)]
#[template(path = "transactions/rule_offer.html")]
struct RuleOffer<'a> {
    user: Id,
    category: &'a entry::Category,
}

impl NewDialog<'_> {
    fn typed(&self, field: &str) -> &str {
        // The next one starts empty. Only its day and its account stay.
        if self.added.is_some() {
            return "";
        }
        self.request.text(&format!("entry[{field}]"))
    }

    fn chosen_category(&self) -> Vec<Id> {
        match self.added {
            Some(_) => Vec::new(),
            None => ids(self.request, "entry[category_id]"),
        }
    }

    /// Without its currency, as in the field: "28.000".
    fn in_field(&self, amount: impl Borrow<Amount>) -> String {
        let currency = Currency::new(FORM_CURRENCY, &self.locale);
        let text = amount.borrow().shown(&currency);
        text.trim_start_matches(currency.symbol.as_str())
            .trim()
            .to_owned()
    }

    /// Starts with the account that was used last.
    fn chosen_account(&self) -> Vec<Id> {
        match self.is_last_account() {
            true => self.last_account.into_iter().collect(),
            false => ids(self.request, "entry[account_id]"),
        }
    }

    fn is_last_account(&self) -> bool {
        self.last_account.is_some() && self.request.param("entry[account_id]").is_none()
    }

    fn open_tab(&self) -> &'static str {
        if self.is_income { "Income" } else { "Expense" }
    }

    fn date(&self) -> String {
        let typed = self.request.param("entry[date]");
        typed.map_or_else(|| self.today.to_string(), str::to_owned)
    }

    fn nature(&self) -> &'static str {
        if self.is_income { "inflow" } else { "outflow" }
    }

    /// Keeps the account when somebody switches between expense and income.
    fn tab(&self, nature: &str) -> String {
        let account = self.account.as_ref();
        let account = account.map_or(String::new(), |account| {
            format!("&account_id={}", account.id)
        });
        format!("{LIST}/new?nature={nature}{account}")
    }
}

impl Drawer<'_> {
    fn nature(&self) -> &'static str {
        nature(self.entry)
    }

    fn one_time(&self) -> &'static str {
        if self.entry.amount < Amount::ZERO {
            "One-time income"
        } else {
            "One-time expense"
        }
    }

    fn amount(&self) -> String {
        self.entry.amount.abs().in_field(self.currency)
    }

    /// A bank decides about its transactions.
    fn disabled(&self) -> &'static str {
        if self.entry.is_linked { "disabled" } else { "" }
    }
}

impl CategoryMenu<'_> {
    fn is_chosen(&self, category: &Category) -> bool {
        self.chosen == Some(category.id)
    }
}

/// Those that have a button in the forms for something new.
pub fn usual_dates(today: &Date) -> [(Date, &'static str); 2] {
    let yesterday = today.yesterday().unwrap_or(*today);
    [(*today, "Today"), (yesterday, "Yesterday")]
}

fn nature(entry: &Entry) -> &'static str {
    if entry.amount < Amount::ZERO {
        "inflow"
    } else {
        "outflow"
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
    show_dialog(request, current, status, BREADCRUMBS, &dialog)
}

fn new_dialog<'a>(
    request: &'a Request,
    current: &Current,
    problem: &'a str,
    added: Option<String>,
) -> Result<NewDialog<'a>> {
    let family = current.family.id;
    let nature = request
        .param("entry[nature]")
        .unwrap_or(request.text("nature"));
    let is_income = nature == "inflow";
    let given = request.text("account_id").parse::<Id>().ok();
    request.app.db.read(|db| {
        let accounts = manual_accounts(db, family)?;
        let mut categories = label::categories(db, family)?;
        categories.retain(|category| category.is_income == is_income);
        let last = session::last_account(db, current.session)?;
        let last = last.filter(|last| accounts.iter().any(|account| account.id == *last));
        Ok(NewDialog {
            request,
            is_income,
            account: given
                .map(|id| Account::find(db, family, id))
                .transpose()?
                .flatten(),
            accounts: choices(accounts),
            last_account: last,
            categories: choices(categories),
            today: current.family.today(),
            problem,
            added,
            frequent: transaction::frequent(
                db,
                family,
                is_income,
                FORM_CURRENCY,
                current.family.today(),
            )?,
            locale: current.family.locale.clone(),
        })
    })
}

/// After a dialog saved something: leaves it, and shows the page behind it again.
pub fn leave(request: &Request, to: &str) -> Result<Response> {
    if request.frame().is_none() || !request.wants_stream() {
        return redirect(to);
    }
    // A redirect would only load the frame of the dialog.
    let to = to
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;");
    Ok(ui::stream(&format!(
        r#"<turbo-stream action="redirect" target="{to}"></turbo-stream>"#
    )))
}

/// Shows another dialog in the place of the one that sent a form.
pub fn replace_dialog(dialog: &impl Template) -> Result<Response> {
    // Every page has an empty frame for dialogs. One that was opened by its address has another one.
    Ok(ui::stream(&format!(
        r#"<turbo-stream action="replace" targets="turbo-frame#modal:has(dialog)"><template>{}</template></turbo-stream>"#,
        dialog.render()?
    )))
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let name = request.text("entry[name]").trim();
    let amount = Amount::typed(
        request.text("entry[amount]"),
        &Currency::new(FORM_CURRENCY, &family.locale),
    );
    let date = request.text("entry[date]").parse::<Date>().ok();
    let date = date.filter(|date| is_possible(*date, family.today()));
    let account = request.text("entry[account_id]").parse::<Id>().ok();
    let account = request.app.db.read(|db| match account {
        Some(id) => Account::find(db, family.id, id),
        None => Ok(None),
    })?;
    let account =
        account.filter(|account| !account.is_linked && account.status != Status::Deleting);

    let (account, amount, date) = match (account, amount, date) {
        _ if name.is_empty() => return show_new(request, current, "Enter a description"),
        (None, ..) => return show_new(request, current, "Choose an account"),
        (_, None, _) => {
            return show_new(request, current, "Enter an amount, such as 25.000 or 25000");
        }
        (.., None) => return show_new(request, current, OLD_DATE),
        (Some(account), Some(amount), Some(date)) => (account, amount, date),
    };
    let is_income = request.text("entry[nature]") == "inflow";
    let new = entry::New {
        account: account.id,
        date,
        name,
        amount: if is_income {
            -amount.abs()
        } else {
            amount.abs()
        },
        currency: FORM_CURRENCY,
    };
    let changes = Changes {
        notes: request
            .param("entry[notes]")
            .filter(|notes| !notes.is_empty()),
        category: request.text("entry[category_id]").parse().ok().map(Some),
        ..Changes::default()
    };
    request.app.db.write(|db| {
        transaction::add(db, family, &new, &changes)?;
        session::set_last_account(db, current.session, new.account)
    })?;
    if request.param("another").is_some() {
        let currency = Currency::new(FORM_CURRENCY, &family.locale);
        let added = format!("{name}, {}", new.amount.abs().shown(&currency));
        if request.frame().is_some() && request.wants_stream() {
            // The messages of the page are behind the dialog, so it says itself what was added.
            let dialog = new_dialog(request, current, "", Some(added))?;
            return replace_dialog(&dialog);
        }
        request.notice("Transaction created");
        return redirect(&format!("{LIST}/new"));
    }
    request.notice("Transaction created");
    leave(request, &request.page_behind_or(LIST))
}

/// Asked by transaction_form_controller.js while somebody writes the description of a new transaction.
pub fn suggest(request: &mut Request, current: &Current) -> Result<Response> {
    let name = request.text("name").trim();
    let is_income = request.text("nature") == "inflow";
    let family = current.family.id;
    let category = request
        .app
        .db
        .read(|db| transaction::usual_category(db, family, name, is_income))?;
    let category = category.map(|category| category.to_string());
    let json = serde_json::json!({ "category": category }).to_string();
    Ok(([(CONTENT_TYPE, "application/json")], json).into_response())
}

/// The transaction whose entry is in the address.
fn find(db: &Connection, request: &Request, current: &Current) -> Result<Option<Entry>> {
    let Ok(id) = request.text("id").parse::<Id>() else {
        return Ok(None);
    };
    let entry = Entry::find(db, current.family.id, id)?;
    Ok(entry.filter(|entry| matches!(entry.kind, Kind::Transaction { .. })))
}

pub fn show(request: &mut Request, current: &Current) -> Result<Response> {
    show_drawer(request, current, "")
}

fn show_drawer(request: &mut Request, current: &Current, problem: &str) -> Result<Response> {
    let family = &current.family;
    let status = if problem.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    };
    let page = request.app.db.read(|db| {
        let Some(entry) = find(db, request, current)? else {
            return Ok(None);
        };
        let Kind::Transaction {
            kind,
            category,
            merchant,
            transfer,
        } = &entry.kind
        else {
            return Ok(None);
        };
        let Some(account) = Account::find(db, family.id, entry.account)? else {
            return Ok(None);
        };
        let dialog = Drawer {
            account,
            currency: &Currency::new(&entry.currency, &family.locale),
            today: family.today(),
            is_transfer: transfer.is_some() || transaction::is_transfer(kind),
            is_one_time: kind == "one_time",
            category: category.iter().map(|category| category.id).collect(),
            categories: choices(label::categories(db, family.id)?),
            merchant: merchant.iter().copied().collect(),
            merchants: choices(label::merchants(db, family.id, *merchant)?),
            problem,
            opening: to_hex(&random::<8>()?),
            entry: &entry,
        };
        Ok(Some(dialog.render()?))
    })?;
    match page {
        Some(dialog) => show_dialog(request, current, status, BREADCRUMBS, &Rendered { dialog }),
        None => missing(request, current),
    }
}

/// A dialog that is already HTML.
#[derive(Template)]
#[template(source = "{{ dialog|safe }}", ext = "html")]
struct Rendered {
    dialog: String,
}

pub fn category_menu(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let found = request.app.db.read(|db| {
        let Some(entry) = find(db, request, current)? else {
            return Ok(None);
        };
        let Kind::Transaction {
            kind,
            category,
            transfer,
            ..
        } = &entry.kind
        else {
            return Ok(None);
        };
        let menu = CategoryMenu {
            entry: &entry,
            chosen: category.as_ref().map(|category| category.id),
            is_transfer: transfer.is_some(),
            is_one_time: kind == "one_time",
            categories: label::categories(db, family)?,
        };
        ui::show(&menu).map(Some)
    })?;
    match found {
        Some(menu) => Ok(menu),
        None => missing(request, current),
    }
}

/// What a form in the drawer or in the menu changed. The forms also send what stays as it is, which must not be
/// remembered as a decision, and must not calculate the account again.
fn changes<'a>(
    request: &'a Request,
    current: &Current,
    entry: &'a Entry,
) -> Result<Changes<'a>, &'static str> {
    let mut changes = Changes {
        notes: request.param("entry[notes]"),
        excluded: request.param("entry[excluded]").map(|value| value == "1"),
        one_time: request.param("entry[one_time]").map(|value| value == "1"),
        // Neither empty nor an id: nobody chose that.
        category: chosen(request, "entry[category_id]"),
        merchant: chosen(request, "entry[merchant_id]"),
        ..Changes::default()
    };
    if let Some(name) = request.param("entry[name]") {
        let name = name.trim();
        if name.is_empty() {
            return Err("Enter a name");
        }
        changes.name = Some(name);
    }
    if let Some(date) = request.param("entry[date]") {
        let date = date.parse::<Date>().map_err(|_| OLD_DATE)?;
        if date != entry.date {
            if !is_possible(date, current.family.today()) {
                return Err(OLD_DATE);
            }
            changes.date = Some(date);
        }
    }
    let currency = request.param("entry[currency]").unwrap_or(&entry.currency);
    if currency != entry.currency {
        if !CURRENCIES.contains(currency) {
            return Err("Choose a currency");
        }
        changes.currency = Some(currency);
    }
    if let Some(typed) = request.param("entry[amount]") {
        let typed = Amount::plain(typed).ok_or("Enter an amount")?.abs();
        let nature_now = nature(entry);
        let new_nature = request.param("entry[nature]").unwrap_or(nature_now);
        // The field shows fewer decimals than some amounts have.
        let shown = Currency::new(&entry.currency, &current.family.locale);
        let is_same = typed.for_field(&shown) == entry.amount.abs().for_field(&shown);
        let amount = if is_same { entry.amount.abs() } else { typed };
        let amount = if new_nature == "inflow" {
            -amount
        } else {
            amount
        };
        changes.amount = Some(amount).filter(|amount| *amount != entry.amount);
    }
    Ok(changes)
}

fn chosen(request: &Request, name: &str) -> Option<Option<Id>> {
    match request.param(name)? {
        "" => Some(None),
        id => id.parse().ok().map(Some),
    }
}

pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    enum Done {
        Saved {
            entry: Box<Entry>,
            offer: Option<String>,
            moved: bool,
            kept: Kept,
        },
        Problem(&'static str),
        Missing,
    }
    let family = &current.family;
    let done = request.app.db.write(|db| {
        let Some(old) = find(db, request, current)? else {
            return Ok(Done::Missing);
        };
        let changes = match changes(request, current, &old) {
            Ok(changes) => changes,
            Err(problem) => return Ok(Done::Problem(problem)),
        };
        let before = edited::snapshot(db, &old)?;
        transaction::change(db, family, &old, &changes)?;
        let after = edited::snapshot(db, &old)?;
        let kept = edited::keep(db, family.id, &old, request.text("opening"), before, after)?;
        let moved = changes.moves_money();
        let entry = Entry::find(db, family.id, old.id)?.ok_or("the transaction is gone")?;
        let before = category(&old).map(|category| category.id);
        let offer = match category(&entry) {
            Some(new)
                if Some(new.id) != before
                    && current.user.wants_rule_offers(db)?
                    && !transaction::has_rule(db, family.id, new.id)? =>
            {
                let offer = RuleOffer {
                    user: current.user.id,
                    category: new,
                };
                Some(offer.render()?)
            }
            _ => None,
        };
        Ok(Done::Saved {
            entry: Box::new(entry),
            offer,
            moved,
            kept,
        })
    })?;
    let (entry, offer, moved, kept) = match done {
        Done::Missing => return missing(request, current),
        Done::Problem(problem) => return show_drawer(request, current, problem),
        Done::Saved {
            entry,
            offer,
            moved,
            kept,
        } => (entry, offer, moved, kept),
    };
    let behind = request.page_behind_or(LIST);
    if !request.wants_stream() {
        match kept {
            Kept::Change(kept) => request.notice_with_undo("Entry updated", kept),
            _ => request.notice("Entry updated"),
        }
        return redirect(&behind);
    }

    let account = request
        .app
        .db
        .read(|db| Account::find(db, family.id, entry.account))?;
    let account = account.ok_or("the account is gone")?;
    let header = Header {
        entry: &entry,
        currency: &Currency::new(&entry.currency, &family.locale),
    };
    let row = Row::new(
        &entry,
        &account,
        &family.locale,
        !behind.starts_with("/accounts/"),
    );
    let row = row.ok_or("not a transaction")?;
    let mut actions = replace(&format!("header_entry_{}", entry.id), &header.render()?);
    actions += &replace(&format!("entry_{}", entry.id), &row.render()?);
    if let Some(offer) = offer {
        actions += &replace("cta", &offer);
    }
    // The home page has other rows and sums, which the new row above does not replace.
    let is_home = behind.split('?').next() == Some("/");
    if moved || is_home {
        actions += r#"<turbo-stream action="reload_on_close"></turbo-stream>"#;
    }
    let message = match kept {
        Kept::Change(kept) => Some(
            UndoMessage {
                flash: Flash::with_undo("Entry updated", kept),
            }
            .render()?,
        ),
        Kept::Reverted => Some(String::new()),
        Kept::Nothing => None,
    };
    // Shown when the drawer closes, because nobody can reach it behind the drawer.
    if let Some(message) = message {
        actions += &format!(
            r#"<turbo-stream action="undo_on_close"><template>{message}</template></turbo-stream>"#
        );
    }
    Ok(ui::stream(&actions))
}

fn category(entry: &Entry) -> Option<&entry::Category> {
    match &entry.kind {
        Kind::Transaction { category, .. } => category.as_ref(),
        _ => None,
    }
}

fn replace(target: &str, html: &str) -> String {
    format!(
        r#"<turbo-stream action="replace" target="{target}"><template>{html}</template></turbo-stream>"#
    )
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    let deleted = request.app.db.write(|db| {
        let entry = find(db, request, current)?;
        let Some(entry) = entry else {
            return Ok(None);
        };
        let account = entry.account;
        let kept = deleted::delete(db, current.family.id, &[entry])?;
        sync::update_and_match(db, account, &current.family)?;
        Ok(Some(kept))
    });
    match deleted {
        Ok(Some(kept)) => request.notice_with_undo("Entry deleted", kept),
        Ok(None) => return missing(request, current),
        Err(error) if is_still_used(&error) => request.alert(STILL_USED),
        Err(error) => return Err(error),
    }
    redirect(&request.page_behind_or(LIST))
}
