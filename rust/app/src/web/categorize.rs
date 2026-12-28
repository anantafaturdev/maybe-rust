//! The card on the home page that gives transactions a category, one after the other.

use askama::Template;
use axum::response::Response;
use jiff::civil::Date;
use rusqlite::Connection;

use super::access::missing;
use super::request::{Current, Request, redirect};
use super::transactions::Row;
use super::ui;
use crate::error::Result;
use crate::id::Id;
use crate::model::account::Account;
use crate::model::entry::{Entry, Kind};
use crate::model::label::{self, Category};
use crate::model::transaction::{self, CATEGORIES, Changes, Filter, UNCATEGORIZED};
use crate::money::Amount;

/// Dots for more would not fit next to the button.
const MOST_DOTS: usize = 8;

#[derive(Template)]
#[template(path = "dashboard/categorize.html")]
struct Card<'a> {
    row: Option<Row<'a>>,
    today: Date,
    count: usize,
    /// How many were skipped.
    place: usize,
    all_path: String,
    /// The best guess is the first one.
    guesses: Vec<&'a Category>,
    /// Whether something with the same name had that category.
    is_sure: bool,
    categories: &'a [Category],
    done: Option<Done>,
}

/// What was just given a category.
struct Done {
    id: Id,
    name: String,
    category: String,
}

impl Card<'_> {
    /// One for each, and whether it is the one that is shown.
    fn dots(&self) -> Vec<bool> {
        match self.count {
            2..=MOST_DOTS => (0..self.count).map(|dot| dot == self.place).collect(),
            _ => Vec::new(),
        }
    }
}

/// None if every transaction has a category, and none got it just now.
pub fn card(
    db: &Connection,
    current: &Current,
    skipped: usize,
    done: Option<Id>,
) -> Result<Option<String>> {
    let family = &current.family;
    let today = family.today();
    let filter = Filter::of(vec![(CATEGORIES, UNCATEGORIZED.to_owned())]);
    let count = transaction::count(db, family.id, &filter)?;
    let done = match done {
        Some(id) => Entry::find(db, family.id, id)?.and_then(Done::new),
        None => None,
    };
    if count == 0 && done.is_none() {
        return Ok(None);
    }
    let place = if skipped < count { skipped } else { 0 };
    let entries = transaction::list(db, family.id, &filter, place, 1)?;
    let entry = entries.first();
    let account = match entry {
        Some(entry) => Account::find(db, family.id, entry.account)?,
        None => None,
    };
    let categories = label::categories(db, family.id)?;
    let mut ids = Vec::new();
    let mut is_sure = false;
    if let Some(entry) = entry {
        let is_income = entry.amount < Amount::ZERO;
        ids.extend(transaction::usual_category(
            db,
            family.id,
            &entry.name,
            is_income,
        )?);
        is_sure = !ids.is_empty();
        for id in transaction::popular_categories(db, family.id, is_income, today)? {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids.truncate(3);
    }
    let guesses = ids.iter();
    let guesses = guesses.filter_map(|id| categories.iter().find(|category| category.id == *id));
    let card = Card {
        row: entry
            .zip(account.as_ref())
            .and_then(|(entry, account)| Row::new(entry, account, &family.locale, true)),
        today,
        count,
        place,
        all_path: filter.path(),
        guesses: guesses.collect(),
        is_sure,
        categories: &categories,
        done,
    };
    Ok(Some(card.render()?))
}

impl Done {
    fn new(entry: Entry) -> Option<Self> {
        let Kind::Transaction {
            category: Some(category),
            ..
        } = entry.kind
        else {
            return None;
        };
        Some(Self {
            id: entry.id,
            name: entry.name,
            category: category.name,
        })
    }
}

fn place(request: &Request) -> usize {
    request.text("skip").parse().unwrap_or(0)
}

/// The next one, for the frame of the card.
pub fn show(request: &mut Request, current: &Current) -> Result<Response> {
    if request.frame().is_none() {
        return redirect("/");
    }
    let done = request.text("done").parse().ok();
    let skipped = place(request);
    let card = request.app.db.read(|db| card(db, current, skipped, done))?;
    ui::show(&Frame {
        card: card.unwrap_or_default(),
    })
}

#[derive(Template)]
#[template(
    source = r#"<turbo-frame id="needs-category">{{ card|safe }}</turbo-frame>"#,
    ext = "html"
)]
struct Frame {
    card: String,
}

/// Gives a transaction a category, or takes it away again if none was sent.
pub fn save(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let category = request.text("category_id").parse::<Id>().ok();
    let saved = request.app.db.write(|db| {
        let entry = match request.text("id").parse() {
            Ok(id) => Entry::find(db, family.id, id)?,
            Err(()) => None,
        };
        let Some(entry) = entry.filter(|entry| matches!(entry.kind, Kind::Transaction { .. }))
        else {
            return Ok(None);
        };
        let changes = Changes {
            category: Some(category),
            ..Changes::default()
        };
        transaction::change(db, family, &entry, &changes)?;
        Ok(Some(entry.id))
    })?;
    match saved {
        Some(id) => redirect(&format!("/categorize?skip={}&done={id}", place(request))),
        None => missing(request, current),
    }
}
