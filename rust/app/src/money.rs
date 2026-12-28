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

/// The largest amount that somebody can type, like in the Rails app.
const MAX_TYPED: i128 = 99_999_999_999_999;

/// An amount of money without its currency. Up to 17,000 million millions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Amount(i128);

/// An exchange rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate(i128);

impl Rate {
    pub const ONE: Self = Self(10i128.pow(RATE));
    pub const ZERO: Self = Self(0);

    pub fn plus(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }

    pub fn minus(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }

    /// A number of shares, which the database stores in ten-thousandths. Their price times this is their value.
    pub fn of_shares(units: i64) -> Self {
        Self(i128::from(units) * 10i128.pow(RATE - STORED))
    }

    /// A number that the database stores in units of 10^-decimals.
    pub fn of_units(units: i64, decimals: u32) -> Self {
        Self(i128::from(units) * 10i128.pow(RATE.saturating_sub(decimals)))
    }

    /// The other way round, rounded half up. None if it does not fit.
    pub fn units(self, decimals: u32) -> Option<i64> {
        let step = 10i128.pow(RATE.saturating_sub(decimals));
        i64::try_from((self.0 + step / 2) / step).ok()
    }

    /// Both rates after each other. The last decimals are cut off.
    pub fn and(self, other: Self) -> Option<Self> {
        // Half of the decimals first, so that prices in the millions still fit.
        let half = 10i128.pow(RATE / 2);
        let product = (self.0 / half).checked_mul(other.0 / half)?;
        Some(Self(product))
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

/// The exact number without zeros at the end, as a form field shows it.
impl fmt::Display for Rate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let decimals = format!("{:018}", self.0.unsigned_abs() % Self::ONE.0.unsigned_abs());
        let sign = if self.0 < 0 { "-" } else { "" };
        write!(
            f,
            "{sign}{}",
            self.0.unsigned_abs() / Self::ONE.0.unsigned_abs()
        )?;
        match decimals.trim_end_matches('0') {
            "" => Ok(()),
            decimals => write!(f, ".{decimals}"),
        }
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
    const ONE: Self = Self(10i128.pow(AMOUNT));

    /// Without what is after the point.
    pub fn whole(self) -> Self {
        Self(self.0 / Self::ONE.0 * Self::ONE.0)
    }

    pub fn times(self, rate: Rate) -> Result<Self> {
        let stored = self.0 / Rate::ONE.0;
        let result = stored.checked_mul(rate.0).map(Self);
        Ok(result.ok_or("an amount is too large for its exchange rate")?)
    }

    /// Reads a number from a form field of the type `number`. Browsers send it with a decimal point, and without
    /// anything else, whatever the language is.
    pub fn plain(text: &str) -> Option<Self> {
        let (is_negative, text) = without_minus(text.trim());
        let amount = Self::ONE.times(Rate::parse(text)?).ok()?.round();
        if amount.0 > MAX_TYPED * Self::ONE.0 {
            return None;
        }
        Some(if is_negative { -amount } else { amount })
    }

    /// Reads what somebody typed or pasted into a form: `Rp 1.250.000,50`, `Rp32.200`, `32.200,-` or `1250000.50`.
    /// This is the only place that does it for text, so that nothing reads an amount a second time in another way.
    ///
    /// Points and commas are both accepted, because phones and banks do not follow the currency. Three digits after
    /// the only one are thousands, unless the currency itself has three decimals, or there is nothing but a zero in
    /// front: `0.500` is a half.
    pub fn typed(text: &str, currency: &Currency) -> Option<Self> {
        let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let (is_negative, text) = without_minus(&text);
        let text = currency.strip_from(text);
        let (is_negative, text) = match without_minus(text) {
            (true, _) if is_negative => return None,
            (is_second, text) => (is_negative || is_second, text),
        };
        // "32.200,-" has no cents.
        let text = text.strip_suffix('-').unwrap_or(text);
        let text = text.strip_suffix(['.', ',']).unwrap_or(text);

        let (whole, decimals) = match text
            .rfind(['.', ','])
            .and_then(|at| text.split_at_checked(at))
        {
            None => (text, ""),
            Some((whole, rest)) => {
                let (mark, decimals) = rest.split_at_checked(1)?;
                let is_only = !whole.contains(['.', ',']);
                let is_repeated = whole.contains(mark);
                let has_three = currency.precision > 2 && currency.separator == mark;
                let has_nothing_before = whole.bytes().all(|digit| digit == b'0');
                let is_thousands = is_repeated
                    || (is_only && decimals.len() == 3 && !has_three && !has_nothing_before);
                if is_thousands {
                    (text, "")
                } else {
                    (whole, decimals)
                }
            }
        };
        let mut groups = whole.split(['.', ',']);
        let first = groups.next()?;
        let is_nothing = first.bytes().all(|digit| digit == b'0');
        let mut digits = first.to_owned();
        for group in groups {
            if group.len() != 3 || first.len() > 3 || is_nothing {
                return None;
            }
            digits.push_str(group);
        }
        // One kind of mark between thousands, and another one before the decimals.
        if whole.contains('.') && whole.contains(',') || (digits.is_empty() && decimals.is_empty())
        {
            return None;
        }
        if digits.is_empty() {
            digits.push('0');
        }
        let amount = Self::ONE
            .times(Rate::parse(&format!("{digits}.{decimals}"))?)
            .ok()?;
        if amount.0 > MAX_TYPED * Self::ONE.0 {
            return None;
        }
        Some(if is_negative {
            -amount.round()
        } else {
            amount.round()
        })
    }

    /// An equal part of it, for averages.
    pub fn divided_by(self, parts: usize) -> Self {
        let parts = i128::try_from(parts).unwrap_or(i128::MAX);
        Self(self.0.checked_div(parts).unwrap_or(0))
    }

    pub fn whole_number(number: i64) -> Self {
        Self(i128::from(number).saturating_mul(Self::ONE.0))
    }

    /// As much of it as `part` is of `whole`, with the decimals that the database stores. Nothing of nothing.
    pub fn part(self, part: i64, whole: i64) -> Self {
        let stored = self.round().0 / Rate::ONE.0;
        let share = stored
            .saturating_mul(i128::from(part))
            .checked_div(i128::from(whole))
            .unwrap_or(0);
        Self(share.saturating_mul(Rate::ONE.0))
    }

    pub fn abs(self) -> Self {
        Self(self.0.saturating_abs())
    }

    /// To the decimals that the database stores.
    pub fn round(self) -> Self {
        let (_, digits) = self.rounded(STORED);
        let stored = i128::try_from(digits).unwrap_or(i128::MAX);
        Self(stored.saturating_mul(Rate::ONE.0 * self.0.signum()))
    }

    /// Without decimals.
    pub fn round_to_whole(self) -> Self {
        let (_, whole) = self.rounded(0);
        let whole = i128::try_from(whole).unwrap_or(i128::MAX);
        Self(whole.saturating_mul(Self::ONE.0 * self.0.signum()))
    }

    /// As the value of a form field, with the usual decimals of the currency.
    pub fn for_field(self, currency: &Currency) -> String {
        let (is_negative, digits) = self.rounded(currency.precision);
        let unit = 10u128.pow(currency.precision);
        let sign = if is_negative { "-" } else { "" };
        if currency.precision == 0 {
            return format!("{sign}{digits}");
        }
        let width = currency.precision as usize;
        format!("{sign}{}.{:0>width$}", digits / unit, digits % unit)
    }

    /// Like `for_field`, without the cents of whole rupiah.
    pub fn in_field(self, currency: &Currency) -> String {
        let text = self.for_field(currency);
        match text.strip_suffix(".00") {
            Some(whole) if currency.hides_cents() => whole.to_owned(),
            _ => text,
        }
    }

    /// Whether it is 95% to 105% of a positive amount.
    pub fn is_within_5_percent_of(self, other: Self) -> bool {
        let difference = (self - other).abs().0;
        other.0 > 0 && difference.saturating_mul(20) <= other.0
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

    /// For pages: like `format`, but whole rupiah are written without cents, because hardly any amount has them.
    /// Those that do keep them.
    pub fn shown(self, currency: &Currency) -> String {
        let (_, digits) = self.rounded(currency.precision);
        let is_whole = digits.is_multiple_of(10u128.pow(currency.precision));
        if is_whole && currency.hides_cents() {
            return self.format_with(currency, 0);
        }
        self.format(currency)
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

fn without_minus(text: &str) -> (bool, &str) {
    match text.strip_prefix(['-', '\u{2212}']) {
        Some(rest) => (true, rest),
        None => (false, text),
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
    /// Removes the symbol or the code from one end of a typed amount, and the point of an abbreviation such as "Rp.".
    fn strip_from<'a>(&self, text: &'a str) -> &'a str {
        // Spaces are already gone from the text.
        let symbol = self.symbol.replace(char::is_whitespace, "");
        for name in [symbol.as_str(), self.code.as_str(), "$"] {
            // "$" alone is also typed for other dollars.
            if name.is_empty() || (name == "$" && !symbol.ends_with('$')) {
                continue;
            }
            if let Some((start, rest)) = text.split_at_checked(name.len())
                && start.eq_ignore_ascii_case(name)
            {
                let is_word = name.ends_with(char::is_alphabetic);
                return rest.strip_prefix('.').filter(|_| is_word).unwrap_or(rest);
            }
            if let Some(at) = text.len().checked_sub(name.len())
                && let Some((rest, end)) = text.split_at_checked(at)
                && end.eq_ignore_ascii_case(name)
            {
                return rest;
            }
        }
        text
    }

    /// The smallest amount that a form field accepts.
    pub fn step(&self) -> String {
        match self.precision {
            0 => "1".into(),
            decimals => format!("0.{:0>width$}", 1, width = decimals as usize),
        }
    }

    pub fn precision(&self) -> u32 {
        self.precision
    }

    /// Whether pages leave out cents that are zero.
    fn hides_cents(&self) -> bool {
        self.code == "IDR"
    }

    /// What services/money.js needs to write amounts like `Amount::shown`, as JSON.
    pub fn for_scripts(&self) -> String {
        serde_json::json!({
            "code": self.code,
            "symbol": self.symbol,
            "format": self.format,
            "separator": self.separator,
            "delimiter": self.delimiter,
            "precision": self.precision,
            "hidesCents": self.hides_cents(),
        })
        .to_string()
    }

    /// Where the symbol and the number go, the decimal mark and the mark between thousands.
    pub fn marks(&self) -> (&'static str, &'static str, &'static str) {
        (self.format, self.separator, self.delimiter)
    }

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
    fn whole_rupiah_have_no_cents_on_pages() {
        let shown = |units, code| stored(units).shown(&Currency::new(code, "en"));
        assert_eq!(shown(280_000_000, "IDR"), "Rp28.000");
        assert_eq!(shown(-280_000_000, "IDR"), "-Rp28.000");
        assert_eq!(shown(280_005_000, "IDR"), "Rp28.000,50");
        assert_eq!(shown(0, "IDR"), "Rp0");
        // What rounds to whole rupiah is whole.
        assert_eq!(shown(279_999_999, "IDR"), "Rp28.000");
        assert_eq!(shown(-49, "IDR"), "Rp0");
        assert_eq!(shown(280_000_000, "USD"), "$28,000.00");

        let field = |units, code| stored(units).in_field(&Currency::new(code, "en"));
        assert_eq!(field(280_000_000, "IDR"), "28000");
        assert_eq!(field(280_005_000, "IDR"), "28000.50");
        assert_eq!(field(280_000_000, "USD"), "28000.00");
    }

    #[test]
    fn numbers_in_form_fields() {
        let plain = |text| Amount::plain(text).map(|amount| amount.to_string());
        assert_eq!(plain("1.234").as_deref(), Some("1.234"), "never thousands");
        assert_eq!(plain(" -1000.99 ").as_deref(), Some("-1000.99"));
        assert_eq!(plain("99999999999999").as_deref(), Some("99999999999999.0"));
        for wrong in ["", "-", "1,5", "abc", "1e5", "--1", "100000000000000"] {
            assert_eq!(plain(wrong), None, "{wrong}");
        }
        let field = |units, code| stored(units).for_field(&Currency::new(code, "en"));
        assert_eq!(field(10_009_900, "USD"), "1000.99");
        assert_eq!(field(-500, "USD"), "-0.05");
        assert_eq!(field(12_345_000, "JPY"), "1235");
        assert_eq!(Currency::new("USD", "en").step(), "0.01");
        assert_eq!(Currency::new("JPY", "en").step(), "1");
        assert_eq!(stored(-25_000).round_to_whole(), stored(-30_000));
    }

    #[test]
    fn rates_as_units() {
        let rate = |text| Rate::parse(text).unwrap();
        assert_eq!(rate("0.0125").units(8), Some(1_250_000));
        assert_eq!(rate("0.000000005").units(8), Some(1));
        assert_eq!(rate("99999999999999").units(8), None);
        assert_eq!(Rate::of_units(1_250_000, 8).to_string(), "0.0125");
        assert_eq!(Rate::of_units(3, 0).to_string(), "3");
        assert_eq!(
            rate("300.5").and(rate("16000")).unwrap().to_string(),
            "4808000"
        );
        assert!(
            rate("99999999999999999999")
                .and(rate("99999999999999999999"))
                .is_none()
        );
    }

    #[test]
    fn typed_amounts() {
        let read = |text: &str, code| {
            let amount = Amount::typed(text, &Currency::new(code, "en"));
            amount.map(|amount| amount.to_string())
        };
        for (text, wanted) in [
            // The first one was once saved as 125,000,050.
            ("Rp 1.250.000,50", "1250000.5"),
            ("1250000.50", "1250000.5"),
            ("Rp32.200", "32200.0"),
            ("Rp. 32.200", "32200.0"),
            ("rp\u{a0}32.200,-", "32200.0"),
            ("32,200", "32200.0"),
            ("IDR 5000", "5000.0"),
            ("-Rp5.000", "-5000.0"),
            ("Rp-5.000", "-5000.0"),
            ("1,234,567.89", "1234567.89"),
            ("1.234.567", "1234567.0"),
            ("10,5", "10.5"),
            ("0", "0.0"),
            (",5", "0.5"),
            // Three digits after a zero are never thousands. These were once 500 and 125.
            ("0.500", "0.5"),
            ("0,125", "0.125"),
            ("-Rp0.500", "-0.5"),
            (".500", "0.5"),
            ("10.500", "10500.0"),
            ("100,500", "100500.0"),
            ("1,00005", "1.0001"),
            ("-1,00005", "-1.0001"),
            ("1,00004999999999999999999999", "1.0"),
            ("99999999999999", "99999999999999.0"),
        ] {
            assert_eq!(read(text, "IDR").as_deref(), Some(wanted), "{text}");
        }
        for text in [
            "",
            " ",
            "Rp",
            "-",
            ".",
            "abc",
            "1e5",
            "12abc",
            "NaN",
            "--5",
            "-Rp-5",
            "1.23.456",
            "1.2345.678",
            "1234.567.890",
            "1.234,567.890",
            "1,2,3",
            "0.500.000",
            "0.500,25",
            "5 USD",
            "100000000000000",
            "99999999999999999999999999",
        ] {
            assert_eq!(read(text, "IDR"), None, "{text}");
        }
        assert_eq!(read("$1,234.56", "USD").as_deref(), Some("1234.56"));
        assert_eq!(read("$0.125", "USD").as_deref(), Some("0.125"));
        assert_eq!(read("$.50", "USD").as_deref(), Some("0.5"));
        assert_eq!(read("CA$5", "CAD"), read("$5", "CAD"));
        assert_eq!(read("1.234,56 €", "EUR").as_deref(), Some("1234.56"));
        // Dinars have three decimals.
        assert_eq!(read("1.250", "KWD").as_deref(), Some("1.25"));
        assert_eq!(read("1,250", "KWD").as_deref(), Some("1250.0"));
    }

    #[test]
    fn what_is_shown_can_be_typed() {
        let codes = include_str!("data/currency_formats.tsv").lines();
        for code in codes.filter_map(|line| line.split('\t').next()) {
            let currency = Currency::new(code, "en");
            for amount in [12_345_670_000, -9_990_000, 10_000].map(stored) {
                let text = amount.format(&currency);
                assert_eq!(Amount::typed(&text, &currency), Some(amount), "{text}");
            }
        }
    }

    #[test]
    fn parts() {
        assert_eq!(stored(10).divided_by(4).round(), stored(3));
        assert_eq!((-stored(10)).divided_by(4).round(), -stored(3));
        assert_eq!(stored(10).divided_by(0), Amount::ZERO);
        assert_eq!((-stored(10)).abs(), stored(10));
        assert_eq!(stored(10).part(1, 3), stored(3));
        assert_eq!(stored(10).part(3, 1), stored(30));
        assert_eq!(stored(10).part(3, 0), Amount::ZERO);
        assert_eq!(Amount::whole_number(3), stored(30_000));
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
    fn five_percent() {
        for (units, is_within) in [
            (9_499, false),
            (9_500, true),
            (10_500, true),
            (10_501, false),
        ] {
            assert_eq!(
                stored(units).is_within_5_percent_of(stored(10_000)),
                is_within
            );
        }
        assert!(!stored(1).is_within_5_percent_of(Amount::ZERO));
        assert!(!Amount::ZERO.is_within_5_percent_of(Amount::ZERO));
        // The largest amounts that the database can hold.
        assert!(stored(i64::MAX).is_within_5_percent_of(stored(i64::MAX)));
        assert!(!stored(i64::MAX).is_within_5_percent_of(stored(i64::MAX / 2)));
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
