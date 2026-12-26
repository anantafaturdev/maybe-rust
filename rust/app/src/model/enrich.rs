//! Categories and merchants that the AI finds. What a person decided is never changed, and each transaction is asked
//! about once: the answer locks it.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::{account, job, now};
use crate::error::Result;
use crate::id::Id;
use crate::money::Amount;

/// How many transactions one question holds, like in the Rails app.
pub const BATCH: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    Categories,
    Merchants,
}

impl Subject {
    pub fn job(self) -> &'static str {
        match self {
            Self::Categories => "auto_categorize",
            Self::Merchants => "auto_detect_merchants",
        }
    }

    fn column(self) -> &'static str {
        match self {
            Self::Categories => "category_id",
            Self::Merchants => "merchant_id",
        }
    }

    /// The list in what the model answered. None if there is none.
    pub fn answers(self, answer: &Value) -> Option<&Vec<Value>> {
        let list = match self {
            Self::Categories => "categorizations",
            Self::Merchants => "merchants",
        };
        answer.get(list)?.as_array()
    }

    pub fn schema_name(self) -> &'static str {
        match self {
            Self::Categories => "auto_categorize_personal_finance_transactions",
            Self::Merchants => "auto_detect_personal_finance_merchants",
        }
    }

    pub fn instructions(self) -> &'static str {
        match self {
            Self::Categories => include_str!("../data/ai_categorize.txt"),
            Self::Merchants => include_str!("../data/ai_merchants.txt"),
        }
    }
}

/// Adds the jobs that ask about these transactions.
pub fn queue(db: &Connection, family: Id, subject: Subject, transactions: &[Id]) -> Result<()> {
    for batch in transactions.chunks(BATCH) {
        let ids: Vec<String> = batch.iter().map(Id::to_string).collect();
        let payload = json!({ "transactions": ids });
        job::add(db, subject.job(), Some(family), None, &payload)?;
    }
    Ok(())
}

/// The ones of these transactions that have no value, and that nobody decided about.
pub fn open(db: &Connection, subject: Subject, ids: &[Id]) -> Result<Vec<Id>> {
    let column = subject.column();
    let mut statement = db.prepare(&format!(
        "SELECT EXISTS (SELECT 1 FROM transactions WHERE id = ? AND {column} IS NULL
         AND json_extract(coalesce(locked_attributes, '{{}}'), '$.{column}') IS NULL)"
    ))?;
    let mut open = Vec::new();
    for &id in ids {
        if statement.query_row([id], |row| row.get(0))? {
            open.push(id);
        }
    }
    Ok(open)
}

/// One question to the AI.
pub struct Question {
    pub subject: Subject,
    /// The transactions that are asked about.
    transactions: Vec<Id>,
    /// The categories or merchants of the household, by name.
    known: HashMap<String, Id>,
    pub input: String,
    pub schema: Value,
}

impl Question {
    /// None if nothing is left to ask about, because it has a value or somebody decided about it.
    pub fn load(db: &Connection, family: Id, subject: Subject, ids: &[Id]) -> Result<Option<Self>> {
        let column = subject.column();
        let mut statement = db.prepare(&format!(
            "SELECT e.amount, e.name, m.name FROM transactions t
             JOIN entries e ON e.entryable_id = t.id AND e.entryable_type = 'Transaction'
             JOIN accounts a ON a.id = e.account_id
             LEFT JOIN merchants m ON m.id = t.merchant_id
             WHERE t.id = ?1 AND a.family_id = ?2 AND t.{column} IS NULL
               AND json_extract(coalesce(t.locked_attributes, '{{}}'), '$.{column}') IS NULL"
        ))?;
        let mut transactions = Vec::new();
        let mut listed = Vec::new();
        for &id in ids.iter().take(BATCH) {
            let found = statement
                .query_row(params![id, family], |row| {
                    let amount: Amount = row.get(0)?;
                    let classification = if amount < Amount::ZERO {
                        "income"
                    } else {
                        "expense"
                    };
                    Ok(json!({
                        "id": id.to_string(),
                        "amount": amount.abs().to_string(),
                        "classification": classification,
                        "description": row.get::<_, String>(1)?,
                        "merchant": row.get::<_, Option<String>>(2)?,
                    }))
                })
                .optional()?;
            if let Some(found) = found {
                transactions.push(id);
                listed.push(found);
            }
        }
        if transactions.is_empty() {
            return Ok(None);
        }
        let (known, choices) = match subject {
            Subject::Categories => categories(db, family)?,
            Subject::Merchants => merchants(db, family)?,
        };
        let ids: Vec<String> = transactions.iter().map(Id::to_string).collect();
        let (input, schema) = match subject {
            Subject::Categories => {
                let mut names: Vec<&str> = Vec::new();
                for choice in &choices {
                    names.extend(choice.get("name").and_then(Value::as_str));
                }
                names.push("null");
                let input = format!(
                    "Here are the user's available categories in JSON format:\n\n```json\n{}\n```\n\n\
                     Use the available categories to auto-categorize the following transactions:\n\n```json\n{}\n```\n",
                    Value::from(choices.clone()),
                    Value::from(listed)
                );
                let item = json!({
                    "transaction_id": { "type": "string", "description": "The internal ID of the original transaction", "enum": ids },
                    "category_name": { "type": "string", "description": "The matched category name of the transaction, or null if no match", "enum": names },
                });
                let schema = list_schema(
                    "categorizations",
                    "An array of auto-categorizations for each transaction",
                    item,
                    &["transaction_id", "category_name"],
                );
                (input, schema)
            }
            Subject::Merchants => {
                let input = format!(
                    "Here are the user's available merchants in JSON format:\n\n```json\n{}\n```\n\n\
                     Use BOTH your knowledge AND the user-generated merchants to auto-detect the following transactions:\n\n\
                     ```json\n{}\n```\n\nReturn \"null\" if you are not 80%+ confident in your answer.\n",
                    Value::from(choices),
                    Value::from(listed)
                );
                let item = json!({
                    "transaction_id": { "type": "string", "description": "The internal ID of the original transaction", "enum": ids },
                    "business_name": { "type": ["string", "null"], "description": "The detected business name of the transaction, or `null` if uncertain" },
                    "business_url": { "type": ["string", "null"], "description": "The URL of the detected business, or `null` if uncertain" },
                });
                let schema = list_schema(
                    "merchants",
                    "An array of auto-detected merchant businesses for each transaction",
                    item,
                    &["transaction_id", "business_name", "business_url"],
                );
                (input, schema)
            }
        };
        Ok(Some(Self {
            subject,
            transactions,
            known,
            input,
            schema,
        }))
    }

    /// Saves what the model answered, and locks every transaction that was asked about. Returns how many got a value.
    pub fn save(&self, db: &Connection, answer: &Value) -> Result<usize> {
        let answers = self
            .subject
            .answers(answer)
            .ok_or("the answer of the AI service has no list")?;
        let column = self.subject.column();
        let mut changed = 0;
        for &transaction in &self.transactions {
            let id = transaction.to_string();
            let found = answers
                .iter()
                .find(|one| one.get("transaction_id").and_then(Value::as_str) == Some(&id));
            // Models write "null" as text as well.
            let text = |name| {
                found
                    .and_then(|one| one.get(name)?.as_str())
                    .map(str::trim)
                    .filter(|text| !text.is_empty() && *text != "null")
            };
            let value = match self.subject {
                Subject::Categories => {
                    text("category_name").and_then(|name| self.known.get(name).copied())
                }
                Subject::Merchants => match (text("business_name"), text("business_url")) {
                    (Some(name), url) => match (self.known.get(name), url) {
                        (Some(&known), _) => Some(known),
                        (None, Some(url)) => Some(found_merchant(db, name, url)?),
                        (None, None) => None,
                    },
                    (None, _) => None,
                },
            };
            if let Some(value) = value {
                let sql = format!(
                    "UPDATE transactions SET {column} = ?2, updated_at = ?3 WHERE id = ?1 AND {column} IS NULL
                     AND json_extract(coalesce(locked_attributes, '{{}}'), '$.{column}') IS NULL"
                );
                if db.execute(&sql, params![transaction, value, now()])? > 0 {
                    changed += 1;
                    db.execute(
                        "INSERT INTO data_enrichments (enrichable_type, enrichable_id, source, attribute_name, value, metadata, created_at, updated_at)
                         VALUES ('Transaction', ?1, 'ai', ?2, ?3, '{}', ?4, ?4)
                         ON CONFLICT (enrichable_id, enrichable_type, source, attribute_name)
                         DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                        params![transaction, column, Value::from(value.to_string()).to_string(), now()],
                    )?;
                }
            }
            account::lock(db, "transactions", transaction, &[column])?;
        }
        Ok(changed)
    }
}

fn list_schema(name: &str, description: &str, item: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": {
            name: {
                "type": "array",
                "description": description,
                "items": { "type": "object", "properties": item, "required": required, "additionalProperties": false },
            },
        },
        "required": [name],
        "additionalProperties": false,
    })
}

type Known = (HashMap<String, Id>, Vec<Value>);

fn categories(db: &Connection, family: Id) -> Result<Known> {
    let mut statement = db.prepare(
        "SELECT id, name, parent_id, classification FROM categories WHERE family_id = ? ORDER BY name, id",
    )?;
    let mut rows = statement.query([family])?;
    let (mut known, mut listed) = (HashMap::new(), Vec::new());
    while let Some(row) = rows.next()? {
        let (id, name): (Id, String) = (row.get(0)?, row.get(1)?);
        let parent: Option<Id> = row.get(2)?;
        listed.push(json!({
            "id": id.to_string(),
            "name": name,
            "is_subcategory": parent.is_some(),
            "parent_id": parent.map(|id| id.to_string()),
            "classification": row.get::<_, String>(3)?,
        }));
        known.entry(name).or_insert(id);
    }
    Ok((known, listed))
}

/// The merchants that somebody made.
fn merchants(db: &Connection, family: Id) -> Result<Known> {
    let mut statement = db.prepare(
        "SELECT id, name FROM merchants WHERE family_id = ? AND type = 'FamilyMerchant' ORDER BY name, id",
    )?;
    let mut rows = statement.query([family])?;
    let (mut known, mut listed) = (HashMap::new(), Vec::new());
    while let Some(row) = rows.next()? {
        let (id, name): (Id, String) = (row.get(0)?, row.get(1)?);
        listed.push(json!({ "id": id.to_string(), "name": name }));
        known.entry(name).or_insert(id);
    }
    Ok((known, listed))
}

/// A business that the model knows, shared by all households.
fn found_merchant(db: &Connection, name: &str, url: &str) -> Result<Id> {
    let known = db
        .query_row(
            "SELECT id FROM merchants WHERE type = 'ProviderMerchant' AND source = 'ai' AND name = ?1",
            [name],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = known {
        return Ok(id);
    }
    Ok(db.query_row(
        "INSERT INTO merchants (name, type, source, website_url, created_at, updated_at)
         VALUES (?1, 'ProviderMerchant', 'ai', ?2, ?3, ?3) RETURNING id",
        params![name, url, now()],
        |row| row.get(0),
    )?)
}
