//! Rules, which change the transactions that match their conditions.

use std::borrow::Borrow;

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::enrich::{self, Subject};
use super::label::{self, Choice};
use super::transaction::is_own;
use super::{now, to_date};
use crate::error::Result;
use crate::id::Id;
use crate::money::Amount;

/// What a condition looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Name,
    Amount,
    Merchant,
}

impl Field {
    pub const ALL: [Self; 3] = [Self::Name, Self::Amount, Self::Merchant];

    pub fn by_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.key() == key)
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Name => "transaction_name",
            Self::Amount => "transaction_amount",
            Self::Merchant => "transaction_merchant",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Transaction name",
            Self::Amount => "Transaction amount",
            Self::Merchant => "Transaction merchant",
        }
    }

    /// The kind of form field for its value.
    pub fn input(self) -> &'static str {
        match self {
            Self::Name => "text",
            Self::Amount => "number",
            Self::Merchant => "select",
        }
    }

    /// Ways to compare, with their names.
    pub fn operators(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Name => &[("Contains", "like"), ("Equal to", "=")],
            Self::Amount => &[
                ("Greater than", ">"),
                ("Greater or equal to", ">="),
                ("Less than", "<"),
                ("Less than or equal to", "<="),
                ("Is equal to", "="),
            ],
            Self::Merchant => &[("Equal to", "=")],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Test {
    pub field: Field,
    pub operator: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Condition {
    Test(Test),
    /// One of the tests is enough with `any`.
    Group {
        any: bool,
        tests: Vec<Test>,
    },
}

/// What an action does with a transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Category,
    Tag,
    Merchant,
    Name,
    /// These two ask the AI later, in a job.
    AiCategory,
    AiMerchant,
}

impl Change {
    pub const ALL: [Self; 6] = [
        Self::Category,
        Self::Tag,
        Self::Merchant,
        Self::Name,
        Self::AiCategory,
        Self::AiMerchant,
    ];

    pub fn by_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|change| change.key() == key)
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Category => "set_transaction_category",
            Self::Tag => "set_transaction_tags",
            Self::Merchant => "set_transaction_merchant",
            Self::Name => "set_transaction_name",
            Self::AiCategory => "auto_categorize",
            Self::AiMerchant => "auto_detect_merchants",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Category => "Set transaction category",
            Self::Tag => "Set transaction tags",
            Self::Merchant => "Set transaction merchant",
            Self::Name => "Set transaction name",
            Self::AiCategory => "Auto-categorize transactions with AI ($$)",
            Self::AiMerchant => "Auto-detect merchants with AI ($$)",
        }
    }

    pub fn needs_ai(self) -> bool {
        self.subject().is_some()
    }

    /// What the AI is asked about, for the actions that use it.
    pub fn subject(self) -> Option<Subject> {
        match self {
            Self::AiCategory => Some(Subject::Categories),
            Self::AiMerchant => Some(Subject::Merchants),
            _ => None,
        }
    }

    /// The kind of form field for its value. "function" has none.
    pub fn input(self) -> &'static str {
        match self {
            Self::Category | Self::Tag | Self::Merchant => "select",
            Self::Name => "text",
            Self::AiCategory | Self::AiMerchant => "function",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub change: Change,
    /// An id or a name.
    pub value: String,
}

/// What somebody typed into the form of a rule.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rule {
    pub name: Option<String>,
    /// Older transactions are left alone.
    pub since: Option<Date>,
    /// All of them have to be true.
    pub conditions: Vec<Condition>,
    pub actions: Vec<Action>,
}

pub struct Saved {
    pub id: Id,
    pub is_active: bool,
    pub rule: Rule,
}

/// What can be chosen in conditions and actions.
pub struct Options {
    pub categories: Vec<Choice>,
    pub tags: Vec<Choice>,
    pub merchants: Vec<Choice>,
    /// Those that transactions have, also if they came from a bank.
    pub used_merchants: Vec<Choice>,
}

impl Options {
    pub fn load(db: &Connection, family: Id) -> Result<Self> {
        let choices = |labels: Vec<label::Label>| labels.into_iter().map(Choice::from).collect();
        let categories = label::categories(db, family)?;
        Ok(Self {
            categories: categories.into_iter().map(Choice::from).collect(),
            tags: choices(label::tags(db, family)?),
            merchants: choices(label::merchants(db, family, None)?),
            used_merchants: choices(label::used_merchants(db, family)?),
        })
    }

    pub fn of_field(&self, field: impl Borrow<Field>) -> &[Choice] {
        match field.borrow() {
            Field::Merchant => &self.used_merchants,
            Field::Name | Field::Amount => &[],
        }
    }

    pub fn of_change(&self, change: impl Borrow<Change>) -> &[Choice] {
        match change.borrow() {
            Change::Category => &self.categories,
            Change::Tag => &self.tags,
            Change::Merchant => &self.merchants,
            Change::Name | Change::AiCategory | Change::AiMerchant => &[],
        }
    }

    /// The name of what was chosen, or nothing if it was deleted since.
    pub fn name<'a>(choices: &'a [Choice], id: &str) -> &'a str {
        let id = id.parse::<Id>().ok();
        let chosen = choices.iter().find(|choice| Some(choice.id) == id);
        chosen.map_or("", |choice| &choice.name)
    }
}

/// A test that is ready to look at many transactions.
enum Check {
    Contains(String),
    IsNamed(String),
    Amount(String, Amount),
    Merchant(Id),
    /// Its value makes no sense, for example in a rule that was saved without one.
    Never,
}

struct Candidate {
    transaction: Id,
    entry: Id,
    name: String,
    amount: Amount,
    merchant: Option<Id>,
}

impl Test {
    fn problem(&self) -> Option<&'static str> {
        let mut known = self.field.operators().iter();
        if !known.any(|(_, operator)| *operator == self.operator) {
            return Some("Conditions operator is not supported");
        }
        if self.value.trim().is_empty() {
            return Some("Conditions value can't be blank");
        }
        matches!(self.check(), Check::Never).then_some("Conditions value is not valid")
    }

    fn check(&self) -> Check {
        let check = match (self.field, self.operator.as_str()) {
            // Upper and lower case are the same in every language, which LIKE only knows for English letters.
            (Field::Name, "like") => Some(Check::Contains(self.value.to_lowercase())),
            (Field::Name, "=") => Some(Check::IsNamed(self.value.clone())),
            (Field::Amount, operator @ (">" | ">=" | "<" | "<=" | "=")) => {
                Amount::plain(&self.value).map(|amount| Check::Amount(operator.to_owned(), amount))
            }
            (Field::Merchant, "=") => self.value.parse().ok().map(Check::Merchant),
            _ => None,
        };
        check.unwrap_or(Check::Never)
    }
}

impl Check {
    fn is_true(&self, of: &Candidate) -> bool {
        match self {
            Self::Contains(text) => of.name.to_lowercase().contains(text),
            Self::IsNamed(name) => of.name == *name,
            Self::Amount(operator, amount) => {
                // Money that came in has a minus in the database. People write it without.
                let order = of.amount.abs().cmp(amount);
                match operator.as_str() {
                    ">" => order.is_gt(),
                    ">=" => order.is_ge(),
                    "<" => order.is_lt(),
                    "<=" => order.is_le(),
                    _ => order.is_eq(),
                }
            }
            Self::Merchant(id) => of.merchant == Some(*id),
            Self::Never => false,
        }
    }
}

impl Condition {
    /// The one to show in a list.
    pub fn first(&self) -> Option<&Test> {
        match self {
            Self::Test(test) => Some(test),
            Self::Group { tests, .. } => tests.first(),
        }
    }

    fn tests(&self) -> &[Test] {
        match self {
            Self::Test(test) => std::slice::from_ref(test),
            Self::Group { tests, .. } => tests,
        }
    }
}

impl Rule {
    /// What is wrong, or nothing.
    pub fn problems(&self) -> Vec<&'static str> {
        let tests = self.conditions.iter().flat_map(Condition::tests);
        let mut problems: Vec<_> = tests.filter_map(Test::problem).collect();
        problems.sort_unstable();
        problems.dedup();
        if self.actions.is_empty() {
            problems.push("must have at least one action");
        }
        let has_twice = |(index, action): (usize, &Action)| {
            self.actions
                .iter()
                .take(index)
                .any(|earlier| earlier.change == action.change)
        };
        if self.actions.iter().enumerate().any(has_twice) {
            problems.push("Rule cannot have duplicate actions");
        }
        let lacks_value =
            |action: &Action| action.change.input() != "function" && action.value.trim().is_empty();
        if self.actions.iter().any(lacks_value) {
            problems.push("Actions value can't be blank");
        }
        problems
    }

    /// Saves a new rule, or the one with this id with other content. A new one is not active yet.
    pub fn save(&self, db: &Connection, family: Id, id: Option<Id>) -> Result<Id> {
        let since = self.since.map(|date| date.to_string());
        let now = now();
        let id: Id = match id {
            None => db.query_row(
                "INSERT INTO rules (family_id, resource_type, name, effective_date, created_at, updated_at)
                 VALUES (?1, 'transaction', ?2, ?3, ?4, ?4) RETURNING id",
                params![family, self.name, since, now],
                |row| row.get(0),
            )?,
            Some(id) => {
                db.execute(
                    "UPDATE rules SET name = ?2, effective_date = ?3, updated_at = ?4 WHERE id = ?1",
                    params![id, self.name, since, now],
                )?;
                delete_content(db, id)?;
                id
            }
        };
        let add = |parent: Option<Id>, kind: &str, operator: &str, value: Option<&str>| {
            // A condition in a group only knows its group.
            db.query_row(
                "INSERT INTO rule_conditions (rule_id, parent_id, condition_type, operator, value, created_at, updated_at)
                 VALUES (iif(?2 IS NULL, ?1, NULL), ?2, ?3, ?4, ?5, ?6, ?6) RETURNING id",
                params![id, parent, kind, operator, value, now],
                |row| row.get::<_, Id>(0),
            )
        };
        let test = |parent, test: &Test| {
            let kind = test.field.key();
            add(parent, kind, &test.operator, Some(&test.value))
        };
        for condition in &self.conditions {
            match condition {
                Condition::Test(one) => {
                    test(None, one)?;
                }
                // Without tests it would be true for everything.
                Condition::Group { tests, .. } if tests.is_empty() => {}
                Condition::Group { any, tests } => {
                    let group = add(None, "compound", if *any { "or" } else { "and" }, None)?;
                    for one in tests {
                        test(Some(group), one)?;
                    }
                }
            }
        }
        for Action { change, value } in &self.actions {
            let value = Some(value).filter(|value| !value.is_empty());
            db.execute(
                "INSERT INTO rule_actions (rule_id, action_type, value, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
                params![id, change.key(), value, now],
            )?;
        }
        Ok(id)
    }

    fn matching(&self, db: &Connection, family: Id) -> Result<Vec<Candidate>> {
        // Whether one is enough, and the tests.
        let checks: Vec<(bool, Vec<Check>)> = self
            .conditions
            .iter()
            .filter(|condition| !condition.tests().is_empty())
            .map(|condition| {
                let any = matches!(condition, Condition::Group { any: true, .. });
                (any, condition.tests().iter().map(Test::check).collect())
            })
            .collect();
        let mut statement = db.prepare(
            "SELECT t.id, e.id, e.name, e.amount, t.merchant_id FROM accounts a
             JOIN entries e ON e.account_id = a.id AND e.entryable_type = 'Transaction'
             JOIN transactions t ON t.id = e.entryable_id
             WHERE a.family_id = ?1 AND a.status IN ('draft', 'active') AND (?2 IS NULL OR e.date >= ?2)",
        )?;
        let since = self.since.map(|date| date.to_string());
        let mut rows = statement.query(params![family, since])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let candidate = Candidate {
                transaction: row.get(0)?,
                entry: row.get(1)?,
                name: row.get(2)?,
                amount: row.get(3)?,
                merchant: row.get(4)?,
            };
            let is_match = checks.iter().all(|(any, checks)| {
                if *any {
                    checks.iter().any(|check| check.is_true(&candidate))
                } else {
                    checks.iter().all(|check| check.is_true(&candidate))
                }
            });
            if is_match {
                found.push(candidate);
            }
        }
        Ok(found)
    }

    /// How many transactions it would change, or leave alone because they are like that already.
    pub fn count(&self, db: &Connection, family: Id) -> Result<usize> {
        Ok(self.matching(db, family)?.len())
    }

    /// Changes the transactions that match now. What a person decided stays.
    pub fn apply(&self, db: &Connection, family: Id) -> Result<()> {
        let found = self.matching(db, family)?;
        for Action { change, value } in &self.actions {
            let id = value.parse::<Id>().ok();
            let is_ours = |table| {
                Ok::<_, crate::error::Error>(id.is_some() && is_own(db, table, family, id)?)
            };
            // Something that was deleted since cannot be set.
            let is_possible = match change {
                Change::Category => is_ours("categories")?,
                Change::Tag => is_ours("tags")?,
                Change::Merchant => is_ours("merchants")?,
                Change::Name => !value.trim().is_empty(),
                Change::AiCategory | Change::AiMerchant => true,
            };
            if !is_possible {
                continue;
            }
            if let Some(subject) = change.subject() {
                let ids: Vec<Id> = found.iter().map(|one| one.transaction).collect();
                let open = enrich::open(db, subject, &ids)?;
                enrich::queue(db, family, subject, &open)?;
                continue;
            }
            for candidate in &found {
                let (transaction, entry) = (candidate.transaction, candidate.entry);
                match (change, id) {
                    (Change::Category, Some(id)) => {
                        set(db, "transactions", transaction, "category_id", &id, value)?;
                    }
                    (Change::Merchant, Some(id)) => {
                        set(db, "transactions", transaction, "merchant_id", &id, value)?;
                    }
                    (Change::Tag, Some(id)) => set_only_tag(db, transaction, id)?,
                    (Change::Name, _) => set(db, "entries", entry, "name", value, value)?,
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// Changes a column unless a person decided about it, and writes down that a rule did it.
fn set(
    db: &Connection,
    table: &'static str,
    id: Id,
    column: &'static str,
    value: &dyn rusqlite::ToSql,
    text: &str,
) -> Result<()> {
    let sql = format!(
        "UPDATE {table} SET {column} = ?2, updated_at = ?3 WHERE id = ?1 AND {column} IS NOT ?2
         AND json_extract(coalesce(locked_attributes, '{{}}'), '$.{column}') IS NULL"
    );
    if db.execute(&sql, params![id, value, now()])? > 0 {
        log(db, table, id, column, &serde_json::json!(text))?;
    }
    Ok(())
}

fn set_only_tag(db: &Connection, transaction: Id, tag: Id) -> Result<()> {
    let is_locked =
        "SELECT json_extract(coalesce(locked_attributes, '{}'), '$.tag_ids') IS NOT NULL
                     FROM transactions WHERE id = ?";
    if label::tags_of(db, transaction)? == [tag]
        || db.query_row(is_locked, [transaction], |row| row.get(0))?
    {
        return Ok(());
    }
    db.execute(
        "DELETE FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = ?",
        [transaction],
    )?;
    db.execute(
        "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at) VALUES (?1, 'Transaction', ?2, ?3, ?3)",
        params![tag, transaction, now()],
    )?;
    let value = serde_json::json!([tag.to_string()]);
    log(db, "transactions", transaction, "tag_ids", &value)
}

fn log(
    db: &Connection,
    table: &'static str,
    id: Id,
    column: &'static str,
    value: &serde_json::Value,
) -> Result<()> {
    let kind = if table == "entries" {
        "Entry"
    } else {
        "Transaction"
    };
    db.execute(
        "INSERT INTO data_enrichments (enrichable_type, enrichable_id, source, attribute_name, value, metadata, created_at, updated_at)
         VALUES (?1, ?2, 'rule', ?3, ?4, '{}', ?5, ?5)
         ON CONFLICT (enrichable_id, enrichable_type, source, attribute_name)
         DO UPDATE SET value = excluded.value, metadata = excluded.metadata, updated_at = excluded.updated_at",
        params![kind, id, column, value.to_string(), now()],
    )?;
    Ok(())
}

/// How a list of rules can be sorted.
pub const SORTS: [(&str, &str); 2] = [("name", "Name"), ("updated_at", "Updated At")];

/// Sorted by a column from `SORTS`. Rules without a name are at the end, or at the start the other way round.
pub fn list(db: &Connection, family: Id, by_date: bool, is_descending: bool) -> Result<Vec<Saved>> {
    let direction = if is_descending { "DESC" } else { "ASC" };
    let order = if by_date {
        format!("updated_at {direction}")
    } else {
        format!("name IS NULL {direction}, name COLLATE NOCASE {direction}")
    };
    let mut statement = db.prepare(&format!(
        "SELECT id FROM rules WHERE family_id = ? ORDER BY {order}, created_at, id"
    ))?;
    let ids = statement.query_map([family], |row| row.get(0))?;
    let ids: Vec<Id> = ids.collect::<rusqlite::Result<_>>()?;
    let rules = ids.into_iter().map(|id| find(db, family, id));
    Ok(rules
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect())
}

pub fn find(db: &Connection, family: Id, id: Id) -> Result<Option<Saved>> {
    let found = db.query_row(
        "SELECT active, name, effective_date FROM rules WHERE id = ? AND family_id = ?",
        params![id, family],
        |row| {
            let since = match row.get_ref(2)? {
                rusqlite::types::ValueRef::Null => None,
                _ => Some(to_date(row, 2)?),
            };
            Ok((row.get(0)?, row.get(1)?, since))
        },
    );
    let Some((is_active, name, since)) = found.optional()? else {
        return Ok(None);
    };
    let mut conditions = Vec::new();
    for (id, kind, operator, value) in conditions_of(db, "rule_id", id)? {
        if kind == "compound" {
            let inner = conditions_of(db, "parent_id", id)?.into_iter();
            let tests = inner.map(|(_, kind, operator, value)| to_test(&kind, operator, value));
            conditions.push(Condition::Group {
                any: operator == "or",
                tests: tests.collect::<Result<_>>()?,
            });
        } else {
            conditions.push(Condition::Test(to_test(&kind, operator, value)?));
        }
    }
    let mut statement = db.prepare(
        "SELECT action_type, coalesce(value, '') FROM rule_actions WHERE rule_id = ? ORDER BY created_at, rowid",
    )?;
    let rows = statement.query_map([id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut actions = Vec::new();
    for row in rows {
        let (kind, value) = row?;
        let change =
            Change::by_key(&kind).ok_or_else(|| format!("a rule has an unknown action: {kind}"))?;
        actions.push(Action { change, value });
    }
    Ok(Some(Saved {
        id,
        is_active,
        rule: Rule {
            name,
            since,
            conditions,
            actions,
        },
    }))
}

fn to_test(kind: &str, operator: String, value: String) -> Result<Test> {
    let field =
        Field::by_key(kind).ok_or_else(|| format!("a rule has an unknown condition: {kind}"))?;
    Ok(Test {
        field,
        operator,
        value,
    })
}

/// Id, kind, operator and value of the conditions of a rule or of a group.
fn conditions_of(
    db: &Connection,
    column: &'static str,
    id: Id,
) -> Result<Vec<(Id, String, String, String)>> {
    let mut statement = db.prepare(&format!(
        "SELECT id, condition_type, operator, coalesce(value, '') FROM rule_conditions WHERE {column} = ? ORDER BY created_at, rowid"
    ))?;
    let rows = statement.query_map([id], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn set_active(db: &Connection, id: Id, is_active: bool) -> Result<()> {
    db.execute(
        "UPDATE rules SET active = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, is_active, now()],
    )?;
    Ok(())
}

/// Conditions and actions.
fn delete_content(db: &Connection, rule: Id) -> Result<()> {
    for sql in [
        "DELETE FROM rule_conditions WHERE parent_id IN (SELECT id FROM rule_conditions WHERE rule_id = ?)",
        "DELETE FROM rule_conditions WHERE rule_id = ?",
        "DELETE FROM rule_actions WHERE rule_id = ?",
    ] {
        db.execute(sql, [rule])?;
    }
    Ok(())
}

/// Returns whether the household has such a rule.
pub fn delete(db: &Connection, family: Id, id: Id) -> Result<bool> {
    if find(db, family, id)?.is_none() {
        return Ok(false);
    }
    delete_content(db, id)?;
    db.execute("DELETE FROM rules WHERE id = ?", [id])?;
    Ok(true)
}

pub fn delete_all(db: &Connection, family: Id) -> Result<()> {
    for saved in list(db, family, false, false)? {
        delete(db, family, saved.id)?;
    }
    Ok(())
}

/// What a sync does. Rules that are switched off do not run.
pub fn apply_active(db: &Connection, family: Id) -> Result<()> {
    for saved in list(db, family, false, false)? {
        if saved.is_active {
            saved.rule.apply(db, family)?;
        }
    }
    Ok(())
}
