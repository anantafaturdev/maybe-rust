//! An expense or income that somebody described in a sentence. The AI only says what it read. Everything is checked here
//! against the message and the household, and what is not clear becomes a question.

use jiff::civil::Date;
use rusqlite::Connection;
use serde_json::{Value, json};

use super::account::{Account, Status, manual_accounts};
use super::entry;
use super::family::Family;
use super::label::{self, Category};
use super::transaction::{self, Changes, UNCATEGORIZED};
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Currency};

pub const INSTRUCTIONS: &str = include_str!("../data/ai_telegram.txt");
/// The account when the message names none.
const USUAL_ACCOUNT: &str = "cash";
const MAX_NAME: usize = 100;
const MAX_QUESTION: usize = 300;

/// What can be chosen in a household.
pub struct Choices {
    accounts: Vec<Account>,
    categories: Vec<Category>,
}

/// What the AI read. The names are ones that exist.
#[derive(Debug)]
pub struct Reading {
    amount: Option<String>,
    currency: Option<String>,
    date: Option<String>,
    account: Option<String>,
    category: Option<String>,
    is_income: bool,
    name: String,
    question: Option<String>,
}

/// Checked, and ready to be saved.
#[derive(Debug)]
pub struct Expense {
    account: Id,
    account_name: String,
    category: Option<(Id, String)>,
    /// Always positive.
    amount: Amount,
    currency: Currency,
    is_income: bool,
    date: Date,
    name: String,
}

fn unique<'a>(names: impl Iterator<Item = &'a str>) -> Vec<Value> {
    let mut list: Vec<&str> = names.collect();
    list.sort_unstable();
    list.dedup();
    list.into_iter().map(Value::from).collect()
}

impl Choices {
    pub fn load(db: &Connection, family: Id) -> Result<Self> {
        Ok(Self {
            accounts: manual_accounts(db, family)?,
            categories: label::categories(db, family)?,
        })
    }

    /// What the AI is asked, as JSON.
    pub fn input(&self, message: &str, sent: Date) -> String {
        let accounts = self.accounts.iter().map(|account| {
            json!({ "name": account.name, "type": account.label, "currency": account.currency })
        });
        let categories = self.categories.iter().map(|category| {
            let classification = if category.is_income {
                "income"
            } else {
                "expense"
            };
            json!({
                "name": category.name,
                "classification": classification,
                "is_subcategory": category.parent.is_some(),
            })
        });
        json!({
            "message": message,
            "sent_on": sent.to_string(),
            "sent_on_weekday": sent.strftime("%A").to_string(),
            "accounts": accounts.collect::<Vec<_>>(),
            "categories": categories.collect::<Vec<_>>(),
        })
        .to_string()
    }

    pub fn schema(&self) -> Value {
        let text = json!({ "type": ["string", "null"] });
        let one_of = |mut names: Vec<Value>| {
            names.push(Value::Null);
            json!({ "type": ["string", "null"], "enum": names })
        };
        json!({
            "type": "object",
            "properties": {
                "amount": text,
                "currency": text,
                "date": text,
                "account": one_of(unique(self.accounts.iter().map(|a| a.name.as_str()))),
                "category": one_of(unique(self.categories.iter().map(|c| c.name.as_str()))),
                "kind": { "type": "string", "enum": ["expense", "income"] },
                "name": text,
                "question": text,
            },
            "required": ["amount", "currency", "date", "account", "category", "kind", "name", "question"],
            "additionalProperties": false,
        })
    }

    /// None if the answer has another form, or names something that does not exist.
    pub fn read(&self, answer: &Value) -> Option<Reading> {
        // The outer None is a mistake, the inner one is null. Models write "null" as text as well.
        let text = |name: &str| match answer.get(name)? {
            Value::Null => Some(None),
            Value::String(text) => {
                let text = text.trim();
                Some((!text.is_empty() && text != "null").then(|| text.to_owned()))
            }
            _ => None,
        };
        let amount = match answer.get("amount")? {
            Value::Number(number) => Some(number.to_string()),
            _ => text("amount")?,
        };
        let account = text("account")?;
        let category = text("category")?;
        let is_known = account
            .as_ref()
            .is_none_or(|name| self.accounts.iter().any(|known| known.name == *name))
            && category
                .as_ref()
                .is_none_or(|name| self.categories.iter().any(|known| known.name == *name));
        if !is_known {
            return None;
        }
        Some(Reading {
            amount,
            currency: text("currency")?,
            date: text("date")?,
            account,
            category,
            is_income: match answer.get("kind")?.as_str()? {
                "expense" => false,
                "income" => true,
                _ => return None,
            },
            name: text("name")?.unwrap_or_default(),
            question: text("question")?,
        })
    }

    /// The expense, or what to ask the person. `sent` is the day of the message.
    pub fn check(
        &self,
        reading: Reading,
        message: &str,
        locale: &str,
        sent: Date,
        today: Date,
    ) -> Result<Expense, String> {
        if let Some(question) = reading.question {
            return Err(question.chars().take(MAX_QUESTION).collect());
        }
        let account = self.account(reading.account.as_deref())?;
        let currency = Currency::new(&account.currency, locale);
        if names_other_currency(message, reading.currency.as_deref(), &currency) {
            return Err(format!(
                "The account {} is in {}. How much was it in {}?",
                account.name, currency.code, currency.code
            ));
        }
        let amount = reading
            .amount
            .and_then(|amount| read_amount(&amount, message, &currency))
            .ok_or("How much was it? Write one amount above zero, such as 25k, 25.000 or 10000.")?;
        let date = match reading.date {
            None => Some(sent),
            Some(date) => date.parse().ok(),
        };
        let date = date
            .filter(|date| transaction::is_possible(*date, today))
            .ok_or("Which day was it? It cannot be in the future or more than 30 years ago.")?;
        let words: Vec<&str> = reading.name.split_whitespace().collect();
        let name: String = words.join(" ").chars().take(MAX_NAME).collect();
        if name.is_empty() {
            return Err("What was it for?".into());
        }
        Ok(Expense {
            account: account.id,
            account_name: account.name.clone(),
            category: self.category(reading.category.as_deref(), reading.is_income)?,
            amount,
            currency,
            is_income: reading.is_income,
            date,
            name,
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
        let names: Vec<&str> = self.accounts.iter().map(|a| a.name.as_str()).collect();
        Err(match names.as_slice() {
            [] => "There is no account yet. Add one in the app first.".into(),
            _ => format!("Which account? There is: {}.", names.join(", ")),
        })
    }

    fn category(
        &self,
        name: Option<&str>,
        is_income: bool,
    ) -> Result<Option<(Id, String)>, String> {
        let Some(name) = name else {
            return Ok(None);
        };
        let mut found = self
            .categories
            .iter()
            .filter(|category| category.name == name && category.is_income == is_income);
        match (found.next(), found.next()) {
            (Some(only), None) => Ok(Some((only.id, only.name.clone()))),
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
            category: self.category.as_ref().map(|(id, _)| Some(*id)),
            ..Changes::default()
        };
        transaction::add(db, family, &new, &changes)
    }

    pub fn summary(&self) -> String {
        let category = self.category.as_ref();
        format!(
            "{} saved\nAccount: {}\nCategory: {}\nAmount: {}\nDate: {}\nName: {}",
            if self.is_income { "Income" } else { "Expense" },
            self.account_name,
            category.map_or(UNCATEGORIZED, |(_, name)| name),
            self.amount.format(&self.currency),
            self.date.strftime("%a, %d %b %Y"),
            self.name
        )
    }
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
