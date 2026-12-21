//! Date and timestamp parsing for type checks and freshness rules.
//!
//! Accepted forms: YYYY-MM-DD and YYYY-MM-DD with a time part separated by
//! a space or T, optional seconds with a decimal fraction, optional trailing Z.
//! Fractions are validated before truncation to whole seconds. Values convert to
//! seconds since the Unix epoch with the civil calendar algorithm, so age
//! arithmetic needs no timezone database. Inputs are read as UTC.

/// Days since 1970-01-01 for a civil date. Howard Hinnant algorithm.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = ((month + 9) % 12) as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn parse_fixed(text: &str, width: usize) -> Option<i64> {
    if text.len() != width || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Parse a date into epoch seconds at midnight UTC.
pub fn parse_date(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let year = parse_fixed(parts[0], 4)?;
    let month = parse_fixed(parts[1], 2)? as u32;
    let day = parse_fixed(parts[2], 2)? as u32;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86400)
}

/// Parse a date or timestamp into epoch seconds UTC.
pub fn parse_timestamp(text: &str) -> Option<i64> {
    let text = text.trim();
    let trimmed = text.strip_suffix('Z').unwrap_or(text);
    let (date_part, time_part) = match trimmed.split_once(['T', ' ']) {
        Some((d, t)) => (d, Some(t)),
        None => (trimmed, None),
    };
    let base = parse_date(date_part)?;
    let Some(time) = time_part else {
        return Some(base);
    };
    let parts: Vec<&str> = time.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let hour = parse_fixed(parts[0], 2)?;
    let minute = parse_fixed(parts[1], 2)?;
    let second = if parts.len() == 3 {
        // Validate the whole suffix before dropping subsecond precision.
        // Otherwise an unsupported offset after the fraction looks like UTC.
        let whole = match parts[2].split_once('.') {
            Some((whole, fraction)) => {
                if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                whole
            }
            None => parts[2],
        };
        parse_fixed(whole, 2)?
    } else {
        0
    };
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some(base + hour * 3600 + minute * 60 + second)
}

pub fn is_date(text: &str) -> bool {
    parse_date(text.trim()).is_some()
}

pub fn is_timestamp(text: &str) -> bool {
    parse_timestamp(text).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_anchors() {
        assert_eq!(parse_date("1970-01-01"), Some(0));
        assert_eq!(parse_date("1970-01-02"), Some(86400));
        assert_eq!(parse_timestamp("1970-01-01T01:00:00Z"), Some(3600));
        assert_eq!(parse_timestamp("2026-12-19 12:00"), parse_timestamp("2026-12-19T12:00:00"));
    }

    #[test]
    fn validates_fractions_before_truncating_to_seconds() {
        for suffix in [".1", ".000Z", ".123456789Z", ".9Z "] {
            let input = format!("1970-01-01T01:00:02{suffix}");
            assert_eq!(parse_timestamp(&input), Some(3602), "{input}");
        }
        for suffix in [
            ".", ".Z", ".x", ".1.2", ".5junk", ".9+0530", ".05-0400", ".9+05:30",
            ".05-04:00", "ZZ", ".1ZZ",
        ] {
            let input = format!("1970-01-01T01:00:02{suffix}");
            assert_eq!(parse_timestamp(&input), None, "{input}");
        }
    }

    #[test]
    fn rejects_bad_dates() {
        assert_eq!(parse_date("2026-02-30"), None);
        assert_eq!(parse_date("2026-13-01"), None);
        assert_eq!(parse_date("19-12-2026"), None);
        assert!(is_date("2024-02-29"));
        assert!(!is_date("2026-02-29"));
    }
}
