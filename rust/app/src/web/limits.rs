//! How often somebody may ask, or guess, within a period. Counted in memory, so a restart starts again.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// Counters that are kept before the old ones are thrown out.
const MANY: usize = 4096;

#[derive(Default)]
pub struct Limits(Mutex<HashMap<String, Count>>);

struct Count {
    /// When the period is over, in seconds since 1970.
    until: u64,
    used: u32,
}

pub struct Hit {
    pub allowed: bool,
    pub used: u32,
    pub remaining: u32,
    /// Seconds until the count starts again.
    pub reset: u64,
}

impl Limits {
    /// Counts one more for `key`, unless the limit is reached. Periods start at full multiples of their length,
    /// such as at the full hour, like in the Rails app.
    pub fn hit(&self, key: &str, limit: u32, period: u64, now: u64) -> Hit {
        let mut counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if counts.len() >= MANY {
            counts.retain(|_, count| count.until > now);
        }
        let until = (now / period + 1) * period;
        let count = counts
            .entry(key.to_owned())
            .or_insert(Count { until, used: 0 });
        if count.until != until {
            *count = Count { until, used: 0 };
        }
        let allowed = count.used < limit;
        if allowed {
            count.used += 1;
        }
        Hit {
            allowed,
            used: count.used,
            remaining: limit - count.used.min(limit),
            reset: until - now,
        }
    }

    /// Starts again for `key`.
    pub fn forget(&self, key: &str) {
        let mut counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        counts.remove(key);
    }

    /// What was counted, without counting.
    pub fn used(&self, key: &str, now: u64) -> u32 {
        let counts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let count = counts.get(key).filter(|count| count.until > now);
        count.map_or(0, |count| count.used)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_holds_until_the_period_is_over() {
        let limits = Limits::default();
        let hit = |now| limits.hit("a", 2, 60, now);
        assert_eq!((hit(61).remaining, hit(62).remaining), (1, 0));
        let third = hit(100);
        assert_eq!((third.allowed, third.used, third.reset), (false, 2, 20));
        assert!(limits.hit("b", 2, 60, 100).allowed);
        assert!(hit(120).allowed);
        assert_eq!((limits.used("a", 121), limits.used("a", 180)), (1, 0));
        limits.forget("a");
        assert_eq!(limits.used("a", 121), 0);
    }
}
