//! The file of an import: its columns, and the rows that are made from it.

use std::collections::{BTreeSet, HashSet};

use jiff::civil::Date;
use rusqlite::{Connection, params, params_from_iter};

use super::{
    COLUMN_LABELS, FIELDS, Import, MAX_VALUES, NUMBER_FORMATS, OTHER_SETTINGS, Row, SIGNAGE,
    STRATEGIES, Type,
};
use crate::error::{Error, Result};
use crate::id::Id;
use crate::model::family::Family;
use crate::model::{now, options};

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

impl Import {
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
}

/// The bytes of an id, for a list of values of different types.
fn id_bytes(id: Id) -> Result<Vec<u8>> {
    let text = id.to_string().replace('-', "");
    crate::auth::from_hex(&text).ok_or_else(|| "not an id".into())
}
