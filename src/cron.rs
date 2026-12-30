//! Five-field cron (minute hour day-of-month month day-of-week) in local time, matching the
//! mod's `cron.js`. Fields are bitmasks, and `next` skips whole months, days and hours.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;

// Feb 29 with a fixed weekday can be years away.
const SEARCH_DAYS: i32 = 366 * 8;

/// A parsed schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    min: u64,
    hour: u32,
    dom: u32,
    mon: u16,
    dow: u8,
    dom_any: bool,
    dow_any: bool,
}

fn macro_for(expr: &str) -> Option<&'static str> {
    Some(match expr {
        "@hourly" => "0 * * * *",
        "@daily" | "@midnight" => "0 0 * * *",
        "@weekly" => "0 0 * * 0",
        "@monthly" => "0 0 1 * *",
        "@yearly" | "@annually" => "0 0 1 1 *",
        _ => return None,
    })
}

fn field(text: &str, lo: u32, hi: u32) -> Result<u64, String> {
    let mut mask = 0u64;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, Some(s)),
            None => (part, None),
        };
        let step: u32 = match step {
            Some(s) => s
                .parse()
                .map_err(|_| format!("bad cron field \"{part}\""))?,
            None => 1,
        };
        let (a, b) = if range == "*" {
            (lo, hi)
        } else {
            let num = |s: &str| {
                s.parse::<u32>()
                    .map_err(|_| format!("bad cron field \"{part}\""))
            };
            match range.split_once('-') {
                Some((a, b)) => (num(a)?, num(b)?),
                None => {
                    let a = num(range)?;
                    (
                        a,
                        if step > 1 || part.contains('/') {
                            hi
                        } else {
                            a
                        },
                    )
                }
            }
        };
        if a < lo || b > hi || a > b || step < 1 {
            return Err(format!("cron field \"{part}\" is out of range"));
        }
        let mut v = a;
        while v <= b {
            mask |= 1 << v;
            v += step;
        }
    }
    Ok(mask)
}

/// Parses five fields or a macro such as `@daily`.
pub fn parse(expr: &str) -> Result<Cron, String> {
    let expr = expr.trim();
    let text = macro_for(expr).unwrap_or(expr);
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() != 5 {
        return Err(format!("cron needs 5 fields, got {}", parts.len()));
    }
    let mut dow = field(parts[4], 0, 7)? as u8;
    if dow & (1 << 7) != 0 {
        dow = (dow | 1) & 0x7f;
    }
    Ok(Cron {
        min: field(parts[0], 0, 59)?,
        hour: field(parts[1], 0, 23)? as u32,
        dom: field(parts[2], 1, 31)? as u32,
        mon: field(parts[3], 1, 12)? as u16,
        dow,
        dom_any: parts[2] == "*",
        dow_any: parts[4] == "*",
    })
}

/// The lowest set bit at or above `from`.
fn next_bit(mask: u64, from: u32) -> Option<u32> {
    if from >= 64 {
        return None;
    }
    let rest = mask >> from;
    (rest != 0).then(|| from + rest.trailing_zeros())
}

impl Cron {
    fn day_ok(&self, d: Date) -> bool {
        let dom = self.dom & (1 << d.day()) != 0;
        let dow = self.dow & (1 << d.weekday().to_sunday_zero_offset()) != 0;
        // Standard cron: when both day fields are restricted, either one matching is enough.
        if self.dom_any || self.dow_any {
            dom && dow
        } else {
            dom || dow
        }
    }

    /// The first matching civil minute strictly after `dt`.
    pub fn next_after(&self, dt: DateTime) -> Option<DateTime> {
        let start = dt.date();
        let mut date = start;
        let (mut h, mut m) = (dt.hour() as u32, dt.minute() as u32 + 1);
        loop {
            if (date - start).get_days() > SEARCH_DAYS {
                return None;
            }
            if m > 59 {
                (h, m) = (h + 1, 0);
            }
            if h > 23 {
                (date, h, m) = (date.tomorrow().ok()?, 0, 0);
            }
            if self.mon & (1 << date.month()) == 0 {
                (date, h, m) = (date.last_of_month().tomorrow().ok()?, 0, 0);
                continue;
            }
            if !self.day_ok(date) {
                (date, h, m) = (date.tomorrow().ok()?, 0, 0);
                continue;
            }
            match next_bit(self.hour as u64, h) {
                None => {
                    (date, h, m) = (date.tomorrow().ok()?, 0, 0);
                    continue;
                }
                Some(nh) if nh != h => (h, m) = (nh, 0),
                Some(_) => {}
            }
            match next_bit(self.min, m) {
                Some(nm) => return Some(date.at(h as i8, nm as i8, 0, 0)),
                None => (h, m) = (h + 1, 0),
            }
        }
    }

    /// The first matching instant strictly after `from_ms`.
    pub fn next(&self, from_ms: i64, tz: &TimeZone) -> Option<i64> {
        let mut dt = tz.to_datetime(Timestamp::from_millisecond(from_ms).ok()?);
        // A repeated hour (DST fall-back) can map a civil minute to an earlier instant.
        for _ in 0..180 {
            let n = self.next_after(dt)?;
            let t = tz.to_timestamp(n).ok()?.as_millisecond();
            if t > from_ms {
                return Some(t);
            }
            dt = n;
        }
        None
    }

    /// The latest matching instant in `(a, b]`.
    pub fn latest_between(&self, a: i64, b: i64, tz: &TimeZone) -> Option<i64> {
        let mut last = None;
        let mut t = a;
        while let Some(n) = self.next(t, tz) {
            if n > b {
                break;
            }
            last = Some(n);
            t = n;
        }
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn utc() -> TimeZone {
        TimeZone::UTC
    }

    fn ms(y: i16, mo: i8, d: i8, h: i8, mi: i8) -> i64 {
        utc()
            .to_timestamp(date(y, mo, d).at(h, mi, 0, 0))
            .unwrap()
            .as_millisecond()
    }

    fn next(expr: &str, from: i64) -> Option<i64> {
        parse(expr).unwrap().next(from, &utc())
    }

    #[test]
    fn rejects_bad_expressions() {
        assert!(parse("* * * *").unwrap_err().contains("5 fields"));
        assert!(parse("60 * * * *").unwrap_err().contains("out of range"));
        assert!(parse("x * * * *").unwrap_err().contains("bad cron field"));
        assert!(parse("5-1 * * * *").is_err());
        assert!(parse("*/0 * * * *").is_err());
    }

    #[test]
    fn weekday_mornings() {
        // 2026-12-29 is a Tuesday.
        let from = ms(2026, 12, 29, 9, 0);
        assert_eq!(next("15 8 * * 1-5", from), Some(ms(2026, 12, 30, 8, 15)));
        assert_eq!(
            next("15 8 * * 1-5", ms(2027, 1, 1, 9, 0)),
            Some(ms(2027, 1, 4, 8, 15))
        );
    }

    #[test]
    fn strictly_after_and_minute_steps() {
        let from = ms(2026, 1, 1, 0, 0);
        assert_eq!(next("* * * * *", from), Some(ms(2026, 1, 1, 0, 1)));
        assert_eq!(next("*/15 * * * *", from), Some(ms(2026, 1, 1, 0, 15)));
        assert_eq!(next("5/20 * * * *", from), Some(ms(2026, 1, 1, 0, 5)));
        assert_eq!(next("0 0 * * *", from), Some(ms(2026, 1, 2, 0, 0)));
    }

    #[test]
    fn macros_and_sunday_seven() {
        let from = ms(2026, 12, 29, 12, 0);
        assert_eq!(next("@daily", from), Some(ms(2026, 12, 30, 0, 0)));
        assert_eq!(next("@monthly", from), Some(ms(2027, 1, 1, 0, 0)));
        assert_eq!(next("@weekly", from), Some(ms(2027, 1, 3, 0, 0)));
        assert_eq!(next("0 0 * * 7", from), Some(ms(2027, 1, 3, 0, 0)));
    }

    #[test]
    fn either_day_field_matches_when_both_are_restricted() {
        // The 1st of the month, or any Friday.
        let from = ms(2026, 12, 29, 12, 0);
        assert_eq!(next("0 9 1 * 5", from), Some(ms(2027, 1, 1, 9, 0)));
        assert_eq!(next("0 9 15 * 5", from), Some(ms(2027, 1, 1, 9, 0)));
        // Only the day of month restricted: weekday is ignored.
        assert_eq!(next("0 9 15 * *", from), Some(ms(2027, 1, 15, 9, 0)));
    }

    #[test]
    fn long_searches() {
        let from = ms(2026, 3, 1, 0, 0);
        assert_eq!(next("0 0 29 2 *", from), Some(ms(2028, 2, 29, 0, 0)));
        assert_eq!(next("0 0 31 4 *", from), None);
    }

    #[test]
    fn latest_between_picks_the_last_occurrence() {
        let c = parse("0 * * * *").unwrap();
        let (a, b) = (ms(2026, 1, 1, 0, 30), ms(2026, 1, 1, 3, 10));
        assert_eq!(c.latest_between(a, b, &utc()), Some(ms(2026, 1, 1, 3, 0)));
        assert_eq!(c.latest_between(a, ms(2026, 1, 1, 0, 59), &utc()), None);
    }

    #[test]
    fn dst_gaps_and_repeats() {
        let tz = TimeZone::get("America/Toronto").unwrap();
        let at = |y, mo, d, h, mi| {
            tz.to_timestamp(date(y, mo, d).at(h, mi, 0, 0))
                .unwrap()
                .as_millisecond()
        };
        // 02:30 does not exist on 2026-03-08; it fires at the shifted instant.
        let c = parse("30 2 * * *").unwrap();
        let n = c.next(at(2026, 3, 8, 0, 0), &tz).unwrap();
        assert!(n > at(2026, 3, 8, 0, 0) && n < at(2026, 3, 8, 4, 0));
        // Every minute keeps moving forward through the repeated hour on 2026-11-01.
        let c = parse("* * * * *").unwrap();
        let mut t = at(2026, 11, 1, 0, 58);
        for _ in 0..200 {
            let n = c.next(t, &tz).unwrap();
            assert!(n > t);
            t = n;
        }
    }
}
