//! Just enough calendar math for billing periods (UTC, no time zone data).

use std::time::{SystemTime, UNIX_EPOCH};

/// A calendar date (proleptic Gregorian, UTC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl Date {
    pub fn today() -> Self {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self::from_days((secs / 86_400) as i64)
    }

    /// Days since 1970-01-01 to a date (Howard Hinnant's civil_from_days).
    pub fn from_days(days: i64) -> Self {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let year = (yoe + era * 400 + i64::from(month <= 2)) as i32;
        Self { year, month, day }
    }

    /// The first day of the billing period containing `self`, for a period
    /// that starts on `cycle_day` (1-28) of each month.
    pub fn billing_period_start(self, cycle_day: u8) -> Self {
        let cycle_day = u32::from(cycle_day.clamp(1, 28));
        if self.day >= cycle_day {
            Self {
                day: cycle_day,
                ..self
            }
        } else if self.month == 1 {
            Self {
                year: self.year - 1,
                month: 12,
                day: cycle_day,
            }
        } else {
            Self {
                month: self.month - 1,
                day: cycle_day,
                ..self
            }
        }
    }
}

impl std::fmt::Display for Date {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// In the Worker.
#[cfg(target_arch = "wasm32")]
pub fn unix_now() -> u64 {
    (js_sys::Date::now() / 1000.0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(year: i32, month: u32, day: u32) -> Date {
        Date { year, month, day }
    }

    #[test]
    fn days_to_date() {
        assert_eq!(Date::from_days(0), d(1970, 1, 1));
        assert_eq!(Date::from_days(11_016), d(2000, 2, 29));
        assert_eq!(Date::from_days(20_808), d(2026, 12, 21));
        assert_eq!(d(2026, 12, 21).to_string(), "2026-12-21");
    }

    #[test]
    fn billing_periods() {
        assert_eq!(d(2026, 12, 21).billing_period_start(1), d(2026, 12, 1));
        assert_eq!(d(2026, 12, 21).billing_period_start(21), d(2026, 12, 21));
        assert_eq!(d(2026, 12, 21).billing_period_start(22), d(2026, 11, 22));
        assert_eq!(d(2027, 1, 5).billing_period_start(15), d(2026, 12, 15));
        // Days past 28 are clamped, so every month has the start day.
        assert_eq!(d(2027, 3, 1).billing_period_start(31), d(2027, 2, 28));
        assert_eq!(d(2027, 3, 1).billing_period_start(0), d(2027, 3, 1));
    }
}
