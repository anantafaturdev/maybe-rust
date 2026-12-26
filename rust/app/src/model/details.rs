//! What is only known about one kind of account, such as the fee of a credit card. Every kind has a table of its
//! own. The lists here say what the forms ask for, and how it is stored.

use jiff::civil::Date;
use rusqlite::types::Value;
use rusqlite::{Connection, params, params_from_iter};

use super::account::{Kind, lock};
use super::now;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Rate};

pub enum Input {
    Text,
    /// Stored in units of 10^-decimals. The other value is the smallest step.
    Number(u32, &'static str),
    /// The same, for an amount in the currency of the account.
    Money(u32),
    /// The same, but typed as text, because a number of coins can be written with a comma.
    Exact(u32),
    Date,
}

pub struct Field {
    pub column: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
    pub input: Input,
    pub is_required: bool,
    /// Next to the field before it.
    pub is_beside: bool,
}

const fn field(
    column: &'static str,
    label: &'static str,
    example: &'static str,
    input: Input,
) -> Field {
    Field {
        column,
        label,
        placeholder: example,
        input,
        is_required: false,
        is_beside: false,
    }
}

impl Field {
    const fn required(mut self) -> Self {
        self.is_required = true;
        self
    }

    const fn beside(mut self) -> Self {
        self.is_beside = true;
        self
    }
}

static CRYPTO: [Field; 1] = [field(
    "bitcoin_amount",
    "Amount (BTC)",
    "0.00000000",
    Input::Exact(8),
)
.required()];
static ETF: [Field; 2] = [
    field("symbol", "Ticker", "VGT", Input::Text).required(),
    field("shares", "Shares", "0.000000", Input::Exact(6)).required(),
];
static CREDIT_CARD: [Field; 5] = [
    field(
        "available_credit",
        "Available credit",
        "10000",
        Input::Number(2, "0.01"),
    ),
    field("minimum_payment", "Minimum payment", "100", Input::Money(2)),
    field("apr", "APR", "15.99", Input::Number(2, "0.01")).beside(),
    field("expiration_date", "Expiration date", "", Input::Date),
    field("annual_fee", "Annual fee", "99", Input::Number(2, "0.01")).beside(),
];

pub fn fields(kind: &Kind) -> &'static [Field] {
    match kind.name {
        "Crypto" => &CRYPTO,
        "Etf" => &ETF,
        "CreditCard" => &CREDIT_CARD,
        _ => &[],
    }
}

/// The values of these fields as text, in the form in which form fields show them. Empty if unknown.
pub struct Details {
    kind: &'static Kind,
    values: Vec<String>,
}

impl Details {
    pub fn empty(kind: &'static Kind) -> Self {
        let first = |field: &Field| match field.input {
            _ if field.column == "symbol" => field.placeholder.to_owned(),
            _ => String::new(),
        };
        Self {
            kind,
            values: fields(kind).iter().map(first).collect(),
        }
    }

    pub fn load(db: &Connection, kind: &'static Kind, id: Option<Id>) -> Result<Self> {
        let list = fields(kind);
        let (Some(id), false) = (id, list.is_empty()) else {
            return Ok(Self::empty(kind));
        };
        let columns: Vec<_> = list.iter().map(|field| field.column).collect();
        let sql = format!(
            "SELECT {} FROM {} WHERE id = ?",
            columns.join(", "),
            kind.path
        );
        let mut statement = db.prepare(&sql)?;
        let mut rows = statement.query([id])?;
        let Some(row) = rows.next()? else {
            return Ok(Self::empty(kind));
        };
        let mut values = Vec::with_capacity(list.len());
        for (position, field) in list.iter().enumerate() {
            values.push(match (row.get(position)?, &field.input) {
                (Value::Text(text), _) => text,
                (
                    Value::Integer(units),
                    Input::Number(decimals, _) | Input::Money(decimals) | Input::Exact(decimals),
                ) => Rate::of_units(units, *decimals).to_string(),
                (Value::Integer(number), _) => number.to_string(),
                _ => String::new(),
            });
        }
        Ok(Self { kind, values })
    }

    /// Takes over the fields that were sent.
    pub fn change<'a>(&mut self, sent: impl Fn(&str) -> Option<&'a str>) {
        for (field, value) in fields(self.kind).iter().zip(&mut self.values) {
            let Some(text) = sent(field.column) else {
                continue;
            };
            let text = text.trim();
            *value = match field.input {
                // "2,5" and "1.234,5", as they are written in Indonesia.
                Input::Exact(_) if text.contains(',') => text.replace('.', "").replace(',', "."),
                _ if field.column == "symbol" => text.to_uppercase(),
                _ => text.to_owned(),
            };
        }
    }

    pub fn get(&self, column: &str) -> &str {
        let mut pairs = fields(self.kind).iter().zip(&self.values);
        let found = pairs.find_map(|(field, value)| (field.column == column).then_some(value));
        found.map_or("", String::as_str)
    }

    pub fn rows(&self) -> Vec<Vec<(&'static Field, &str)>> {
        let mut rows: Vec<Vec<_>> = Vec::new();
        for (field, value) in fields(self.kind).iter().zip(&self.values) {
            match rows.last_mut() {
                Some(row) if field.is_beside => row.push((field, value.as_str())),
                _ => rows.push(vec![(field, value.as_str())]),
            }
        }
        rows
    }

    pub fn amount(&self, column: &str) -> Option<Amount> {
        Amount::plain(self.get(column))
    }

    pub fn number(&self, column: &str) -> Option<Rate> {
        Rate::parse(self.get(column))
    }

    /// Why this cannot be saved, in words.
    pub fn problems(&self) -> Vec<String> {
        let list = fields(self.kind).iter().zip(&self.values);
        list.filter_map(|(field, value)| {
            let what = field.label.trim_end_matches(" (optional)");
            store(field, value)
                .err()
                .map(|problem| format!("{what} {problem}"))
        })
        .collect()
    }

    pub fn insert(&self, db: &Connection) -> Result<Id> {
        let now = now();
        let mut columns = vec!["created_at", "updated_at"];
        let mut values = vec![Value::Text(now.clone()), Value::Text(now)];
        for (field, value) in self.stored()? {
            columns.push(field.column);
            values.push(value);
        }
        let places = vec!["?"; columns.len()].join(", ");
        let sql = format!(
            "INSERT INTO {} ({}) VALUES ({places}) RETURNING id",
            self.kind.path,
            columns.join(", ")
        );
        Ok(db.query_row(&sql, params_from_iter(values), |row| row.get(0))?)
    }

    pub fn save(&self, db: &Connection, id: Id) -> Result<()> {
        let old = Self::load(db, self.kind, Some(id))?;
        for (field, value) in self.stored()? {
            if old.get(field.column) == self.get(field.column) {
                continue;
            }
            let (table, column) = (self.kind.path, field.column);
            db.execute(
                &format!("UPDATE {table} SET {column} = ?2, updated_at = ?3 WHERE id = ?1"),
                params![id, value, now()],
            )?;
            lock(db, table, id, &[column])?;
        }
        Ok(())
    }

    fn stored(&self) -> Result<Vec<(&'static Field, Value)>> {
        let list = fields(self.kind).iter().zip(&self.values);
        list.map(|(field, value)| match store(field, value) {
            Ok(value) => Ok((field, value)),
            Err(problem) => Err(format!("{} {problem}", field.column).into()),
        })
        .collect()
    }
}

fn store(field: &Field, text: &str) -> Result<Value, &'static str> {
    if text.is_empty() {
        return if field.is_required {
            Err("can't be blank")
        } else {
            Ok(Value::Null)
        };
    }
    let is_number = !matches!(field.input, Input::Text | Input::Date);
    if is_number && text.starts_with('-') {
        return Err("must be greater than or equal to 0");
    }
    match &field.input {
        Input::Text => Some(Value::Text(text.to_owned())),
        Input::Number(decimals, _) | Input::Money(decimals) | Input::Exact(decimals) => {
            let units = Rate::parse(text).and_then(|number| number.units(*decimals));
            units.map(Value::Integer)
        }
        Input::Date => text
            .parse::<Date>()
            .ok()
            .map(|d| Value::Text(d.to_string())),
    }
    .ok_or("is not valid")
}
