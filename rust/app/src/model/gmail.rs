//! Transactions from the emails that a bank or a shop sends about a payment. Which senders, subjects and labels to
//! read is personal, so all of it is in a file of rules that is not part of the app.

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::account::Account;
use super::enrich::{self, Subject};
use super::family::Family;
use super::notification;
use super::{entry, now, rule};
use crate::error::{Error, Result};
use crate::id::Id;
use crate::money::Amount;

/// The longest name of a transaction that is made from a list of products.
const LONGEST_NAME: usize = 120;

/// The file of rules.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    /// The name of the account that transactions go to, unless a rule names another one.
    pub account: String,
    /// Emails from addresses that contain one of these are read.
    pub senders: Vec<String>,
    pub rules: Vec<Rule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Written into the notes of the transaction.
    pub source: String,
    /// The subject, where `*` stands for any text. Capitals do not matter.
    pub subject: String,
    only_if: Option<Condition>,
    fields: Fields,
    #[serde(default)]
    amount: AmountStyle,
    /// The email is about money that comes in, so the transaction amount is negative.
    #[serde(default)]
    incoming: bool,
    /// Splits the value of `name` into a name and an account number.
    split: Option<String>,
    /// A list of products, which is the `{value}` of the name if there is one.
    products: Option<Between>,
    /// The name of the transaction, `{value}` being what was found. Just that if not given.
    name: Option<String>,
    /// The merchant, where `{seller}` is the value without products. None if not given.
    merchant: Option<String>,
    category: Option<String>,
    account: Option<String>,
    #[serde(default)]
    overrides: Vec<Override>,
    /// The payment is money from a deposit that ran out, and only what is more than was put in is income.
    pub interest: Option<Interest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Condition {
    field: String,
    contains: String,
}

/// The labels in front of the values.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields {
    name: String,
    amount: String,
    date: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum AmountStyle {
    /// `Rp1.234.500,50`: points between thousands and a comma before the decimals.
    #[default]
    Indonesian,
    /// Only the digits count, as in `Rp 106,400`.
    Digits,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Between {
    after: String,
    until: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Override {
    /// The value that was found, or the account number behind it.
    value: Option<String>,
    number: Option<String>,
    name: Option<String>,
    category: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interest {
    /// The label of the number of the deposit.
    number: String,
    /// The label of the amount that was put in, in the email about opening it.
    principal: String,
    /// Words in the subject of those emails, to look for them.
    pub search: String,
    /// Their subject, where `{name}` is the name of the deposit.
    subject: String,
}

impl Rules {
    pub fn parse(text: &str) -> Result<Self> {
        let rules: Self = serde_json::from_str(text)
            .map_err(|error| Error::Message(format!("the Gmail rules cannot be read: {error}")))?;
        // They go into commands for the mail server.
        let words = rules.senders.iter().chain(
            rules
                .rules
                .iter()
                .filter_map(|rule| rule.interest.as_ref().map(|i| &i.search)),
        );
        for word in words {
            if word.is_empty() || word.chars().any(|c| c.is_control() || "\"\\".contains(c)) {
                return Err("a sender or search of the Gmail rules cannot be used".into());
            }
        }
        if rules.senders.is_empty() {
            return Err("the Gmail rules name no sender".into());
        }
        if rules
            .rules
            .iter()
            .any(|rule| rule.incoming && rule.interest.is_some())
        {
            return Err("a Gmail rule cannot be both incoming and interest".into());
        }
        Ok(rules)
    }

    pub fn rule_for(&self, subject: &str) -> Option<&Rule> {
        self.rules
            .iter()
            .find(|rule| matches(&rule.subject, subject.trim()))
    }
}

/// Whether the text is what the pattern says, in which `*` stands for any text.
fn matches(pattern: &str, text: &str) -> bool {
    let (pattern, text) = (pattern.to_lowercase(), text.to_lowercase());
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for part in parts {
        match rest.split_once(part) {
            Some((_, after)) => rest = after,
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// An email, as far as the import needs it.
pub struct Mail {
    pub message_id: String,
    pub subject: String,
    pub sender: String,
    /// When it was sent, and the day of that in the time zone of the sender.
    pub sent: Option<(Timestamp, Date)>,
    pub body: String,
}

impl Mail {
    pub fn read(raw: &[u8]) -> Result<Self> {
        let message = mail_parser::MessageParser::default()
            .parse(raw)
            .ok_or("an email cannot be read")?;
        let sent = message.date().and_then(|date| {
            let time = Timestamp::from_second(date.to_timestamp()).ok()?;
            let day = Date::new(
                i16::try_from(date.year).ok()?,
                i8::try_from(date.month).ok()?,
                i8::try_from(date.day).ok()?,
            );
            Some((time, day.ok()?))
        });
        let addresses = message.from().into_iter().flat_map(|from| from.iter());
        let sender: Vec<&str> = addresses.filter_map(|a| a.address()).collect();
        let id = match message.message_id() {
            Some(id) => id.to_owned(),
            None => format!(
                "no-message-id-{}",
                sent.map_or(0, |(time, _)| time.as_second())
            ),
        };
        Ok(Self {
            message_id: id,
            subject: message.subject().unwrap_or("").to_owned(),
            sender: sender.join(", "),
            sent,
            body: body(&message),
        })
    }
}

/// The identity in the header lines of an email, the same as in `Mail`.
pub fn message_id(header: &[u8]) -> Option<String> {
    let message = mail_parser::MessageParser::default().parse(header)?;
    message.message_id().map(str::to_owned)
}

/// The plain text of an email, or else its HTML without the tags.
fn body(message: &mail_parser::Message<'_>) -> String {
    let parts = || message.parts.iter().filter(|part| !part.is_message());
    let plain = parts().find_map(|part| match &part.body {
        mail_parser::PartType::Text(text) => Some(text.as_ref()),
        _ => None,
    });
    if let Some(plain) = plain.filter(|text| !text.trim().is_empty()) {
        return plain.to_owned();
    }
    let html = parts().find_map(|part| match &part.body {
        mail_parser::PartType::Html(html) => Some(html.as_ref()),
        _ => None,
    });
    html.map_or_else(String::new, without_tags)
}

/// Every tag becomes a line break, and the entities for characters become the characters.
fn without_tags(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    while let Some((before, after)) = rest.split_once('<') {
        text.push_str(before);
        match after.split_once('>') {
            Some((_, after)) => {
                text.push('\n');
                rest = after;
            }
            None => {
                text.push('<');
                rest = after;
            }
        }
    }
    text.push_str(rest);
    unescape(&text)
}

fn unescape(text: &str) -> String {
    let mut done = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        done.push_str(before);
        let found = after.split_once(';').and_then(|(name, after)| {
            let character = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((character, after))
        });
        match found {
            Some((character, after)) => {
                done.push(character);
                rest = after;
            }
            None => {
                done.push('&');
                rest = after;
            }
        }
    }
    done.push_str(rest);
    done
}

/// The value behind `Label:`, on the same line or on the next one with text.
fn field<'a>(body: &'a str, label: &str) -> Option<&'a str> {
    let lines = || body.lines().map(str::trim).filter(|line| !line.is_empty());
    let mut all = lines();
    while let Some(line) = all.next() {
        let Some((start, value)) = line.split_at_checked(label.len()) else {
            continue;
        };
        if !start.eq_ignore_ascii_case(label) {
            continue;
        }
        let Some(value) = value.trim_start().strip_prefix(':') else {
            continue;
        };
        return match value.trim() {
            "" => all.next(),
            value => Some(value),
        };
    }
    None
}

/// The numbered lines between two headings, such as "1. Towel".
fn products(body: &str, between: &Between) -> Vec<String> {
    let lines = body.lines().map(str::trim).filter(|line| !line.is_empty());
    lines
        .skip_while(|line| !line.eq_ignore_ascii_case(&between.after))
        .skip(1)
        .take_while(|line| !line.starts_with(&between.until))
        .filter_map(|line| {
            let (number, product) = line.split_once(". ")?;
            let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
            is_number.then(|| product.trim().to_owned())
        })
        .collect()
}

fn amount(text: &str, style: &AmountStyle) -> Option<Amount> {
    let digits: String = match style {
        AmountStyle::Digits => text.chars().filter(char::is_ascii_digit).collect(),
        AmountStyle::Indonesian => {
            let kept: String = text
                .chars()
                .filter(|c| c.is_ascii_digit() || matches!(c, '.' | ','))
                .collect();
            let (whole, decimals) = kept.split_once(',').unwrap_or((&kept, ""));
            let whole = whole.replace('.', "");
            match decimals {
                "" => whole,
                decimals => format!("{whole}.{decimals}"),
            }
        }
    };
    Amount::plain(&digits).filter(|amount| !amount.is_zero())
}

/// Finds a date: `14-12-2026`, `2026-12-14`, or `14 December 2026` with the month in English or Indonesian.
pub fn date(text: &str) -> Option<Date> {
    const MONTHS: [[&str; 2]; 12] = [
        ["january", "januari"],
        ["february", "februari"],
        ["march", "maret"],
        ["april", "april"],
        ["may", "mei"],
        ["june", "juni"],
        ["july", "juli"],
        ["august", "agustus"],
        ["september", "september"],
        ["october", "oktober"],
        ["november", "november"],
        ["december", "desember"],
    ];
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|word| !word.is_empty())
        .collect();
    for word in &words {
        let parts: Vec<&str> = word.split('-').collect();
        let [first, month, last] = parts.as_slice() else {
            continue;
        };
        let (year, day) = if first.len() == 4 {
            (first, last)
        } else {
            (last, first)
        };
        if year.len() == 4
            && let (Ok(year), Ok(month), Ok(day)) = (year.parse(), month.parse(), day.parse())
            && let Ok(date) = Date::new(year, month, day)
        {
            return Some(date);
        }
    }
    words.windows(3).find_map(|window| {
        let [day, month, year] = window else {
            return None;
        };
        let month = month.to_lowercase();
        let number = MONTHS.iter().position(|names| {
            names
                .iter()
                .any(|name| *name == month || (month.len() == 3 && name.starts_with(&month)))
        })?;
        if year.len() != 4 {
            return None;
        }
        let month = i8::try_from(number + 1).ok()?;
        Date::new(year.parse().ok()?, month, day.parse().ok()?).ok()
    })
}

/// "WARUNG SATU" is "Warung Satu".
fn title_case(text: &str) -> String {
    let words = text.split_whitespace().map(|word| {
        let mut characters = word.chars();
        let first = characters.next().into_iter().flat_map(char::to_uppercase);
        first
            .chain(characters.flat_map(char::to_lowercase))
            .collect::<String>()
    });
    words.collect::<Vec<_>>().join(" ")
}

/// At most this many characters, with "..." if some are left out.
pub fn shorten(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let start: String = text.chars().take(most.saturating_sub(3)).collect();
    format!("{start}...")
}

/// What an email says was paid. Money that comes in is negative.
#[derive(Debug, PartialEq)]
pub struct Payment {
    pub source: String,
    pub name: String,
    pub merchant: Option<String>,
    pub category: Option<String>,
    /// The name of an account other than the usual one.
    pub account: Option<String>,
    pub amount: Amount,
    pub date: Option<Date>,
}

/// The deposit of an email about money that came back.
#[derive(Debug)]
pub struct Deposit {
    /// The name as the bank writes it.
    name: String,
    last_digits: String,
}

impl Rule {
    fn values<'a>(&self, mail: &'a Mail) -> Option<(&'a str, Amount, Option<Date>)> {
        if let Some(condition) = &self.only_if {
            let value = field(&mail.body, &condition.field)?.to_lowercase();
            if !value.contains(&condition.contains.to_lowercase()) {
                return None;
            }
        }
        let name = field(&mail.body, &self.fields.name)?;
        let amount = amount(field(&mail.body, &self.fields.amount)?, &self.amount)?;
        let date = field(&mail.body, &self.fields.date).and_then(date);
        Some((name, amount, date))
    }

    /// Whether the email is one that this rule takes, as far as can be said: not if `only_if` rules it out.
    pub fn is_wanted(&self, mail: &Mail) -> bool {
        self.only_if.as_ref().is_none_or(|condition| {
            let value = field(&mail.body, &condition.field);
            let wanted = condition.contains.to_lowercase();
            value.is_none_or(|value| value.to_lowercase().contains(&wanted))
        })
    }

    /// The payment that the email is about, if it has all that is needed.
    pub fn payment(&self, mail: &Mail) -> Option<Payment> {
        let (found, mut amount, date) = self.values(mail)?;
        if self.incoming {
            amount = -amount;
        }
        let (value, number) = match &self.split {
            Some(mark) => {
                let mut parts = found.split(mark.as_str()).map(str::trim);
                (parts.next().unwrap_or(""), parts.next())
            }
            None => (found, None),
        };
        if value.is_empty() {
            return None;
        }
        let known = self.overrides.iter().find(|one| {
            let by_value = one.value.as_deref();
            let by_number = one.number.as_deref();
            by_value.is_some_and(|known| known.eq_ignore_ascii_case(value))
                || by_number.is_some_and(|known| Some(known) == number)
        });
        let listed = self.products.as_ref().map(|b| products(&mail.body, b));
        let label = match listed {
            Some(list) if !list.is_empty() => list.join(", "),
            _ => value.to_owned(),
        };
        let name = match known.and_then(|one| one.name.clone()) {
            Some(name) => name,
            None => {
                let template = self.name.as_deref().unwrap_or("{value}");
                shorten(&template.replace("{value}", &label), LONGEST_NAME)
            }
        };
        let merchant = self
            .merchant
            .as_deref()
            .map(|text| text.replace("{value}", value).replace("{seller}", value));
        Some(Payment {
            source: self.source.clone(),
            name: title_case(&name),
            merchant: merchant.map(|name| title_case(&name)),
            category: known
                .and_then(|one| one.category.clone())
                .or_else(|| self.category.clone()),
            account: self.account.clone(),
            amount,
            date,
        })
    }

    /// The payout of a deposit that ran out, and which deposit it was.
    pub fn maturity(&self, mail: &Mail) -> Option<(Payment, Deposit)> {
        let interest = self.interest.as_ref()?;
        let number = field(&mail.body, &interest.number)?;
        let name = field(&mail.body, &self.fields.name)?.to_owned();
        let payment = self.payment(mail)?;
        payment.date?;
        let digits: Vec<char> = number.chars().collect();
        let last_digits = digits.get(digits.len().checked_sub(4)?..)?.iter().collect();
        Some((payment, Deposit { name, last_digits }))
    }

    /// The amount that was put into the deposit, if this email is about opening it.
    pub fn principal(&self, mail: &Mail, deposit: &Deposit) -> Option<Amount> {
        let interest = self.interest.as_ref()?;
        let subject = interest.subject.replace("{name}", &deposit.name);
        if !matches(&subject, mail.subject.trim()) {
            return None;
        }
        let number = field(&mail.body, &interest.number)?;
        if !number.ends_with(&deposit.last_digits) {
            return None;
        }
        amount(field(&mail.body, &interest.principal)?, &self.amount)
    }
}

/// The account with this name that is in use. None if there is none, or more than one.
pub fn account_named(db: &Connection, name: &str) -> Result<Option<(Id, Id)>> {
    let mut statement = db.prepare(
        "SELECT family_id, id FROM accounts WHERE name = ? AND status IN ('active', 'draft') LIMIT 2",
    )?;
    let rows = statement.query_map([name], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let found = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(match found.as_slice() {
        [only] => Some(*only),
        _ => None,
    })
}

/// Whether this email was dealt with before. The record stays when its transaction is deleted.
pub fn is_known(db: &Connection, message_id: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM gmail_messages WHERE message_id = ?)",
        [message_id],
        |row| row.get(0),
    )?)
}

/// Notes that an email was dealt with.
pub fn record(
    db: &Connection,
    mail: &Mail,
    status: &str,
    entry: Option<Id>,
    payment: Option<&Payment>,
    more: &BTreeMap<&str, String>,
) -> Result<()> {
    let mut data = Map::new();
    if let Some(payment) = payment {
        let mut add = |key: &str, value: String| data.insert(key.into(), Value::from(value));
        add("source", payment.source.clone());
        add("name", payment.name.clone());
        add("signed_amount", payment.amount.to_string());
        if let Some(date) = payment.date {
            add("date", date.to_string());
        }
    }
    for (key, value) in more {
        data.insert((*key).into(), Value::from(value.clone()));
    }
    db.execute(
        "INSERT INTO gmail_messages (message_id, subject, sender, parsed_data, status, entry_id, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7) ON CONFLICT DO NOTHING",
        params![
            mail.message_id,
            shorten(&mail.subject, 255),
            shorten(&mail.sender, 255),
            Value::Object(data).to_string(),
            status,
            entry,
            now()
        ],
    )?;
    Ok(())
}

/// Adds the transaction of a payment to an account, and notes the email, in one write.
pub fn add(
    db: &Connection,
    family: &Family,
    account: Id,
    mail: &Mail,
    payment: &Payment,
    more: &BTreeMap<&str, String>,
) -> Result<Id> {
    let account = Account::find(db, family.id, account)?.ok_or("the account is gone")?;
    let date = payment.date.or(mail.sent.map(|(_, day)| day));
    let new = entry::New {
        account: account.id,
        date: date.ok_or("an email has no date")?,
        name: &payment.name,
        amount: payment.amount,
        currency: &account.currency,
    };
    // A notification of the phone can be there first. The email knows more, so it names the transaction.
    let found = notification::without_email(db, account.id, new.amount, new.date)?;
    let (entry, transaction) = match found {
        Some(found) => found,
        None => new.transaction(db, "standard")?,
    };
    db.execute(
        "UPDATE entries SET name = ?2, notes = ?3 WHERE id = ?1",
        params![
            entry,
            new.name,
            format!("Imported from Gmail ({})", payment.source)
        ],
    )?;
    if let Some(name) = &payment.merchant {
        let known: Option<Id> = db
            .query_row(
                "SELECT id FROM merchants WHERE family_id = ?1 AND type = 'FamilyMerchant' AND name = ?2",
                params![family.id, name],
                |row| row.get(0),
            )
            .optional()?;
        let merchant = match known {
            Some(id) => id,
            None => db.query_row(
                "INSERT INTO merchants (family_id, name, type, created_at, updated_at)
                 VALUES (?1, ?2, 'FamilyMerchant', ?3, ?3) RETURNING id",
                params![family.id, name, now()],
                |row| row.get(0),
            )?,
        };
        db.execute(
            "UPDATE transactions SET merchant_id = ?2 WHERE id = ?1",
            params![transaction, merchant],
        )?;
    }
    // A category that the household does not have is left out.
    db.execute(
        "UPDATE transactions SET category_id = coalesce(category_id,
           (SELECT id FROM categories WHERE family_id = ?2 AND name = ?3 ORDER BY created_at LIMIT 1))
         WHERE id = ?1",
        params![transaction, family.id, payment.category],
    )?;
    record(db, mail, "created", Some(entry), Some(payment), more)?;
    Ok(entry)
}

/// Asks the AI about the categories of these new transactions, if nothing gave them one.
pub fn categorize_later(db: &Connection, family: Id, entries: &[Id]) -> Result<()> {
    let mut statement = db.prepare(
        "SELECT entryable_id FROM entries WHERE id = ? AND entryable_type = 'Transaction'",
    )?;
    let mut transactions = Vec::new();
    for &entry in entries {
        transactions.extend(
            statement
                .query_row([entry], |row| row.get::<_, Id>(0))
                .optional()?,
        );
    }
    let open = enrich::open(db, Subject::Categories, &transactions)?;
    enrich::queue(db, family, Subject::Categories, &open)
}

/// The rules that are switched on run before anything else looks at the new transactions.
pub fn apply_rules(db: &Connection, family: Id) -> Result<()> {
    rule::apply_active(db, family)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: &str = include_str!("../../tests/data/gmail/rules.json");

    fn mail(raw: &str) -> Mail {
        Mail::read(raw.as_bytes()).unwrap()
    }

    fn payment(raw: &str) -> Option<Payment> {
        let rules = Rules::parse(RULES).unwrap();
        let mail = mail(raw);
        rules.rule_for(&mail.subject)?.payment(&mail)
    }

    fn found(raw: &str) -> (String, Option<String>, Option<String>, String, String) {
        let found = payment(raw).unwrap();
        (
            found.name,
            found.merchant,
            found.category,
            found.amount.to_string(),
            found.date.unwrap().to_string(),
        )
    }

    fn expected(
        name: &str,
        merchant: Option<&str>,
        category: Option<&str>,
        amount: &str,
        date: &str,
    ) -> (String, Option<String>, Option<String>, String, String) {
        let owned = |text: &str| text.to_owned();
        (
            owned(name),
            merchant.map(owned),
            category.map(owned),
            owned(amount),
            owned(date),
        )
    }

    #[test]
    fn payments_are_read_from_recorded_emails() {
        assert_eq!(
            found(include_str!("../../tests/data/gmail/qr.eml")),
            expected(
                "Warung Satu Makmur",
                Some("Warung Satu Makmur"),
                None,
                "20000.0",
                "2026-12-14"
            )
        );
        assert_eq!(
            found(include_str!("../../tests/data/gmail/parking.eml")),
            expected(
                "Parking",
                Some("Parking Stall 7"),
                Some("Transportation"),
                "5000.5",
                "2026-12-15"
            )
        );
        assert_eq!(
            found(include_str!("../../tests/data/gmail/transfer.eml")),
            expected("Pay Rent", None, Some("Rent"), "1500000.0", "2026-12-12")
        );
        assert_eq!(
            found(include_str!("../../tests/data/gmail/transfer_other.eml")),
            expected(
                "Transfer To Ani Lestari",
                None,
                None,
                "75000.0",
                "2026-12-12"
            )
        );
        assert_eq!(
            found(include_str!("../../tests/data/gmail/received.eml")),
            expected(
                "Transfer From Budi Santoso",
                None,
                None,
                "-125000.0",
                "2026-12-17"
            )
        );
        let shop = include_str!("../../tests/data/gmail/shop.eml");
        assert_eq!(
            found(shop),
            expected(
                "Shop - Face Wash 100ml, Towel",
                Some("Shop - Sunny & Co"),
                None,
                "106400.0",
                "2026-12-16"
            )
        );
        assert_eq!(payment(shop).unwrap().account.as_deref(), Some("Card"));
        // Paid in another way, so the card is not charged.
        assert_eq!(payment(&shop.replace("Credit/Debit Card", "Wallet")), None);
        assert_eq!(
            payment(include_str!("../../tests/data/gmail/unknown.eml")),
            None
        );
    }

    #[test]
    fn the_payout_of_a_deposit_is_matched_with_its_opening() {
        let rules = Rules::parse(RULES).unwrap();
        let matured = mail(include_str!("../../tests/data/gmail/matured.eml"));
        let opened = include_str!("../../tests/data/gmail/opened.eml");
        let rule = rules.rule_for(&matured.subject).unwrap();
        let (payout, deposit) = rule.maturity(&matured).unwrap();
        assert_eq!(payout.name, "Interest Rainy Day");
        assert_eq!(payout.amount.to_string(), "10040000.0");
        assert_eq!(
            rule.principal(&mail(opened), &deposit).unwrap().to_string(),
            "10000000.0"
        );
        let other = opened.replace("0099001234", "0099009999");
        assert_eq!(rule.principal(&mail(&other), &deposit), None);
    }

    #[test]
    fn subjects_and_dates() {
        assert!(matches("Transfer Successful", "transfer successful"));
        assert!(!matches("Transfer Successful", "Transfer Successful!"));
        assert!(matches(
            "*Deposit * Matures*",
            "Your Deposit A B Matures Today"
        ));
        assert!(!matches("*Deposit * Matures*", "Matures Deposit"));
        for (text, expected) in [
            ("14-12-2026 18:02 (WIB)", "2026-12-14"),
            ("12 Desember 2026, 11.08", "2026-12-12"),
            ("16 Dec 2026 00:40:19", "2026-12-16"),
            ("2026-12-13", "2026-12-13"),
        ] {
            assert_eq!(date(text).map(|d| d.to_string()).as_deref(), Some(expected));
        }
        assert_eq!(date("31-02-2026"), None);
        assert_eq!(date("tomorrow"), None);
    }

    #[test]
    fn rules_with_mistakes_are_refused() {
        assert!(Rules::parse("{}").is_err());
        assert!(Rules::parse(&RULES.replace("\"senders\"", "\"sender\"")).is_err());
        assert!(Rules::parse(&RULES.replace("bank.example\"", "a\\\" b\"")).is_err());
    }
}
