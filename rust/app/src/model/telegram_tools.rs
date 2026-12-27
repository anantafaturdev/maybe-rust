//! What the assistant can do in Telegram: everything that it can look up in the chat of the web pages, and adding, changing
//! and deleting transactions. All texts about a transaction are made here, from what the database has.

use jiff::civil::Date;
use rusqlite::Connection;
use serde_json::{Value, json};

use super::account::Account;
use super::assistant;
use super::balance_sheet::BalanceSheet;
use super::entry::{Entry, Kind};
use super::expense::{Choices, Expense, Wanted, times_in};
use super::family::Family;
use super::telegram::{self, Action, Kept};
use super::transaction::{self, Filter, UNCATEGORIZED};
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Currency};

/// Telegram takes 4,096 letters.
pub const MAX_REPLY: usize = 3500;
/// For /today.
const LISTED: usize = 40;
const ON_THE_WEB: &str =
    "This belongs to a transfer. It cannot be changed or deleted here, only in the web app";
const NOT_A_TRANSACTION: &str =
    "This is a valuation or a trade. It cannot be changed or deleted here, only in the web app";

pub fn instructions(family: &Family, sent: Date) -> String {
    let more = include_str!("../data/ai_telegram.txt")
        .replace("{today}", &family.today().to_string())
        .replace("{sent}", &sent.to_string())
        .replace("{weekday}", &sent.strftime("%A").to_string());
    assistant::instructions(family) + &more
}

/// The functions of the web chat, and three more.
pub fn tools(db: &Connection, family: &Family) -> Result<Vec<Value>> {
    let choices = Choices::load(db, family.id)?;
    let text = |description: &str| json!({ "type": "string", "description": description });
    let one_of = |description: &str, mut names: Vec<&str>| {
        names.sort_unstable();
        names.dedup();
        json!({ "type": "string", "description": description, "enum": names })
    };
    let id = text("The id from get_transactions");
    let amount = "Exactly as the person wrote it in the last message, such as 25k";
    let currency = "ISO code, only if the message names a currency";
    let category = "The best one. Prefer a subcategory. It must be for the same kind";
    let kind = json!({ "type": "string", "enum": ["expense", "income"], "description": "income is money that came in" });
    let mut tools = assistant::tools(db, family)?;
    tools.push(assistant::tool(
        "create_transaction",
        "Saves one new expense or income at once. The app shows the person what was saved, with a button to undo it.",
        json!({
            "amount": text(amount),
            "currency": text(currency),
            "kind": kind,
            "name": text("Short, such as Lunch, without the amount, the date and the account"),
            "date": text("YYYY-MM-DD. Leave it out if the message names no day"),
            "account": one_of("Leave it out if the message names none", choices.account_names()),
            "category": one_of(category, choices.category_names()),
        }),
        &["amount", "kind", "name"],
    ));
    tools.push(assistant::tool(
        "update_transaction",
        "Asks the person to confirm changes to a transaction. Nothing changes before that. Give only what is to be different.",
        json!({
            "id": id,
            "amount": text(amount),
            "currency": text(currency),
            "kind": kind,
            "name": text("The new name"),
            "date": text("YYYY-MM-DD"),
            "account": one_of("The account to move it to", choices.account_names()),
            "category": one_of(category, choices.category_names()),
        }),
        &["id"],
    ));
    tools.push(assistant::tool(
        "delete_transaction",
        "Asks the person to confirm that a transaction is deleted. Nothing is deleted before that.",
        json!({ "id": id }),
        &["id"],
    ));
    Ok(tools)
}

/// Whether a function changes something, or asks to.
pub fn is_action(name: &str) -> bool {
    matches!(
        name,
        "create_transaction" | "update_transaction" | "delete_transaction"
    )
}

pub fn look_up(db: &Connection, family: &Family, name: &str, arguments: &str) -> Result<Value> {
    if name == "get_transactions" {
        let arguments = assistant::read_arguments(name, arguments)?;
        return assistant::detailed_transactions(db, family, &arguments);
    }
    assistant::call(db, family, family.today(), name, arguments)
}

/// What somebody wrote, and when.
pub struct Said<'a> {
    pub text: &'a str,
    pub on: Date,
}

/// Does or prepares what the model wants, with the message for the person. `known` are the amounts that this message
/// added already. An error says what is not clear, and then nothing may be saved.
pub fn act(
    db: &Connection,
    family: &Family,
    said: &Said<'_>,
    known: &mut Vec<Amount>,
    name: &str,
    arguments: &str,
) -> Result<Action> {
    let arguments = assistant::read_arguments(name, arguments)?;
    let choices = Choices::load(db, family.id)?;
    let today = family.today();
    if name == "create_transaction" {
        let expense = choices.expense(&arguments, said.text, &family.locale, said.on, today)?;
        return create(db, family, said, known, &expense);
    }
    let id = arguments.get("id").and_then(Value::as_str).unwrap_or("");
    let entry = match id.parse() {
        Ok(id) => Entry::find(db, family.id, id)?,
        Err(()) => None,
    };
    let entry =
        entry.ok_or("There is no transaction with this id. Use get_transactions to find it")?;
    if let Some(problem) = refusal(&entry) {
        return Err(problem.into());
    }
    let before = facts(db, family, &entry)?;
    let mut action = Action {
        kind: telegram::Kind::Delete,
        entry: entry.id,
        seen: Some(fingerprint(&entry)),
        wanted: None,
        outcome: None,
        text: format!(
            "Delete this transaction?\n{}\n\nNothing is deleted until you press Confirm.",
            lines(&before)
        ),
    };
    if name == "update_transaction" {
        let wanted = choices.changes(&arguments, said.text, &family.locale, &entry, today)?;
        let after = with_changes(db, family, &entry, &wanted)?;
        if wanted.is_nothing() || after == before {
            return Err("Nothing would be different".into());
        }
        let compared: Vec<String> = before
            .iter()
            .zip(&after)
            .map(|((name, old), (_, new))| {
                if old == new {
                    format!("{name}: {old}")
                } else {
                    format!("{name}: {old} → {new}")
                }
            })
            .collect();
        action.kind = telegram::Kind::Update;
        action.wanted = Some(wanted.to_json().to_string());
        action.outcome = Some(lines(&after));
        action.text = format!(
            "Change this transaction?\n{}\n\nNothing is changed until you press Confirm.",
            compared.join("\n")
        );
    }
    Ok(action)
}

fn create(
    db: &Connection,
    family: &Family,
    said: &Said<'_>,
    known: &mut Vec<Amount>,
    expense: &Expense,
) -> Result<Action> {
    let used = known.iter().filter(|amount| **amount == expense.amount);
    if used.count() >= times_in(said.text, expense.amount, &expense.currency) {
        return Err("This amount of the message is saved already. Do not save it again".into());
    }
    let id = expense.save(db, family)?;
    let entry = Entry::find(db, family.id, id)?.ok_or("the new transaction is gone")?;
    known.push(expense.amount);
    let kind = if entry.amount < Amount::ZERO {
        "Income"
    } else {
        "Expense"
    };
    // The first line says the kind.
    let facts = facts(db, family, &entry)?;
    let facts = facts.get(1..).unwrap_or_default();
    Ok(Action {
        kind: telegram::Kind::Create,
        entry: id,
        seen: None,
        wanted: None,
        outcome: None,
        text: format!("{kind} saved\n{}", lines(facts)),
    })
}

/// Why this one is left alone.
fn refusal(entry: &Entry) -> Option<&'static str> {
    match &entry.kind {
        Kind::Transaction { kind, transfer, .. } => {
            (transfer.is_some() || transaction::is_transfer(kind)).then_some(ON_THE_WEB)
        }
        Kind::Trade | Kind::Valuation { .. } => Some(NOT_A_TRANSACTION),
    }
}

type Fact = (&'static str, String);

fn lines(facts: &[Fact]) -> String {
    let lines: Vec<String> = facts
        .iter()
        .map(|(name, value)| format!("{name}: {value}"))
        .collect();
    lines.join("\n")
}

/// What people see of a transaction.
fn facts(db: &Connection, family: &Family, entry: &Entry) -> Result<Vec<Fact>> {
    let account = Account::find(db, family.id, entry.account)?.ok_or("the account is gone")?;
    let kind = if entry.amount < Amount::ZERO {
        "Income"
    } else {
        "Expense"
    };
    let currency = Currency::new(&entry.currency, &family.locale);
    Ok(vec![
        ("Type", kind.into()),
        ("Account", account.name),
        ("Category", category_of(entry).to_owned()),
        ("Amount", entry.amount.abs().format(&currency)),
        ("Date", entry.date.strftime("%a, %d %b %Y").to_string()),
        ("Name", entry.name.clone()),
    ])
}

/// What people see of a transaction that something else added.
pub fn describe(db: &Connection, family: &Family, id: Id) -> Result<String> {
    let entry = Entry::find(db, family.id, id)?.ok_or("the new transaction is gone")?;
    Ok(lines(&facts(db, family, &entry)?))
}

fn category_of(entry: &Entry) -> &str {
    match &entry.kind {
        Kind::Transaction {
            category: Some(category),
            ..
        } => &category.name,
        _ => UNCATEGORIZED,
    }
}

/// Everything that somebody can change about a transaction, to notice that they did.
fn fingerprint(entry: &Entry) -> String {
    let id = |id: Option<Id>| id.map(|id| id.to_string());
    let (kind, category, merchant, transfer) = match &entry.kind {
        Kind::Transaction {
            kind,
            category,
            merchant,
            transfer,
        } => (
            kind.as_str(),
            id(category.as_ref().map(|category| category.id)),
            id(*merchant),
            id(transfer.as_ref().map(|transfer| transfer.id)),
        ),
        _ => ("", None, None, None),
    };
    json!([
        entry.account.to_string(),
        entry.date.to_string(),
        entry.name,
        entry.amount.to_string(),
        entry.currency,
        entry.notes,
        entry.excluded,
        kind,
        category,
        merchant,
        transfer
    ])
    .to_string()
}

/// How a transaction would be with the changes. Makes them like the form does, reads the result, and takes them back.
fn with_changes(
    db: &Connection,
    family: &Family,
    entry: &Entry,
    wanted: &Wanted,
) -> Result<Vec<Fact>> {
    db.execute_batch("SAVEPOINT with_changes")?;
    let changed = (|| {
        wanted.changes().save(db, family.id, entry)?;
        let entry = Entry::find(db, family.id, entry.id)?.ok_or("the transaction is gone")?;
        facts(db, family, &entry)
    })();
    db.execute_batch("ROLLBACK TO with_changes; RELEASE with_changes")?;
    changed
}

/// Undoes a new transaction. Returns what to say.
pub fn undo(db: &Connection, family: &Family, id: Id) -> Result<Option<String>> {
    let Some(entry) = Entry::find(db, family.id, id)? else {
        return Ok(None);
    };
    transaction::delete(db, family, &entry)?;
    let currency = Currency::new(&entry.currency, &family.locale);
    let amount = entry.amount.abs().format(&currency);
    Ok(Some(format!(
        "Undone: {}, {amount}, was deleted.",
        entry.name
    )))
}

/// Does what somebody confirmed, if the transaction is still as it was shown. The error is what to say otherwise, and
/// then nothing was changed.
pub fn confirm(db: &Connection, family: &Family, kept: &Kept) -> Result<Result<String, String>> {
    let action = &kept.action;
    let refused = |why: &str| Ok(Err(format!("{why}, so nothing was changed. Ask me again.")));
    if kept.is_old() {
        return refused("This was not confirmed in time");
    }
    let Some(entry) = Entry::find(db, family.id, action.entry)? else {
        return refused("The transaction does not exist anymore");
    };
    if action.seen.as_deref() != Some(&fingerprint(&entry)) || refusal(&entry).is_some() {
        return refused("The transaction was changed in the meantime");
    }
    if action.kind == telegram::Kind::Delete {
        let before = lines(&facts(db, family, &entry)?);
        transaction::delete(db, family, &entry)?;
        return Ok(Ok(format!("Deleted\n{before}")));
    }
    let wanted = action.wanted.as_deref().unwrap_or("");
    let wanted = serde_json::from_str(wanted).unwrap_or(Value::Null);
    let wanted = Wanted::from_json(&wanted).ok_or("the changes cannot be read")?;
    // The account or the category can be gone, or have another name.
    let after = lines(&with_changes(db, family, &entry, &wanted)?);
    if action.outcome.as_deref() != Some(&after) {
        return refused("Its new account or category was changed in the meantime");
    }
    transaction::change(db, family, &entry, &wanted.changes())?;
    let entry = Entry::find(db, family.id, entry.id)?.ok_or("the transaction is gone")?;
    Ok(Ok(format!(
        "Changed\n{}",
        lines(&facts(db, family, &entry)?)
    )))
}

/// The answer to /today.
pub fn day(db: &Connection, family: &Family) -> Result<String> {
    let today = family.today();
    let date = today.to_string();
    let filter = Filter::new(|field| {
        let is_date = matches!(field, "q[start_date]" | "q[end_date]");
        is_date.then_some(date.as_str()).into_iter()
    });
    let title = today.strftime("%a, %d %b %Y");
    let totals = transaction::exact_totals(db, family, &filter)?;
    if totals.count == 0 {
        return Ok(format!("{title}\nThere are no transactions today."));
    }
    let accounts = Account::all_in(db, family.id)?;
    let mut text = format!("{title}\n\n");
    let mut shown = 0;
    for entry in transaction::list(db, family.id, &filter, 0, LISTED)? {
        let account = accounts.iter().find(|account| account.id == entry.account);
        let account = account.map_or("", |account| account.name.as_str());
        let currency = Currency::new(&entry.currency, &family.locale);
        let sign = if entry.amount < Amount::ZERO { "+" } else { "" };
        let amount = entry.amount.abs().format(&currency);
        let note = match refusal(&entry) {
            Some(_) => "transfer",
            None => category_of(&entry),
        };
        let line = format!("• {}: {sign}{amount} ({account}, {note})\n", entry.name);
        if text.chars().count() + line.chars().count() > MAX_REPLY - 500 {
            break;
        }
        text += &line;
        shown += 1;
    }
    if shown < totals.count {
        text += &format!(
            "… and {} more. The totals are about all {}.\n",
            totals.count - shown,
            totals.count
        );
    }
    let currency = Currency::new(&family.currency, &family.locale);
    text += &format!(
        "\nExpenses: {}\nIncome: {}",
        totals.expense.format(&currency),
        totals.income.format(&currency)
    );
    if !totals.missing.is_empty() {
        text += &format!(
            "\nThe totals are not exact, because there is no exchange rate for {}.",
            totals.missing.currencies().join(", ")
        );
    }
    Ok(text)
}

/// The answer to /balance.
pub fn balances(db: &Connection, family: &Family) -> Result<String> {
    let sheet = BalanceSheet::load(db, family, family.today())?;
    let mut text = String::new();
    for (_, _, side) in sheet.sides() {
        for row in side.groups.iter().flat_map(|group| &group.accounts) {
            let account = &row.account;
            let currency = Currency::new(&account.currency, &family.locale);
            let sign = if account.kind.is_liability {
                " (debt)"
            } else {
                ""
            };
            let balance = account.balance.format(&currency);
            text += &format!("{}{sign}: {balance}\n", account.name);
        }
    }
    if text.is_empty() {
        return Ok("There are no accounts yet.".into());
    }
    if text.chars().count() > MAX_REPLY {
        text = text.chars().take(MAX_REPLY).collect();
        text += "…\n";
    }
    let net_worth = sheet.net_worth().format(&sheet.currency);
    Ok(format!("{text}\nNet worth: {net_worth}"))
}
