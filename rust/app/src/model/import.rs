//! Importing a CSV file, in the steps of the Rails app: upload, say which column is what, fix the rows that are wrong,
//! say what the accounts, categories and tags in the file are, and publish. Publishing can be undone.

use std::collections::hash_map::Entry as Slot;
use std::collections::{BTreeSet, HashMap, HashSet};

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use super::account::{self, Account, KINDS, Kind};
use super::attachment;
use super::details::Details;
use super::entry::{self, Entry};
use super::family::Family;
use super::{job, now, options, trade};
use crate::clock;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::money::{Amount, Rate};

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

/// Reads a date in the format of the household, such as `%d/%m/%Y`. Days and months can have one digit.
pub fn parse_date(text: &str, format: &str) -> Option<Date> {
    let mut text = text.trim();
    let mut format = format.chars();
    let (mut year, mut month, mut day) = (None, None, None);
    while let Some(next) = format.next() {
        if next != '%' {
            text = text.strip_prefix(next)?;
            continue;
        }
        let kind = format.next()?;
        let longest = if kind == 'Y' { 4 } else { 2 };
        if kind == 'e' {
            text = text.trim_start_matches(' ');
        }
        let length = text
            .bytes()
            .take(longest)
            .take_while(u8::is_ascii_digit)
            .count();
        let (digits, rest) = text.split_at_checked(length)?;
        text = rest;
        match kind {
            'Y' if length == 4 => year = digits.parse::<i16>().ok(),
            'm' => month = digits.parse::<i8>().ok(),
            'd' | 'e' => day = digits.parse::<i8>().ok(),
            _ => return None,
        }
    }
    if !text.is_empty() {
        return None;
    }
    Date::new(year?, month?, day?).ok()
}

/// The number in a cell, with a point before the decimals. Empty if it is not a number.
pub fn sanitize_number(value: &str, format: &str) -> String {
    let Some(&(_, separator, delimiter)) = NUMBER_FORMATS.iter().find(|(name, ..)| *name == format)
    else {
        return String::new();
    };
    let mut text = value.trim().to_owned();
    if delimiter == ' ' {
        text.retain(|c| !c.is_whitespace());
    } else {
        text.retain(|c| c.is_ascii_digit() || c == delimiter || Some(c) == separator || c == '-');
        text.retain(|c| c != delimiter);
    }
    if let Some(separator) = separator {
        text = text.replace(separator, ".");
    }
    let digits = text.strip_prefix('-').unwrap_or(&text);
    let (whole, decimals) = digits.split_once('.').unwrap_or((digits, ""));
    let is_number = !whole.is_empty()
        && whole
            .bytes()
            .chain(decimals.bytes())
            .all(|b| b.is_ascii_digit());
    if is_number { text } else { String::new() }
}

/// A CSV file as text, read a record at a time.
struct Csv<'a> {
    headers: Vec<String>,
    reader: csv::Reader<&'a [u8]>,
}

impl<'a> Csv<'a> {
    fn open(text: &'a str, separator: char) -> Result<Self> {
        let text = text.trim_start_matches('\u{feff}').trim();
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(u8::try_from(separator).unwrap_or(b','))
            .flexible(true)
            .from_reader(text.as_bytes());
        let headers = reader.headers().map_err(unreadable)?;
        let headers = headers.iter().map(|h| h.trim().to_owned()).collect();
        Ok(Self { headers, reader })
    }

    fn records(&mut self) -> impl Iterator<Item = Result<csv::StringRecord>> {
        self.reader
            .records()
            .map(|record| record.map_err(unreadable))
    }
}

fn unreadable(error: csv::Error) -> Error {
    Error::Message(format!("the CSV file cannot be read: {error}"))
}

/// Whether there are column names and at least one row.
pub fn is_usable(text: &str, separator: char) -> bool {
    let Ok(mut csv) = Csv::open(text, separator) else {
        return false;
    };
    let has_headers = csv.headers.iter().any(|header| !header.is_empty());
    let mut rows = 0;
    for record in csv.records() {
        if record.is_err() {
            return false;
        }
        rows += 1;
    }
    has_headers && rows > 0
}

/// The column names and the first rows of the file.
pub struct Sample {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// The different values of each column that has few of them.
    pub values: Vec<(String, Vec<String>)>,
}

/// What a mapping assigns.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    Category,
    Tag,
    Account,
    AccountType,
}

impl Step {
    pub fn name(self) -> &'static str {
        match self {
            Self::Category => "Import::CategoryMapping",
            Self::Tag => "Import::TagMapping",
            Self::Account => "Import::AccountMapping",
            Self::AccountType => "Import::AccountTypeMapping",
        }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Self::Category => "category",
            Self::Tag => "tag",
            Self::Account => "account",
            Self::AccountType => "account type",
        }
    }

    pub fn plural(self) -> &'static str {
        match self {
            Self::Category => "categories",
            Self::Tag => "tags",
            Self::Account => "accounts",
            Self::AccountType => "account types",
        }
    }

    /// The values of a row that need this kind of assignment.
    fn keys(self, row: &Row) -> Vec<String> {
        match self {
            Self::Category => vec![row.get("category").to_owned()],
            Self::Tag => row.tags(),
            Self::Account => vec![row.get("account").to_owned()],
            Self::AccountType => vec![row.get("entity_type").to_owned()],
        }
    }

    fn table(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Category => Some(("categories", "Category")),
            Self::Tag => Some(("tags", "Tag")),
            Self::Account => Some(("accounts", "Account")),
            Self::AccountType => None,
        }
    }
}

pub struct Mapping {
    pub id: Id,
    pub step: Step,
    pub key: String,
    /// The kind of account that stands for this one.
    pub value: String,
    pub create_when_empty: bool,
    pub mappable: Option<Id>,
    /// Rows that have it.
    pub count: usize,
}

impl Mapping {
    pub fn is_valid(&self, import: &Import) -> bool {
        match self.step {
            Step::Account => {
                import.account.is_some()
                    || self.mappable.is_some()
                    || (self.create_when_empty && !self.key.is_empty())
            }
            Step::AccountType => Kind::by_name(&self.value).is_some(),
            Step::Category | Step::Tag => true,
        }
    }
}

/// What publishing will add.
pub struct Preview {
    pub label: &'static str,
    pub icon: &'static str,
    pub count: usize,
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

    fn raw(&self, db: &Connection) -> Result<String> {
        Ok(db.query_row(
            "SELECT coalesce(raw_file_str, '') FROM imports WHERE id = ?",
            [self.id],
            |row| row.get(0),
        )?)
    }

    pub fn sample(&self, db: &Connection) -> Result<Sample> {
        const MOST_VALUES: usize = 50;
        let raw = self.raw(db)?;
        let mut csv = Csv::open(&raw, self.col_sep)?;
        let headers = csv.headers.clone();
        let mut rows = Vec::new();
        let mut values: Vec<Option<BTreeSet<String>>> = vec![Some(BTreeSet::new()); headers.len()];
        for record in csv.records() {
            let record = record?;
            if rows.len() < 2 {
                rows.push(record.iter().map(|cell| cell.trim().to_owned()).collect());
            }
            for (found, cell) in values.iter_mut().zip(record.iter()) {
                if let Some(set) = found {
                    set.insert(cell.trim().to_owned());
                    if set.len() > MOST_VALUES {
                        *found = None;
                    }
                }
            }
        }
        let values = headers
            .iter()
            .zip(values)
            .filter_map(|(header, set)| Some((header.clone(), set?.into_iter().collect())))
            .collect();
        Ok(Sample {
            headers,
            rows,
            values,
        })
    }

    /// Saves the choices of the configuration form. The names are from the lists of this module.
    pub fn configure<'a>(
        &self,
        db: &Connection,
        sent: impl Fn(&str) -> Option<&'a str>,
    ) -> Result<()> {
        for &name in COLUMN_LABELS.iter().chain(&OTHER_SETTINGS) {
            let Some(value) = sent(name) else {
                continue;
            };
            let is_allowed = match name {
                "date_format" => options::DATE_FORMATS.contains(value),
                "number_format" => NUMBER_FORMATS.iter().any(|(known, ..)| *known == value),
                "signage_convention" => SIGNAGE.iter().any(|(known, _)| *known == value),
                "amount_type_strategy" => STRATEGIES.iter().any(|(known, _)| *known == value),
                _ => true,
            };
            if !is_allowed {
                continue;
            }
            db.execute(
                &format!("UPDATE imports SET {name} = ?2, updated_at = ?3 WHERE id = ?1"),
                params![self.id, value, now()],
            )?;
        }
        Ok(())
    }

    /// Fills the rows from the file, one at a time, with the chosen columns.
    pub fn generate_rows(&self, db: &Connection, family: &Family) -> Result<usize> {
        db.execute("DELETE FROM import_rows WHERE import_id = ?", [self.id])?;
        let raw = self.raw(db)?;
        let mut csv = Csv::open(&raw, self.col_sep)?;
        let headers = csv.headers.clone();
        let place = |label: &str| {
            let chosen = self.setting(label);
            headers
                .iter()
                .position(|header| !chosen.is_empty() && header == chosen)
        };
        let labels: Vec<Option<usize>> = FIELDS
            .iter()
            .map(|field| place(&format!("{field}_col_label")))
            .collect();
        let transaction_type = headers.iter().position(|h| h == "Transaction Type");
        let format = self.setting("number_format");

        let marks = vec!["?"; FIELDS.len() + 3].join(", ");
        let mut insert = db.prepare(&format!(
            "INSERT INTO import_rows (import_id, {}, created_at, updated_at) VALUES ({marks})",
            FIELDS.join(", ")
        ))?;
        let time = now();
        let steps = self.steps();
        let mut different: Vec<HashSet<String>> = vec![HashSet::new(); steps.len()];
        let mut count = 0;
        for record in csv.records() {
            let record = record?;
            if count == self.kind.max_rows() {
                return Err(self.too_many_rows());
            }
            let cell = |place: Option<usize>| {
                place
                    .and_then(|place| record.get(place))
                    .map(str::trim)
                    .unwrap_or("")
            };
            let values = FIELDS.iter().zip(&labels).map(|(&field, &place)| {
                let text = cell(place);
                match field {
                    "amount" if self.kind == Type::Mint => {
                        // Mint says in another column which way the money went.
                        let amount = sanitize_number(text, format);
                        let is_credit = cell(transaction_type) == "credit";
                        match amount.strip_prefix('-') {
                            _ if is_credit => amount,
                            Some(positive) => positive.to_owned(),
                            None if amount.is_empty() => amount,
                            None => format!("-{amount}"),
                        }
                    }
                    "qty" | "price" | "amount" => sanitize_number(text, format),
                    "currency" if text.is_empty() => family.currency.clone(),
                    "name" if text.is_empty() => "Imported item".to_owned(),
                    _ => text.to_owned(),
                }
            });
            let row = Row {
                id: self.id,
                values: values.collect(),
            };
            for (step, different) in steps.iter().zip(&mut different) {
                different.extend(step.keys(&row));
                if different.len() > MAX_VALUES {
                    return Err(format!(
                        "The column for {} has more than {MAX_VALUES} different values. Please choose another one.",
                        step.plural()
                    )
                    .into());
                }
            }
            let mut all: Vec<rusqlite::types::Value> = Vec::with_capacity(FIELDS.len() + 3);
            all.push(rusqlite::types::Value::Blob(id_bytes(self.id)?));
            all.extend(row.values.into_iter().map(rusqlite::types::Value::Text));
            all.push(rusqlite::types::Value::Text(time.clone()));
            all.push(rusqlite::types::Value::Text(time.clone()));
            insert.execute(params_from_iter(all))?;
            count += 1;
        }
        Ok(count)
    }

    pub fn too_many_rows(&self) -> Error {
        let max = self.kind.max_rows();
        Error::Message(format!(
            "Your import exceeds the maximum row count of {max}."
        ))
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

    pub fn steps(&self) -> Vec<Step> {
        let mut steps = match self.kind {
            Type::Transaction | Type::Mint => vec![Step::Category, Step::Tag],
            Type::Trade => Vec::new(),
            Type::Account => vec![Step::AccountType],
        };
        if self.kind == Type::Mint
            || (self.account.is_none() && matches!(self.kind, Type::Transaction | Type::Trade))
        {
            steps.push(Step::Account);
        }
        steps
    }

    /// The assignments, by what they are for.
    pub fn mappings(&self, db: &Connection) -> Result<Vec<Mapping>> {
        let mut statement = db.prepare(
            "SELECT id, type, coalesce(key, ''), coalesce(value, ''), coalesce(create_when_empty, 0), mappable_id
             FROM import_mappings WHERE import_id = ? ORDER BY key, id",
        )?;
        let rows = statement.query_map([self.id], |row| {
            let name: String = row.get(1)?;
            let step = [Step::Category, Step::Tag, Step::Account, Step::AccountType]
                .into_iter()
                .find(|step| step.name() == name);
            Ok(match step {
                Some(step) => Some(Mapping {
                    id: row.get(0)?,
                    step,
                    key: row.get(2)?,
                    value: row.get(3)?,
                    create_when_empty: row.get(4)?,
                    mappable: row.get(5)?,
                    count: 0,
                }),
                None => None,
            })
        })?;
        let found: Vec<Option<Mapping>> = rows.collect::<rusqlite::Result<_>>()?;
        let mut mappings: Vec<Mapping> = found.into_iter().flatten().collect();
        let mut counts: HashMap<(&str, String), usize> = HashMap::new();
        let steps = self.steps();
        self.each_row(db, |row| {
            for step in &steps {
                for key in step.keys(&row) {
                    *counts.entry((step.name(), key)).or_default() += 1;
                }
            }
            Ok(())
        })?;
        for mapping in &mut mappings {
            mapping.count = counts
                .get(&(mapping.step.name(), mapping.key.clone()))
                .copied()
                .unwrap_or(0);
        }
        Ok(mappings)
    }

    /// Adds an assignment for everything in the rows, finds what the household has by name, and forgets the
    /// assignments that nothing needs any more. What was chosen by hand is found again, as in the Rails app.
    pub fn sync_mappings(&self, db: &Connection) -> Result<()> {
        let steps = self.steps();
        let mut keys: Vec<BTreeSet<String>> = vec![BTreeSet::new(); steps.len()];
        self.each_row(db, |row| {
            for (step, keys) in steps.iter().zip(&mut keys) {
                keys.extend(step.keys(&row));
            }
            Ok(())
        })?;
        let mut kept: HashSet<Id> = HashSet::new();
        for (step, keys) in steps.iter().zip(keys) {
            for key in keys {
                let mappable: Option<Id> = match step.table() {
                    Some((table, _)) => db
                        .query_row(
                            &format!("SELECT id FROM {table} WHERE family_id = ?1 AND name = ?2 ORDER BY created_at, id LIMIT 1"),
                            params![self.family, key],
                            |row| row.get(0),
                        )
                        .optional()?,
                    None => None,
                };
                let create = !key.is_empty() && mappable.is_none();
                let kind = step.table().filter(|_| mappable.is_some()).map(|t| t.1);
                let known: Option<Id> = db
                    .query_row(
                        "SELECT id FROM import_mappings WHERE import_id = ?1 AND type = ?2 AND coalesce(key, '') = ?3",
                        params![self.id, step.name(), key],
                        |row| row.get(0),
                    )
                    .optional()?;
                let id = match known {
                    Some(id) => {
                        db.execute(
                            "UPDATE import_mappings SET mappable_id = ?2, mappable_type = ?3, create_when_empty = ?4,
                             updated_at = ?5 WHERE id = ?1",
                            params![id, mappable, kind, create, now()],
                        )?;
                        id
                    }
                    None => db.query_row(
                        "INSERT INTO import_mappings (import_id, type, key, mappable_id, mappable_type,
                             create_when_empty, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7) RETURNING id",
                        params![self.id, step.name(), key, mappable, kind, create, now()],
                        |row| row.get(0),
                    )?,
                };
                kept.insert(id);
            }
        }
        for mapping in self.mappings(db)? {
            if !kept.contains(&mapping.id) {
                db.execute("DELETE FROM import_mappings WHERE id = ?", [mapping.id])?;
            }
        }
        Ok(())
    }

    /// Saves what somebody chose for one assignment. `choice` is `CREATE_NEW`, an id, or empty.
    pub fn assign(&self, db: &Connection, mapping: Id, choice: &str) -> Result<()> {
        let Some(mapping) = self.mappings(db)?.into_iter().find(|m| m.id == mapping) else {
            return Ok(());
        };
        let Some((table, kind)) = mapping.step.table() else {
            let value = KINDS.iter().find(|known| known.name == choice);
            db.execute(
                "UPDATE import_mappings SET value = ?2, updated_at = ?3 WHERE id = ?1",
                params![mapping.id, value.map(|kind| kind.name), now()],
            )?;
            return Ok(());
        };
        let chosen = match choice.parse::<Id>() {
            Ok(id) => db
                .query_row(
                    &format!("SELECT id FROM {table} WHERE family_id = ?1 AND id = ?2"),
                    params![self.family, id],
                    |row| row.get::<_, Id>(0),
                )
                .optional()?,
            Err(()) => None,
        };
        db.execute(
            "UPDATE import_mappings SET mappable_id = ?2, mappable_type = ?3, create_when_empty = ?4, updated_at = ?5
             WHERE id = ?1",
            params![
                mapping.id,
                chosen,
                chosen.map(|_| kind),
                choice == CREATE_NEW,
                now()
            ],
        )?;
        Ok(())
    }

    pub fn is_publishable(&self, db: &Connection, today: Date) -> Result<bool> {
        Ok(self.is_clean(db, today)? && self.mappings(db)?.iter().all(|m| m.is_valid(self)))
    }

    pub fn preview(&self, db: &Connection) -> Result<Vec<Preview>> {
        let rows = self.row_count(db)?;
        let mappings = self.mappings(db)?;
        let new = |step| {
            mappings
                .iter()
                .filter(|m| m.step == step && m.create_when_empty && m.mappable.is_none())
                .count()
        };
        let line = |label, icon, count| Preview { label, icon, count };
        Ok(match self.kind {
            Type::Account => vec![line("Accounts", "building", rows)],
            _ => {
                let mut lines = vec![line("Transactions", "credit-card", rows)];
                if matches!(self.kind, Type::Transaction | Type::Mint) {
                    lines.push(line("Categories", "shapes", new(Step::Category)));
                    lines.push(line("Tags", "tags", new(Step::Tag)));
                }
                if self.account.is_none() {
                    lines.push(line("Accounts", "building", new(Step::Account)));
                }
                lines
            }
        })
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

    /// Adds everything to the household. The balances have to be calculated afterwards. Must run inside one write, so
    /// that it happens completely or not at all.
    pub fn publish(&self, db: &Connection, family: &Family) -> Result<()> {
        let today = family.today();
        if self.row_count(db)? > self.kind.max_rows() {
            return Err(self.too_many_rows());
        }
        if !self.is_publishable(db, today)? {
            return Err("The import has rows or assignments that are not finished.".into());
        }
        let ids = self.create_mappables(db, family)?;
        match self.kind {
            Type::Account => self.publish_accounts(db, family, today)?,
            _ => self.publish_entries(db, &ids)?,
        }
        Ok(())
    }

    /// Creates what the assignments say is new. Returns what each value of the file stands for.
    fn create_mappables(
        &self,
        db: &Connection,
        family: &Family,
    ) -> Result<HashMap<(&'static str, String), Id>> {
        let mut ids = HashMap::new();
        for mapping in self.mappings(db)? {
            let mut mappable = mapping.mappable;
            if mappable.is_none() && mapping.create_when_empty && !mapping.key.is_empty() {
                let existing = |table: &str| -> Result<Option<Id>> {
                    Ok(db
                        .query_row(
                            &format!(
                                "SELECT id FROM {table} WHERE family_id = ?1 AND name = ?2 LIMIT 1"
                            ),
                            params![self.family, mapping.key],
                            |row| row.get(0),
                        )
                        .optional()?)
                };
                mappable = match mapping.step {
                    Step::Category | Step::Tag => {
                        let table = if mapping.step == Step::Tag {
                            "tags"
                        } else {
                            "categories"
                        };
                        match existing(table)? {
                            Some(id) => Some(id),
                            None => Some(db.query_row(
                                &format!(
                                    "INSERT INTO {table} (family_id, name, created_at, updated_at)
                                          VALUES (?1, ?2, ?3, ?3) RETURNING id"
                                ),
                                params![self.family, mapping.key, now()],
                                |row| row.get(0),
                            )?),
                        }
                    }
                    Step::Account => match existing("accounts")? {
                        Some(id) => Some(id),
                        None => Some(self.new_account(db, family, &mapping.key)?),
                    },
                    Step::AccountType => None,
                };
                db.execute(
                    "UPDATE import_mappings SET mappable_id = ?2, mappable_type = ?3, updated_at = ?4 WHERE id = ?1",
                    params![mapping.id, mappable, mapping.step.table().map(|t| t.1), now()],
                )?;
            }
            if let Some(mappable) = mappable {
                ids.insert((mapping.step.name(), mapping.key), mappable);
            }
        }
        Ok(ids)
    }

    /// An empty cash account. Its balance follows from the transactions.
    fn new_account(&self, db: &Connection, family: &Family, name: &str) -> Result<Id> {
        let kind = Kind::by_name("Depository").ok_or("no cash accounts")?;
        let new = account::New {
            kind,
            name,
            subtype: None,
            currency: &family.currency,
            balance: Amount::ZERO,
            details: &Details::empty(kind),
            is_draft: false,
        };
        let id = account::create(db, self.family, family.today(), &new)?;
        db.execute(
            "UPDATE accounts SET import_id = ?2 WHERE id = ?1",
            params![id, self.id],
        )?;
        Ok(id)
    }

    fn publish_accounts(&self, db: &Connection, family: &Family, today: Date) -> Result<()> {
        let mappings = self.mappings(db)?;
        self.each_row(db, |row| {
            let key = row.get("entity_type");
            let kind = mappings
                .iter()
                .find(|m| m.step == Step::AccountType && m.key == key)
                .and_then(|m| Kind::by_name(&m.value))
                .ok_or("an account type is not assigned")?;
            let new = account::New {
                kind,
                name: row.get("name"),
                subtype: None,
                currency: row.get("currency"),
                balance: Amount::plain(row.get("amount")).unwrap_or(Amount::ZERO),
                details: &Details::empty(kind),
                is_draft: false,
            };
            let id = account::create(db, family.id, today, &new)?;
            db.execute(
                "UPDATE accounts SET import_id = ?2 WHERE id = ?1",
                params![id, self.id],
            )?;
            Ok(())
        })
    }

    fn publish_entries(
        &self,
        db: &Connection,
        ids: &HashMap<(&'static str, String), Id>,
    ) -> Result<()> {
        let mut accounts: HashMap<Id, Account> = HashMap::new();
        self.each_row(db, |row| {
            let account = match self.account {
                Some(account) => account,
                None => *ids
                    .get(&(Step::Account.name(), row.get("account").to_owned()))
                    .ok_or("an account is not assigned")?,
            };
            let account = match accounts.entry(account) {
                Slot::Occupied(known) => known.into_mut(),
                Slot::Vacant(empty) => {
                    let found = Account::find(db, self.family, account)?;
                    empty.insert(found.ok_or("the account is gone")?)
                }
            };
            let date = parse_date(row.get("date"), self.setting("date_format"))
                .ok_or("a date cannot be read")?;
            if self.kind == Type::Trade {
                return self.publish_trade(db, &row, account, date);
            }
            let amount = Amount::plain(row.get("amount")).ok_or("an amount cannot be read")?;
            let new = entry::New {
                account: account.id,
                date,
                name: row.get("name"),
                amount: self.signed(&row, amount),
                currency: row.get("currency"),
            };
            let (entry, transaction) = new.transaction(db, "standard")?;
            let notes = row.get("notes");
            db.prepare_cached("UPDATE entries SET import_id = ?2, notes = ?3 WHERE id = ?1")?
                .execute(params![entry, self.id, (!notes.is_empty()).then_some(notes)])?;
            let category = ids.get(&(Step::Category.name(), row.get("category").to_owned()));
            if let Some(category) = category {
                db.prepare_cached("UPDATE transactions SET category_id = ?2 WHERE id = ?1")?
                    .execute(params![transaction, category])?;
            }
            let mut added = HashSet::new();
            for tag in row.tags() {
                if let Some(tag) = ids.get(&(Step::Tag.name(), tag))
                    && added.insert(*tag)
                {
                    db.prepare_cached(
                        "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at)
                         VALUES (?1, 'Transaction', ?2, ?3, ?3)",
                    )?
                    .execute(params![tag, transaction, now()])?;
                }
            }
            Ok(())
        })
    }

    fn publish_trade(
        &self,
        db: &Connection,
        row: &Row,
        account: &Account,
        date: Date,
    ) -> Result<()> {
        let quantity = row.get("qty");
        let (is_negative, digits) = match quantity.strip_prefix('-') {
            Some(digits) => (true, digits),
            None => (false, quantity),
        };
        let count = Rate::parse(digits)
            .and_then(|count| count.units(4))
            .ok_or("a quantity cannot be read")?;
        let count = if is_negative { -count } else { count };
        let price = Amount::plain(row.get("price")).ok_or("a price cannot be read")?;
        let flipped = if self.setting("signage_convention") == "inflows_negative" {
            -count
        } else {
            count
        };
        let currency = match row.get("currency") {
            "" => &account.currency,
            currency => currency,
        };
        let ticker = row.get("ticker").to_uppercase();
        let new = entry::New {
            account: account.id,
            date,
            name: row.get("name"),
            amount: entry::value(flipped, price)?,
            currency,
        };
        let security = trade::security(db, &ticker)?;
        let entry = new.trade(db, security, count, price)?;
        db.prepare_cached("UPDATE entries SET import_id = ?2 WHERE id = ?1")?
            .execute(params![entry, self.id])?;
        Ok(())
    }

    /// The amount of a transaction: money that comes in is negative.
    fn signed(&self, row: &Row, amount: Amount) -> Amount {
        if self.setting("amount_type_strategy") == "custom_column" {
            if row.get("entity_type") == self.setting("amount_type_inflow_value") {
                -amount
            } else {
                amount
            }
        } else if self.setting("signage_convention") == "inflows_positive" {
            -amount
        } else {
            amount
        }
    }

    /// Removes what publishing added: the accounts and the entries. Categories and tags stay, as in the Rails app.
    /// Returns the keys of stored files to remove.
    pub fn revert(&self, db: &Connection) -> Result<Vec<String>> {
        let mut files = Vec::new();
        let ids = |sql: &str| -> Result<Vec<Id>> {
            let mut statement = db.prepare(sql)?;
            let rows = statement.query_map([self.id], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        for account in ids("SELECT id FROM accounts WHERE import_id = ?")? {
            if let Some(account) = Account::find(db, self.family, account)? {
                files.extend(attachment::detach(db, "Account", account.id, None)?);
                account.delete(db)?;
            }
        }
        for entry in ids("SELECT id FROM entries WHERE import_id = ?")? {
            if let Some(entry) = Entry::find(db, self.family, entry)? {
                entry.delete(db)?;
            }
        }
        // The assignments to accounts that are gone are found again.
        self.sync_mappings(db)?;
        Ok(files)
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

/// The bytes of an id, for a list of values of different types.
fn id_bytes(id: Id) -> Result<Vec<u8>> {
    let text = id.to_string().replace('-', "");
    crate::auth::from_hex(&text).ok_or_else(|| "not an id".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct World {
        db: Connection,
        family: Family,
    }

    /// A household in an empty database that only lives in memory.
    fn world() -> World {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../schema.sql")).unwrap();
        db.execute_batch(include_str!("../app_schema.sql")).unwrap();
        let id = Family::create(&db).unwrap();
        db.execute("UPDATE families SET currency = 'USD' WHERE id = ?", [id])
            .unwrap();
        let family = Family::find(&db, id).unwrap();
        World { db, family }
    }

    impl World {
        fn account(&self, name: &str) -> Id {
            let kind = Kind::by_name("Depository").unwrap();
            let new = account::New {
                kind,
                name,
                subtype: None,
                currency: "USD",
                balance: Amount::ZERO,
                details: &Details::empty(kind),
                is_draft: false,
            };
            account::create(&self.db, self.family.id, self.family.today(), &new).unwrap()
        }

        fn find(&self, id: Id) -> Import {
            Import::find(&self.db, self.family.id, id).unwrap().unwrap()
        }

        /// An import of a file, with its columns chosen and its rows and assignments made.
        fn import(
            &self,
            kind: Type,
            account: Option<Id>,
            separator: char,
            text: &str,
            settings: &[(&str, &str)],
        ) -> Import {
            let id = Import::create(&self.db, &self.family, kind, account).unwrap();
            self.find(id)
                .upload(&self.db, text, separator, account)
                .unwrap();
            let chosen = |name: &str| settings.iter().find(|(n, _)| *n == name).map(|(_, v)| *v);
            self.find(id).configure(&self.db, chosen).unwrap();
            let import = self.find(id);
            import.generate_rows(&self.db, &self.family).unwrap();
            import.sync_mappings(&self.db).unwrap();
            import
        }

        /// The first column of every row of a query, joined by `|`.
        fn list(&self, sql: &str) -> Vec<String> {
            let mut statement = self.db.prepare(sql).unwrap();
            let rows = statement.query_map([], |row| row.get(0)).unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        }

        fn entries(&self) -> Vec<String> {
            self.list(
                "SELECT e.date || ' ' || e.name || ' ' || e.amount || ' ' || a.name || ' ' || coalesce(c.name, '-')
                 FROM entries e JOIN accounts a ON a.id = e.account_id
                 LEFT JOIN transactions t ON t.id = e.entryable_id LEFT JOIN categories c ON c.id = t.category_id
                 WHERE e.entryable_type <> 'Valuation' ORDER BY e.date, e.name",
            )
        }
    }

    const COLUMNS: [(&str, &str); 8] = [
        ("date_col_label", "Date"),
        ("date_format", "%Y-%m-%d"),
        ("amount_col_label", "Amount"),
        ("name_col_label", "Name"),
        ("account_col_label", "Account"),
        ("category_col_label", "Category"),
        ("tags_col_label", "Tags"),
        ("notes_col_label", "Notes"),
    ];

    #[test]
    fn files_of_old_imports_are_removed() {
        let world = world();
        let text = "Date,Amount,Name\n2026-12-01,1,Tea\n";
        let import = |status: &str, updated: &str| {
            let account = Some(world.account("Checking"));
            let import = world.import(Type::Transaction, account, ',', text, &COLUMNS);
            let sql = "UPDATE imports SET status = ?2, updated_at = ?3 WHERE id = ?1";
            world
                .db
                .execute(sql, params![import.id, status, updated])
                .unwrap();
            import.id
        };
        let now = now();
        let old = import("complete", "2020-01-01 00:00:00.000000");
        let kept = [
            import("complete", &now),
            import("pending", "2020-01-01 00:00:00.000000"),
        ];
        forget_old_files(&world.db).unwrap();
        assert!(!world.find(old).is_uploaded);
        assert!(kept.iter().all(|id| world.find(*id).is_uploaded));
    }

    #[test]
    fn transactions_are_published_and_reverted() {
        let world = world();
        world.account("Checking");
        let text = "Date;Amount;Account;Name;Category;Tags;Notes\n\
                    2026-12-01;-1.234,56;Checking;Rent;Housing;Fixed|Home|Fixed;\"With; separator\"\n\
                    2026-12-02;50;New one;Refund;;;\n";
        let mut settings = COLUMNS.to_vec();
        settings.push(("number_format", "1.234,56"));
        let import = world.import(Type::Transaction, None, ';', text, &settings);
        assert!(
            import
                .is_publishable(&world.db, world.family.today())
                .unwrap()
        );
        import.publish(&world.db, &world.family).unwrap();
        assert_eq!(
            world.entries(),
            [
                "2026-12-01 Rent 12345600 Checking Housing",
                "2026-12-02 Refund -500000 New one -"
            ]
        );
        assert_eq!(
            world.list(
                "SELECT t.name FROM taggings g JOIN tags t ON t.id = g.tag_id ORDER BY t.name"
            ),
            ["Fixed", "Home"]
        );
        assert_eq!(
            world.list("SELECT notes FROM entries WHERE notes IS NOT NULL"),
            ["With; separator"]
        );

        import.revert(&world.db).unwrap();
        assert!(world.entries().is_empty());
        // The account that the import added goes, the one from before stays, like categories and tags.
        assert_eq!(world.list("SELECT name FROM accounts"), ["Checking"]);
        assert_eq!(world.list("SELECT name FROM categories"), ["Housing"]);
        assert_eq!(import.row_count(&world.db).unwrap(), 2);
    }

    #[test]
    fn wrong_rows_are_pointed_out() {
        let world = world();
        let account = world.account("Checking");
        let text = "Date,Amount,Name,Currency\nnot a date,abc,Bad,XXX\n1990-01-01,1,Old,\n";
        let mut settings = COLUMNS.to_vec();
        settings.push(("currency_col_label", "Currency"));
        let import = world.import(Type::Transaction, Some(account), ',', text, &settings);
        let mut found = Vec::new();
        import
            .each_row(&world.db, |row| {
                let problems = row.problems(&import, world.family.today());
                found.push(problems.into_iter().map(|p| p.0).collect::<Vec<_>>());
                Ok(())
            })
            .unwrap();
        assert_eq!(found, [vec!["amount", "date", "currency"], vec!["date"]]);
        assert!(import.publish(&world.db, &world.family).is_err());
        assert!(world.entries().is_empty());
    }

    #[test]
    fn trades_are_published() {
        let world = world();
        let account = world.account("Broker");
        let text = "date,ticker,qty,price\n2026-12-01,acme,10,12.5\n2026-12-02,ACME,-4,13\n";
        let settings = [
            ("date_col_label", "date"),
            ("date_format", "%Y-%m-%d"),
            ("qty_col_label", "qty"),
            ("ticker_col_label", "ticker"),
            ("price_col_label", "price"),
        ];
        let import = world.import(Type::Trade, Some(account), ',', text, &settings);
        import.publish(&world.db, &world.family).unwrap();
        assert_eq!(world.list("SELECT ticker FROM securities"), ["ACME"]);
        assert_eq!(
            world.list("SELECT qty || ' ' || price FROM trades ORDER BY qty"),
            ["-40000 130000", "100000 125000"]
        );
        assert_eq!(
            world.list("SELECT cast(amount AS TEXT) FROM entries WHERE entryable_type = 'Trade' ORDER BY date"),
            ["1250000", "-520000"]
        );

        // A quantity that was typed wrong is pointed out, not published as nothing.
        let rows = import.row_count(&world.db).unwrap();
        let mut first = None;
        import
            .each_row(&world.db, |row| {
                first.get_or_insert(row.id);
                Ok(())
            })
            .unwrap();
        import
            .change_row(&world.db, first.unwrap(), "qty", "ten")
            .unwrap();
        assert!(!import.is_clean(&world.db, world.family.today()).unwrap());
        assert_eq!(rows, 2);
    }

    #[test]
    fn accounts_are_published_with_their_kinds() {
        let world = world();
        let text = "type,name,amount\nChecking,Old bank,1500\nCard,Old card,-90\n";
        let settings = [
            ("entity_type_col_label", "type"),
            ("name_col_label", "name"),
            ("amount_col_label", "amount"),
        ];
        let import = world.import(Type::Account, None, ',', text, &settings);
        assert!(
            !import
                .is_publishable(&world.db, world.family.today())
                .unwrap()
        );
        for mapping in import.mappings(&world.db).unwrap() {
            let kind = if mapping.key == "Card" {
                "CreditCard"
            } else {
                "Depository"
            };
            import.assign(&world.db, mapping.id, kind).unwrap();
        }
        import.publish(&world.db, &world.family).unwrap();
        assert_eq!(
            world.list("SELECT name || ' ' || accountable_type || ' ' || balance FROM accounts ORDER BY name"),
            ["Old bank Depository 15000000", "Old card CreditCard -900000"]
        );
        import.revert(&world.db).unwrap();
        assert!(world.list("SELECT name FROM accounts").is_empty());
    }

    #[test]
    fn mint_says_which_way_the_money_went() {
        let world = world();
        world.account("Checking");
        let text = "Date,Amount,Account Name,Description,Category,Labels,Currency,Notes,Transaction Type\n\
                    12/01/2026,8.55,Checking,Coffee,,,USD,,debit\n\
                    12/02/2026,2500.00,Checking,Salary,,,USD,,credit\n";
        let import = world.import(Type::Mint, None, ',', text, &[]);
        import.publish(&world.db, &world.family).unwrap();
        assert_eq!(
            world.entries(),
            [
                "2026-12-01 Coffee 85500 Checking -",
                "2026-12-02 Salary -25000000 Checking -"
            ]
        );
    }

    #[test]
    fn the_choices_of_the_last_import_can_be_used_again() {
        let world = world();
        let account = world.account("Checking");
        let text = "Date,Amount,Name\n2026-12-01,-10,One\n";
        let first = world.import(Type::Transaction, Some(account), ',', text, &COLUMNS);
        assert_eq!(first.template(&world.db).unwrap(), None);
        first.set_status(&world.db, "complete", None).unwrap();
        let second =
            Import::create(&world.db, &world.family, Type::Transaction, Some(account)).unwrap();
        let second = world.find(second);
        let template = second.template(&world.db).unwrap().unwrap();
        assert_eq!(template, first.id);
        second.apply_template(&world.db, template).unwrap();
        assert_eq!(world.find(second.id).setting("amount_col_label"), "Amount");
    }

    #[test]
    fn ten_thousand_rows_are_the_most() {
        let world = world();
        let account = world.account("Checking");
        let mut text = String::from("Date,Amount\n");
        for _ in 0..MAX_ROWS {
            text.push_str("2026-12-01,-1\n");
        }
        let import = world.import(Type::Transaction, Some(account), ',', &text, &COLUMNS);
        import.publish(&world.db, &world.family).unwrap();
        import.revert(&world.db).unwrap();
        text.push_str("2026-12-01,-1\n");
        import.upload(&world.db, &text, ',', Some(account)).unwrap();
        let error = import.generate_rows(&world.db, &world.family).unwrap_err();
        assert!(error.to_string().contains("maximum row count of 10000"));
    }

    #[test]
    fn a_column_with_too_many_different_values_is_refused() {
        let world = world();
        let account = world.account("Checking");
        let file = |count: usize| {
            let rows = (0..count).map(|n| format!("2026-12-01,-1,\"Tag {n}|Always\"\n"));
            format!("Date,Amount,Tags\n{}", rows.collect::<String>())
        };
        // With "Always", this is the most.
        let most = file(MAX_VALUES - 1);
        let import = world.import(Type::Transaction, Some(account), ',', &most, &COLUMNS);
        let tags = import.mappings(&world.db).unwrap();
        assert_eq!(tags.iter().filter(|m| m.step == Step::Tag).count(), 500);
        import
            .upload(&world.db, &file(MAX_VALUES), ',', Some(account))
            .unwrap();
        let error = import.generate_rows(&world.db, &world.family).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("The column for tags has more than 500")
        );
    }

    #[test]
    fn an_import_whose_job_is_gone_is_marked_as_failed() {
        let world = world();
        let waiting = Import::create(&world.db, &world.family, Type::Transaction, None).unwrap();
        let lost = Import::create(&world.db, &world.family, Type::Transaction, None).unwrap();
        let reverting = Import::create(&world.db, &world.family, Type::Transaction, None).unwrap();
        world
            .find(waiting)
            .set_status(&world.db, "importing", None)
            .unwrap();
        world
            .find(lost)
            .set_status(&world.db, "importing", None)
            .unwrap();
        world
            .find(reverting)
            .set_status(&world.db, "reverting", None)
            .unwrap();
        let key = job_key(waiting);
        job::add(
            &world.db,
            "import_publish",
            None,
            Some(&key),
            &serde_json::json!({}),
        )
        .unwrap();
        fail_abandoned(&world.db).unwrap();
        assert_eq!(world.find(waiting).status, "importing");
        assert_eq!(world.find(lost).status, "failed");
        assert_eq!(world.find(reverting).status, "revert_failed");
    }

    #[test]
    fn numbers_in_every_format() {
        let clean = |text, format| sanitize_number(text, format);
        assert_eq!(clean("-1,234.56", "1,234.56"), "-1234.56");
        assert_eq!(clean("$ 50", "1,234.56"), "50");
        assert_eq!(clean("1.234,5", "1.234,56"), "1234.5");
        assert_eq!(clean("1 234,56", "1 234,56"), "1234.56");
        assert_eq!(clean("1,234", "1,234"), "1234");
        for wrong in ["", "-", "abc", "1.2.3", "--5"] {
            assert_eq!(clean(wrong, "1,234.56"), "", "{wrong}");
        }
    }

    #[test]
    fn dates_in_the_chosen_format() {
        let date = |text, format| parse_date(text, format).map(|date| date.to_string());
        assert_eq!(
            date("2026-12-01", "%Y-%m-%d").as_deref(),
            Some("2026-12-01")
        );
        assert_eq!(date("1/2/2026", "%m/%d/%Y").as_deref(), Some("2026-01-02"));
        assert_eq!(
            date(" 5/12/2026", "%e/%m/%Y").as_deref(),
            Some("2026-12-05")
        );
        for (wrong, format) in [
            ("not a date", "%Y-%m-%d"),
            ("2026-13-01", "%Y-%m-%d"),
            ("2026-12-01x", "%Y-%m-%d"),
            ("26-12-01", "%Y-%m-%d"),
            ("2026/12/01", "%Y-%m-%d"),
        ] {
            assert_eq!(date(wrong, format), None, "{wrong}");
        }
    }
}
