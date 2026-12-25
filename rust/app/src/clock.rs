//! The current time. Everything that needs it asks here.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn now() -> SystemTime {
    SystemTime::now()
}

/// Whole seconds since 1970.
pub fn unix(time: SystemTime) -> u64 {
    since_1970(time).as_secs()
}

/// The way times are stored in the database: UTC, always with six decimals.
pub fn timestamp(time: SystemTime) -> String {
    let time = since_1970(time);
    let (days, seconds) = (time.as_secs() / 86_400, time.as_secs() % 86_400);
    let (year, month, day) = date(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}.{:06}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        time.subsec_micros()
    )
}

fn since_1970(time: SystemTime) -> Duration {
    time.duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// Year, month and day, from the number of days since 1970. Counts from March 1st of the year 0, so that
/// a leap day is the last day of its year. A cycle of 400 years has 146,097 days.
fn date(days: u64) -> (u64, u64, u64) {
    let days = days + 719_468;
    let (cycle, day_of_cycle) = (days / 146_097, days % 146_097);
    let year_of_cycle = (day_of_cycle - day_of_cycle / 1_460 + day_of_cycle / 36_524
        - day_of_cycle / 146_096)
        / 365;
    let day_of_year =
        day_of_cycle - (365 * year_of_cycle + year_of_cycle / 4 - year_of_cycle / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = 400 * cycle + year_of_cycle + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_match_sqlite() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        // Every 25 hours and a bit for 150 years, which includes the year 2000 and 2100.
        for n in 0..52_000u64 {
            let seconds = n * 90_061;
            let expected: String = db
                .query_row(
                    "SELECT strftime('%Y-%m-%d %H:%M:%S.000007', ?, 'unixepoch')",
                    [seconds as i64],
                    |row| row.get(0),
                )
                .unwrap();
            let time = UNIX_EPOCH + Duration::from_secs(seconds) + Duration::from_micros(7);
            assert_eq!(timestamp(time), expected);
        }
    }
}
