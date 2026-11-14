//! Clock abstraction and day arithmetic.

use chrono::{Local, NaiveDate, Offset, TimeZone, Utc};
use std::sync::atomic::{AtomicI64, Ordering};

/// Unix timestamp in seconds.
pub type Ts = i64;

pub trait Clock: Send {
    fn now(&self) -> Ts;
    /// Offset of local time from UTC, in seconds, at `ts`.
    fn utc_offset(&self, ts: Ts) -> i32;
}

/// The real clock, using the OS local time zone.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Ts {
        Utc::now().timestamp()
    }
    fn utc_offset(&self, ts: Ts) -> i32 {
        match Local.timestamp_opt(ts, 0) {
            chrono::LocalResult::Single(dt) => dt.offset().fix().local_minus_utc(),
            chrono::LocalResult::Ambiguous(dt, _) => dt.offset().fix().local_minus_utc(),
            chrono::LocalResult::None => 0,
        }
    }
}

/// A manually driven clock for tests (UTC).
#[derive(Default)]
pub struct FixedClock(AtomicI64);

impl FixedClock {
    pub fn new(ts: Ts) -> Self {
        FixedClock(AtomicI64::new(ts))
    }
    pub fn set(&self, ts: Ts) {
        self.0.store(ts, Ordering::SeqCst)
    }
    pub fn advance(&self, secs: i64) {
        self.0.fetch_add(secs, Ordering::SeqCst);
    }
}

impl Clock for FixedClock {
    fn now(&self) -> Ts {
        self.0.load(Ordering::SeqCst)
    }
    fn utc_offset(&self, _ts: Ts) -> i32 {
        0
    }
}

impl<C: Clock + Sync> Clock for std::sync::Arc<C> {
    fn now(&self) -> Ts {
        (**self).now()
    }
    fn utc_offset(&self, ts: Ts) -> i32 {
        (**self).utc_offset(ts)
    }
}

/// A "day" in the app starts at `day_start_hour` local time, so late-night work counts
/// for the day it belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Day {
    pub date: NaiveDate,
    pub start: Ts,
}

impl Day {
    pub fn of(clock: &dyn Clock, ts: Ts, day_start_hour: u32) -> Day {
        let shift = i64::from(day_start_hour) * 3600;
        let offset = i64::from(clock.utc_offset(ts));
        let local = ts + offset - shift;
        let date = chrono::DateTime::from_timestamp(local, 0)
            .map(|d| d.date_naive())
            .unwrap_or_default();
        let midnight_local = date.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
        let start = midnight_local + shift - offset;
        Day { date, start }
    }

    pub fn key(&self) -> String {
        self.date.format("%Y-%m-%d").to_string()
    }
}

/// Formats seconds as `mm:ss` or `h:mm:ss` (sign is dropped).
pub fn fmt_clock(secs: i64) -> String {
    let s = secs.abs();
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m:02}:{sec:02}")
    }
}

/// Parses durations like `90m`, `1h`, `1h30m`, `45` (minutes), `30s`.
pub fn parse_duration(s: &str) -> Option<i64> {
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if let Ok(m) = s.parse::<i64>() {
        return Some(m * 60);
    }
    let mut total = 0i64;
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else {
            let n: i64 = num.parse().ok()?;
            num.clear();
            total += match c {
                'h' => n * 3600,
                'm' => n * 60,
                's' => n,
                _ => return None,
            };
        }
    }
    if !num.is_empty() {
        return None;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_respects_start_hour() {
        let c = FixedClock::new(0);
        // 2026-11-13 02:00 UTC belongs to 2026-11-12 with a 4h day start.
        let ts = NaiveDate::from_ymd_opt(2026, 11, 13)
            .unwrap()
            .and_hms_opt(2, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp();
        let d = Day::of(&c, ts, 4);
        assert_eq!(d.key(), "2026-11-12");
        let d2 = Day::of(&c, ts + 3 * 3600, 4);
        assert_eq!(d2.key(), "2026-11-13");
        assert_eq!(d2.start, ts + 2 * 3600);
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90m"), Some(5400));
        assert_eq!(parse_duration("1h30m"), Some(5400));
        assert_eq!(parse_duration("45"), Some(2700));
        assert_eq!(parse_duration("x"), None);
        assert_eq!(fmt_clock(3725), "1:02:05");
        assert_eq!(fmt_clock(-65), "01:05");
    }
}
