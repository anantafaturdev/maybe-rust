//! The list of all transactions: search, filters, totals, the order within a day, and changing many at once.

use std::borrow::Borrow;
use std::collections::HashSet;

use askama::Template;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use form_urlencoded::Serializer;
use jiff::civil::Date;
use rusqlite::Connection;

use super::layout::{Layout, show_dialog};
use super::request::{Current, Request, redirect};
use super::ui::{self, Page, Pages};
use crate::error::{Error, Result};
use crate::id::Id;
use crate::model::account::Account;
use crate::model::deleted::{self, Restored};
use crate::model::entry::{Category, Entry, Kind, Transfer};
use crate::model::label::{self, Choice, Label};
use crate::model::transaction::{self, Changes, Filter, Totals, UNCATEGORIZED};
use crate::model::{session, sync, transfer};
use crate::money::{Amount, Currency};

pub const LIST: &str = "/transactions";
/// Rows on a page, until somebody chooses another number.
const PAGE_SIZE: &str = "20";
/// Why nothing was deleted, when the database says that something else needs it.
pub const STILL_USED: &str =
    "Cannot delete this because other data still uses it. Nothing was deleted.";

/// Names, texts and icons of the parts of the filter menu.
const TABS: [(&str, &str, &str); 6] = [
    ("account", "Account", "layers"),
    ("date", "Date", "calendar"),
    ("type", "Type", "tag"),
    ("amount", "Amount", "hash"),
    ("category", "Category", "shapes"),
    ("merchant", "Merchant", "store"),
];
const TYPES: [(&str, &str); 3] = [
    ("income", "Income"),
    ("expense", "Expense"),
    ("transfer", "Transfer"),
];
const OPERATORS: [(&str, &str); 3] = [
    ("equal", "Equal to"),
    ("greater", "Greater than"),
    ("less", "Less than"),
];

#[derive(Template)]
#[template(path = "transactions/index.html")]
struct Index<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
    filter: &'a Filter,
    pages: Pages,
    totals: Totals,
    /// The totals are about this month so far, not about the whole list.
    is_month_to_date: bool,
    /// The count makes room for the card of the AI, on the list without filters.
    has_insight: bool,
    /// Of the household, for the totals.
    currency: Currency,
    days: Vec<Day<'a>>,
    accounts: &'a [Account],
    categories: Vec<label::Category>,
    merchants: Vec<Label>,
}

struct Day<'a> {
    date: Date,
    /// The date as the list shows it.
    title: String,
    rows: Vec<Row<'a>>,
    /// One for each currency, from the view of the accounts.
    totals: String,
}

/// A transaction in a list. It contains its own frame, so that it can be replaced after a change.
#[derive(Template)]
#[template(path = "transactions/row.html")]
pub struct Row<'a> {
    pub entry: &'a Entry,
    pub account: &'a Account,
    locale: &'a str,
    /// In the list of all accounts, not in the one of a single account.
    is_global: bool,
    pub kind: &'a str,
    pub category: Option<&'a Category>,
    transfer: Option<&'a Transfer>,
}

/// A filter that is on, with a button that removes it.
struct Chip<'a> {
    icon: &'static str,
    text: String,
    /// What the form has to send to keep the others.
    rest: Vec<(&'a str, String)>,
}

#[derive(Template)]
#[template(path = "transactions/bulk_edit.html")]
struct BulkEdit {
    today: Date,
    categories: Vec<Choice>,
    merchants: Vec<Choice>,
}

impl BulkEdit {
    /// Nothing is chosen at first, and what is not chosen stays as it is.
    fn none(&self) -> &'static [Id] {
        &[]
    }
}

impl<'a> Row<'a> {
    /// `None` if the entry is a trade or a valuation.
    pub fn new(
        entry: &'a Entry,
        account: &'a Account,
        locale: &'a str,
        is_global: bool,
    ) -> Option<Self> {
        let Kind::Transaction {
            kind,
            category,
            transfer,
            ..
        } = &entry.kind
        else {
            return None;
        };
        Some(Self {
            entry,
            account,
            locale,
            is_global,
            kind,
            category: category.as_ref(),
            transfer: transfer.as_ref(),
        })
    }

    pub fn amount(&self) -> String {
        let currency = Currency::new(&self.entry.currency, self.locale);
        if self.is_global && transaction::is_transfer(self.kind) {
            return format!("+/- {}", self.entry.amount.abs().shown(&currency));
        }
        (-self.entry.amount).shown(&currency)
    }

    /// The plain number, with a minus for money that leaves the account. bulk_select_controller.js adds them up.
    fn number(&self) -> String {
        let currency = Currency::new(&self.entry.currency, self.locale);
        (-self.entry.amount).for_field(&currency)
    }

    /// Its date, for lists without a title for each day.
    pub fn day(&self, today: &Date) -> String {
        ui::short_date(self.entry.date, *today)
    }

    pub fn is_inflow(&self) -> bool {
        self.entry.amount < Amount::ZERO
    }

    pub fn path(&self) -> String {
        match self.transfer {
            Some(transfer) => format!("/transfers/{}", transfer.id),
            None => format!("{LIST}/{}", self.entry.id),
        }
    }

    /// Of the transfers, only payments of a loan have a category.
    pub fn has_menu(&self) -> bool {
        self.transfer.is_none() || self.kind == "loan_payment"
    }
}

impl Index<'_> {
    /// What follows the names of the totals.
    fn period(&self) -> &'static str {
        if self.is_month_to_date {
            " this month"
        } else {
            ""
        }
    }

    fn money(&self, amount: impl Borrow<Amount>) -> String {
        amount.borrow().shown(&self.currency)
    }

    fn typed(&self, name: &str) -> &str {
        self.filter.get(name).unwrap_or("")
    }

    fn chips(&self) -> Vec<Chip<'_>> {
        let mut chips = Vec::new();
        for (name, value) in self.filter.fields() {
            let named = |list: &[(&str, &str)], key: &str| {
                let known = list.iter().find(|(known, _)| *known == key);
                known.map_or(key, |(_, text)| *text).to_owned()
            };
            let (icon, text) = match name {
                "q[search]" => ("text", format!("\"{}\"", shorten(value))),
                "q[start_date]" => ("calendar", format!("on or after {value}")),
                "q[end_date]" => ("calendar", format!("on or before {value}")),
                "q[amount]" => {
                    let operator = named(&OPERATORS, self.typed("q[amount_operator]"));
                    ("hash", format!("{operator} {value}"))
                }
                // Shown together with its amount.
                "q[amount_operator]" => continue,
                "q[types][]" => ("tag", named(&TYPES, value)),
                "q[account_ids][]" => {
                    let account = self
                        .accounts
                        .iter()
                        .find(|account| account.id.to_string() == value);
                    (
                        "layers",
                        account.map_or(value, |account| &account.name).to_owned(),
                    )
                }
                "q[accounts][]" => ("layers", value.to_owned()),
                "q[categories][]" => ("shapes", value.to_owned()),
                _ => ("store", value.to_owned()),
            };
            let rest = self.filter.without(name, value);
            let mut rest: Vec<_> = rest
                .fields()
                .map(|(name, value)| (name, value.to_owned()))
                .collect();
            if rest.is_empty() {
                // Without any field, the page would show the filters that it remembers.
                rest.push(("filter_cleared", "1".to_owned()));
            }
            chips.push(Chip { icon, text, rest });
        }
        chips
    }
}

fn shorten(text: &str) -> String {
    const LONGEST: usize = 18;
    if text.chars().count() <= LONGEST {
        return text.to_owned();
    }
    text.chars().take(LONGEST - 1).chain(['…']).collect()
}

pub fn index(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let db = &request.app.clone().db;
    let saved = db.read(|db| session::transaction_query(db, current.session))?;
    if request.is_bare() && !saved.is_empty() {
        return redirect(&format!("{LIST}?{saved}"));
    }
    let filter = Filter::new(|name| request.all(name));
    let fields = Serializer::new(String::new())
        .extend_pairs(filter.fields())
        .finish();
    let size = request.param("per_page").unwrap_or(PAGE_SIZE);
    let size = if size.is_empty() { PAGE_SIZE } else { size };
    let mut pages = Pages::new(request.text("page"), size, format!("{LIST}?{fields}"));

    let (response, query) = db.read(|db| {
        let month = filter.month_to_date(family.today());
        let totals = transaction::totals(db, family, month.as_ref().unwrap_or(&filter))?;
        // The list and its pages are not limited to the month.
        let listed = match month {
            Some(_) => transaction::count(db, family.id, &filter)?,
            None => totals.count,
        };
        pages.end_at(listed);
        let mut query = Serializer::new(fields);
        if pages.current > 1 {
            query.append_pair("page", &pages.current.to_string());
        }
        if pages.limit.to_string() != PAGE_SIZE {
            query.append_pair("per_page", &pages.limit.to_string());
        }
        let entries = transaction::list(db, family.id, &filter, pages.skipped(), pages.limit)?;
        let accounts = Account::all_in(db, family.id)?;
        let page = Index {
            page: request.page(Some(current)),
            layout: Layout::load(db, request, current, &["Home", "Transactions"])?,
            filter: &filter,
            totals,
            is_month_to_date: month.is_some(),
            has_insight: filter.is_empty() && request.app.ai.is_some() && current.user.ai_enabled,
            currency: Currency::new(&family.currency, &family.locale),
            days: days(&entries, &accounts, &family.locale, family.today()),
            accounts: &accounts,
            categories: label::categories(db, family.id)?,
            merchants: label::used_merchants(db, family.id)?,
            pages,
        };
        Ok((ui::show(&page)?, query.finish()))
    })?;
    if query != saved {
        db.write(|db| session::set_transaction_query(db, current.session, &query))?;
    }
    Ok(response)
}

/// The rows of a list. If both halves of a transfer are in it, only the one that leaves an account is shown.
pub fn rows<'a>(entries: &'a [Entry], accounts: &'a [Account], locale: &'a str) -> Vec<Row<'a>> {
    let rows = entries.iter().filter_map(|entry| {
        let account = accounts
            .iter()
            .find(|account| account.id == entry.account)?;
        Row::new(entry, account, locale, true)
    });
    let mut rows: Vec<_> = rows.collect();
    let transfers = rows.iter().filter_map(|row| row.transfer);
    let outflows = transfers.filter(|transfer| !transfer.is_inflow);
    let shown: HashSet<Id> = outflows.map(|transfer| transfer.id).collect();
    let is_shown = |half: &Transfer| half.is_inflow && shown.contains(&half.id);
    rows.retain(|row| !row.transfer.is_some_and(is_shown));
    rows
}

/// The rows of a page, day by day.
fn days<'a>(
    entries: &'a [Entry],
    accounts: &'a [Account],
    locale: &'a str,
    today: Date,
) -> Vec<Day<'a>> {
    let mut days: Vec<Day> = Vec::new();
    for row in rows(entries, accounts, locale) {
        match days.last_mut().filter(|day| day.date == row.entry.date) {
            Some(day) => day.rows.push(row),
            None => days.push(Day {
                date: row.entry.date,
                title: ui::short_date(row.entry.date, today),
                rows: vec![row],
                totals: String::new(),
            }),
        }
    }
    for day in &mut days {
        let mut sums: Vec<(&str, Amount)> = Vec::new();
        for row in &day.rows {
            // Money that only moves to another account is not in the total, but its currency is.
            let is_moved = transaction::is_transfer(row.kind);
            let entry = row.entry;
            let amount = if is_moved { Amount::ZERO } else { entry.amount };
            match sums
                .iter_mut()
                .find(|(currency, _)| *currency == entry.currency)
            {
                Some((_, sum)) => *sum = *sum - amount,
                None => sums.push((&entry.currency, -amount)),
            }
        }
        let sums = sums
            .iter()
            .map(|(currency, sum)| sum.shown(&Currency::new(currency, locale)));
        day.totals = sums.collect::<Vec<_>>().join(" | ");
    }
    days
}

/// Sent by day_reorder_controller.js after a row was dropped.
pub fn reorder(request: &mut Request, current: &Current) -> Result<Response> {
    let Ok(date) = request.text("date").parse::<Date>() else {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response());
    };
    let ids: Vec<Id> = ids(request, "entry_ids[]");
    request
        .app
        .db
        .write(|db| transaction::reorder(db, current.family.id, date, &ids))?;
    Ok(StatusCode::OK.into_response())
}

/// All ids that were sent for a field.
pub fn ids(request: &Request, name: &str) -> Vec<Id> {
    request.all(name).filter_map(|id| id.parse().ok()).collect()
}

pub fn edit_many(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let dialog = request.app.db.read(|db| {
        Ok(BulkEdit {
            today: current.family.today(),
            categories: choices(label::categories(db, family)?),
            merchants: choices(label::merchants(db, family, None)?),
        })
    })?;
    let path = &["Home", "Transactions"];
    show_dialog(request, current, StatusCode::OK, path, &dialog)
}

/// Things to choose from a list, by name.
pub fn choices<T: Into<Choice>>(list: Vec<T>) -> Vec<Choice> {
    let mut choices: Vec<Choice> = list.into_iter().map(Into::into).collect();
    choices.sort_by_cached_key(|choice| choice.name.to_lowercase());
    choices
}

/// The transactions that were selected, without those that are gone or belong to another household.
fn selected(db: &Connection, family: Id, ids: &[Id]) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for id in ids {
        let entry = Entry::find(db, family, *id)?;
        entries.extend(entry.filter(|entry| matches!(entry.kind, Kind::Transaction { .. })));
    }
    Ok(entries)
}

/// Calculates these accounts again, each one once.
pub fn recalculate(
    db: &Connection,
    current: &Current,
    accounts: impl IntoIterator<Item = Id>,
) -> Result<()> {
    let accounts: HashSet<Id> = accounts.into_iter().collect();
    for account in accounts {
        sync::update(db, account, current.family.today())?;
    }
    transfer::match_all(db, current.family.id)?;
    Ok(())
}

/// Changes only the fields that were filled in.
pub fn update_many(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let filled = |name: &str| request.param(name).filter(|text| !text.is_empty());
    let id = |name: &str| filled(name).and_then(|id| id.parse::<Id>().ok());
    let date = match filled("bulk_update[date]").map(str::parse::<Date>) {
        None => None,
        Some(Ok(date)) if transaction::is_possible(date, family.today()) => Some(date),
        Some(_) => {
            request.alert("Enter a date within the last 30 years. Nothing was changed.");
            return redirect(&request.page_behind_or(LIST));
        }
    };
    let changes = Changes {
        date,
        notes: filled("bulk_update[notes]"),
        category: id("bulk_update[category_id]").map(Some),
        merchant: id("bulk_update[merchant_id]").map(Some),
        ..Changes::default()
    };
    let chosen = ids(request, "bulk_update[entry_ids][]");
    let count = request.app.db.write(|db| {
        let entries = selected(db, family.id, &chosen)?;
        for entry in &entries {
            changes.save(db, family.id, entry)?;
        }
        if changes.moves_money() {
            recalculate(db, current, entries.iter().map(|entry| entry.account))?;
        }
        Ok(entries.len())
    })?;
    request.notice(&format!("{} updated", counted(count)));
    redirect(&request.page_behind_or(LIST))
}

/// Deletes all of them, or none if one is still needed.
pub fn delete_many(request: &mut Request, current: &Current) -> Result<Response> {
    let chosen = ids(request, "bulk_delete[entry_ids][]");
    let deleted = request.app.db.write(|db| {
        let entries = selected(db, current.family.id, &chosen)?;
        let kept = deleted::delete(db, current.family.id, &entries)?;
        recalculate(db, current, entries.iter().map(|entry| entry.account))?;
        Ok((entries.len(), kept))
    });
    match deleted {
        Ok((0, _)) => request.notice("0 transactions deleted"),
        Ok((count, kept)) => {
            request.notice_with_undo(&format!("{} deleted", counted(count)), kept);
        }
        Err(error) if is_still_used(&error) => request.alert(STILL_USED),
        Err(error) => return Err(error),
    }
    redirect(&request.page_behind_or(LIST))
}

/// The button "Undo" of the message that something was deleted or changed.
pub fn restore(request: &mut Request, current: &Current) -> Result<Response> {
    let id = request.text("id").parse::<Id>().ok();
    let restored = request.app.db.write(|db| {
        let restored = match id {
            Some(id) => deleted::restore(db, current.family.id, id)?,
            None => Restored::Nothing,
        };
        match &restored {
            Restored::Deleted(accounts) if !accounts.is_empty() => {
                recalculate(db, current, accounts.iter().copied())?;
            }
            Restored::Changed(accounts) => {
                recalculate(db, current, accounts.iter().copied())?;
            }
            _ => {}
        }
        Ok(restored)
    })?;
    match restored {
        Restored::Changed(_) => request.notice("Change undone"),
        Restored::Deleted(accounts) if !accounts.is_empty() => {
            request.notice(&format!("{} restored", counted(accounts.len())));
        }
        _ => request.alert("This cannot be undone anymore"),
    }
    redirect(&request.page_behind_or(LIST))
}

fn counted(count: usize) -> String {
    match count {
        1 => "1 transaction".to_owned(),
        count => format!("{count} transactions"),
    }
}

/// Whether the database refused to delete a row that another one points to.
pub fn is_still_used(error: &Error) -> bool {
    let Error::Sqlite(error) = error else {
        return false;
    };
    let code = error.sqlite_error().map(|error| error.extended_code.get());
    code == Some(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
}
