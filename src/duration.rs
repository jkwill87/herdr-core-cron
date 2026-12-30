//! Minute durations: `90`, `30m`, `4h30m`, `2d`, and `never` (-1) where allowed.

/// The `never` value: no catch-up at all.
pub const NEVER: i64 = -1;

/// Minutes in `text`, or `None` if it is not a duration.
pub fn parse(text: &str, allow_never: bool) -> Option<i64> {
    let s: String = text.trim().to_lowercase().split_whitespace().collect();
    if allow_never && s == "never" {
        return Some(NEVER);
    }
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        return (n >= 0 || (allow_never && n == NEVER)).then_some(n);
    }
    let mut total = 0i64;
    let mut num = String::new();
    let mut last_unit = 0u8;
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let (rank, mult) = match c {
            'd' => (1, 1440),
            'h' => (2, 60),
            'm' => (3, 1),
            _ => return None,
        };
        if num.is_empty() || rank <= last_unit {
            return None;
        }
        total = total.checked_add(num.parse::<i64>().ok()?.checked_mul(mult)?)?;
        num.clear();
        last_unit = rank;
    }
    num.is_empty().then_some(total)
}

/// The shortest form [`parse`] reads back, like `4h30m`.
pub fn format(min: i64) -> String {
    if min == NEVER {
        return "never".into();
    }
    if min <= 0 {
        return "0".into();
    }
    let (d, h, m) = (min / 1440, (min % 1440) / 60, min % 60);
    let mut out = String::new();
    if d > 0 {
        out += &format!("{d}d");
    }
    if h > 0 {
        out += &format!("{h}h");
    }
    if m > 0 {
        out += &format!("{m}m");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_existing_grammar() {
        assert_eq!(parse("90", false), Some(90));
        assert_eq!(parse("30m", false), Some(30));
        assert_eq!(parse("4h30m", false), Some(270));
        assert_eq!(parse("2d", false), Some(2880));
        assert_eq!(parse("1d 2h", false), Some(1560));
        assert_eq!(parse("never", true), Some(NEVER));
        assert_eq!(parse("-1", true), Some(NEVER));
        assert_eq!(parse("never", false), None);
        assert_eq!(parse("-5", true), None);
        assert_eq!(parse("30m4h", false), None);
        assert_eq!(parse("h", false), None);
        assert_eq!(parse("", false), None);
    }

    #[test]
    fn formats_round_trip() {
        for m in [1, 59, 60, 61, 270, 1440, 2880, 3000] {
            assert_eq!(parse(&format(m), false), Some(m));
        }
        assert_eq!(format(NEVER), "never");
        assert_eq!(format(0), "0");
    }
}
