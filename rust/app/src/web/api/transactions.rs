//! `/api/v1/transactions`. The id of a transaction is that of its row in `transactions`, not of its entry.

use axum::http::StatusCode;
use axum::response::Response;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::ToSql};
use serde_json::{Map, Value, json};

use super::super::request::Request;
use super::super::transactions::{STILL_USED, is_still_used};
use super::{Caller, answer, handle, iso, not_found, page_of, pagination, problem, within};
use crate::error::Result;
use crate::id::Id;
use crate::model::account::{self, Account};
use crate::model::entry::{self, Entry, Kind};
use crate::model::family::Family;
use crate::model::transaction::Changes;
use crate::model::{sync, valuation};
use crate::money::{Amount, Currency};

const MISSING: &str = "Transaction not found";

/// The conditions that the address asks for, with the values for them.
struct Conditions {
    sql: Vec<String>,
    values: Vec<Box<dyn ToSql>>,
}

impl Conditions {
    fn add(&mut self, sql: &str, value: impl ToSql + 'static) {
        self.sql.push(sql.to_owned());
        self.values.push(Box::new(value));
    }

    /// `column` must be one of the ids. Text that is no id matches nothing.
    fn one_of<'a>(&mut self, column: &str, given: impl Iterator<Item = &'a str>) {
        let given: Vec<&str> = given.filter(|text| !text.is_empty()).collect();
        if given.is_empty() {
            return;
        }
        let ids: Vec<Id> = given.iter().filter_map(|text| text.parse().ok()).collect();
        let places = vec!["?"; ids.len()].join(", ");
        self.sql
            .push(column.replace("IN ()", &format!("IN ({places})")));
        for id in ids {
            self.values.push(Box::new(id));
        }
    }

    /// None if a date cannot be read.
    fn of(request: &Request, family: Id) -> Option<Self> {
        let mut found = Self {
            sql: Vec::new(),
            values: Vec::new(),
        };
        found.add("a.family_id = ?", family);
        found.sql.push("a.status IN ('draft', 'active')".to_owned());
        let both =
            |one: &'static str, many: &'static str| request.all(one).chain(request.all(many));
        found.one_of("e.account_id IN ()", request.all("account_id"));
        found.one_of("e.account_id IN ()", request.all("account_ids[]"));
        found.one_of("t.category_id IN ()", both("category_id", "category_ids[]"));
        found.one_of("t.merchant_id IN ()", both("merchant_id", "merchant_ids[]"));
        found.one_of(
            "EXISTS (SELECT 1 FROM taggings g WHERE g.taggable_type = 'Transaction'
                     AND g.taggable_id = t.id AND g.tag_id IN ())",
            request.all("tag_ids[]"),
        );
        for (name, condition) in [("start_date", "e.date >= ?"), ("end_date", "e.date <= ?")] {
            let text = request.text(name);
            if !text.is_empty() {
                found.add(condition, text.parse::<Date>().ok()?.to_string());
            }
        }
        for (name, condition) in [
            ("min_amount", "e.amount >= ?"),
            ("max_amount", "e.amount <= ?"),
        ] {
            let text = request.text(name);
            if !text.is_empty() {
                found.add(condition, Amount::plain(text).unwrap_or(Amount::ZERO));
            }
        }
        match request.text("type").to_ascii_lowercase().as_str() {
            "income" => found.sql.push("e.amount < 0".to_owned()),
            "expense" => found.sql.push("e.amount > 0".to_owned()),
            _ => {}
        }
        let search = request.text("search");
        if !search.is_empty() {
            found.sql.push(
                "(e.name LIKE ? ESCAPE '\\' OR e.notes LIKE ? ESCAPE '\\' OR m.name LIKE ? ESCAPE '\\')"
                    .to_owned(),
            );
            for _ in 0..3 {
                found.values.push(Box::new(format!("%{search}%")));
            }
        }
        Some(found)
    }
}

const TABLES: &str = "entries e
    JOIN accounts a ON a.id = e.account_id
    JOIN transactions t ON e.entryable_type = 'Transaction' AND t.id = e.entryable_id
    LEFT JOIN merchants m ON m.id = t.merchant_id";

pub fn index(request: &mut Request) -> Result<Response> {
    handle(request, |request, caller| {
        if let Err(refusal) = caller.may(false) {
            return Ok(*refusal);
        }
        let family = &caller.family;
        let (page, per_page) = page_of(request, 25);
        let Some(conditions) = Conditions::of(request, family.id) else {
            return Ok(problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_server_error",
                "Error: invalid date",
            ));
        };
        let condition = conditions.sql.join(" AND ");
        let mut values = conditions.values;
        let body = request.app.db.read(|db| {
            let total: u32 = db.query_row(
                &format!("SELECT count(*) FROM {TABLES} WHERE {condition}"),
                params_from_iter(&values),
                |row| row.get(0),
            )?;
            let page = within(page, per_page, total as usize);
            for number in [per_page, (page - 1).saturating_mul(per_page)] {
                values.push(Box::new(i64::try_from(number).unwrap_or(i64::MAX)));
            }
            let mut statement = db.prepare(&format!(
                "SELECT e.id FROM {TABLES} WHERE {condition}
                 ORDER BY e.date DESC, e.created_at DESC, e.id LIMIT ? OFFSET ?"
            ))?;
            let rows = statement.query_map(params_from_iter(&values), |row| row.get(0))?;
            let ids: Vec<Id> = rows.collect::<rusqlite::Result<_>>()?;
            let shown = Entry::list(db, &ids)?
                .iter()
                .map(|entry| shown(db, family, entry))
                .collect::<Result<Vec<_>>>()?;
            let pagination = pagination(page, per_page, total as usize);
            Ok(json!({ "transactions": shown, "pagination": pagination }))
        })?;
        Ok(answer(StatusCode::OK, &body))
    })
}

/// The entry of the transaction in the address, if it is one of the household.
fn find(db: &Connection, request: &Request, family: Id) -> Result<Option<Entry>> {
    let Ok(id) = request.text("id").parse::<Id>() else {
        return Ok(None);
    };
    let entry: Option<Id> = db
        .query_row(
            "SELECT e.id FROM entries e JOIN accounts a ON a.id = e.account_id
             WHERE e.entryable_type = 'Transaction' AND e.entryable_id = ?1 AND a.family_id = ?2",
            params![id, family],
            |row| row.get(0),
        )
        .optional()?;
    match entry {
        Some(entry) => Entry::find(db, family, entry),
        None => Ok(None),
    }
}

/// A transaction as the API shows it.
fn shown(db: &Connection, family: &Family, entry: &Entry) -> Result<Value> {
    let money = |amount: Amount, code: &str| amount.format(&Currency::new(code, &family.locale));
    let shown_account = |id: Id, name: String, kind: &str| -> rusqlite::Result<Value> {
        let kind = account::Kind::by_name(kind).map(|kind| kind.key);
        Ok(json!({ "id": id.to_string(), "name": name, "account_type": kind }))
    };
    let mut statement = db.prepare_cached(
        "SELECT t.created_at, t.updated_at, c.id, c.name, c.classification, c.color, c.lucide_icon, m.id, m.name,
                a.id, a.name, a.accountable_type
         FROM transactions t JOIN accounts a ON a.id = ?2
         LEFT JOIN categories c ON c.id = t.category_id LEFT JOIN merchants m ON m.id = t.merchant_id
         WHERE t.id = ?1",
    )?;
    let (created_at, updated_at, category, merchant, account) =
        statement.query_row(params![entry.detail, entry.account], |row| {
            let category = match row.get::<_, Option<Id>>(2)? {
                None => Value::Null,
                Some(id) => json!({
                    "id": id.to_string(),
                    "name": row.get::<_, String>(3)?,
                    "classification": row.get::<_, String>(4)?,
                    "color": row.get::<_, Option<String>>(5)?,
                    "icon": row.get::<_, Option<String>>(6)?,
                }),
            };
            let merchant = match row.get::<_, Option<Id>>(7)? {
                None => Value::Null,
                Some(id) => json!({ "id": id.to_string(), "name": row.get::<_, String>(8)? }),
            };
            let kind: String = row.get(11)?;
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                category,
                merchant,
                shown_account(row.get(9)?, row.get(10)?, &kind)?,
            ))
        })?;
    let mut statement = db.prepare_cached(
        "SELECT t.id, t.name, t.color FROM taggings g JOIN tags t ON t.id = g.tag_id
         WHERE g.taggable_type = 'Transaction' AND g.taggable_id = ? ORDER BY g.created_at, g.rowid",
    )?;
    let tags = statement
        .query_map([entry.detail], |row| {
            Ok(json!({
                "id": row.get::<_, Id>(0)?.to_string(),
                "name": row.get::<_, String>(1)?,
                "color": row.get::<_, Option<String>>(2)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let transfer = match &entry.kind {
        Kind::Transaction {
            transfer: Some(transfer),
            ..
        } => {
            let side = |column: &str| -> Result<(Id, Amount, String)> {
                Ok(db.query_row(
                    &format!(
                        "SELECT e.account_id, e.amount, e.currency FROM transfers x
                         JOIN entries e ON e.entryable_type = 'Transaction' AND e.entryable_id = x.{column}
                         WHERE x.id = ?"
                    ),
                    [transfer.id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )?)
            };
            let inflow = side("inflow_transaction_id")?;
            let other = if transfer.is_inflow {
                side("outflow_transaction_id")?.0
            } else {
                inflow.0
            };
            json!({
                "id": transfer.id.to_string(),
                "amount": money(inflow.1.abs(), &inflow.2),
                "currency": inflow.2,
                "other_account": db.query_row(
                    "SELECT name, accountable_type FROM accounts WHERE id = ?",
                    [other],
                    |row| shown_account(other, row.get(0)?, &row.get::<_, String>(1)?),
                )?,
            })
        }
        _ => Value::Null,
    };
    Ok(json!({
        "id": entry.detail.to_string(),
        "date": entry.date.to_string(),
        "amount": money(entry.amount, &entry.currency),
        "currency": entry.currency,
        "name": entry.name,
        "notes": Some(&entry.notes).filter(|notes| !notes.is_empty()),
        "classification": if entry.amount < Amount::ZERO { "income" } else { "expense" },
        "account": account,
        "category": category,
        "merchant": merchant,
        "tags": tags,
        "transfer": transfer,
        "created_at": iso(&created_at),
        "updated_at": iso(&updated_at),
    }))
}

pub fn show(request: &mut Request) -> Result<Response> {
    handle(request, |request, caller| {
        if let Err(refusal) = caller.may(false) {
            return Ok(*refusal);
        }
        let family = &caller.family;
        let found = request.app.db.read(|db| {
            let entry = find(db, request, family.id)?;
            entry.map(|entry| shown(db, family, &entry)).transpose()
        })?;
        Ok(match found {
            Some(body) => answer(StatusCode::OK, &body),
            None => not_found(MISSING),
        })
    })
}

/// What was sent under `transaction`, with everything that is empty left out.
struct Sent<'a>(&'a Map<String, Value>);

impl<'a> Sent<'a> {
    fn of(request: &'a Request) -> Option<Self> {
        request.json()?.get("transaction")?.as_object().map(Self)
    }

    /// Text, also if it was sent as a number.
    fn text(&self, name: &str) -> Option<String> {
        match self.0.get(name)? {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            Value::Bool(value) => Some(value.to_string()),
            _ => None,
        }
    }

    fn filled(&self, name: &str) -> Option<String> {
        self.text(name).filter(|text| !text.trim().is_empty())
    }

    fn id(&self, name: &str) -> Option<Option<Id>> {
        self.filled(name)?.parse().ok().map(Some)
    }

    fn tags(&self) -> Option<Vec<Id>> {
        let list = self.0.get("tag_ids")?.as_array()?;
        let ids = list.iter().filter_map(|id| id.as_str()?.parse().ok());
        Some(ids.collect::<Vec<_>>()).filter(|ids| !ids.is_empty())
    }

    /// Income is negative and an expense positive, whatever sign was sent.
    fn amount(&self) -> Amount {
        let text = self.text("amount").unwrap_or_default();
        let amount = Amount::plain(&text).unwrap_or(Amount::ZERO);
        let nature = self.text("nature").unwrap_or_default();
        match nature.to_ascii_lowercase().as_str() {
            "income" | "inflow" => -amount.abs(),
            "expense" | "outflow" => amount.abs(),
            _ => amount,
        }
    }

    /// The name, which may also be sent as `description`.
    fn name(&self) -> Option<String> {
        self.text("name").or_else(|| self.text("description"))
    }
}

fn invalid(message: &str, errors: &[String]) -> Response {
    let body = json!({ "error": "validation_failed", "message": message, "errors": errors });
    answer(StatusCode::UNPROCESSABLE_ENTITY, &body)
}

fn bad_request() -> Response {
    problem(
        StatusCode::BAD_REQUEST,
        "bad_request",
        "Required parameters are missing or invalid",
    )
}

/// What is wrong with a date that was sent.
fn date_problem(text: Option<&str>, family: &Family) -> std::result::Result<Date, String> {
    let date = text.and_then(|text| text.parse::<Date>().ok());
    match date {
        None => Err("Date can't be blank".to_owned()),
        Some(date) if valuation::is_too_old(date, family.today()) => {
            Err("Date is too old".to_owned())
        }
        Some(date) => Ok(date),
    }
}

pub fn create(request: &mut Request) -> Result<Response> {
    handle(request, |request, caller| {
        if let Err(refusal) = caller.may(true) {
            return Ok(*refusal);
        }
        let Some(sent) = Sent::of(request) else {
            return Ok(bad_request());
        };
        let family = &caller.family;
        let Some(account) = sent.filled("account_id") else {
            let message = "Account ID is required";
            return Ok(invalid(message, &[message.to_owned()]));
        };
        let account = match account.parse::<Id>() {
            Ok(id) => request.app.db.read(|db| Account::find(db, family.id, id))?,
            Err(_) => None,
        };
        let Some(account) = account else {
            return Ok(not_found("Account not found"));
        };
        let date = date_problem(sent.text("date").as_deref(), family);
        let name = sent.name().filter(|name| !name.trim().is_empty());
        let (date, name) = match (date, name) {
            (Ok(date), Some(name)) => (date, name),
            (date, name) => {
                let mut errors: Vec<String> = date.err().into_iter().collect();
                if name.is_none() {
                    errors.push("Name can't be blank".to_owned());
                }
                return Ok(invalid("Transaction could not be created", &errors));
            }
        };
        let currency = sent
            .filled("currency")
            .unwrap_or_else(|| family.currency.clone());
        let notes = sent.text("notes");
        let new = entry::New {
            account: account.id,
            date,
            name: &name,
            amount: sent.amount(),
            currency: &currency,
        };
        let changes = Changes {
            notes: notes.as_deref(),
            category: sent.id("category_id"),
            merchant: sent.id("merchant_id"),
            tags: sent.tags(),
            ..Changes::default()
        };
        let body = request.app.db.write(|db| {
            let (id, _) = new.transaction(db, "standard")?;
            let entry = Entry::find(db, family.id, id)?.ok_or("the new transaction is gone")?;
            changes.save(db, family.id, &entry)?;
            sync::update_and_match(db, account.id, family)?;
            let entry = Entry::find(db, family.id, id)?.ok_or("the new transaction is gone")?;
            shown(db, family, &entry)
        })?;
        Ok(answer(StatusCode::CREATED, &body))
    })
}

pub fn update(request: &mut Request) -> Result<Response> {
    handle(request, |request, caller: &Caller| {
        if let Err(refusal) = caller.may(true) {
            return Ok(*refusal);
        }
        let family = &caller.family;
        let Some(old) = request.app.db.read(|db| find(db, request, family.id))? else {
            return Ok(not_found(MISSING));
        };
        let Some(sent) = Sent::of(request) else {
            return Ok(bad_request());
        };
        let name = sent.name();
        let notes = sent.text("notes");
        let date = sent
            .text("date")
            .map(|date| date_problem(Some(&date), family))
            .transpose();
        let mut errors: Vec<String> = date.as_ref().err().into_iter().cloned().collect();
        if name.as_ref().is_some_and(|name| name.trim().is_empty()) {
            errors.push("Name can't be blank".to_owned());
        }
        if !errors.is_empty() {
            return Ok(invalid("Transaction could not be updated", &errors));
        }
        let changes = Changes {
            name: name.as_deref(),
            date: date.ok().flatten(),
            amount: sent.filled("amount").map(|_| sent.amount()),
            notes: notes.as_deref(),
            category: sent.id("category_id"),
            merchant: sent.id("merchant_id"),
            tags: sent.tags(),
            ..Changes::default()
        };
        let body = request.app.db.write(|db| {
            changes.save(db, family.id, &old)?;
            if changes.moves_money() {
                sync::update_and_match(db, old.account, family)?;
            }
            let entry = Entry::find(db, family.id, old.id)?.ok_or("the transaction is gone")?;
            shown(db, family, &entry)
        })?;
        Ok(answer(StatusCode::OK, &body))
    })
}

pub fn delete(request: &mut Request) -> Result<Response> {
    handle(request, |request, caller| {
        if let Err(refusal) = caller.may(true) {
            return Ok(*refusal);
        }
        let family = &caller.family;
        let deleted = request.app.db.write(|db| {
            let entry = find(db, request, family.id)?;
            if let Some(entry) = &entry {
                entry.delete(db)?;
                sync::update_and_match(db, entry.account, family)?;
            }
            Ok(entry.is_some())
        });
        Ok(match deleted {
            Ok(true) => answer(
                StatusCode::OK,
                &json!({ "message": "Transaction deleted successfully" }),
            ),
            Ok(false) => not_found(MISSING),
            Err(error) if is_still_used(&error) => invalid(STILL_USED, &[STILL_USED.to_owned()]),
            Err(error) => return Err(error),
        })
    })
}
