//! The periods that charts can show. They all end today.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

use crate::clock;

pub const DEFAULT: &str = "last_30_days";

/// Keys, short labels, and what the change over the period is compared with.
pub const PERIODS: [(&str, &str, &str); 9] = [
    ("last_day", "1D", "vs. yesterday"),
    ("current_week", "WTD", "vs. start of week"),
    ("last_7_days", "7D", "vs. last week"),
    ("current_month", "MTD", "vs. start of month"),
    (DEFAULT, "30D", "vs. last month"),
    ("last_90_days", "90D", "vs. last quarter"),
    ("current_year", "YTD", "vs. start of year"),
    ("last_365_days", "365D", "vs. 1 year ago"),
    ("last_5_years", "5Y", "vs. 5 years ago"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Period {
    pub key: &'static str,
    pub comparison: &'static str,
    pub start: Date,
    pub end: Date,
}

impl Period {
    /// The usual period if there is none with this key.
    pub fn new(key: &str, today: Date) -> Self {
        let known = PERIODS.iter().find(|(known, ..)| *known == key);
        let (key, _, comparison) = *known.unwrap_or(&(DEFAULT, "", "vs. last month"));
        let start = match key {
            "last_day" => today.saturating_sub(1.day()),
            // Weeks start on Monday.
            "current_week" => {
                let days = today.weekday().to_monday_zero_offset();
                today.saturating_sub(i64::from(days).days())
            }
            "last_7_days" => today.saturating_sub(7.days()),
            "current_month" => today.first_of_month(),
            "last_90_days" => today.saturating_sub(90.days()),
            "current_year" => today.first_of_year(),
            "last_365_days" => today.saturating_sub(365.days()),
            "last_5_years" => today.saturating_sub(5.years()),
            _ => today.saturating_sub(30.days()),
        };
        Self {
            key,
            comparison,
            start,
            end: today,
        }
    }
}

/// The date in a time zone, which can be a different one than on the server.
pub fn today(timezone: Option<&str>) -> Date {
    let now = Timestamp::try_from(clock::now()).unwrap_or(Timestamp::UNIX_EPOCH);
    day_of(now, timezone)
}

/// The day that it was in this time zone.
pub fn day_of(time: Timestamp, timezone: Option<&str>) -> Date {
    let zone = timezone.and_then(|name| TimeZone::get(name).ok());
    zone.unwrap_or(TimeZone::UTC).to_datetime(time).date()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts() {
        let start = |key, today: &str| Period::new(key, today.parse().unwrap()).start.to_string();
        // A Saturday.
        let starts = PERIODS.map(|(key, ..)| start(key, "2026-12-26"));
        assert_eq!(
            starts,
            [
                "2026-12-25",
                "2026-12-21",
                "2026-12-19",
                "2026-12-01",
                "2026-11-26",
                "2026-09-27",
                "2026-01-01",
                "2025-12-26",
                "2021-12-26"
            ]
        );
        assert_eq!(start("current_week", "2026-12-21"), "2026-12-21");
        assert_eq!(start("current_week", "2026-12-27"), "2026-12-21");
        assert_eq!(start("last_5_years", "2028-02-29"), "2023-02-28");
        assert_eq!(start("something else", "2026-12-26"), "2026-11-26");
    }

    #[test]
    fn today_depends_on_the_time_zone() {
        // Always 25 hours apart, so never the same day.
        assert_ne!(
            today(Some("Pacific/Kiritimati")),
            today(Some("Pacific/Pago_Pago"))
        );
        assert_eq!(today(None), today(Some("Nowhere/Land")));
    }
}
