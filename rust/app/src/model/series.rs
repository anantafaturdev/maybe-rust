//! How a balance changed from day to day. Reads the balances that were already calculated for each account.

use std::fmt::{self, Write};

use jiff::civil::Date;
use rusqlite::{Connection, params};

use super::account::Account;
use super::exchange_rate::{self, Missing};
use super::period::Period;
use super::to_date;
use crate::error::Result;
use crate::money::{Amount, Currency, Rate};

pub struct Series {
    pub points: Vec<Point>,
    pub currency: Currency,
    /// Currencies of accounts that have no rate on or before some day.
    pub missing: Missing,
    /// For debts.
    is_less_better: bool,
    /// Every point starts with what something cost and ends with its worth. The chart shows the difference.
    is_profit: bool,
}

/// The balance at the start and at the end of a day.
#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    pub date: Date,
    pub start: Amount,
    pub end: Amount,
}

/// What a chart shows of an account.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Balance,
    Cash,
    Holdings,
}

/// A change from one amount to another.
pub struct Trend<'a> {
    pub current: Amount,
    pub previous: Amount,
    is_less_better: bool,
    currency: &'a Currency,
}

impl Series {
    /// The sum of the accounts on every day. Debts count as negative, except with `is_less_better`, which turns
    /// everything around.
    pub fn load(
        db: &Connection,
        accounts: &[Account],
        currency: Currency,
        period: &Period,
        is_less_better: bool,
    ) -> Result<Self> {
        Self::load_part(
            db,
            accounts,
            currency,
            period,
            is_less_better,
            Part::Balance,
        )
    }

    /// The same for only a part of each balance.
    pub fn load_part(
        db: &Connection,
        accounts: &[Account],
        currency: Currency,
        period: &Period,
        is_less_better: bool,
        part: Part,
    ) -> Result<Self> {
        let column = match part {
            Part::Balance => "balance",
            Part::Cash => "cash_balance",
            Part::Holdings => "non_cash_balance",
        };
        let days = period
            .start
            .series(jiff::Span::new().days(1))
            .take_while(|date| *date <= period.end);
        let mut points: Vec<Point> = days
            .map(|date| Point {
                date,
                start: Amount::ZERO,
                end: Amount::ZERO,
            })
            .collect();
        // Starts with the last balance before the period. An account without one counts as nothing until its first.
        let mut statement = db.prepare(&format!(
            "SELECT date, start_{column} * flows_factor, end_{column} * flows_factor FROM balances
             WHERE account_id = ?1 AND date <= ?3 AND date >= coalesce(
                 (SELECT max(date) FROM balances WHERE account_id = ?1 AND date <= ?2), ?2)
             ORDER BY date"
        ))?;
        let mut missing = Missing::default();
        for account in accounts {
            let rates = exchange_rate::during(
                db,
                &account.currency,
                &currency.code,
                period.start,
                period.end,
            )?;
            let mut rates = rates.into_iter().peekable();
            let mut rate = (account.currency == currency.code).then_some(Rate::ONE);
            let limits = params![account.id, period.start.to_string(), period.end.to_string()];
            let mut balances = statement
                .query_map(limits, |row| {
                    Ok((to_date(row, 0)?, row.get(1)?, row.get(2)?))
                })?
                .collect::<rusqlite::Result<Vec<(Date, Amount, Amount)>>>()?
                .into_iter()
                .peekable();
            let mut balance = None;
            for point in &mut points {
                while let Some((_, new)) = rates.next_if(|(date, _)| *date <= point.date) {
                    rate = Some(new);
                }
                while let Some((_, start, end)) = balances.next_if(|(date, ..)| *date <= point.date)
                {
                    balance = Some((start, end));
                }
                if let Some((start, end)) = balance {
                    if rate.is_none() && !(start.is_zero() && end.is_zero()) {
                        missing.add(&account.currency);
                    }
                    let rate = rate.unwrap_or(Rate::ONE);
                    point.start = point.start + start.times(rate)?;
                    point.end = point.end + end.times(rate)?;
                }
            }
        }
        for point in &mut points {
            // Like Rails, so that every number in a chart is the same.
            (point.start, point.end) = (point.start.round(), point.end.round());
            if is_less_better {
                (point.start, point.end) = (-point.start, -point.end);
            }
        }
        Ok(Self {
            points,
            currency,
            missing,
            is_less_better,
            is_profit: false,
        })
    }

    pub fn of_profits(points: Vec<Point>, currency: Currency) -> Self {
        Self {
            points,
            currency,
            missing: Missing::default(),
            is_less_better: false,
            is_profit: true,
        }
    }

    /// From the first day to the last. For profits, from the cost to the worth on the last day.
    pub fn trend(&self) -> Trend<'_> {
        if self.is_profit {
            let last = self.points.last();
            let (cost, worth) =
                last.map_or((Amount::ZERO, Amount::ZERO), |last| (last.start, last.end));
            return self.change(cost, worth);
        }
        let end = |point: Option<&Point>| point.map_or(Amount::ZERO, |point| point.end);
        self.change(end(self.points.first()), end(self.points.last()))
    }

    fn change(&self, previous: Amount, current: Amount) -> Trend<'_> {
        Trend {
            current,
            previous,
            is_less_better: self.is_less_better,
            currency: &self.currency,
        }
    }

    /// For the attribute of an element, in single quotes. Written directly into the page, because five years of
    /// it are more than a megabyte.
    pub fn json(&self) -> impl fmt::Display {
        fmt::from_fn(|f| {
            let mut f = Escaped(f);
            let (Some(first), Some(last)) = (self.points.first(), self.points.last()) else {
                return f.write_str("{}");
            };
            write!(
                f,
                r#"{{"start_date":"{}","end_date":"{}","interval":"1 day","trend":{},"values":["#,
                first.date,
                last.date,
                self.trend().json()
            )?;
            for (position, point) in self.points.iter().enumerate() {
                let value = match self.is_profit {
                    true => point.end - point.start,
                    false => point.end,
                };
                let comma = if position == 0 { "" } else { "," };
                write!(
                    f,
                    r#"{comma}{{"date":"{}","date_formatted":"{}","value":{},"trend":{}}}"#,
                    point.date,
                    point.date.strftime("%B %d, %Y"),
                    money(value, &self.currency),
                    self.change(point.start, point.end).json()
                )?;
            }
            f.write_str("]}")
        })
    }
}

impl<'a> Trend<'a> {
    /// Of something that is better when it grows.
    pub fn new(previous: Amount, current: Amount, currency: &'a Currency) -> Self {
        Self {
            current,
            previous,
            is_less_better: false,
            currency,
        }
    }

    pub fn value(&self) -> String {
        (self.current - self.previous).shown(self.currency)
    }

    pub fn current(&self) -> String {
        self.current.shown(self.currency)
    }

    pub fn is_flat(&self) -> bool {
        self.current == self.previous
    }

    /// None if it started at nothing. The sign of a zero is the one that Ruby gives, so that every text is the same
    /// as in Rails: a small loss is -0.0, a tiny one 0.0, and a debt that did not change is -0.0.
    pub fn percent(&self) -> Option<f64> {
        if self.previous.is_zero() {
            return self.is_flat().then_some(0.0);
        }
        let change = (self.current - self.previous).to_f64();
        let percent = change / self.previous.to_f64() * 100.0;
        if percent != 0.0 && percent.abs() < 1.0 / 256.0 {
            return Some(0.0);
        }
        Some((percent * 10.0).round() / 10.0)
    }

    pub fn percent_text(&self) -> String {
        match self.percent() {
            Some(percent) => format!("{percent:.1}%"),
            None => "＋∞".into(),
        }
    }

    pub fn color(&self) -> &'static str {
        if self.is_flat() {
            "var(--color-gray)"
        } else if (self.current > self.previous) != self.is_less_better {
            "var(--color-success)"
        } else {
            "var(--color-destructive)"
        }
    }

    pub fn icon(&self) -> &'static str {
        if self.is_flat() {
            "minus"
        } else if self.current > self.previous {
            "arrow-up"
        } else {
            "arrow-down"
        }
    }

    fn json(&self) -> impl fmt::Display {
        fmt::from_fn(|f| {
            write!(
                f,
                r#"{{"value":{},"percent":"#,
                money(self.current - self.previous, self.currency)
            )?;
            match self.percent() {
                Some(percent) => write!(f, "{percent:.1}")?,
                None => f.write_str("null")?,
            }
            write!(
                f,
                r#","percent_formatted":"{}","current":{},"previous":{},"color":"{}","icon":"{}"}}"#,
                self.percent_text(),
                money(self.current, self.currency),
                money(self.previous, self.currency),
                self.color(),
                self.icon()
            )
        })
    }
}

/// The codes and symbols are from our own list, and contain nothing that JSON has to escape.
fn money(amount: Amount, currency: &Currency) -> impl fmt::Display {
    let formatted = amount.shown(currency);
    let code = currency.code.clone();
    fmt::from_fn(move |f| {
        write!(
            f,
            r#"{{"amount":"{amount}","currency":"{code}","formatted":"{formatted}"}}"#
        )
    })
}

/// Escapes what may not be inside of an attribute in single quotes.
pub struct Escaped<W>(pub W);

impl<W: Write> Write for Escaped<W> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for part in text.split_inclusive(['&', '\'', '<', '>']) {
            let end = part.len() - 1;
            let (start, replacement) = match part.as_bytes().last() {
                Some(b'&') => (part.get(..end), "&amp;"),
                Some(b'\'') => (part.get(..end), "&#39;"),
                Some(b'<') => (part.get(..end), "&lt;"),
                Some(b'>') => (part.get(..end), "&gt;"),
                _ => (Some(part), ""),
            };
            self.0.write_str(start.unwrap_or(""))?;
            self.0.write_str(replacement)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping() {
        let mut text = String::new();
        write!(Escaped(&mut text), "a'b<\"é\">&").unwrap();
        assert_eq!(text, "a&#39;b&lt;\"é\"&gt;&amp;");
    }
}
