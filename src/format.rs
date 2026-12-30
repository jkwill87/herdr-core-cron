//! Human wording for times and list rows.

use jiff::Timestamp;
use jiff::tz::TimeZone;

const WEEKDAYS: [&str; 7] = [
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// "just now", "5m ago", "3h ago", "19d ago".
pub fn ago(ms: i64, now: i64) -> String {
    let m = ((now - ms) as f64 / 60_000.0).round() as i64;
    if m < 1 {
        return "just now".into();
    }
    if m < 60 {
        return format!("{m}m ago");
    }
    let h = (m as f64 / 60.0).round() as i64;
    if h < 24 {
        format!("{h}h ago")
    } else {
        format!("{}d ago", (h as f64 / 24.0).round() as i64)
    }
}

/// "today at 0800h", "tomorrow at 0800h", "next wednesday at 1015h", "on jan 5 at 0700h".
pub fn when(ms: i64, now: i64, tz: &TimeZone) -> String {
    let (Ok(t), Ok(n)) = (
        Timestamp::from_millisecond(ms),
        Timestamp::from_millisecond(now),
    ) else {
        return "at an unknown time".into();
    };
    let (dt, today) = (tz.to_datetime(t), tz.to_datetime(n).date());
    let days = (dt.date() - today).get_days();
    let time = format!("at {:02}{:02}h", dt.hour(), dt.minute());
    match days {
        0 => format!("today {time}"),
        1 => format!("tomorrow {time}"),
        2..=6 => format!(
            "next {} {time}",
            WEEKDAYS[dt.weekday().to_sunday_zero_offset() as usize]
        ),
        _ => format!("on {} {} {time}", MONTHS[dt.month() as usize - 1], dt.day()),
    }
}

/// "08:15".
pub fn clock(ms: i64, tz: &TimeZone) -> String {
    match Timestamp::from_millisecond(ms) {
        Ok(t) => {
            let dt = tz.to_datetime(t);
            format!("{:02}:{:02}", dt.hour(), dt.minute())
        }
        Err(_) => "--:--".into(),
    }
}

/// "dec 30 08:15".
pub fn stamp(ms: i64, tz: &TimeZone) -> String {
    match Timestamp::from_millisecond(ms) {
        Ok(t) => {
            let dt = tz.to_datetime(t);
            format!(
                "{} {:>2} {:02}:{:02}",
                MONTHS[dt.month() as usize - 1],
                dt.day(),
                dt.hour(),
                dt.minute()
            )
        }
        Err(_) => "unknown".into(),
    }
}

/// A length of time: "45s", "12m", "1h5m".
pub fn span(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    if s < 60 {
        format!("{s}s")
    } else {
        crate::duration::format(s / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn ms(d: i8, h: i8, mi: i8) -> i64 {
        TimeZone::UTC
            .to_timestamp(date(2026, 12, d).at(h, mi, 0, 0))
            .unwrap()
            .as_millisecond()
    }

    #[test]
    fn relative_days() {
        let tz = TimeZone::UTC;
        // 2026-12-29 is a Tuesday.
        let now = ms(29, 23, 50);
        assert_eq!(when(ms(29, 23, 55), now, &tz), "today at 2355h");
        assert_eq!(when(ms(30, 0, 5), now, &tz), "tomorrow at 0005h");
        assert_eq!(when(ms(31, 10, 15), now, &tz), "next thursday at 1015h");
        let far = TimeZone::UTC
            .to_timestamp(date(2027, 1, 5).at(7, 0, 0, 0))
            .unwrap()
            .as_millisecond();
        assert_eq!(when(far, now, &tz), "on jan 5 at 0700h");
    }

    #[test]
    fn stamps_and_spans() {
        assert_eq!(stamp(ms(5, 8, 15), &TimeZone::UTC), "dec  5 08:15");
        assert_eq!(span(45_000), "45s");
        assert_eq!(span(12 * 60_000 + 30_000), "12m");
        assert_eq!(span(65 * 60_000), "1h5m");
        assert_eq!(span(-5), "0s");
    }

    #[test]
    fn ago_rounds() {
        let now = ms(29, 12, 0);
        assert_eq!(ago(now - 20_000, now), "just now");
        assert_eq!(ago(now - 5 * 60_000, now), "5m ago");
        assert_eq!(ago(now - 3 * 3_600_000, now), "3h ago");
        assert_eq!(ago(now - 19 * 86_400_000, now), "19d ago");
    }
}
