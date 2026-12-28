//! What a household pays every month, such as the rent: when it is due, and whether it is paid.
//!
//! Nothing here moves money. A bill is paid if a transaction with its name and about its amount is there, or if somebody
//! says so. The first is never saved, so it is right again when the transaction is changed or deleted.

use std::collections::{BTreeMap, BTreeSet};

use jiff::ToSpan;
use jiff::civil::Date;
use rusqlite::{Connection, params};

use super::family::Family;
use super::to_date;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Currency};

/// A payment this many days before the due date is for it. An earlier one is for the month before.
const EARLY: i64 = 10;
/// How far to look for a month that is not paid yet, if somebody pays in advance.
const MONTHS_AHEAD: i64 = 14;
/// Of transactions, to find out what repeats.
const HISTORY: i64 = 200;
const LONGEST_NAME: usize = 80;

const NO_CATEGORY: (&str, &str) = ("#737373", "calendar");

pub struct Bill {
    pub id: Id,
    pub name: String,
    pub words: String,
    pub amount: Amount,
    pub is_estimate: bool,
    pub currency: Currency,
    pub category: Option<Id>,
    pub color: String,
    pub icon: String,
    pub day: i8,
    pub first_due: Date,
    pub remind: bool,
    pub reminded_for: Option<String>,
}

pub struct Payment {
    pub due: Date,
    pub date: Date,
    pub amount: Amount,
    /// None if somebody marked it.
    pub entry: Option<Id>,
}

/// A bill on a certain day.
pub struct State {
    pub bill: Bill,
    /// The first time that is not paid, unless it is paid for more than a year.
    pub due: Option<Date>,
    /// What was paid for this month or in it.
    pub paid: Vec<Payment>,
}

/// What a person types. The amount is None if it cannot be read.
pub struct Form<'a> {
    pub name: &'a str,
    pub words: &'a str,
    pub amount: Option<Amount>,
    pub is_estimate: bool,
    pub category: Option<Id>,
    pub day: Option<i8>,
    pub remind: bool,
}

/// Something that looks like a bill.
#[derive(Debug, PartialEq)]
pub struct Suggestion {
    pub name: String,
    pub words: String,
    pub amount: Amount,
    pub is_estimate: bool,
    pub category: Option<Id>,
    pub day: i8,
    pub months: usize,
}

struct Spent {
    id: Id,
    date: Date,
    name: String,
    words: String,
    amount: Amount,
    currency: String,
    category: Option<Id>,
}

/// The letters of a name. Banks add numbers and dates to it, which are different every time.
pub fn words(name: &str) -> String {
    let name = name.to_lowercase();
    let words = name.split(|c: char| !c.is_alphabetic());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ")
}

fn has_words(all: &str, some: &str) -> bool {
    !some.is_empty() && format!(" {all} ").contains(&format!(" {some} "))
}

fn due_in(month: Date, day: i8) -> Date {
    let last = month.last_of_month();
    month
        .with()
        .day(day.min(last.day()))
        .build()
        .unwrap_or(last)
}

/// Transactions that cost something, also those that pay a loan or a credit card, but no other transfers.
fn spent(db: &Connection, family: Id, since: Date) -> Result<Vec<Spent>> {
    let mut statement = db.prepare(
        "SELECT e.date, e.id, e.name, e.amount, coalesce(e.currency, 'USD'), t.category_id
         FROM accounts a
         JOIN entries e ON e.account_id = a.id AND e.entryable_type = 'Transaction'
         JOIN transactions t ON t.id = e.entryable_id
         WHERE a.family_id = ?1 AND a.status IN ('draft', 'active') AND e.date >= ?2 AND e.amount > 0
           AND t.kind <> 'funds_movement'
         ORDER BY e.date, e.id",
    )?;
    let rows = statement.query_map(params![family, since.to_string()], |row| {
        let name: String = row.get(2)?;
        Ok(Spent {
            date: to_date(row, 0)?,
            id: row.get(1)?,
            words: words(&name),
            name,
            amount: row.get(3)?,
            currency: row.get(4)?,
            category: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn bills(db: &Connection, family: &Family) -> Result<Vec<Bill>> {
    let mut statement = db.prepare(
        "SELECT b.first_due, b.id, b.name, b.words, b.amount, b.is_estimate, b.currency, c.id, c.color, c.lucide_icon,
                b.day, b.remind, b.reminded_for
         FROM app_bills b LEFT JOIN categories c ON c.id = b.category_id AND c.family_id = b.family_id
         WHERE b.family_id = ? ORDER BY b.name COLLATE NOCASE, b.id",
    )?;
    let rows = statement.query_map([family.id], |row| {
        let currency: String = row.get(6)?;
        let (color, icon): (Option<String>, Option<String>) = (row.get(8)?, row.get(9)?);
        Ok(Bill {
            first_due: to_date(row, 0)?,
            id: row.get(1)?,
            name: row.get(2)?,
            words: row.get(3)?,
            amount: row.get(4)?,
            is_estimate: row.get(5)?,
            currency: Currency::new(&currency, &family.locale),
            category: row.get(7)?,
            color: color.unwrap_or_else(|| NO_CATEGORY.0.into()),
            icon: icon.unwrap_or_else(|| NO_CATEGORY.1.into()),
            day: row.get(10)?,
            remind: row.get(11)?,
            reminded_for: row.get(12)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl Bill {
    fn is_paid_by(&self, one: &Spent) -> bool {
        one.currency == self.currency.code
            && one.amount + one.amount >= self.amount
            && one.amount <= self.amount + self.amount
            && has_words(&one.words, &self.words)
    }

    fn state(self, spent: &[Spent], marks: &[(Id, Date, Date)], today: Date) -> State {
        let start = today.first_of_month();
        let due = |month: i64| due_in(start.saturating_add(month.months()), self.day);
        let mut next = None;
        let mut paid = Vec::new();
        for month in -1..=MONTHS_AHEAD {
            let day = due(month);
            // Payments of different months never overlap, so none counts twice.
            let from = day.saturating_sub(EARLY.days());
            let until = due(month + 1).saturating_sub(EARLY.days());
            let transaction = spent
                .iter()
                .find(|one| (from..until).contains(&one.date) && self.is_paid_by(one));
            let mark = marks
                .iter()
                .find(|(bill, marked, _)| *bill == self.id && *marked == day);
            let payment = match (transaction, mark) {
                (Some(one), _) => Some(Payment {
                    due: day,
                    date: one.date,
                    amount: one.amount,
                    entry: Some(one.id),
                }),
                (None, Some((.., date))) => Some(Payment {
                    due: day,
                    date: *date,
                    amount: self.amount,
                    entry: None,
                }),
                (None, None) => None,
            };
            match payment {
                Some(payment) => {
                    if [payment.due, payment.date]
                        .iter()
                        .any(|date| date.first_of_month() == start)
                    {
                        paid.push(payment);
                    }
                }
                // What was not paid until it was time for the next one is not shown for ever.
                None if day >= self.first_due && until > today => {
                    next = Some(day);
                    break;
                }
                None => {}
            }
        }
        State {
            bill: self,
            due: next,
            paid,
        }
    }

    pub fn amount(&self) -> String {
        self.amount.shown(&self.currency)
    }
}

/// The bills of a household, the most urgent first.
pub fn load(db: &Connection, family: &Family, today: Date) -> Result<Vec<State>> {
    let bills = bills(db, family)?;
    if bills.is_empty() {
        return Ok(Vec::new());
    }
    let since = today.saturating_sub(3.months());
    let spent = spent(db, family.id, since)?;
    let mut statement = db.prepare(
        "SELECT m.due, m.marked_on, m.bill_id FROM app_bill_marks m JOIN app_bills b ON b.id = m.bill_id
         WHERE b.family_id = ?1 AND m.due >= ?2",
    )?;
    let marks = statement.query_map(params![family.id, since.to_string()], |row| {
        Ok((row.get(2)?, to_date(row, 0)?, to_date(row, 1)?))
    })?;
    let marks: Vec<(Id, Date, Date)> = marks.collect::<rusqlite::Result<_>>()?;
    let states = bills
        .into_iter()
        .map(|bill| bill.state(&spent, &marks, today));
    let mut states: Vec<State> = states.collect();
    states.sort_by_key(|state| state.due.unwrap_or(Date::MAX));
    Ok(states)
}

pub fn find(db: &Connection, family: &Family, id: Id) -> Result<Option<Bill>> {
    Ok(bills(db, family)?.into_iter().find(|bill| bill.id == id))
}

/// Saves a new bill, or changes the one with this id. Returns what is wrong instead, if something is.
pub fn save(
    db: &Connection,
    family: &Family,
    old: Option<&Bill>,
    form: &Form,
    today: Date,
) -> Result<std::result::Result<(), &'static str>> {
    let name = form.name.trim();
    if name.is_empty() || name.chars().count() > LONGEST_NAME {
        return Ok(Err("Give it a name of at most 80 letters"));
    }
    let typed = Some(words(form.words)).filter(|words| !words.is_empty());
    let words = typed.unwrap_or_else(|| words(name));
    if words.is_empty() {
        return Ok(Err(
            "The name needs letters, so that its payments can be found",
        ));
    }
    let Some(amount) = form.amount.filter(|amount| *amount > Amount::ZERO) else {
        return Ok(Err("Enter an amount of more than zero"));
    };
    let Some(day) = form.day.filter(|day| (1..=31).contains(day)) else {
        return Ok(Err("The day must be from 1 to 31"));
    };
    let first_due = match old {
        // It can still be late.
        Some(old) if old.day == day => old.first_due,
        _ => match due_in(today, day) {
            due if due >= today => due,
            _ => due_in(today.first_of_month().saturating_add(1.month()), day),
        },
    };
    let is_own: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM categories WHERE id = ?1 AND family_id = ?2)",
        params![form.category, family.id],
        |row| row.get(0),
    )?;
    let category = form.category.filter(|_| is_own);
    match old {
        None => db.execute(
            "INSERT INTO app_bills (family_id, name, words, amount, is_estimate, category_id, day, first_due, remind, currency)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                family.id, name, words, amount, form.is_estimate, category, day, first_due.to_string(), form.remind,
                family.currency
            ],
        )?,
        Some(old) => db.execute(
            "UPDATE app_bills SET name = ?2, words = ?3, amount = ?4, is_estimate = ?5, category_id = ?6, day = ?7,
                    first_due = ?8, remind = ?9 WHERE id = ?1",
            params![
                old.id, name, words, amount, form.is_estimate, category, day, first_due.to_string(), form.remind
            ],
        )?,
    };
    Ok(Ok(()))
}

pub fn delete(db: &Connection, bill: &Bill) -> Result<()> {
    db.execute("DELETE FROM app_bills WHERE id = ?", [bill.id])?;
    Ok(())
}

/// Says that a bill is paid for the time it was due on this day, or that it is not. Adds no transaction. Returns whether
/// it is due then at all.
pub fn mark(db: &Connection, bill: &Bill, due: Date, is_paid: bool, today: Date) -> Result<bool> {
    if due_in(due, bill.day) != due {
        return Ok(false);
    }
    if is_paid {
        db.execute(
            "INSERT INTO app_bill_marks (bill_id, due, marked_on) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
            params![bill.id, due.to_string(), today.to_string()],
        )?;
    } else {
        db.execute(
            "DELETE FROM app_bill_marks WHERE bill_id = ?1 AND due = ?2",
            params![bill.id, due.to_string()],
        )?;
    }
    Ok(true)
}

/// Those that are due tomorrow, or today if nothing was said yesterday. Each is returned once for every due date.
pub fn take_reminders(db: &Connection, family: &Family, today: Date) -> Result<Vec<State>> {
    let tomorrow = today.saturating_add(1.day());
    let mut states = load(db, family, today)?;
    states.retain(|State { bill, due, .. }| {
        bill.remind
            && due.is_some_and(|due| {
                (today..=tomorrow).contains(&due) && bill.reminded_for != Some(due.to_string())
            })
    });
    for state in &states {
        db.execute(
            "UPDATE app_bills SET reminded_for = ?2 WHERE id = ?1",
            params![state.bill.id, state.due.map(|due| due.to_string())],
        )?;
    }
    Ok(states)
}

/// What was paid about once a month, on about the same day, and is no bill yet.
pub fn suggestions(db: &Connection, family: &Family, today: Date) -> Result<Vec<Suggestion>> {
    let bills = bills(db, family)?;
    let mut statement = db.prepare("SELECT words FROM app_bill_refusals WHERE family_id = ?")?;
    let refused = statement.query_map([family.id], |row| row.get(0))?;
    let refused: BTreeSet<String> = refused.collect::<rusqlite::Result<_>>()?;
    let mut groups: BTreeMap<String, Vec<Spent>> = BTreeMap::new();
    for one in spent(db, family.id, today.saturating_sub(HISTORY.days()))? {
        let is_known = bills.iter().any(|bill| has_words(&one.words, &bill.words));
        let is_usable = !one.words.is_empty() && one.currency == family.currency;
        if is_usable && !is_known && !refused.contains(&one.words) {
            groups.entry(one.words.clone()).or_default().push(one);
        }
    }
    let found = groups.into_iter();
    let found = found.filter_map(|(words, group)| suggestion(words, &group, today));
    let mut found: Vec<_> = found.collect();
    found.sort_by_key(|one| (std::cmp::Reverse(one.months), std::cmp::Reverse(one.amount)));
    Ok(found)
}

/// Days between two days of a month, also over its end.
fn apart(one: i8, other: i8) -> i8 {
    let days = (one - other).abs();
    days.min(30 - days).max(0)
}

fn suggestion(words: String, group: &[Spent], today: Date) -> Option<Suggestion> {
    let last = group.last()?;
    let months: BTreeSet<Date> = group.iter().map(|one| one.date.first_of_month()).collect();
    // Some months can be missing, such as when it had another name.
    let first = months.first()?;
    let missing = (0..12)
        .map(|month| first.saturating_add(i64::from(month).months()))
        .filter(|month| *month < last.date && !months.contains(month))
        .count();
    let is_recent = last.date >= today.saturating_sub(40.days());
    if months.len() < 3
        || group.len() > months.len() + 1
        || 2 * missing > months.len()
        || !is_recent
    {
        return None;
    }
    let far = |day: i8| group.iter().map(|one| apart(one.date.day(), day)).max();
    let day = group
        .iter()
        .map(|one| one.date.day())
        .min_by_key(|day| far(*day))?;
    let mut amounts: Vec<Amount> = group.iter().map(|one| one.amount).collect();
    amounts.sort_unstable();
    let (least, most) = (*amounts.first()?, *amounts.last()?);
    if far(day)? > 3 || most > least + least + least {
        return None;
    }
    Some(Suggestion {
        name: last.name.chars().take(LONGEST_NAME).collect(),
        words,
        amount: *amounts.get(amounts.len() / 2)?,
        is_estimate: least != most,
        category: last.category,
        day,
        months: months.len(),
    })
}

pub fn refuse(db: &Connection, family: Id, words: &str) -> Result<()> {
    db.execute(
        "INSERT INTO app_bill_refusals (family_id, words) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
        params![family, words],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> Date {
        text.parse().unwrap()
    }

    fn id(number: u8) -> Id {
        format!("00000000-0000-0000-0000-0000000000{number:02x}")
            .parse()
            .unwrap()
    }

    fn paid(day: &str, name: &str, amount: &str) -> Spent {
        Spent {
            id: id(9),
            date: date(day),
            name: name.into(),
            words: words(name),
            amount: Amount::plain(amount).unwrap(),
            currency: "IDR".into(),
            category: None,
        }
    }

    fn bill(day: i8, first_due: &str) -> Bill {
        Bill {
            id: id(1),
            name: "Kos".into(),
            words: "kos".into(),
            amount: Amount::plain("1300000").unwrap(),
            is_estimate: true,
            currency: Currency::new("IDR", "id"),
            category: None,
            color: String::new(),
            icon: String::new(),
            day,
            first_due: date(first_due),
            remind: true,
            reminded_for: None,
        }
    }

    #[test]
    fn names_without_numbers() {
        assert_eq!(words("Biaya ADM 12/2026"), "biaya adm");
        assert_eq!(words("TRF-Kos_Bu Tini 0021"), "trf kos bu tini");
        assert!(has_words("trf kos bu tini", "kos"));
        assert!(!has_words("kosmetik", "kos") && !has_words("kos", ""));
    }

    #[test]
    fn when_it_is_due() {
        let due = |bill: Bill, spent: &[Spent], marks: &[(Id, Date, Date)], today| {
            let state = bill.state(spent, marks, date(today));
            (state.due.unwrap().to_string(), state.paid.len())
        };
        let kos = || bill(5, "2026-12-05");
        let rent = |day| [paid(day, "Kos Desember", "1200000")];
        // Late, until it is time for the next one.
        assert_eq!(due(kos(), &[], &[], "2026-12-08"), ("2026-12-05".into(), 0));
        assert_eq!(due(kos(), &[], &[], "2026-12-26"), ("2027-01-05".into(), 0));
        // Early or late, but for one month only.
        for day in ["2026-11-25", "2026-12-05", "2026-12-25"] {
            assert_eq!(
                due(kos(), &rent(day), &[], "2026-12-25"),
                ("2027-01-05".into(), 1),
                "{day}"
            );
        }
        assert_eq!(
            due(kos(), &rent("2026-12-26"), &[], "2026-12-28"),
            ("2027-02-05".into(), 1)
        );
        // Another name, too little, and too much.
        for other in [
            paid("2026-12-05", "Kosmetik", "1300000"),
            paid("2026-12-05", "Kos", "600000"),
            paid("2026-12-05", "Kos", "2700000"),
        ] {
            assert_eq!(
                due(kos(), &[other], &[], "2026-12-06"),
                ("2026-12-05".into(), 0)
            );
        }
        // Marked, also when its transaction comes later.
        let marks = [(id(1), date("2026-12-05"), date("2026-12-04"))];
        assert_eq!(
            due(kos(), &[], &marks, "2026-12-04"),
            ("2027-01-05".into(), 1)
        );
        assert_eq!(
            due(kos(), &rent("2026-12-07"), &marks, "2026-12-08"),
            ("2027-01-05".into(), 1)
        );
        // Nothing is late that was due before it was a bill.
        assert_eq!(
            due(bill(5, "2027-01-05"), &[], &[], "2026-12-08"),
            ("2027-01-05".into(), 0)
        );
        // The last day of short months.
        assert_eq!(
            due(bill(31, "2027-01-31"), &[], &[], "2027-02-22"),
            ("2027-02-28".into(), 0)
        );
    }

    #[test]
    fn what_repeats() {
        let today = date("2026-12-28");
        let find = |payments: &[(&str, &str)]| {
            let group: Vec<_> = payments
                .iter()
                .map(|(day, amount)| paid(day, "Kos", amount))
                .collect();
            suggestion("kos".into(), &group, today)
        };
        // Over the end of a month.
        let found = find(&[
            ("2026-09-30", "10"),
            ("2026-11-01", "12"),
            ("2026-12-02", "11"),
        ])
        .unwrap();
        assert_eq!((found.day, found.months, found.is_estimate), (1, 3, true));
        assert_eq!(found.amount, Amount::plain("11").unwrap());
        assert!(
            !find(&[
                ("2026-10-05", "10"),
                ("2026-11-05", "10"),
                ("2026-12-05", "10")
            ])
            .unwrap()
            .is_estimate
        );
        for nothing in [
            // Twice, not any more, on any day, too often, and always something else.
            &[("2026-11-05", "10"), ("2026-12-05", "10")][..],
            &[
                ("2026-08-05", "10"),
                ("2026-09-05", "10"),
                ("2026-10-05", "10"),
            ],
            &[
                ("2026-10-05", "10"),
                ("2026-11-15", "10"),
                ("2026-12-25", "10"),
            ],
            &[
                ("2026-10-05", "10"),
                ("2026-11-05", "10"),
                ("2026-12-04", "10"),
                ("2026-12-05", "10"),
                ("2026-12-06", "10"),
            ],
            &[
                ("2026-10-05", "10"),
                ("2026-11-05", "50"),
                ("2026-12-05", "10"),
            ],
            // A trip about once a month, and something now and then.
            &[
                ("2026-10-19", "10"),
                ("2026-11-26", "10"),
                ("2026-12-24", "10"),
            ],
            &[
                ("2026-06-13", "10"),
                ("2026-10-13", "10"),
                ("2026-11-13", "10"),
                ("2026-12-13", "10"),
            ],
        ] {
            assert_eq!(find(nothing), None, "{nothing:?}");
        }
    }
}
