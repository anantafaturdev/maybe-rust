//! Every five minutes: takes the bank statements that arrived, adds what is new in them, and tells about it in Telegram.

use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use super::{App, health_job};
use crate::error::{Error, Result};
use crate::id::Id;
use crate::model::account::Account;
use crate::model::bca::{self, New, Statement};
use crate::model::family::Family;
use crate::model::telegram_tools::{self as tools, MAX_REPLY};
use crate::model::transaction::{self, Changes};
use crate::model::transfer::{self, Side};
use crate::model::user::User;
use crate::model::{entry, gmail, health, sync, telegram};
use crate::money::{Amount, Currency};

/// Where the money of a cash machine goes.
const CASH: &str = "Cash";
/// Far more than a week of a private account.
const MAX_FILE: u64 = 1024 * 1024;

/// A message, with the transaction that its button deletes.
type Message = (String, Option<Id>);

pub fn run(app: &App) -> Result<()> {
    let files = waiting(&app.bca_inbox)?;
    for (place, path) in files.iter().enumerate() {
        // The balance in the app is the one of now, so only the newest statement can be compared with it.
        let is_newest = place + 1 == files.len();
        let done = import(app, path, is_newest);
        let now = health_job::now();
        let problem = done.as_ref().err().map(ToString::to_string);
        let worked_at = problem.is_none().then_some(now);
        let name = health_job::BCA.name;
        app.db
            .write(|db| health::note(db, name, worked_at, problem.as_deref(), now))?;
        if let Err(error) = done {
            eprintln!("BCA import: {error}");
            let text = format!("BCA sync failed: {error}");
            // If not even this can be saved, the file stays and is tried again.
            app.db.write(|db| tell(db, app, &[(text, None)]))?;
        }
        fs::remove_file(path).map_err(|error| Error::from(error).at(path.display()))?;
    }
    Ok(())
}

/// The files that are complete, the oldest first. Their names begin with the time. While one is written, its name begins
/// with a point.
fn waiting(inbox: &Path) -> Result<Vec<PathBuf>> {
    let folder = match fs::read_dir(inbox) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        folder => folder.map_err(|error| Error::from(error).at(inbox.display()))?,
    };
    let mut files = Vec::new();
    for file in folder {
        let file = file?;
        let name = file.file_name();
        let name = name.to_string_lossy();
        if file.file_type()?.is_file() && name.ends_with(".json") && !name.starts_with('.') {
            files.push(file.path());
        }
    }
    files.sort();
    Ok(files)
}

fn import(app: &App, path: &Path, is_newest: bool) -> Result<()> {
    let mut text = String::new();
    File::open(path)?.take(MAX_FILE).read_to_string(&mut text)?;
    let statement = Statement::parse(&text)?;
    // Everything or nothing, together with what is said about it.
    let changed = app.db.write(|db| {
        let owner = User::owner(db)?.ok_or("nobody has signed up in the app yet")?;
        let family = Family::find(db, owner.family_id)?;
        let is_changed = add(db, app, &family, &statement, is_newest)?;
        Ok(is_changed.then_some(family.id))
    })?;
    if let Some(family) = changed {
        app.live.changed(family);
    }
    Ok(())
}

/// Returns whether something was added.
fn add(
    db: &Connection,
    app: &App,
    family: &Family,
    statement: &Statement,
    is_newest: bool,
) -> Result<bool> {
    let settings = &app.config.bca;
    let after = match &settings.import_after {
        Ok(after) => *after,
        Err(error) => return Err(Error::Message(error.to_string())),
    };
    let account = bca::account(db, family.id, &settings.account)?;
    let rows = bca::new_rows(db, account.id, statement, after)?;
    let new: Vec<&New> = rows.iter().filter(|new| new.entry.is_none()).collect();
    let mut messages = Vec::new();
    let mut entries = Vec::new();
    // A withdrawal is a transfer, which has no category.
    let mut to_categorize = Vec::new();
    if settings.is_dry_run {
        if !new.is_empty() {
            messages.push((would_add(family, &account, &new), None));
        }
    } else {
        for one in &rows {
            let entry = match one.entry {
                Some(entry) => entry,
                None => {
                    let entry = save(db, family, &account, one)?;
                    entries.push(entry);
                    if !(one.row.is_withdrawal() && to_cash(db, family, entry)?) {
                        to_categorize.push(entry);
                    }
                    entry
                }
            };
            bca::remember(db, account.id, one, entry)?;
        }
        if !entries.is_empty() {
            gmail::apply_rules(db, family.id)?;
            // What the rules left without a category is for the AI.
            if app.ai.is_some() {
                gmail::categorize_later(db, family.id, &to_categorize)?;
            }
        }
        for &entry in &entries {
            let text = tools::describe(db, family, entry)?;
            messages.push((format!("Added from BCA\n{text}"), Some(entry)));
        }
    }
    // As it is with the new transactions.
    let account = Account::find(db, family.id, account.id)?.ok_or("the account is gone")?;
    if is_newest && (!new.is_empty() || !statement.agrees_with(account.balance)) {
        let missing = new.iter().map(|new| -new.row.amount).sum();
        let missing = (settings.is_dry_run && !new.is_empty()).then_some(missing);
        messages.push((balances(family, &account, statement, missing), None));
    }
    println!(
        "BCA import{}: new {}, recorded already {}, pending {}",
        if settings.is_dry_run { ", dry run" } else { "" },
        new.len(),
        rows.len() - new.len(),
        statement.pending
    );
    tell(db, app, &messages)?;
    Ok(!entries.is_empty())
}

/// The same way as the form for a new transaction.
fn save(db: &Connection, family: &Family, account: &Account, one: &New) -> Result<Id> {
    let name = one.row.name();
    let new = entry::New {
        account: account.id,
        date: one.row.date,
        name: &name,
        amount: one.row.amount,
        currency: &account.currency,
    };
    let notes = format!("Imported from BCA: {}", one.row.description);
    let changes = Changes {
        notes: Some(&notes),
        ..Changes::default()
    };
    transaction::add(db, family, &new, &changes)
}

/// Makes a transfer to the cash account of a transaction. False if there is no such account, or if the transaction is in
/// a transfer already, with one that somebody typed in.
fn to_cash(db: &Connection, family: &Family, entry: Id) -> Result<bool> {
    let Ok(cash) = bca::account(db, family.id, CASH) else {
        return Ok(false);
    };
    let side = Side::find(db, family.id, entry)?.ok_or("the new transaction is gone")?;
    if transfer::connect_new(db, &side, &cash)?.is_err() {
        return Ok(false);
    }
    sync::update(db, cash.id, family.today())?;
    Ok(true)
}

fn would_add(family: &Family, account: &Account, new: &[&New]) -> String {
    let currency = Currency::new(&account.currency, &family.locale);
    let mut text = format!(
        "BCA, dry run. Nothing was saved. Would add {} to {}:",
        new.len(),
        account.name
    );
    for (place, one) in new.iter().enumerate() {
        let sign = if one.row.amount < Amount::ZERO {
            "+"
        } else {
            "-"
        };
        let line = format!(
            "\n{} {sign}{} {}",
            one.row.date.strftime("%d %b"),
            one.row.amount.abs().format(&currency),
            one.row.name()
        );
        // With room for the last line.
        if text.chars().count() + line.chars().count() + 30 > MAX_REPLY {
            text += &format!("\nand {} more", new.len() - place);
            break;
        }
        text += &line;
    }
    text
}

/// The balance of the bank and the one of the app. `missing` is what a dry run did not add.
fn balances(
    family: &Family,
    account: &Account,
    statement: &Statement,
    missing: Option<Amount>,
) -> String {
    let currency = Currency::new(&account.currency, &family.locale);
    // Without cents.
    let show = |amount: Amount| amount.whole().format_with(&currency, 0);
    let mut text = format!(
        "BCA, {} to {}\nBank balance: {}",
        statement.from.strftime("%d %b"),
        statement.to.strftime("%d %b"),
        show(statement.balance)
    );
    text += &format!("\nApp balance: {}", show(account.balance));
    let balance = account.balance + missing.unwrap_or(Amount::ZERO);
    if missing.is_some() {
        text += &format!("\nApp balance with these: {}", show(balance));
    }
    text += &if statement.agrees_with(balance) {
        "\nThe balances agree.".to_owned()
    } else {
        format!(
            "\n⚠️ The balances differ by {}.",
            show((statement.balance.whole() - balance.whole()).abs())
        )
    };
    text
}

/// Leaves the messages for the bot, which sends them to everybody who may use it. Without a bot there is only the log.
fn tell(db: &Connection, app: &App, messages: &[Message]) -> Result<()> {
    let Ok(Some(settings)) = &app.config.telegram else {
        return Ok(());
    };
    for &chat in &settings.allowed {
        for (text, entry) in messages {
            telegram::announce(db, settings.bot, chat, text, *entry)?;
        }
    }
    Ok(())
}
