//! Exact amounts of money, and how they are written.

use std::fmt;
use std::iter::Sum;
use std::ops::{Add, Neg, Sub};

use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, ValueRef};

use crate::error::Result;

/// Decimals of money in the database.
const STORED: u32 = 4;
/// Decimals of an exchange rate. More than that are cut off.
const RATE: u32 = 18;
/// Decimals of an amount, so that an amount times a rate is exact.
const AMOUNT: u32 = STORED + RATE;

/// An amount of money without its currency. Up to 17,000 million millions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Amount(i128);

/// An exchange rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate(i128);

impl Rate {
    pub const ONE: Self = Self(10i128.pow(RATE));

    /// A number of shares, which the database stores in ten-thousandths. Their price times this is their value.
    pub fn of_shares(units: i64) -> Self {
        Self(i128::from(units) * 10i128.pow(RATE - STORED))
    }

    /// Reads a plain decimal number, as Postgres and Rails write it.
    pub fn parse(text: &str) -> Option<Self> {
        let (whole, decimals) = text.split_once('.').unwrap_or((text, ""));
        let decimals = decimals.get(..RATE as usize).unwrap_or(decimals);
        if whole.is_empty()
            || !whole
                .bytes()
                .chain(decimals.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let digits: i128 = format!("{whole}{decimals:0<width$}", width = RATE as usize)
            .parse()
            .ok()?;
        Some(Self(digits))
    }
}

impl FromSql for Rate {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Self::parse(value.as_str()?).ok_or(FromSqlError::InvalidType)
    }
}

/// Money in the database is a whole number of ten-thousandths.
impl FromSql for Amount {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Ok(Self(i128::from(value.as_i64()?) * Rate::ONE.0))
    }
}

/// Rounded, as Postgres does when it stores a number with more decimals.
impl ToSql for Amount {
    fn to_sql(&self, place: Assign<'_>) -> rusqlite::Result<()> {
        let units = i64::try_from(self.round().0 / Rate::ONE.0)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
        units.to_sql(place)
    }
}

impl Amount {
    pub const ZERO: Self = Self(0);

    pub fn times(self, rate: Rate) -> Result<Self> {
        let stored = self.0 / Rate::ONE.0;
        let result = stored.checked_mul(rate.0).map(Self);
        Ok(result.ok_or("an amount is too large for its exchange rate")?)
    }

    /// To the decimals that the database stores.
    pub fn round(self) -> Self {
        let (_, digits) = self.rounded(STORED);
        let stored = i128::try_from(digits).unwrap_or(i128::MAX);
        Self(stored.saturating_mul(Rate::ONE.0 * self.0.signum()))
    }

    pub fn is_zero(self) -> bool {
        self.0 == 0
    }

    pub fn to_f64(self) -> f64 {
        self.0 as f64 / 1e22
    }

    /// The sign, and the digits without a decimal point. Rounds half away from zero.
    fn rounded(self, precision: u32) -> (bool, u128) {
        let step = 10u128.pow(AMOUNT.saturating_sub(precision));
        let digits = (self.0.unsigned_abs() + step / 2) / step;
        (self.0 < 0 && digits > 0, digits)
    }

    pub fn format(self, currency: &Currency) -> String {
        self.format_with(currency, currency.precision)
    }

    pub fn format_with(self, currency: &Currency, precision: u32) -> String {
        let (is_negative, digits) = self.rounded(precision);
        let unit = 10u128.pow(precision);
        let mut number = String::new();
        let whole = (digits / unit).to_string();
        for (position, digit) in whole.chars().enumerate() {
            if position > 0 && (whole.len() - position).is_multiple_of(3) {
                number.push_str(currency.delimiter);
            }
            number.push(digit);
        }
        if precision > 0 {
            number.push_str(currency.separator);
            let width = precision as usize;
            number.push_str(&format!("{:0>width$}", digits % unit));
        }
        let text = currency
            .format
            .replace("%n", &number)
            .replace("%u", &currency.symbol);
        if is_negative {
            format!("-{text}")
        } else {
            text
        }
    }
}

/// The exact number, with at least one decimal. Charts read this.
impl fmt::Display for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let unit = 10u128.pow(AMOUNT);
        let digits = self.0.unsigned_abs();
        let sign = if self.0 < 0 { "-" } else { "" };
        let decimals = format!("{:0>22}", digits % unit);
        let decimals = match decimals.trim_end_matches('0') {
            "" => "0",
            decimals => decimals,
        };
        write!(f, "{sign}{}.{decimals}", digits / unit)
    }
}

// Real amounts are nowhere near the limits. At the limit they stay there, instead of changing their sign.
impl Add for Amount {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }
}

impl Sub for Amount {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }
}

impl Neg for Amount {
    type Output = Self;
    fn neg(self) -> Self {
        Self(self.0.saturating_neg())
    }
}

impl Sum for Amount {
    fn sum<I: Iterator<Item = Self>>(amounts: I) -> Self {
        amounts.fold(Self::ZERO, Add::add)
    }
}

/// How amounts of a currency are written.
#[derive(Clone, Debug)]
pub struct Currency {
    pub code: String,
    pub symbol: String,
    delimiter: &'static str,
    separator: &'static str,
    /// `%u` is the symbol and `%n` the number.
    format: &'static str,
    precision: u32,
}

impl Currency {
    pub fn new(code: &str, locale: &str) -> Self {
        let lines = include_str!("data/currency_formats.tsv").lines();
        let known = lines
            .map(|line| line.split('\t'))
            .find_map(|mut fields| (fields.next() == Some(code)).then_some(fields));
        let mut fields = known.into_iter().flatten();
        let mut next = |default| fields.next().unwrap_or(default);
        let symbol = next("");
        let (mut delimiter, mut separator) = (next(","), next("."));
        let mut format = next("%n");
        let precision = next("2").parse().unwrap_or(2);
        match (code, locale) {
            ("EUR", "en" | "en_IE") => (delimiter, separator) = (",", "."),
            ("EUR", "nl" | "pt") => (delimiter, separator, format) = (".", ",", "%u %n"),
            _ => {}
        }
        // Many countries have a dollar.
        let symbol = match (code, symbol) {
            ("USD", _) => symbol.to_owned(),
            (_, "$") => format!("{}$", code.get(..2).unwrap_or(code)),
            _ => symbol.to_owned(),
        };
        Self {
            code: code.to_owned(),
            symbol,
            delimiter,
            separator,
            format,
            precision,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(units: i64) -> Amount {
        Amount::column_result(ValueRef::Integer(units)).unwrap()
    }

    fn written(units: i64, code: &str) -> String {
        stored(units).format(&Currency::new(code, "en"))
    }

    #[test]
    fn amounts_look_like_in_rails() {
        // Compared with Money#format of the Rails app.
        assert_eq!(written(7_446_831_096, "USD"), "$744,683.11");
        assert_eq!(written(-567_880_000, "USD"), "-$56,788.00");
        assert_eq!(written(304_650_000, "EUR"), "€30,465.00");
        assert_eq!(written(3_210_691_995_000, "IDR"), "Rp321.069.199,50");
        assert_eq!(written(15_000_000, "JPY"), "¥1,500");
        assert_eq!(written(9_999_500, "CAD"), "CA$999.95");
        assert_eq!(written(12_345_000, "PLN"), "1 234,50 zł");
        // Half a cent is rounded away from zero, and nothing is left of less.
        assert_eq!(written(50, "USD"), "$0.01");
        assert_eq!(written(-50, "USD"), "-$0.01");
        assert_eq!(written(-49, "USD"), "$0.00");
        assert_eq!(
            stored(9_962_936_596).format_with(&Currency::new("USD", "en"), 0),
            "$996,294"
        );
        let dutch = Currency::new("EUR", "nl");
        assert_eq!(stored(12_345_600).format(&dutch), "€ 1.234,56");
    }

    #[test]
    fn amounts_are_stored_in_ten_thousandths() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let store = |amount: Amount| db.query_row("SELECT ?", [amount], |row| row.get::<_, i64>(0));
        for units in [0, 1, -1, 12_345_678, i64::MAX, i64::MIN] {
            assert_eq!(store(stored(units)).unwrap(), units);
        }
        // 0.00015 and 0.00014, so half is rounded away from zero.
        let rate = |text| Rate::parse(text).unwrap();
        assert_eq!(store(stored(1).times(rate("1.5")).unwrap()).unwrap(), 2);
        assert_eq!(store(stored(-1).times(rate("1.5")).unwrap()).unwrap(), -2);
        assert_eq!(store(stored(1).times(rate("1.4")).unwrap()).unwrap(), 1);
        assert!(store(stored(i64::MAX) + stored(1)).is_err());
    }

    #[test]
    fn shares_have_a_value() {
        let value = |price, units| stored(price).times(Rate::of_shares(units)).unwrap();
        // 1.2345 shares of 2.0001 are 2.46912345.
        assert_eq!(value(20_001, 12_345).to_string(), "2.46912345");
        assert_eq!(value(20_001, 12_345).round(), stored(24_691));
        assert_eq!(value(5, -10_000), -stored(5));
        assert!(stored(i64::MAX).times(Rate::of_shares(i64::MAX)).is_err());
    }

    #[test]
    fn conversion_is_exact() {
        let rate = Rate::parse("1.3462").unwrap();
        let amount = stored(1_234_567).times(rate).unwrap();
        assert_eq!(amount.to_string(), "166.19740954");
        assert_eq!(amount.round().to_string(), "166.1974");
        assert_eq!((-amount).round().to_string(), "-166.1974");
        assert_eq!((amount - amount).to_string(), "0.0");
        assert_eq!((-stored(20_500_000)).to_string(), "-2050.0");
        assert_eq!(stored(1).to_string(), "0.0001");
        assert_eq!(Rate::parse("1"), Some(Rate::ONE));
        for wrong in ["", "-1", "1e5", "a", "1.2.3", "NaN"] {
            assert_eq!(Rate::parse(wrong), None, "{wrong}");
        }
        assert!(
            stored(i64::MAX)
                .times(Rate::parse("99999").unwrap())
                .is_err()
        );
    }
}
