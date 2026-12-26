//! The id of a row: a UUID, stored as 16 bytes and written as text in addresses and forms.

use std::fmt;
use std::str::FromStr;

use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, ValueRef};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Id([u8; 16]);

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (position, byte) in self.0.iter().enumerate() {
            if matches!(position, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl FromStr for Id {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let bytes = crate::auth::from_hex(&text.replace('-', "")).ok_or(())?;
        bytes.try_into().map(Self).map_err(|_| ())
    }
}

impl ToSql for Id {
    fn to_sql(&self, place: Assign<'_>) -> rusqlite::Result<()> {
        ValueRef::Blob(&self.0).to_sql(place)
    }
}

impl FromSql for Id {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let bytes = value.as_blob()?;
        bytes
            .try_into()
            .map(Self)
            .map_err(|_| FromSqlError::InvalidType)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_back() {
        let text = "00f1e2d3-0415-4a6b-8c7d-9e0fa1b2c3ff";
        assert_eq!(text.parse::<Id>().unwrap().to_string(), text);
        for wrong in [
            "",
            "00f1e2d3",
            "zz",
            &text[1..],
            "é0f1e2d3-0415-4a6b-8c7d-9e0fa1b2c3f",
        ] {
            assert!(wrong.parse::<Id>().is_err(), "{wrong}");
        }
    }
}
