//! An expense or income that somebody described in a sentence, and changes to one. The AI only says what it read. Everything
//! is checked here against the message and the household, and what is not clear becomes a question.

use jiff::civil::Date;
use rusqlite::Connection;
use serde_json::{Value, json};

use super::account::{Account, Status, manual_accounts};
use super::entry::{self, Entry, Kind};
use super::family::Family;
use super::label::{self, Category};
use super::transaction::{self, Changes, UNCATEGORIZED};
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Currency};

/// The account when the message names none.
const USUAL_ACCOUNT: &str = "cash";
const MAX_NAME: usize = 100;
const WHICH_DAY: &str = "Which day was it? It cannot be in the future or more than 30 years ago. Write it as YYYY-MM-DD.";
const HOW_MUCH: &str = "How much was it? The person's last message must have one clear amount above zero, such as 25k, \
    25.000 or 10000, and amount must be a copy of it. If an earlier message had it, ask for the whole message again.";

/// What can be chosen in a household.
pub struct Choices {
    accounts: Vec<Account>,
    categories: Vec<Category>,
}

/// What the AI read. None is what it did not say.
#[derive(Debug)]
struct Reading {
    amount: Option<String>,
    currency: Option<String>,
    date: Option<String>,
    account: Option<String>,
    category: Option<String>,
    is_income: Option<bool>,
    name: Option<String>,
}

/// Checked, and ready to be saved.
#[derive(Debug)]
pub struct Expense {
    account: Id,
    category: Option<Id>,
    /// Always positive.
    pub amount: Amount,
    pub currency: Currency,
    is_income: bool,
    date: Date,
    name: String,
}

/// Changes that wait until somebody agrees.
#[derive(Debug, Default, PartialEq)]
pub struct Wanted {
    account: Option<Id>,
    /// The inner `None` removes it.
    category: Option<Option<Id>>,
    /// Negative for income.
    amount: Option<Amount>,
    date: Option<Date>,
    name: Option<String>,
}

fn read(arguments: &Value) -> Result<Reading, String> {
    // Models write "null" as text as well.
    let text = |name: &str| match arguments.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let text = text.trim();
            Ok((!text.is_empty() && text != "null").then(|| text.to_owned()))
        }
        Some(Value::Number(number)) if name == "amount" => Ok(Some(number.to_string())),
        Some(_) => Err(format!("{name} must be text")),
    };
    let name = text("name")?.map(|name| {
        let words: Vec<&str> = name.split_whitespace().collect();
        words.join(" ").chars().take(MAX_NAME).collect()
    });
    Ok(Reading {
        amount: text("amount")?,
        currency: text("currency")?,
        date: text("date")?,
        account: text("account")?,
        category: text("category")?,
        is_income: match text("kind")?.as_deref() {
            None => None,
            Some("expense") => Some(false),
            Some("income") => Some(true),
            Some(_) => return Err("kind must be expense or income".into()),
        },
        name,
    })
}

fn read_date(date: &str, today: Date) -> Result<Date, String> {
    let date = date.parse().ok();
    date.filter(|date| transaction::is_possible(*date, today))
        .ok_or_else(|| WHICH_DAY.into())
}

/// The amount that the AI found, if the message has it, in this currency.
fn checked_amount(
    reading: &Reading,
    message: &str,
    currency: &Currency,
) -> Result<Option<Amount>, String> {
    if names_other_currency(message, reading.currency.as_deref(), currency) {
        return Err(format!(
            "This account is in {0}. How much was it in {0}?",
            currency.code
        ));
    }
    let Some(amount) = &reading.amount else {
        return Ok(None);
    };
    let amount = read_amount(amount, message, currency);
    amount.map(Some).ok_or_else(|| HOW_MUCH.into())
}

impl Choices {
    pub fn load(db: &Connection, family: Id) -> Result<Self> {
        Ok(Self {
            accounts: manual_accounts(db, family)?,
            categories: label::categories(db, family)?,
        })
    }

    pub fn account_names(&self) -> Vec<&str> {
        self.accounts.iter().map(|a| a.name.as_str()).collect()
    }

    pub fn category_names(&self) -> Vec<&str> {
        let names = self.categories.iter().map(|c| c.name.as_str());
        names.chain([UNCATEGORIZED]).collect()
    }

    /// The expense, or what is not clear. `sent` is the day of the message.
    pub fn expense(
        &self,
        arguments: &Value,
        message: &str,
        locale: &str,
        sent: Date,
        today: Date,
    ) -> Result<Expense, String> {
        let reading = read(arguments)?;
        let account = self.account(reading.account.as_deref())?;
        let currency = Currency::new(&account.currency, locale);
        let amount = checked_amount(&reading, message, &currency)?.ok_or(HOW_MUCH)?;
        let is_income = reading.is_income.ok_or("kind is missing")?;
        Ok(Expense {
            account: account.id,
            category: self.category(reading.category.as_deref(), is_income)?,
            amount,
            currency,
            is_income,
            date: match &reading.date {
                None => sent,
                Some(date) => read_date(date, today)?,
            },
            name: reading.name.ok_or("What was it for? name is missing.")?,
        })
    }

    /// What is to be different about a transaction, or why that cannot be.
    pub fn changes(
        &self,
        arguments: &Value,
        message: &str,
        locale: &str,
        entry: &Entry,
        today: Date,
    ) -> Result<Wanted, String> {
        let reading = read(arguments)?;
        let currency = Currency::new(&entry.currency, locale);
        let amount = checked_amount(&reading, message, &currency)?;
        let was_income = entry.amount < Amount::ZERO;
        let is_income = reading.is_income.unwrap_or(was_income);
        let amount = amount.unwrap_or(entry.amount.abs());
        let amount = if is_income { -amount } else { amount };

        let account = match &reading.account {
            None => None,
            Some(name) => {
                let account = self.account(Some(name))?;
                if account.id != entry.account && account.currency != entry.currency {
                    return Err(format!(
                        "The transaction is in {}, but {} is in {}. It cannot be moved there.",
                        entry.currency, account.name, account.currency
                    ));
                }
                Some(account.id)
            }
        };
        let now = match &entry.kind {
            Kind::Transaction { category, .. } => category.as_ref().map(|category| category.id),
            _ => None,
        };
        let category = match &reading.category {
            Some(name) => Some(self.category(Some(name), is_income)?),
            // The category of an expense says nothing about income.
            None if is_income != was_income => {
                let fits = |id| {
                    let mut all = self.categories.iter();
                    all.any(|category| category.id == id && category.is_income == is_income)
                };
                now.is_some_and(|id| !fits(id)).then_some(None)
            }
            None => None,
        };
        let date = reading.date.map(|date| read_date(&date, today));
        Ok(Wanted {
            account: account.filter(|account| *account != entry.account),
            category: category.filter(|category| *category != now),
            amount: Some(amount).filter(|amount| *amount != entry.amount),
            date: date.transpose()?.filter(|date| *date != entry.date),
            name: reading.name.filter(|name| *name != entry.name),
        })
    }

    fn account(&self, name: Option<&str>) -> Result<&Account, String> {
        let mut found = self.accounts.iter().filter(|account| match name {
            Some(name) => account.name == name,
            None => {
                account.status == Status::Active
                    && account.name.trim().eq_ignore_ascii_case(USUAL_ACCOUNT)
            }
        });
        if let (Some(only), None) = (found.next(), found.next()) {
            return Ok(only);
        }
        Err(match self.account_names().as_slice() {
            [] => "There is no account yet. Add one in the app first.".into(),
            names => format!("Which account? There is: {}.", names.join(", ")),
        })
    }

    fn category(&self, name: Option<&str>, is_income: bool) -> Result<Option<Id>, String> {
        let Some(name) = name.filter(|name| *name != UNCATEGORIZED) else {
            return Ok(None);
        };
        let mut found = self
            .categories
            .iter()
            .filter(|category| category.name == name && category.is_income == is_income);
        match (found.next(), found.next()) {
            (Some(only), None) => Ok(Some(only.id)),
            _ => Err(format!(
                "Which category? {name} is not a clear choice for {}.",
                if is_income { "income" } else { "an expense" }
            )),
        }
    }
}

impl Expense {
    /// Saves it like the form for new transactions does.
    pub fn save(&self, db: &Connection, family: &Family) -> Result<Id> {
        // The AI took a while, and the account can be gone since then.
        let accounts = manual_accounts(db, family.id)?;
        if !accounts.iter().any(|account| account.id == self.account) {
            return Err("the account is gone".into());
        }
        let new = entry::New {
            account: self.account,
            date: self.date,
            name: &self.name,
            amount: if self.is_income {
                -self.amount
            } else {
                self.amount
            },
            currency: &self.currency.code,
        };
        let changes = Changes {
            category: self.category.map(Some),
            ..Changes::default()
        };
        transaction::add(db, family, &new, &changes)
    }
}

impl Wanted {
    pub fn is_nothing(&self) -> bool {
        *self == Self::default()
    }

    pub fn changes(&self) -> Changes<'_> {
        Changes {
            account: self.account,
            category: self.category,
            amount: self.amount,
            date: self.date,
            name: self.name.as_deref(),
            ..Changes::default()
        }
    }

    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "account": self.account.map(|id| id.to_string()),
            "amount": self.amount.map(|amount| amount.to_string()),
            "date": self.date.map(|date| date.to_string()),
            "name": self.name,
        });
        if let (Some(category), Some(object)) = (self.category, value.as_object_mut()) {
            let id = category.map(|id| id.to_string());
            object.insert("category".into(), id.into());
        }
        value
    }

    /// None if it is not what `to_json` wrote.
    pub fn from_json(value: &Value) -> Option<Self> {
        fn part<T>(value: Option<&Value>, read: impl Fn(&str) -> Option<T>) -> Option<Option<T>> {
            match value {
                None | Some(Value::Null) => Some(None),
                Some(value) => read(value.as_str()?).map(Some),
            }
        }
        Some(Self {
            account: part(value.get("account"), |id| id.parse().ok())?,
            category: match value.get("category") {
                None => None,
                id => Some(part(id, |id| id.parse().ok())?),
            },
            amount: part(value.get("amount"), Amount::plain)?,
            date: part(value.get("date"), |date| date.parse().ok())?,
            name: part(value.get("name"), |name| Some(name.to_owned()))?,
        })
    }
}

/// How often a message has this amount.
pub fn times_in(message: &str, amount: Amount, currency: &Currency) -> usize {
    let found = amounts(message, currency).into_iter();
    found.filter(|other| *other == amount).count()
}

fn names_other_currency(message: &str, named: Option<&str>, currency: &Currency) -> bool {
    let is_other = |name: &str| {
        !name.eq_ignore_ascii_case(&currency.code) && !name.eq_ignore_ascii_case(&currency.symbol)
    };
    let mut symbols = ["$", "€", "£", "¥"].into_iter();
    named.is_some_and(is_other)
        || symbols.any(|symbol| message.contains(symbol) && !currency.symbol.contains(symbol))
}

/// The amount that the AI found, if the message really has it. So a wrong digit or a forgotten "k" is never saved.
fn read_amount(found: &str, message: &str, currency: &Currency) -> Option<Amount> {
    match amounts(found, currency).as_slice() {
        [amount] if amounts(message, currency).contains(amount) => Some(*amount),
        _ => None,
    }
}

/// All amounts above zero in a text. Leaves out what can be read in more than one way: ranges, negative numbers, digits
/// with spaces between them, and words such as "billion".
fn amounts(text: &str, currency: &Currency) -> Vec<Amount> {
    const DASHES: [char; 3] = ['-', '\u{2212}', '\u{2013}'];
    let is_digit = |c: char| c.is_ascii_digit();
    let mut found = Vec::new();
    let mut before = String::new();
    let mut rest = text;
    let mut is_second_group = false;
    while let Some(start) = rest.find(is_digit) {
        let (skipped, from) = rest.split_at(start);
        before.push_str(skipped);
        let end = from.find(|c| !is_digit(c) && c != '.' && c != ',');
        let (run, after) = from.split_at(end.unwrap_or(from.len()));
        let number = run.trim_end_matches(['.', ',']);
        let next = after.trim_start();
        let is_attached = next.len() == after.len();

        // "10 000"
        let group = next.find(|c| !is_digit(c)).unwrap_or(next.len());
        let is_first_group = !is_attached && number.len() <= 3 && group == 3;
        let is_split = is_first_group || is_second_group;
        is_second_group = is_first_group;

        let front = without_currency(&before, currency);
        // The 5 of "1k5", but not that of "Rp5".
        let is_after_word = before.ends_with(char::is_alphabetic) && front.len() == before.len();
        // ".5k"
        let is_after_bare_mark = before
            .strip_suffix(['.', ','])
            .is_some_and(|front| front.is_empty() || front.ends_with(char::is_whitespace));
        let is_part = front.ends_with(DASHES)
            || is_after_bare_mark
            || is_after_word
            || after
                .strip_prefix(DASHES)
                .is_some_and(|rest| rest.starts_with(is_digit));
        let end = next
            .find(|c: char| !c.is_alphabetic())
            .unwrap_or(next.len());
        let (word, behind) = next.split_at(end);
        let word = word.to_lowercase();
        let zeros = match word.as_str() {
            "k" | "thousand" | "rb" | "ribu" => Some(3),
            "m" | "million" | "mio" | "jt" | "juta" => Some(6),
            "hundred" | "ratus" | "b" | "bn" | "billion" | "miliar" | "trillion" => None,
            "" | "rp" => Some(0),
            _ if !is_attached => Some(0),
            _ if is_name_of(&word, currency) => Some(0),
            _ => None,
        };
        // "1k5", and "20k-30k"
        let is_cut = zeros.is_some_and(|zeros| zeros > 0)
            && (behind.starts_with(is_digit)
                || behind
                    .strip_prefix(DASHES)
                    .is_some_and(|rest| rest.starts_with(is_digit)));
        let amount = match zeros {
            Some(0) => Amount::typed(number, currency),
            Some(zeros) => times_ten(number, zeros),
            None => None,
        };
        let is_exact = |amount: &Amount| {
            *amount > Amount::ZERO && Amount::plain(&amount.for_field(currency)) == Some(*amount)
        };
        if !is_split && !is_part && !is_cut {
            found.extend(amount.filter(is_exact));
        }
        before.push_str(run);
        rest = after;
    }
    found
}

fn is_name_of(word: &str, currency: &Currency) -> bool {
    word.eq_ignore_ascii_case(&currency.code) || word.eq_ignore_ascii_case(&currency.symbol)
}

/// Without "Rp", "IDR" or "$" at the end, so that a minus before it is seen.
fn without_currency<'a>(text: &'a str, currency: &Currency) -> &'a str {
    // "Rp." is also written.
    let trimmed = text.trim_end_matches(|c: char| c.is_whitespace() || c == '.');
    for name in [currency.symbol.as_str(), currency.code.as_str()] {
        if let Some(at) = trimmed.len().checked_sub(name.len())
            && let Some((front, end)) = trimmed.split_at_checked(at)
            && !name.is_empty()
            && end.eq_ignore_ascii_case(name)
        {
            return front;
        }
    }
    text
}

/// "10.5" with three zeros is 10,500. With three or more decimals, the mark could also stand between thousands.
fn times_ten(number: &str, zeros: usize) -> Option<Amount> {
    let (whole, decimals) = number.split_once(['.', ',']).unwrap_or((number, ""));
    if decimals.len() > 2 {
        return None;
    }
    // Refuses anything but digits.
    Amount::plain(&format!("{whole}{decimals:0<zeros$}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str, code: &str) -> Vec<String> {
        let currency = Currency::new(code, "en");
        let found = amounts(text, &currency).into_iter();
        found.map(|amount| amount.for_field(&currency)).collect()
    }

    #[test]
    fn amounts_are_exact() {
        for (text, amount) in [
            ("spent 10000 cash on food yesterday", "10000.00"),
            ("10000.", "10000.00"),
            ("lunch 25k", "25000.00"),
            ("lunch 25K, cash", "25000.00"),
            ("25 thousand", "25000.00"),
            ("lunch 25.000", "25000.00"),
            ("lunch 25,000", "25000.00"),
            ("lunch - 25.000", "25000.00"),
            ("Rp25.000", "25000.00"),
            ("Rp 25.000,-", "25000.00"),
            ("Rp.25.000", "25000.00"),
            ("25000idr", "25000.00"),
            ("10.5k", "10500.00"),
            ("0,25k", "250.00"),
            ("1.5m rent", "1500000.00"),
            ("2jt", "2000000.00"),
            ("1.250.000", "1250000.00"),
            ("1.250.000,50", "1250000.50"),
            ("12.34", "12.34"),
        ] {
            assert_eq!(read(text, "IDR"), [amount], "{text}");
        }
        assert_eq!(read("coffee $4.50", "USD"), ["4.50"]);
        assert_eq!(read("rent 1,200.50", "USD"), ["1200.50"]);
        assert_eq!(read("2 coffees 30k", "IDR"), ["2.00", "30000.00"]);
    }

    #[test]
    fn unclear_amounts_are_not_read() {
        for text in [
            "lunch",
            "0",
            "0k",
            "-5k",
            "lunch -5k",
            "-Rp5.000",
            "-Rp 5.000",
            "20-25k",
            "20k-25k",
            "10 000",
            "1.500k",
            "1.2.3k",
            "1k5",
            "25x",
            "25kk",
            ".5k",
            "5 billion",
            "5 hundred",
            "12.3456",
            "1.00.000",
            "999999999999999999",
            "99999999999m",
        ] {
            assert_eq!(read(text, "IDR"), [""; 0], "{text}");
        }
    }

    #[test]
    fn the_ai_cannot_change_an_amount() {
        let rupiah = Currency::new("IDR", "en");
        let check = |found, message| read_amount(found, message, &rupiah).is_some();
        assert!(check("25k", "lunch 25k"));
        assert!(check("25000", "lunch 25k"));
        assert!(check("25.000", "2 lunches 25k"));
        for (found, message) in [
            ("25", "lunch 25k"),
            ("10000", "lunch 100000"),
            ("250k", "lunch 25k"),
            ("-25k", "lunch 25k"),
            ("25k 30k", "lunch 25k, dinner 30k"),
            ("55k", "lunch 25k, dinner 30k"),
            ("25k", "lunch"),
        ] {
            assert!(!check(found, message), "{found} for {message}");
        }
    }

    #[test]
    fn wanted_changes_can_be_kept() {
        let id = "00000000-0000-0000-0000-000000000017".parse().ok();
        for wanted in [
            Wanted::default(),
            Wanted {
                account: id,
                category: Some(None),
                amount: Amount::plain("-25000.5"),
                date: "2026-01-31".parse().ok(),
                name: Some("Lunch".into()),
            },
            Wanted {
                category: Some(id),
                ..Wanted::default()
            },
        ] {
            assert_eq!(Wanted::from_json(&wanted.to_json()), Some(wanted));
        }
        assert_eq!(Wanted::from_json(&json!({ "amount": "much" })), None);
    }

    #[test]
    fn other_currencies_are_noticed() {
        let rupiah = Currency::new("IDR", "en");
        assert!(!names_other_currency(
            "lunch Rp25.000",
            Some("IDR"),
            &rupiah
        ));
        assert!(!names_other_currency("lunch 25k", None, &rupiah));
        assert!(names_other_currency("coffee $5", None, &rupiah));
        assert!(names_other_currency(
            "coffee 5 dollars",
            Some("USD"),
            &rupiah
        ));
    }
}
