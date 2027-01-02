//! Transactions of all accounts together: finding, adding up, ordering and changing them.

use form_urlencoded::Serializer;
use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, ToSql, params, params_from_iter};

use super::account::lock;
use super::entry::{self, Entry, Kind, typed_amount};
use super::exchange_rate::Missing;
use super::family::Family;
use super::{now, sync, valuation};
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Rate};

pub const UNCATEGORIZED: &str = "Uncategorized";
/// These only move money. They count neither as income nor as an expense.
const MOVEMENTS: &str = "('funds_movement', 'cc_payment')";
const TRANSFERS: &str = "('funds_movement', 'cc_payment', 'loan_payment')";

/// Whether a transaction of this kind belongs to a transfer.
pub fn is_transfer(kind: &str) -> bool {
    matches!(kind, "funds_movement" | "cc_payment" | "loan_payment")
}

/// What the list shows, as in the address of the page. Several values of one field mean "one of these".
#[derive(Clone, Default)]
pub struct Filter {
    fields: Vec<(&'static str, String)>,
}

const SEARCH: &str = "q[search]";
pub const START: &str = "q[start_date]";
pub const END: &str = "q[end_date]";
const AMOUNT: &str = "q[amount]";
const OPERATOR: &str = "q[amount_operator]";
pub const TYPES: &str = "q[types][]";
const ACCOUNTS: &str = "q[accounts][]";
const ACCOUNT_IDS: &str = "q[account_ids][]";
pub const CATEGORIES: &str = "q[categories][]";
const MERCHANTS: &str = "q[merchants][]";

const SINGLE: [&str; 5] = [SEARCH, START, END, AMOUNT, OPERATOR];
const SEVERAL: [&str; 5] = [TYPES, ACCOUNTS, ACCOUNT_IDS, CATEGORIES, MERCHANTS];

impl Filter {
    /// Takes over what is known and not empty.
    pub fn new<'a, I: Iterator<Item = &'a str>>(sent: impl Fn(&'static str) -> I) -> Self {
        let mut filter = Self::default();
        for name in SINGLE {
            let value = sent(name).last().map(str::trim);
            let value = value.filter(|value| !value.is_empty());
            filter
                .fields
                .extend(value.map(|value| (name, value.to_owned())));
        }
        for name in SEVERAL {
            for value in sent(name).filter(|value| !value.is_empty()) {
                if !filter.has(name, value) {
                    filter.fields.push((name, value.to_owned()));
                }
            }
        }
        // How to compare means nothing without an amount.
        if filter.get(AMOUNT).is_none() {
            filter.fields.retain(|(name, _)| *name != OPERATOR);
        }
        filter
    }

    /// For links to the list. The names are those of the constants above.
    pub fn of(fields: Vec<(&'static str, String)>) -> Self {
        Self { fields }
    }

    /// The address of the list with this filter.
    pub fn path(&self) -> String {
        let mut query = Serializer::new(String::new());
        format!(
            "/transactions?{}",
            query.extend_pairs(self.fields()).finish()
        )
    }

    /// Names of form fields, with their values.
    pub fn fields(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.fields
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    pub fn has(&self, name: &str, value: &str) -> bool {
        self.fields()
            .any(|(known, other)| known == name && other == value)
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.fields()
            .find_map(|(known, value)| (known == name).then_some(value))
    }

    fn all(&self, name: &str) -> Vec<&str> {
        self.fields()
            .filter(|(known, _)| *known == name)
            .map(|(_, value)| value)
            .collect()
    }

    /// The same without one value. The comparison goes with its amount.
    pub fn without(&self, name: &str, value: &str) -> Self {
        let mut filter = self.clone();
        filter.fields.retain(|(known, other)| {
            !(*known == name && other == value) && !(name == AMOUNT && *known == OPERATOR)
        });
        filter
    }

    /// The same, from the first day of this month until today. `None` if it already has a date.
    pub fn month_to_date(&self, today: Date) -> Option<Self> {
        let dates = [START, END].into_iter().filter_map(|name| self.get(name));
        if dates.into_iter().any(|date| date.parse::<Date>().is_ok()) {
            return None;
        }
        let mut filter = self.clone();
        // What is not a date would otherwise be read instead of the ones added here.
        filter
            .fields
            .retain(|(name, _)| *name != START && *name != END);
        filter
            .fields
            .push((START, today.first_of_month().to_string()));
        filter.fields.push((END, today.to_string()));
        Some(filter)
    }

    /// The condition for accounts `a`, entries `e` and transactions `t`, with its values.
    fn condition(&self, family: Id) -> Result<(String, Vec<Box<dyn ToSql>>)> {
        let mut parts: Vec<String> = vec![
            "e.entryable_type = 'Transaction' AND a.family_id = ? AND a.status IN ('draft', 'active')".into(),
        ];
        let mut values: Vec<Box<dyn ToSql>> = vec![Box::new(family)];
        if let Some(text) = self.get(SEARCH) {
            let pattern = text
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            parts.push(
                "(e.name LIKE '%' || ? || '%' ESCAPE '\\' OR abs(abs(e.amount) - ?) <= 100)".into(),
            );
            values.push(Box::new(pattern));
            values.push(Box::new(typed_amount(text)));
        }
        for (name, comparison) in [(START, ">="), (END, "<=")] {
            if let Some(date) = self.get(name).and_then(|date| date.parse::<Date>().ok()) {
                parts.push(format!("e.date {comparison} ?"));
                values.push(Box::new(date.to_string()));
            }
        }
        if let Some(amount) = self.get(AMOUNT).and_then(Amount::plain) {
            let comparison = match self.get(OPERATOR) {
                Some("equal") => Some("abs(abs(e.amount) - ?) <= 100"),
                Some("less") => Some("abs(e.amount) < ?"),
                Some("greater") => Some("abs(e.amount) > ?"),
                _ => None,
            };
            if let Some(comparison) = comparison {
                parts.push(comparison.into());
                values.push(Box::new(amount.abs()));
            }
        }
        let types = self.all(TYPES);
        if !types.is_empty() {
            // An amount of zero is income and an expense.
            let known = |name| types.contains(&name);
            let is_transfer = format!("t.kind IN {TRANSFERS}");
            let mut kinds = Vec::new();
            if known("transfer") {
                kinds.push(is_transfer.clone());
            }
            if known("income") {
                kinds.push(format!("(e.amount <= 0 AND NOT {is_transfer})"));
            }
            if known("expense") {
                kinds.push(format!("(e.amount >= 0 AND NOT {is_transfer})"));
            }
            if !kinds.is_empty() {
                parts.push(format!("({})", kinds.join(" OR ")));
            }
        }
        let mut any_of = |condition: &str, list: Vec<&str>| -> String {
            let places = vec!["?"; list.len()].join(", ");
            for value in list {
                values.push(Box::new(value.to_owned()));
            }
            condition.replace("(?)", &format!("({places})"))
        };
        let accounts = self.all(ACCOUNTS);
        if !accounts.is_empty() {
            parts.push(any_of("a.name IN (?)", accounts));
        }
        let categories = self.all(CATEGORIES);
        if !categories.is_empty() {
            let has_none = categories.contains(&UNCATEGORIZED);
            let named = any_of(
                "EXISTS (SELECT 1 FROM categories c WHERE c.id = t.category_id AND c.name IN (?))",
                categories,
            );
            parts.push(if has_none {
                format!("({named} OR (t.category_id IS NULL AND t.kind NOT IN {MOVEMENTS}))")
            } else {
                named
            });
        }
        let merchants = self.all(MERCHANTS);
        if !merchants.is_empty() {
            let named =
                "EXISTS (SELECT 1 FROM merchants m WHERE m.id = t.merchant_id AND m.name IN (?))";
            parts.push(any_of(named, merchants));
        }
        let ids = self.all(ACCOUNT_IDS);
        if !ids.is_empty() {
            parts.push(format!("a.id IN ({})", vec!["?"; ids.len()].join(", ")));
            for id in ids {
                let id = id.parse::<Id>().ok();
                values.push(Box::new(id));
            }
        }
        Ok((parts.join(" AND "), values))
    }
}

const TABLES: &str =
    "accounts a JOIN entries e ON e.account_id = a.id JOIN transactions t ON t.id = e.entryable_id";

/// How many transactions the list has with this filter.
pub fn count(db: &Connection, family: Id, filter: &Filter) -> Result<usize> {
    let (condition, values) = filter.condition(family)?;
    let sql = format!("SELECT count(*) FROM {TABLES} WHERE {condition}");
    let count: u32 = db.query_row(&sql, params_from_iter(values), |row| row.get(0))?;
    Ok(count as usize)
}

/// Income and expenses are in the currency of the household.
pub struct Totals {
    pub count: usize,
    pub income: Amount,
    pub expense: Amount,
    pub missing: Missing,
}

/// As whole numbers, like in Rails.
pub fn totals(db: &Connection, family: &Family, filter: &Filter) -> Result<Totals> {
    let mut totals = exact_totals(db, family, filter)?;
    totals.income = totals.income.round_to_whole();
    totals.expense = totals.expense.round_to_whole();
    Ok(totals)
}

pub fn exact_totals(db: &Connection, family: &Family, filter: &Filter) -> Result<Totals> {
    let (condition, values) = filter.condition(family.id)?;
    let mut statement = db.prepare(&format!(
        "SELECT e.amount < 0, t.kind IN {MOVEMENTS}, coalesce(e.currency, ''), r.rate, count(*), sum(abs(e.amount))
         FROM {TABLES} LEFT JOIN exchange_rates r
             ON r.date = e.date AND r.from_currency = e.currency AND r.to_currency = ?
         WHERE {condition} GROUP BY 1, 2, 3, 4"
    ))?;
    let currency: Box<dyn ToSql> = Box::new(family.currency.clone());
    let mut rows = statement.query(params_from_iter([currency].into_iter().chain(values)))?;
    let mut totals = Totals {
        count: 0,
        income: Amount::ZERO,
        expense: Amount::ZERO,
        missing: Missing::default(),
    };
    while let Some(row) = rows.next()? {
        totals.count += row.get::<_, u32>(4)? as usize;
        if row.get(1)? {
            continue;
        }
        let (currency, rate): (String, Option<Rate>) = (row.get(2)?, row.get(3)?);
        let amount: Amount = row.get(5)?;
        if rate.is_none() && currency != family.currency && !amount.is_zero() {
            totals.missing.add(&currency);
        }
        let sum = if row.get(0)? {
            &mut totals.income
        } else {
            &mut totals.expense
        };
        *sum = *sum + amount.times(rate.unwrap_or(Rate::ONE))?;
    }
    Ok(totals)
}

/// The newest day first. Within a day the order that somebody chose, and then the newest first.
pub fn list(
    db: &Connection,
    family: Id,
    filter: &Filter,
    skip: usize,
    limit: usize,
) -> Result<Vec<Entry>> {
    let (condition, mut values) = filter.condition(family)?;
    for number in [limit, skip] {
        values.push(Box::new(i64::try_from(number).unwrap_or(i64::MAX)));
    }
    let mut statement = db.prepare(&format!(
        "SELECT e.id FROM {TABLES} WHERE {condition}
         ORDER BY e.date DESC, e.manual_position IS NULL, e.manual_position, e.created_at DESC, e.id LIMIT ? OFFSET ?"
    ))?;
    let rows = statement.query_map(params_from_iter(values), |row| row.get(0))?;
    let ids: Vec<Id> = rows.collect::<rusqlite::Result<_>>()?;
    Entry::list(db, &ids)
}

/// The ids of one page, by date, for the assistant.
pub fn page_by_date(
    db: &Connection,
    family: Id,
    filter: &Filter,
    is_oldest_first: bool,
    skip: usize,
    limit: usize,
) -> Result<Vec<Id>> {
    let (condition, mut values) = filter.condition(family)?;
    for number in [limit, skip] {
        values.push(Box::new(i64::try_from(number).unwrap_or(i64::MAX)));
    }
    let direction = if is_oldest_first { "ASC" } else { "DESC" };
    let mut statement = db.prepare(&format!(
        "SELECT e.id FROM {TABLES} WHERE {condition}
         ORDER BY e.date {direction}, e.created_at {direction}, e.id LIMIT ? OFFSET ?"
    ))?;
    let rows = statement.query_map(params_from_iter(values), |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Saves the order within a day, from top to bottom. Entries of another day or household are left alone.
pub fn reorder(db: &Connection, family: Id, date: Date, entries: &[Id]) -> Result<()> {
    let mut statement = db.prepare(
        "UPDATE entries SET manual_position = ?1
         WHERE id = ?2 AND date = ?3 AND account_id IN (SELECT id FROM accounts WHERE family_id = ?4)",
    )?;
    for (position, id) in (0i64..).zip(entries) {
        statement.execute(params![position, id, date.to_string(), family])?;
    }
    Ok(())
}

/// Neither in the future nor so old that it must be a mistake.
pub fn is_possible(date: Date, today: Date) -> bool {
    date <= today && !valuation::is_too_old(date, today)
}

/// The category of the latest transaction with this name, to suggest it for a new one. Only looks at categories for
/// income, or at those for expenses.
pub fn usual_category(
    db: &Connection,
    family: Id,
    name: &str,
    is_income: bool,
) -> Result<Option<Id>> {
    let found = db
        .prepare_cached(
            "SELECT c.id FROM entries e
             JOIN accounts a ON a.id = e.account_id AND a.family_id = ?1
             JOIN transactions t ON t.id = e.entryable_id AND e.entryable_type = 'Transaction'
             JOIN categories c ON c.id = t.category_id AND c.family_id = ?1
             WHERE lower(e.name) = lower(?2) AND t.kind IN ('standard', 'one_time')
               AND (c.classification = 'income') = ?3
             ORDER BY e.date DESC, e.created_at DESC, e.id LIMIT 1",
        )?
        .query_row(params![family, name, is_income], |row| row.get(0))
        .optional()?;
    Ok(found)
}

/// Adds a transaction that somebody entered, with a category and notes, and calculates its account again.
/// A transaction that somebody adds often, as it was the last time.
pub struct Frequent {
    pub name: String,
    pub amount: Amount,
    pub category: Option<Id>,
    pub account: Id,
}

/// The categories that were used most in the last months, for spending or for income.
pub fn popular_categories(
    db: &Connection,
    family: Id,
    is_income: bool,
    today: Date,
) -> Result<Vec<Id>> {
    let start = today.saturating_sub(90.days());
    let mut statement = db.prepare_cached(
        "SELECT c.id FROM categories c
         LEFT JOIN transactions t ON t.category_id = c.id
         LEFT JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Transaction' AND e.date >= ?3
         WHERE c.family_id = ?1 AND (c.classification = 'income') = ?2
         GROUP BY c.id ORDER BY count(e.id) DESC, c.name COLLATE NOCASE LIMIT 3",
    )?;
    let rows = statement.query_map(params![family, is_income, start.to_string()], |row| {
        row.get(0)
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The most frequent ones of the last three months, by name.
pub fn frequent(
    db: &Connection,
    family: Id,
    is_income: bool,
    currency: &str,
    today: Date,
) -> Result<Vec<Frequent>> {
    let start = today.checked_sub(90.days()).unwrap_or(today);
    let mut statement = db.prepare_cached(
        "SELECT name, amount, category_id, account_id FROM (
           SELECT e.name, abs(e.amount) AS amount, t.category_id, e.account_id,
                  count(*) OVER (PARTITION BY lower(e.name)) AS count,
                  row_number() OVER (PARTITION BY lower(e.name) ORDER BY e.date DESC, e.created_at DESC, e.id) AS place
           FROM entries e
           JOIN accounts a ON a.id = e.account_id AND a.family_id = ?1 AND a.status IN ('draft', 'active')
           JOIN transactions t ON t.id = e.entryable_id AND e.entryable_type = 'Transaction'
           WHERE t.kind = 'standard' AND e.excluded = 0 AND (e.amount < 0) = ?2 AND e.currency = ?3 AND e.date >= ?4)
         WHERE place = 1 AND count > 1
         ORDER BY count DESC, name LIMIT 4",
    )?;
    let rows = statement.query_map(
        params![family, is_income, currency, start.to_string()],
        |row| {
            Ok(Frequent {
                name: row.get(0)?,
                amount: row.get(1)?,
                category: row.get(2)?,
                account: row.get(3)?,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn add(
    db: &Connection,
    family: &Family,
    new: &entry::New<'_>,
    more: &Changes<'_>,
) -> Result<Id> {
    let (id, _) = new.transaction(db, "standard")?;
    let entry = Entry::find(db, family.id, id)?.ok_or("the new transaction is gone")?;
    more.save(db, family.id, &entry)?;
    sync::update_and_match(db, new.account, family)?;
    Ok(id)
}

/// Changes a transaction, and calculates its account again if money moved, or both accounts.
pub fn change(
    db: &Connection,
    family: &Family,
    entry: &Entry,
    changes: &Changes<'_>,
) -> Result<()> {
    changes.save(db, family.id, entry)?;
    if changes.moves_money() {
        if let Some(account) = changes.account {
            sync::update_and_match(db, account, family)?;
        }
        sync::update_and_match(db, entry.account, family)?;
    }
    Ok(())
}

/// Deletes a transaction, and calculates its account again.
pub fn delete(db: &Connection, family: &Family, entry: &Entry) -> Result<()> {
    entry.delete(db)?;
    sync::update_and_match(db, entry.account, family)
}

/// What somebody changed. `None` stays as it is.
#[derive(Clone, Default)]
pub struct Changes<'a> {
    /// Moves it to another account.
    pub account: Option<Id>,
    pub name: Option<&'a str>,
    pub date: Option<Date>,
    pub amount: Option<Amount>,
    pub currency: Option<&'a str>,
    pub notes: Option<&'a str>,
    pub excluded: Option<bool>,
    /// The inner `None` removes it.
    pub category: Option<Option<Id>>,
    pub merchant: Option<Option<Id>>,
    /// Counts in the totals, but not in averages.
    pub one_time: Option<bool>,
}

impl Changes<'_> {
    /// Whether balances have to be calculated again.
    pub fn moves_money(&self) -> bool {
        self.account.is_some()
            || self.date.is_some()
            || self.amount.is_some()
            || self.currency.is_some()
    }

    /// Changes a transaction, and remembers what a person decided. Categories and merchants of another
    /// household are ignored, like the amount and the date of a transaction that a bank sent. The two halves of a
    /// transfer keep their amounts.
    pub fn save(&self, db: &Connection, family: Id, entry: &Entry) -> Result<()> {
        let Kind::Transaction {
            kind,
            merchant,
            transfer,
            ..
        } = &entry.kind
        else {
            return Ok(());
        };
        let is_transfer = transfer.is_some() || is_transfer(kind);
        let is_fixed = is_transfer || entry.is_linked;
        let save = Save {
            db,
            entry: entry.id,
            transaction: entry.detail,
        };
        if let Some(account) = self.account
            && !is_fixed
            && is_own(db, "accounts", family, Some(account))?
        {
            save.entry("account_id", account)?;
        }
        if let Some(name) = self.name {
            save.entry("name", name)?;
        }
        if let Some(date) = self.date
            && !entry.is_linked
        {
            save.entry("date", date.to_string())?;
        }
        if let Some(amount) = self.amount
            && !is_fixed
        {
            save.entry("amount", amount)?;
        }
        if let Some(currency) = self.currency
            && !is_fixed
        {
            save.entry("currency", currency)?;
        }
        if let Some(notes) = self.notes {
            save.entry("notes", Some(notes).filter(|notes| !notes.is_empty()))?;
        }
        if let Some(excluded) = self.excluded {
            save.entry("excluded", excluded)?;
        }
        if let Some(category) = self.category
            && (!is_transfer || kind == "loan_payment")
            && is_own(db, "categories", family, category)?
        {
            save.transaction("category_id", category)?;
        }
        // One that came from a bank or the AI belongs to nobody. It can stay, but not be chosen.
        if let Some(new) = self.merchant
            && (new == *merchant || is_own(db, "merchants", family, new)?)
        {
            save.transaction("merchant_id", new)?;
        }
        if let Some(one_time) = self.one_time
            && matches!(kind.as_str(), "standard" | "one_time")
        {
            save.transaction("kind", if one_time { "one_time" } else { "standard" })?;
        }
        Ok(())
    }
}

/// Changes one half of a transfer. `transfer` takes care that the other one fits.
pub(super) fn change_half(
    db: &Connection,
    entry: &Entry,
    amount: Option<Amount>,
    date: Option<Date>,
) -> Result<()> {
    let save = Save {
        db,
        entry: entry.id,
        transaction: entry.detail,
    };
    if let Some(amount) = amount {
        save.entry("amount", amount)?;
    }
    if let Some(date) = date {
        save.entry("date", date.to_string())?;
    }
    Ok(())
}

struct Save<'a> {
    db: &'a Connection,
    entry: Id,
    transaction: Id,
}

impl Save<'_> {
    fn entry(&self, column: &str, value: impl ToSql) -> Result<()> {
        self.column("entries", self.entry, column, value)
    }

    fn transaction(&self, column: &str, value: impl ToSql) -> Result<()> {
        self.column("transactions", self.transaction, column, value)
    }

    fn column(&self, table: &'static str, id: Id, column: &str, value: impl ToSql) -> Result<()> {
        let sql = format!(
            "UPDATE {table} SET {column} = ?2, updated_at = ?3 WHERE id = ?1 AND {column} IS NOT ?2"
        );
        let mut statement = self.db.prepare_cached(&sql)?;
        if statement.execute(params![id, value, now()])? > 0 {
            lock(self.db, table, id, &[column])?;
        }
        Ok(())
    }
}

pub fn is_own(db: &Connection, table: &'static str, family: Id, id: Option<Id>) -> Result<bool> {
    let Some(id) = id else {
        return Ok(true);
    };
    let sql = format!("SELECT 1 FROM {table} WHERE id = ? AND family_id = ?");
    let found: Option<i64> = db
        .query_row(&sql, params![id, family], |row| row.get(0))
        .optional()?;
    Ok(found.is_some())
}

/// Whether a rule already sets this category.
pub fn has_rule(db: &Connection, family: Id, category: Id) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM rules r JOIN rule_actions a ON a.rule_id = r.id
                              WHERE r.family_id = ? AND a.action_type = 'set_transaction_category' AND a.value = ?)";
    Ok(db.query_row(sql, params![family, category.to_string()], |row| row.get(0))?)
}
