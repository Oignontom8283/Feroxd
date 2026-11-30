//! Minimal UTC calendar arithmetic, so the journal needs no date crate.
//!
//! Dates use the proleptic Gregorian calendar. The conversions follow Howard Hinnant's
//! public-domain `days_from_civil` / `civil_from_days` algorithms.

/// Seconds since 1970, right after 2038 too.
///
/// On 32-bit Linux the standard library of Rust (musl targets) still reads the clock with a 32-bit `time_t`, which
/// overflows in January 2038; there the clock is read with `clock_gettime64` (through rustix) instead.
#[must_use]
pub fn now() -> i64 {
    #[cfg(all(target_os = "linux", target_pointer_width = "32"))]
    {
        rustix::time::clock_gettime(rustix::time::ClockId::Realtime).tv_sec
    }
    #[cfg(not(all(target_os = "linux", target_pointer_width = "32")))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
    }
}

/// A UTC date and time with one-second precision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct UtcTime {
    /// Calendar year (e.g. 2026).
    pub year: i64,
    /// Month, 1 to 12.
    pub month: u8,
    /// Day of the month, 1 to 31.
    pub day: u8,
    /// Hour, 0 to 23.
    pub hour: u8,
    /// Minute, 0 to 59.
    pub minute: u8,
    /// Second, 0 to 59.
    pub second: u8,
}

impl UtcTime {
    /// Converts seconds since 1970-01-01T00:00:00Z.
    #[must_use]
    pub fn from_unix(secs: u64) -> Self {
        let days = i64::try_from(secs / 86_400).unwrap_or(i64::MAX);
        let rem = secs % 86_400;
        let (year, month, day) = civil_from_days(days);
        Self {
            year,
            month,
            day,
            hour: u8::try_from(rem / 3600).unwrap_or(0),
            minute: u8::try_from(rem % 3600 / 60).unwrap_or(0),
            second: u8::try_from(rem % 60).unwrap_or(0),
        }
    }

    /// `YYYY-MM-DDTHH:MM:SSZ`.
    #[must_use]
    pub fn to_rfc3339(&self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// `YYYY-MM-DD`.
    #[must_use]
    pub fn date_string(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// Days since 1970-01-01 of this date.
    #[must_use]
    pub fn day_number(&self) -> i64 {
        days_from_civil(self.year, self.month, self.day)
    }
}

/// Days since 1970-01-01 for a civil date.
#[must_use]
pub fn days_from_civil(year: i64, month: u8, day: u8) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (i64::from(month) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Civil date (year, month, day) for a number of days since 1970-01-01.
#[must_use]
pub fn civil_from_days(days: i64) -> (i64, u8, u8) {
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if m <= 2 { y + 1 } else { y },
        u8::try_from(m).unwrap_or(1),
        u8::try_from(d).unwrap_or(1),
    )
}

fn days_in_month(year: i64, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

/// Parses `YYYY-MM-DD` into days since 1970-01-01. Returns `None` for anything that is not a real date.
#[must_use]
pub fn parse_date(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i64 = text.get(0..4)?.parse().ok()?;
    let month: u8 = text.get(5..7)?.parse().ok()?;
    let day: u8 = text.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn epoch_is_1970() {
        assert_eq!(UtcTime::from_unix(0).to_rfc3339(), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn well_known_timestamps() {
        assert_eq!(
            UtcTime::from_unix(1_000_000_000).to_rfc3339(),
            "2001-09-09T01:46:40Z"
        );
        // 2000 is a leap year (divisible by 400): 29 February exists.
        assert_eq!(UtcTime::from_unix(951_782_400).date_string(), "2000-02-29");
        assert_eq!(
            UtcTime::from_unix(1_709_164_800).date_string(),
            "2024-02-29"
        );
        assert_eq!(
            UtcTime::from_unix(1_767_225_599).to_rfc3339(),
            "2025-12-31T23:59:59Z"
        );
    }

    #[test]
    fn days_round_trip() {
        for days in [-800_000_i64, -1, 0, 1, 59, 60, 365, 10_957, 20_000, 50_000] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
        }
    }

    #[test]
    fn parse_date_accepts_only_real_dates() {
        assert_eq!(parse_date("1970-01-01"), Some(0));
        assert_eq!(parse_date("2024-02-29"), Some(19_782));
        assert_eq!(parse_date("2023-02-29"), None);
        assert_eq!(parse_date("2026-13-01"), None);
        assert_eq!(parse_date("2026-00-10"), None);
        assert_eq!(parse_date("2026-04-31"), None);
        assert_eq!(parse_date("26-04-01"), None);
        assert_eq!(parse_date("2026/04/01"), None);
        assert_eq!(parse_date("2026-4-1"), None);
        assert_eq!(parse_date(""), None);
    }

    #[test]
    fn day_number_matches_unix_days() {
        let t = UtcTime::from_unix(1_000_000_000);
        assert_eq!(t.day_number(), 1_000_000_000 / 86_400);
    }
}
