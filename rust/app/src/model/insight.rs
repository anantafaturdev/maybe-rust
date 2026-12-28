//! One thing worth knowing about this month, for the card above the list of transactions. The app finds and
//! calculates it, and the AI only words it. Bills that are due come first. The others take turns, one a day.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::bill;
use super::cashflow::Cashflow;
use super::family::Family;
use super::period::Period;
use super::transaction::UNCATEGORIZED;
use super::{now, to_date};
use crate::clock;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Currency};

/// How many days ahead a bill is worth a card.
const DUE_SOON: i64 = 7;
/// Before this day of the month, there is too little to compare.
const FIRST_COMPARED_DAY: i8 = 5;
/// So often in one month, the same small payment is a habit.
const HABIT: usize = 8;
/// Earlier payments that are needed to call one the largest.
const ENOUGH_HISTORY: u32 = 10;
const LONGEST_NAME: usize = 40;
const LONGEST_SENTENCE: usize = 200;
/// Sentences are kept this long.
const KEPT: Duration = Duration::from_secs(40 * 24 * 3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Something to do.
    Action,
    Normal,
    /// Nothing to report.
    Quiet,
}

/// Where the card leads.
#[derive(Debug, PartialEq)]
pub enum Link {
    Bills,
    /// A question for the chat.
    Ask(String),
    Nowhere,
}

pub struct Insight {
    pub label: &'static str,
    pub tone: Tone,
    /// In plain words, for when the AI gives no usable sentence.
    pub sentence: String,
    /// The amount that the sentence is about, as written in it. Empty if there is nothing to report.
    pub amount: String,
    /// What the AI gets. None if there is nothing for it to word.
    pub facts: Option<Value>,
    pub link: Link,
}

impl Insight {
    fn quiet(today: Date) -> Self {
        let sentence = match today.day() < FIRST_COMPARED_DAY {
            true => "It is too early to compare this month.",
            false => "Nothing unusual this month.",
        };
        Self {
            label: "Insight",
            tone: Tone::Quiet,
            sentence: sentence.into(),
            amount: String::new(),
            facts: None,
            link: Link::Nowhere,
        }
    }

    fn found(sentence: String, amount: String, mut facts: Value, question: String) -> Self {
        if let Some(fields) = facts.as_object_mut() {
            fields.insert("plain_sentence".into(), sentence.as_str().into());
            fields.insert("amount".into(), amount.as_str().into());
        }
        Self {
            label: "Insight",
            tone: Tone::Normal,
            sentence,
            amount,
            facts: Some(facts),
            link: Link::Ask(question),
        }
    }
}

/// What the card says today.
pub fn find(db: &Connection, family: &Family, today: Date) -> Result<Insight> {
    if let Some(due) = due_bills(db, family, today)? {
        return Ok(due);
    }
    let mut others: Vec<Insight> = [
        category_change(db, family, today)?,
        largest_payment(db, family, today)?,
        habit(db, family, today)?,
    ]
    .into_iter()
    .flatten()
    .collect();
    if others.is_empty() {
        return Ok(Insight::quiet(today));
    }
    let turn = usize::try_from(today.day_of_year()).unwrap_or(0) % others.len();
    Ok(others.swap_remove(turn))
}

fn due_bills(db: &Connection, family: &Family, today: Date) -> Result<Option<Insight>> {
    let currency = Currency::new(&family.currency, &family.locale);
    let soon = today.saturating_add(DUE_SOON.days());
    let states = bill::load(db, family, today)?;
    let open: Vec<_> = states
        .iter()
        .filter(|state| state.bill.currency.code == currency.code)
        .filter_map(|state| Some((&state.bill, state.due.filter(|due| *due <= soon)?)))
        .collect();
    let Some(last) = open.iter().map(|(_, due)| *due).max() else {
        return Ok(None);
    };
    let total: Amount = open.iter().map(|(bill, _)| bill.amount).sum();
    let total = total.shown(&currency);
    let late = open.iter().filter(|(_, due)| *due < today).count();
    let count = open.len();
    let (noun, verb) = match count {
        1 => ("bill", "is"),
        _ => ("bills", "are"),
    };
    let about = match open.iter().any(|(bill, _)| bill.is_estimate) {
        true => "about ",
        false => "",
    };
    let until = last.strftime("%-d %B").to_string();
    let state = match late {
        0 => format!("unpaid and due by {until}"),
        late if late == count => "unpaid and overdue".into(),
        late => format!("unpaid, {late} of them overdue"),
    };
    let sentence = format!("{count} {noun}, {about}{total}, {verb} {state}.");
    let facts = json!({
        "topic": "unpaid bills",
        "names": open.iter().map(|(bill, _)| shorten(&bill.name)).collect::<Vec<_>>(),
        "count": count,
        "overdue": late,
        "due_by": until,
        "amount_is_estimate": !about.is_empty(),
    });
    let mut insight = Insight::found(sentence, total, facts, String::new());
    insight.label = if late > 0 { "Overdue" } else { "Due soon" };
    insight.tone = Tone::Action;
    insight.link = Link::Bills;
    Ok(Some(insight))
}

/// The category whose spending differs most from that until the same day of last month.
fn category_change(db: &Connection, family: &Family, today: Date) -> Result<Option<Insight>> {
    if today.day() < FIRST_COMPARED_DAY {
        return Ok(None);
    }
    let [this, last] = Period::months_to_date(today);
    let now = Cashflow::load(db, family, &this)?;
    let before = Cashflow::load(db, family, &last)?;
    let spent_before = before.spent();
    if spent_before <= Amount::ZERO {
        return Ok(None);
    }
    let mut amounts: HashMap<&str, (Amount, Amount)> = HashMap::new();
    for total in &now.expense {
        amounts.entry(&total.name).or_default().0 = total.amount;
    }
    for total in &before.expense {
        amounts.entry(&total.name).or_default().1 = total.amount;
    }
    // At least a tenth of all that was spent, and a fifth of what the category had.
    let largest = amounts
        .into_iter()
        .filter(|(_, (new, old))| {
            let change = (*new - *old).abs();
            change >= spent_before.part(1, 10) && change >= old.part(1, 5)
        })
        .max_by(|a, b| {
            let change = |(_, (new, old)): &(&str, (Amount, Amount))| (*new - *old).abs();
            change(a).cmp(&change(b)).then_with(|| b.0.cmp(a.0))
        });
    let Some((name, (new, old))) = largest else {
        return Ok(None);
    };
    let change = (new - old).abs().round_to_whole().shown(&now.currency);
    let direction = if new > old { "higher" } else { "lower" };
    let until = last.end.strftime("%-d %B").to_string();
    let sentence = format!("{name} is {change} {direction} than by {until}.");
    let facts = json!({
        "topic": "spending in a category, this month until today against last month until the same day",
        "category": name,
        "direction": direction,
        "compared_until": until,
        "largest_payees_this_month": payees(db, family, name, &this, &now.currency)?,
    });
    let question = format!(
        "Why is my spending on {name} {direction} this month than by the same day last month?"
    );
    Ok(Some(Insight::found(sentence, change, facts, question)))
}

/// Where most of the money of a category and its subcategories went.
fn payees(
    db: &Connection,
    family: &Family,
    category: &str,
    period: &Period,
    currency: &Currency,
) -> Result<Vec<Value>> {
    let mut statement = db.prepare(
        "SELECT e.name, sum(e.amount), count(*)
         FROM accounts a
         JOIN entries e ON e.account_id = a.id AND e.entryable_type = 'Transaction'
         JOIN transactions t ON t.id = e.entryable_id
         LEFT JOIN categories c ON c.id = t.category_id
         LEFT JOIN categories p ON p.id = c.parent_id
         WHERE a.family_id = ?1 AND a.status IN ('draft', 'active') AND e.date BETWEEN ?2 AND ?3
           AND e.excluded = 0 AND t.kind NOT IN ('funds_movement', 'one_time', 'cc_payment')
           AND e.amount > 0 AND e.currency = ?4 AND coalesce(p.name, c.name, ?5) = ?6
         GROUP BY e.name ORDER BY sum(e.amount) DESC, e.name LIMIT 3",
    )?;
    let values = params![
        family.id,
        period.start.to_string(),
        period.end.to_string(),
        currency.code,
        UNCATEGORIZED,
        category,
    ];
    let rows = statement.query_map(values, |row| {
        let name: String = row.get(0)?;
        let amount: Amount = row.get(1)?;
        let count: u32 = row.get(2)?;
        Ok(json!({ "name": shorten(&name), "total": amount.shown(currency), "payments": count }))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A payment of this month that is larger than any of the three months before.
fn largest_payment(db: &Connection, family: &Family, today: Date) -> Result<Option<Insight>> {
    let currency = Currency::new(&family.currency, &family.locale);
    let start = today.first_of_month();
    let since = start.saturating_sub(3.months());
    const SPENT: &str = "FROM accounts a
         JOIN entries e ON e.account_id = a.id AND e.entryable_type = 'Transaction'
         JOIN transactions t ON t.id = e.entryable_id
         WHERE a.family_id = ?1 AND a.status IN ('draft', 'active') AND e.excluded = 0
           AND t.kind IN ('standard', 'one_time') AND e.amount > 0 AND e.currency = ?2
           AND e.date >= ?3 AND e.date <= ?4";
    let found = db
        .query_row(
            &format!("SELECT e.date, e.name, e.amount {SPENT} ORDER BY e.amount DESC, e.date DESC, e.id LIMIT 1"),
            params![family.id, currency.code, start.to_string(), today.to_string()],
            |row| Ok((to_date(row, 0)?, row.get::<_, String>(1)?, row.get::<_, Amount>(2)?)),
        )
        .optional()?;
    let Some((date, name, amount)) = found else {
        return Ok(None);
    };
    let before = start.saturating_sub(1.day());
    let (count, largest): (u32, Option<Amount>) = db.query_row(
        &format!("SELECT count(*), max(e.amount) {SPENT}"),
        params![
            family.id,
            currency.code,
            since.to_string(),
            before.to_string()
        ],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if count < ENOUGH_HISTORY || largest.is_some_and(|largest| amount <= largest) {
        return Ok(None);
    }
    let amount = amount.shown(&currency);
    let name = shorten(&name);
    let date = date.strftime("%-d %B").to_string();
    let sentence =
        format!("{amount} for {name} on {date} is more than any payment of the 3 months before.");
    let facts = json!({
        "topic": "largest single payment, larger than any in the 3 months before this one",
        "payee": name,
        "date": date,
        "months_before": 3,
    });
    let question = "What are my largest payments of the last 3 months?".into();
    Ok(Some(Insight::found(sentence, amount, facts, question)))
}

/// What was paid for most often this month.
fn habit(db: &Connection, family: &Family, today: Date) -> Result<Option<Insight>> {
    let currency = Currency::new(&family.currency, &family.locale);
    let mut statement = db.prepare(
        "SELECT e.name, e.amount
         FROM accounts a
         JOIN entries e ON e.account_id = a.id AND e.entryable_type = 'Transaction'
         JOIN transactions t ON t.id = e.entryable_id
         WHERE a.family_id = ?1 AND a.status IN ('draft', 'active') AND e.excluded = 0
           AND t.kind = 'standard' AND e.amount > 0 AND e.currency = ?2 AND e.date BETWEEN ?3 AND ?4
         ORDER BY e.date, e.id",
    )?;
    let start = today.first_of_month();
    let mut rows = statement.query(params![
        family.id,
        currency.code,
        start.to_string(),
        today.to_string()
    ])?;
    // By the letters of the name, because banks add numbers that differ every time.
    let mut groups: HashMap<String, (usize, Amount, String)> = HashMap::new();
    while let Some(row) = rows.next()? {
        let (name, amount): (String, Amount) = (row.get(0)?, row.get(1)?);
        let words = bill::words(&name);
        if words.is_empty() {
            continue;
        }
        let group = groups.entry(words).or_default();
        *group = (group.0 + 1, group.1 + amount, name);
    }
    let most = groups
        .into_iter()
        .filter(|(_, group)| group.0 >= HABIT)
        .max_by(|a, b| {
            (a.1.0, a.1.1)
                .cmp(&(b.1.0, b.1.1))
                .then_with(|| b.0.cmp(&a.0))
        });
    let Some((_, (count, total, name))) = most else {
        return Ok(None);
    };
    let total = total.shown(&currency);
    let name = shorten(&name);
    let sentence = format!("You paid {name} {count} times this month, {total} in total.");
    let facts = json!({
        "topic": "a payment that repeats often this month",
        "payee": name,
        "times": count,
    });
    let question = format!("How much did I spend at {name} over the last 3 months?");
    Ok(Some(Insight::found(sentence, total, facts, question)))
}

fn shorten(name: &str) -> String {
    if name.chars().count() <= LONGEST_NAME {
        return name.to_owned();
    }
    name.chars().take(LONGEST_NAME - 1).chain(['…']).collect()
}

/// Whether a sentence of the AI can be shown: short, with the amount, and without numbers or a direction that the
/// facts do not have.
pub fn is_faithful(sentence: &str, facts: &Value, amount: &str) -> bool {
    fn numbers(text: &str) -> impl Iterator<Item = &str> {
        text.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
            .map(|number| number.trim_matches(['.', ',']))
            .filter(|number| !number.is_empty())
    }
    let written = facts.to_string();
    let known: HashSet<&str> = numbers(&written).collect();
    let opposite: &[&str] = match facts.get("direction").and_then(Value::as_str) {
        Some("higher") => &["lower", "less", "down", "decrease"],
        Some("lower") => &["higher", "more", "up", "increase"],
        _ => &[],
    };
    let lowercase = sentence.to_lowercase();
    !amount.is_empty()
        && sentence.contains(amount)
        && sentence.chars().count() <= LONGEST_SENTENCE
        && !sentence.contains('\n')
        && numbers(sentence).all(|number| known.contains(number))
        && !lowercase
            .split(|c: char| !c.is_alphabetic())
            .any(|word| opposite.contains(&word))
}

/// The sentence that was written for these facts before.
pub fn saved(db: &Connection, family: Id, facts: &str) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT sentence FROM app_insights WHERE family_id = ?1 AND facts = ?2",
            params![family, facts],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn save(db: &Connection, family: Id, facts: &str, sentence: &str) -> Result<()> {
    let oldest = clock::now()
        .checked_sub(KEPT)
        .map_or_else(String::new, clock::timestamp);
    db.execute(
        "DELETE FROM app_insights WHERE family_id = ?1 AND created_at < ?2",
        params![family, oldest],
    )?;
    db.execute(
        "INSERT OR REPLACE INTO app_insights (family_id, facts, sentence, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![family, facts, sentence, now()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sentence_adds_nothing_to_the_facts() {
        let facts = json!({ "amount": "Rp1.200.000", "direction": "higher", "compared_until": "29 November" });
        let is_fine = |sentence| is_faithful(sentence, &facts, "Rp1.200.000");
        assert!(is_fine("Food is Rp1.200.000 higher than by 29 November."));
        // Another amount, a number of its own, the other direction, or no amount at all.
        assert!(!is_fine("Food is Rp1.300.000 higher than by 29 November."));
        assert!(!is_fine("Food is Rp1.200.000 higher, up 40%."));
        assert!(!is_fine("Food is Rp1.200.000 lower than by 29 November."));
        assert!(!is_fine("Food is higher than by 29 November."));
    }
}
