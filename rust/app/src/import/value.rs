//! How each Postgres type is stored in SQLite, and how to turn it back into the text Postgres shows.

use std::fmt::Write;

use rusqlite::types::ValueRef;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `numeric` with this many decimals, stored as a whole number of the smallest unit.
    Decimal(u32),
    Integer,
    Bool,
    Uuid,
    /// Always stored with six decimals, so text order is time order.
    Timestamp,
    Array,
    /// Stored exactly as Postgres shows it: text, dates, JSON, and `numeric` without a fixed precision.
    Text,
}

/// A value ready to be stored.
#[derive(Debug, PartialEq, Eq)]
pub enum Stored<'a> {
    Integer(i64),
    Uuid([u8; 16]),
    Text(&'a str),
}

impl Stored<'_> {
    pub fn as_ref(&self) -> ValueRef<'_> {
        match self {
            Self::Integer(number) => ValueRef::Integer(*number),
            Self::Uuid(bytes) => ValueRef::Blob(bytes),
            Self::Text(text) => ValueRef::Text(text.as_bytes()),
        }
    }
}

/// Why a value could not be converted. Never says what the value was.
pub type Reason = &'static str;

impl Kind {
    /// `name` is the type's internal name, `format` the full one, like `numeric(19,4)`.
    pub fn from_postgres(name: &str, format: &str) -> Option<Self> {
        Some(match name {
            "numeric" if format == "numeric" => Self::Text,
            "numeric" => {
                let (_, scale) = format.strip_suffix(')')?.split_once(',')?;
                Self::Decimal(scale.parse().ok()?)
            }
            "int4" | "int8" => Self::Integer,
            "bool" => Self::Bool,
            "uuid" => Self::Uuid,
            "timestamp" => Self::Timestamp,
            "_text" | "_varchar" => Self::Array,
            "varchar" | "text" | "date" | "json" | "jsonb" => Self::Text,
            _ => return None,
        })
    }

    pub fn sqlite_type(self) -> &'static str {
        match self {
            Self::Decimal(_) | Self::Integer | Self::Bool => "INTEGER",
            Self::Uuid => "BLOB",
            Self::Timestamp | Self::Array | Self::Text => "TEXT",
        }
    }

    /// SQL that makes Postgres send the value in the form `encode` expects.
    pub fn import_sql(self, column: &str) -> String {
        match self {
            Self::Timestamp => format!("to_char({column}, 'YYYY-MM-DD HH24:MI:SS.US')"),
            _ => self.check_sql(column),
        }
    }

    /// SQL for the value as Postgres itself shows it, which is what `decode` must give back.
    pub fn check_sql(self, column: &str) -> String {
        match self {
            Self::Array => format!("to_json({column})::text"),
            _ => format!("{column}::text"),
        }
    }

    pub fn encode(self, text: &str) -> Result<Stored<'_>, Reason> {
        Ok(match self {
            Self::Decimal(scale) => Stored::Integer(encode_decimal(text, scale)?),
            Self::Integer => Stored::Integer(text.parse().map_err(|_| "not a whole number")?),
            Self::Bool => match text {
                "true" => Stored::Integer(1),
                "false" => Stored::Integer(0),
                _ => return Err("not true or false"),
            },
            Self::Uuid => Stored::Uuid(encode_uuid(text)?),
            Self::Timestamp if !is_full_timestamp(text) => {
                return Err("not a timestamp with six decimals");
            }
            Self::Timestamp | Self::Array | Self::Text => Stored::Text(text),
        })
    }

    /// Appends the value as Postgres shows it.
    pub fn decode(self, value: ValueRef<'_>, out: &mut String) -> Result<(), Reason> {
        match (self, value) {
            (Self::Decimal(scale), ValueRef::Integer(number)) => decode_decimal(number, scale, out),
            (Self::Integer, ValueRef::Integer(number)) => {
                write!(out, "{number}").map_err(|_| "cannot be written")
            }
            (Self::Bool, ValueRef::Integer(number @ (0 | 1))) => {
                out.push_str(if number == 1 { "true" } else { "false" });
                Ok(())
            }
            (Self::Uuid, ValueRef::Blob(bytes)) => decode_uuid(bytes, out),
            (Self::Timestamp | Self::Array | Self::Text, ValueRef::Text(bytes)) => {
                let text = std::str::from_utf8(bytes).map_err(|_| "not valid text")?;
                out.push_str(match self {
                    Self::Timestamp if !is_full_timestamp(text) => {
                        return Err("not a timestamp with six decimals");
                    }
                    // Postgres leaves out zeros at the end of the seconds.
                    Self::Timestamp => text.trim_end_matches('0').trim_end_matches('.'),
                    _ => text,
                });
                Ok(())
            }
            _ => Err("stored as the wrong type"),
        }
    }
}

fn encode_decimal(text: &str, scale: u32) -> Result<i64, Reason> {
    const INVALID: Reason = "not a number with a fixed number of decimals";
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, decimals) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty() || decimals.len() != scale as usize {
        return Err(INVALID);
    }
    let mut number: i64 = 0;
    for byte in whole.bytes().chain(decimals.bytes()) {
        if !byte.is_ascii_digit() {
            return Err(INVALID);
        }
        let digit = i64::from(byte - b'0');
        // Counted downwards for negative numbers, because the lowest i64 has no positive counterpart.
        number = number
            .checked_mul(10)
            .and_then(|n| {
                if negative {
                    n.checked_sub(digit)
                } else {
                    n.checked_add(digit)
                }
            })
            .ok_or("too large to store exactly")?;
    }
    Ok(number)
}

fn decode_decimal(number: i64, scale: u32, out: &mut String) -> Result<(), Reason> {
    let sign = if number < 0 { "-" } else { "" };
    let number = number.unsigned_abs();
    let written = if scale == 0 {
        write!(out, "{sign}{number}")
    } else {
        let unit = 10u64.checked_pow(scale).ok_or("too many decimals")?;
        let width = scale as usize;
        write!(out, "{sign}{}.{:0width$}", number / unit, number % unit)
    };
    written.map_err(|_| "cannot be written")
}

fn encode_uuid(text: &str) -> Result<[u8; 16], Reason> {
    const INVALID: Reason = "not a UUID";
    let mut digits = text.chars().filter(|c| *c != '-').map(|c| c.to_digit(16));
    let mut bytes = [0; 16];
    for byte in &mut bytes {
        let (Some(Some(high)), Some(Some(low))) = (digits.next(), digits.next()) else {
            return Err(INVALID);
        };
        *byte = u8::try_from(high * 16 + low).map_err(|_| INVALID)?;
    }
    if digits.next().is_none() {
        Ok(bytes)
    } else {
        Err(INVALID)
    }
}

fn decode_uuid(bytes: &[u8], out: &mut String) -> Result<(), Reason> {
    if bytes.len() != 16 {
        return Err("not a UUID");
    }
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        write!(out, "{byte:02x}").map_err(|_| "cannot be written")?;
    }
    Ok(())
}

/// Whether the text looks like `2026-12-26 10:00:00.000000`.
fn is_full_timestamp(text: &str) -> bool {
    const PATTERN: &[u8] = b"0000-00-00 00:00:00.000000";
    text.len() == PATTERN.len()
        && text
            .bytes()
            .zip(PATTERN)
            .all(|(byte, pattern)| match pattern {
                b'0' => byte.is_ascii_digit(),
                separator => byte == *separator,
            })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(kind: Kind, text: &str) -> String {
        let stored = kind.encode(text).unwrap();
        let mut out = String::new();
        kind.decode(stored.as_ref(), &mut out).unwrap();
        out
    }

    #[test]
    fn numbers_are_stored_exactly() {
        assert_eq!(encode_decimal("1250000.5000", 4), Ok(12_500_005_000));
        assert_eq!(encode_decimal("-0.0001", 4), Ok(-1));
        assert_eq!(encode_decimal("-922337203685477.5808", 4), Ok(i64::MIN));
        for (scale, text) in [
            (4, "0.0000"),
            (4, "-0.0001"),
            (4, "922337203685477.5807"),
            (4, "-922337203685477.5808"),
            (8, "0.00000001"),
            (6, "12.345678"),
            (2, "-19.90"),
            (0, "7"),
        ] {
            assert_eq!(round_trip(Kind::Decimal(scale), text), text);
        }
    }

    #[test]
    fn numbers_that_do_not_fit_are_refused() {
        for text in [
            "922337203685477.5808",
            "NaN",
            "Infinity",
            "",
            "-",
            ".5000",
            "1.5",
            "1.50000",
            "1e5.0000",
        ] {
            assert!(Kind::Decimal(4).encode(text).is_err(), "{text}");
        }
    }

    #[test]
    fn other_types_come_back_as_postgres_shows_them() {
        let uuid = "00f1e2d3-0415-4a6b-8c7d-9e0fa1b2c3ff";
        assert_eq!(round_trip(Kind::Uuid, uuid), uuid);
        assert_eq!(round_trip(Kind::Bool, "true"), "true");
        assert_eq!(round_trip(Kind::Bool, "false"), "false");
        assert_eq!(round_trip(Kind::Integer, "-42"), "-42");
        assert_eq!(round_trip(Kind::Text, ""), "");
        for (stored, shown) in [
            ("2026-12-26 10:00:00.000000", "2026-12-26 10:00:00"),
            ("2026-12-26 10:00:00.120000", "2026-12-26 10:00:00.12"),
            ("2026-12-26 10:00:00.000001", "2026-12-26 10:00:00.000001"),
        ] {
            assert_eq!(round_trip(Kind::Timestamp, stored), shown);
        }
    }

    #[test]
    fn values_stored_in_the_wrong_form_are_noticed() {
        let mut out = String::new();
        let mut fails = |kind: Kind, value| kind.decode(value, &mut out).is_err();
        assert!(fails(
            Kind::Timestamp,
            ValueRef::Text(b"2026-12-26 10:00:00")
        ));
        assert!(fails(Kind::Uuid, ValueRef::Blob(b"short")));
        assert!(fails(Kind::Bool, ValueRef::Integer(2)));
        assert!(fails(Kind::Decimal(4), ValueRef::Real(1.5)));
        assert!(Kind::Timestamp.encode("infinity").is_err());
        for text in [
            "00f1e2d3",
            "00f1e2d3-0415-4a6b-8c7d-9e0fa1b2c3ff00",
            "00f1e2d3-0415-4a6b-8c7d-9e0fa1b2c3fg",
        ] {
            assert!(Kind::Uuid.encode(text).is_err());
        }
    }
}
