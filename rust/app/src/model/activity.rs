//! What happened in an account, day by day, and how the balance of each day came about.

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::account::{Account, Kind};
use super::entry::Entry;
use crate::error::Result;
use crate::money::Amount;

pub struct Day {
    pub date: Date,
    pub entries: Vec<Entry>,
    /// None if it was not calculated, for example on a day in the future.
    pub balance: Option<Balance>,
}

pub struct Balance {
    start: Amount,
    pub end: Amount,
    cash_in: Amount,
    cash_out: Amount,
    other_in: Amount,
    other_out: Amount,
    market: Amount,
    /// What balance updates changed.
    adjustments: Amount,
    is_adjusted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Start,
    Flow,
    /// The sum before the adjustment.
    Subtotal,
    Adjustment,
    End,
}

/// A step from the balance at the start of a day to that at its end.
pub struct Line {
    pub label: &'static str,
    pub amount: Amount,
    pub explanation: &'static str,
    pub style: Style,
}

/// Groups entries that are sorted by date.
pub fn days(db: &Connection, account: &Account, entries: Vec<Entry>) -> Result<Vec<Day>> {
    let mut days: Vec<Day> = Vec::new();
    for entry in entries {
        match days.last_mut() {
            Some(day) if day.date == entry.date => day.entries.push(entry),
            _ => days.push(Day {
                date: entry.date,
                balance: Balance::find(db, account, entry.date)?,
                entries: vec![entry],
            }),
        }
    }
    Ok(days)
}

impl Balance {
    fn find(db: &Connection, account: &Account, date: Date) -> Result<Option<Self>> {
        let mut statement = db.prepare(
            "SELECT start_balance, end_balance, cash_inflows, cash_outflows, non_cash_inflows, non_cash_outflows,
                    net_market_flows, cash_adjustments, non_cash_adjustments
             FROM balances WHERE account_id = ? AND date = ? AND currency = ?",
        )?;
        let key = params![account.id, date.to_string(), account.currency];
        let found = statement.query_row(key, |row| {
            let (cash, other): (Amount, Amount) = (row.get(7)?, row.get(8)?);
            Ok(Self {
                start: row.get(0)?,
                end: row.get(1)?,
                cash_in: row.get(2)?,
                cash_out: row.get(3)?,
                other_in: row.get(4)?,
                other_out: row.get(5)?,
                market: row.get(6)?,
                adjustments: cash + other,
                is_adjusted: !cash.is_zero() || !other.is_zero(),
            })
        });
        Ok(found.optional()?)
    }

    pub fn lines(&self, kind: &Kind) -> Vec<Line> {
        let line = |style, label, amount, explanation| Line {
            label,
            amount,
            explanation,
            style,
        };
        let flow = |label, amount, explanation| line(Style::Flow, label, amount, explanation);
        let cash = self.cash_in - self.cash_out;
        let other = self.other_in - self.other_out;
        let (start, subtotal, end) = match kind.name {
            "Loan" => ("Start principal", "End principal", "Final principal"),
            "Property" | "Vehicle" => ("Start value", "End value", "Final value"),
            _ => ("Start balance", "End balance", "Final balance"),
        };
        let mut lines = vec![line(
            Style::Start,
            start,
            self.start,
            "At the beginning of this day",
        )];
        match kind.name {
            "CreditCard" => lines.extend([
                flow("Charges", self.cash_out, "New charges made during the day"),
                flow(
                    "Payments",
                    -self.cash_in,
                    "Payments made to the card during the day",
                ),
            ]),
            "Investment" => lines.extend([
                flow(
                    "Change in brokerage cash",
                    cash,
                    "Net change in cash from deposits, withdrawals, and trades",
                ),
                flow(
                    "Change in holdings (buys/sells)",
                    other,
                    "Impact on holdings from buying and selling securities",
                ),
                flow(
                    "Change in holdings (market price activity)",
                    self.market,
                    "Change in holdings value from market price movements",
                ),
            ]),
            "Loan" => lines.push(flow(
                "Net principal change",
                other,
                "Principal payments and new borrowing during the day",
            )),
            "Property" | "Vehicle" => lines.push(flow(
                "Net value change",
                cash + other + self.market,
                "All value changes including improvements and depreciation",
            )),
            "Crypto" => lines.extend(
                [
                    flow("Buys", -self.cash_out, "Crypto purchases during the day"),
                    flow("Sells", self.cash_in, "Crypto sales during the day"),
                    flow(
                        "Market changes",
                        self.market,
                        "Value changes from market price movements",
                    ),
                ]
                .into_iter()
                .filter(|line| !line.amount.is_zero()),
            ),
            _ => lines.push(flow(
                "Net cash flow",
                cash,
                "Net change in balance from all transactions during the day",
            )),
        }
        if self.is_adjusted {
            let before = self.end - self.adjustments;
            lines.extend([
                line(
                    Style::Subtotal,
                    subtotal,
                    before,
                    "Calculated from everything above",
                ),
                line(
                    Style::Adjustment,
                    "Adjustments",
                    self.adjustments,
                    "Manual reconciliations or other adjustments",
                ),
            ]);
        }
        lines.push(line(Style::End, end, self.end, "At the end of this day"));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_add_up() {
        let amount = |text| Amount::plain(text).unwrap();
        let balance = Balance {
            start: amount("100"),
            end: amount("150"),
            cash_in: amount("30"),
            cash_out: amount("10"),
            other_in: amount("5"),
            other_out: amount("1"),
            market: amount("6"),
            adjustments: amount("20"),
            is_adjusted: true,
        };
        for kind in ["Investment", "Property"] {
            let lines = balance.lines(Kind::by_name(kind).unwrap());
            let sum = |wanted: &[Style]| -> Amount {
                let lines = lines.iter().filter(|line| wanted.contains(&line.style));
                lines.map(|line| line.amount).sum()
            };
            assert_eq!(
                sum(&[Style::Start, Style::Flow]),
                sum(&[Style::Subtotal]),
                "{kind}"
            );
            assert_eq!(
                sum(&[Style::Subtotal, Style::Adjustment]),
                sum(&[Style::End]),
                "{kind}"
            );
        }
        let quiet = Balance {
            cash_in: Amount::ZERO,
            cash_out: Amount::ZERO,
            market: Amount::ZERO,
            is_adjusted: false,
            ..balance
        };
        assert_eq!(quiet.lines(Kind::by_name("Crypto").unwrap()).len(), 2);
    }
}
