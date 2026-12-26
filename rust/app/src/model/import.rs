//! Importing a CSV file, in the steps of the Rails app: upload, say which column is what, fix the rows that are wrong,
//! say what the accounts, categories and tags in the file are, and publish. Publishing can be undone.

use std::collections::HashMap;

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::family::Family;
use super::{job, now, options};
use crate::clock;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Rate};

mod file;
mod mapping;
mod publish;

pub use file::{Sample, is_usable, parse_date, sanitize_number};
pub use mapping::{Mapping, Preview, Step};

pub const MAX_ROWS: usize = 10_000;
pub const MAX_ACCOUNT_ROWS: usize = 50;
/// Different categories, tags or accounts in one file. More than that is a wrong column, such as the names, and every
/// one of them would become a new category that stays when the import is undone.
pub const MAX_VALUES: usize = 500;
/// The choice "Add as new …" in the assignment of categories, tags and accounts.
pub const CREATE_NEW: &str = "internal_new_resource";

pub const SEPARATORS: [(&str, &str); 2] = [(",", "Comma (,)"), (";", "Semicolon (;)")];
/// What an amount looks like, with what separates the thousands and the decimals.
pub const NUMBER_FORMATS: [(&str, Option<char>, char); 4] = [
    ("1,234.56", Some('.'), ','),
    ("1.234,56", Some(','), '.'),
    ("1 234,56", Some(','), ' '),
    ("1,234", None, ','),
];
pub const SIGNAGE: [(&str, &str); 2] = [
    ("inflows_positive", "Incomes are positive"),
    ("inflows_negative", "Incomes are negative"),
];
pub const STRATEGIES: [(&str, &str); 2] = [
    ("signed_amount", "Signed amount"),
    ("custom_column", "Custom column"),
];

/// Columns of `imports` that the configuration form changes, apart from the date and number formats.
pub const COLUMN_LABELS: [&str; 13] = [
    "date_col_label",
    "amount_col_label",
    "name_col_label",
    "category_col_label",
    "tags_col_label",
    "account_col_label",
    "qty_col_label",
    "ticker_col_label",
    "price_col_label",
    "entity_type_col_label",
    "notes_col_label",
    "currency_col_label",
    "exchange_operating_mic_col_label",
];
const OTHER_SETTINGS: [&str; 5] = [
    "date_format",
    "number_format",
    "signage_convention",
    "amount_type_strategy",
    "amount_type_inflow_value",
];
/// The columns of `import_rows` that hold what was in the file.
pub const FIELDS: [&str; 13] = [
    "account",
    "date",
    "qty",
    "ticker",
    "exchange_operating_mic",
    "price",
    "amount",
    "currency",
    "name",
    "category",
    "tags",
    "entity_type",
    "notes",
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Type {
    Transaction,
    Trade,
    Account,
    Mint,
}

impl Type {
    pub const ALL: [Self; 4] = [Self::Transaction, Self::Trade, Self::Account, Self::Mint];

    pub fn name(self) -> &'static str {
        match self {
            Self::Transaction => "TransactionImport",
            Self::Trade => "TradeImport",
            Self::Account => "AccountImport",
            Self::Mint => "MintImport",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Transaction => "Transaction Import",
            Self::Trade => "Trade Import",
            Self::Account => "Account Import",
            Self::Mint => "Mint Import",
        }
    }

    pub fn by_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// The fields that the rows are checked and shown with.
    pub fn columns(self, has_account: bool) -> Vec<&'static str> {
        let mut list: Vec<&str> = match self {
            Self::Transaction => vec![
                "date", "amount", "name", "currency", "category", "tags", "notes",
            ],
            Self::Trade => vec![
                "date",
                "ticker",
                "exchange_operating_mic",
                "currency",
                "qty",
                "price",
                "name",
            ],
            Self::Account => vec!["entity_type", "name", "amount", "currency"],
            Self::Mint => vec![
                "date", "amount", "name", "currency", "category", "tags", "account", "notes",
            ],
        };
        if !has_account && matches!(self, Self::Transaction | Self::Trade) {
            list.insert(0, "account");
        }
        list
    }

    fn required(self) -> &'static [&'static str] {
        match self {
            Self::Transaction | Self::Mint => &["date", "amount"],
            Self::Trade => &["date", "ticker", "qty", "price"],
            Self::Account => &["name", "amount"],
        }
    }

    pub fn max_rows(self) -> usize {
        match self {
            Self::Account => MAX_ACCOUNT_ROWS,
            _ => MAX_ROWS,
        }
    }

    /// A file that shows the columns that can be used.
    pub fn sample(self, has_account: bool) -> &'static str {
        match (self, has_account) {
            (Self::Transaction, false) => {
                "date*,amount*,name,currency,category,tags,account,notes\n\
                 05/15/2024,-45.99,Grocery Store,USD,Food,groceries|essentials,Checking Account,Monthly grocery run\n\
                 05/16/2024,1500.00,Salary,,Income,,Main Account,\n\
                 05/17/2024,-12.50,Coffee Shop,,,coffee,,\n"
            }
            (Self::Transaction, true) => {
                "date*,amount*,name,currency,category,tags,notes\n\
                 05/15/2024,-45.99,Grocery Store,USD,Food,groceries|essentials,Monthly grocery run\n\
                 05/16/2024,1500.00,Salary,,Income,,\n\
                 05/17/2024,-12.50,Coffee Shop,,,coffee,\n"
            }
            (Self::Trade, false) => {
                "date*,ticker*,exchange_operating_mic,currency,qty*,price*,account,name\n\
                 05/15/2024,AAPL,XNAS,USD,10,150.00,Trading Account,Apple Inc. Purchase\n\
                 05/16/2024,GOOGL,XNAS,USD,-5,2500.00,Investment Account,Alphabet Inc. Sale\n"
            }
            (Self::Trade, true) => {
                "date*,ticker*,exchange_operating_mic,currency,qty*,price*,name\n\
                 05/15/2024,AAPL,XNAS,USD,10,150.00,Apple Inc. Purchase\n\
                 05/16/2024,GOOGL,XNAS,USD,-5,2500.00,Alphabet Inc. Sale\n"
            }
            (Self::Account, _) => {
                "Account type*,Name*,Balance*,Currency\n\
                 Checking,Main Checking Account,1000.00,USD\n\
                 Savings,Emergency Fund,5000.00,USD\n\
                 Credit Card,Rewards Card,-500.00,USD\n"
            }
            (Self::Mint, _) => {
                "Date,Amount,Account Name,Description,Category,Labels,Currency,Notes,Transaction Type\n\
                 01/01/2024,-8.55,Checking,Starbucks,Food & Drink,Coffee|Breakfast,USD,Morning coffee,debit\n\
                 04/15/2024,2000,Savings,Paycheck,Income,,USD,Bi-weekly salary,credit\n"
            }
        }
    }
}

pub struct Import {
    pub id: Id,
    pub family: Id,
    pub kind: Type,
    pub account: Option<Id>,
    /// `pending`, `importing`, `complete`, `reverting`, `revert_failed` or `failed`.
    pub status: String,
    pub col_sep: char,
    pub is_uploaded: bool,
    pub error: String,
    pub updated_at: String,
    settings: HashMap<&'static str, String>,
}

pub struct Row {
    pub id: Id,
    values: Vec<String>,
}

impl Row {
    pub fn get(&self, field: &str) -> &str {
        let place = FIELDS.iter().position(|known| *known == field);
        place
            .and_then(|place| self.values.get(place))
            .map_or("", String::as_str)
    }

    pub fn tags(&self) -> Vec<String> {
        let tags = self.get("tags");
        if tags.trim().is_empty() {
            vec![String::new()]
        } else {
            tags.split('|').map(|tag| tag.trim().to_owned()).collect()
        }
    }

    /// What is wrong, by field.
    pub fn problems(&self, import: &Import, today: Date) -> Vec<(&'static str, String)> {
        let mut problems = Vec::new();
        for &field in import.kind.required() {
            if self.get(field).trim().is_empty() {
                problems.push((field, format!("{} is required", title(field))));
            }
        }
        let amount = self.get("amount");
        if !amount.is_empty() && Amount::plain(amount).is_none() {
            problems.push(("amount", "Amount is not a number".into()));
        }
        let date = self.get("date");
        if !date.is_empty() {
            let format = import.setting("date_format");
            // Thirty years back, like the Rails app.
            let oldest = today
                .checked_sub(jiff::Span::new().years(30))
                .unwrap_or(today);
            match parse_date(date, format) {
                None => problems.push((
                    "date",
                    format!("Date must exactly match the format: {format}"),
                )),
                Some(date) if date < oldest || date > today => {
                    problems.push(("date", format!("Date must be between {oldest} and {today}")));
                }
                Some(_) => {}
            }
        }
        for (field, what) in [("qty", "Quantity"), ("price", "Price")] {
            let value = self.get(field);
            if !value.is_empty() && Rate::parse(value.strip_prefix('-').unwrap_or(value)).is_none()
            {
                problems.push((field, format!("{what} is not a number")));
            }
        }
        let currency = self.get("currency");
        if currency.is_empty() {
            problems.push(("currency", "Currency can't be blank".into()));
        } else if !options::CURRENCIES.contains(currency) {
            problems.push(("currency", "Currency is not a valid currency code".into()));
        }
        problems
    }
}

/// Such as "Exchange operating mic".
pub fn title(field: &str) -> String {
    let text = field.replace('_', " ");
    let mut characters = text.chars();
    let first = characters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(characters).collect()
}

impl Import {
    pub fn create(db: &Connection, family: &Family, kind: Type, account: Option<Id>) -> Result<Id> {
        let id: Id = db.query_row(
            "INSERT INTO imports (family_id, type, account_id, status, date_format, number_format, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'pending', ?4, '1,234.56', ?5, ?5) RETURNING id",
            params![family.id, kind.name(), account, family.date_format, now()],
            |row| row.get(0),
        )?;
        if kind == Type::Mint {
            db.execute(
                "UPDATE imports SET signage_convention = 'inflows_positive', date_col_label = 'Date',
                 date_format = '%m/%d/%Y', name_col_label = 'Description', amount_col_label = 'Amount',
                 currency_col_label = 'Currency', account_col_label = 'Account Name', category_col_label = 'Category',
                 tags_col_label = 'Labels', notes_col_label = 'Notes', entity_type_col_label = 'Transaction Type'
                 WHERE id = ?",
                [id],
            )?;
        }
        Ok(id)
    }

    fn select() -> String {
        let settings: Vec<&str> = COLUMN_LABELS
            .iter()
            .chain(&OTHER_SETTINGS)
            .copied()
            .collect();
        format!(
            "SELECT id, family_id, type, account_id, coalesce(status, 'pending'), coalesce(col_sep, ','),
             coalesce(octet_length(raw_file_str), 0) > 0, coalesce(error, ''), updated_at, {} FROM imports",
            settings.join(", ")
        )
    }

    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Self>> {
        let kind: String = row.get(2)?;
        let Some(kind) = Type::by_name(&kind) else {
            return Ok(None);
        };
        let separator: String = row.get(5)?;
        let mut settings = HashMap::new();
        for (place, name) in COLUMN_LABELS.iter().chain(&OTHER_SETTINGS).enumerate() {
            let value: Option<String> = row.get(9 + place)?;
            settings.insert(*name, value.unwrap_or_default());
        }
        Ok(Some(Self {
            id: row.get(0)?,
            family: row.get(1)?,
            kind,
            account: row.get(3)?,
            status: row.get(4)?,
            col_sep: separator.chars().next().unwrap_or(','),
            is_uploaded: row.get(6)?,
            error: row.get(7)?,
            updated_at: row.get(8)?,
            settings,
        }))
    }

    pub fn find(db: &Connection, family: Id, id: Id) -> Result<Option<Self>> {
        let sql = format!("{} WHERE family_id = ? AND id = ?", Self::select());
        let found = db
            .query_row(&sql, params![family, id], Self::from_row)
            .optional()?;
        Ok(found.flatten())
    }

    /// The newest first.
    pub fn all_in(db: &Connection, family: Id) -> Result<Vec<Self>> {
        let sql = format!(
            "{} WHERE family_id = ? ORDER BY created_at DESC",
            Self::select()
        );
        let mut statement = db.prepare(&sql)?;
        let rows = statement.query_map([family], Self::from_row)?;
        let imports: Vec<Option<Self>> = rows.collect::<rusqlite::Result<_>>()?;
        Ok(imports.into_iter().flatten().collect())
    }

    pub fn setting(&self, name: &str) -> &str {
        self.settings.get(name).map_or("", String::as_str)
    }

    pub fn has_account(&self) -> bool {
        self.account.is_some()
    }

    pub fn is_complete(&self) -> bool {
        self.status == "complete"
    }

    pub fn can_revert(&self) -> bool {
        matches!(self.status.as_str(), "complete" | "revert_failed")
    }

    pub fn set_status(&self, db: &Connection, status: &str, error: Option<&str>) -> Result<()> {
        db.execute(
            "UPDATE imports SET status = ?2, error = ?3, updated_at = ?4 WHERE id = ?1",
            params![self.id, status, error, now()],
        )?;
        Ok(())
    }

    pub fn upload(
        &self,
        db: &Connection,
        text: &str,
        separator: char,
        account: Option<Id>,
    ) -> Result<()> {
        db.execute(
            "UPDATE imports SET raw_file_str = ?2, col_sep = ?3, account_id = ?4, updated_at = ?5 WHERE id = ?1",
            params![self.id, text, separator.to_string(), account, now()],
        )?;
        Ok(())
    }

    fn row_sql(condition: &str) -> String {
        let fields: Vec<String> = FIELDS
            .iter()
            .map(|field| format!("coalesce({field}, '')"))
            .collect();
        format!(
            "SELECT id, {} FROM import_rows WHERE import_id = ?1 {condition} ORDER BY rowid",
            fields.join(", ")
        )
    }

    fn row_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
        Ok(Row {
            id: row.get(0)?,
            values: (1..=FIELDS.len())
                .map(|place| row.get(place))
                .collect::<rusqlite::Result<_>>()?,
        })
    }

    /// Does something with every row, in the order of the file.
    pub fn each_row(&self, db: &Connection, mut work: impl FnMut(Row) -> Result<()>) -> Result<()> {
        let mut statement = db.prepare(&Self::row_sql(""))?;
        let mut rows = statement.query([self.id])?;
        while let Some(row) = rows.next()? {
            work(Self::row_of(row)?)?;
        }
        Ok(())
    }

    pub fn row(&self, db: &Connection, id: Id) -> Result<Option<Row>> {
        let sql = Self::row_sql("AND id = ?2");
        Ok(db
            .query_row(&sql, params![self.id, id], Self::row_of)
            .optional()?)
    }

    pub fn row_count(&self, db: &Connection) -> Result<usize> {
        let count: u32 = db.query_row(
            "SELECT count(*) FROM import_rows WHERE import_id = ?",
            [self.id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    /// Changes one field of a row, also to something wrong, which is then pointed out.
    pub fn change_row(&self, db: &Connection, row: Id, field: &str, value: &str) -> Result<()> {
        let Some(field) = FIELDS.iter().find(|known| **known == field) else {
            return Ok(());
        };
        db.execute(
            &format!("UPDATE import_rows SET {field} = ?3, updated_at = ?4 WHERE import_id = ?1 AND id = ?2"),
            params![self.id, row, value, now()],
        )?;
        Ok(())
    }

    /// Whether there are rows and none of them is wrong.
    pub fn is_clean(&self, db: &Connection, today: Date) -> Result<bool> {
        let (mut count, mut wrong) = (0, false);
        self.each_row(db, |row| {
            count += 1;
            wrong = wrong || !row.problems(self, today).is_empty();
            Ok(())
        })?;
        Ok(count > 0 && !wrong)
    }

    pub fn is_publishable(&self, db: &Connection, today: Date) -> Result<bool> {
        Ok(self.is_clean(db, today)? && self.mappings(db)?.iter().all(|m| m.is_valid(self)))
    }

    /// The last finished import of the same kind into the same account, whose choices can be used again.
    pub fn template(&self, db: &Connection) -> Result<Option<Id>> {
        Ok(db
            .query_row(
                "SELECT id FROM imports WHERE family_id = ?1 AND type = ?2 AND account_id IS ?3
                 AND status = 'complete' AND id <> ?4 ORDER BY created_at DESC LIMIT 1",
                params![self.family, self.kind.name(), self.account, self.id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn apply_template(&self, db: &Connection, template: Id) -> Result<()> {
        let columns: Vec<String> = COLUMN_LABELS
            .iter()
            .chain(&["date_format", "signage_convention", "number_format"])
            .map(|name| format!("{name} = (SELECT {name} FROM imports WHERE id = ?2)"))
            .collect();
        db.execute(
            &format!("UPDATE imports SET {} WHERE id = ?1", columns.join(", ")),
            params![self.id, template],
        )?;
        Ok(())
    }

    /// Removes the import with everything that it added.
    pub fn delete(&self, db: &Connection) -> Result<Vec<String>> {
        let files = self.revert(db)?;
        for sql in [
            "DELETE FROM import_rows WHERE import_id = ?",
            "DELETE FROM import_mappings WHERE import_id = ?",
            "UPDATE accounts SET import_id = NULL WHERE import_id = ?",
            "UPDATE entries SET import_id = NULL WHERE import_id = ?",
            "DELETE FROM imports WHERE id = ?",
        ] {
            db.execute(sql, [self.id])?;
        }
        Ok(files)
    }
}

/// What tells that two jobs are for the same import.
pub fn job_key(import: Id) -> String {
    format!("import {import}")
}

/// The file of a finished import is only needed to read it again with other columns after a revert. That can still be
/// done later, but then the file has to be uploaded again.
pub fn forget_old_files(db: &Connection) -> Result<()> {
    let month = std::time::Duration::from_secs(30 * 24 * 60 * 60);
    db.execute(
        "UPDATE imports SET raw_file_str = NULL
         WHERE status = 'complete' AND updated_at < ? AND raw_file_str IS NOT NULL",
        [clock::timestamp(clock::now() - month)],
    )?;
    Ok(())
}

/// An import that says it is being published or reverted, but has no job that does it, never will be. That happens
/// when a job is given up, for example because the app stopped every time while doing it.
pub fn fail_abandoned(db: &Connection) -> Result<()> {
    let mut statement =
        db.prepare("SELECT id, status FROM imports WHERE status IN ('importing', 'reverting')")?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, Id>(0)?, row.get::<_, String>(1)?))
    })?;
    for (id, status) in rows.collect::<rusqlite::Result<Vec<_>>>()? {
        if !job::has_waiting(db, &job_key(id))? {
            let failed = if status == "importing" {
                "failed"
            } else {
                "revert_failed"
            };
            db.execute(
                "UPDATE imports SET status = ?2, error = 'the app could not finish this', updated_at = ?3 WHERE id = ?1",
                params![id, failed, now()],
            )?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests;
