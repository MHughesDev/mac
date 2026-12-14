//! RFC 3339 timestamps in UTC: what `logs` and the snapshot methods send and what `since` takes.

use std::time::{SystemTime, UNIX_EPOCH};

/// Microseconds since the Unix epoch.
pub fn now_micros() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day count since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `2026-12-14T10:02:03.123456Z`: UTC, a `Z`, microseconds.
pub fn rfc3339(micros: i64) -> String {
    let secs = micros.div_euclid(1_000_000);
    let us = micros.rem_euclid(1_000_000);
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{us:06}Z",
        t / 3600,
        t % 3600 / 60,
        t % 60
    )
}

/// Parses an RFC 3339 timestamp (`T` between date and time, a fraction of 1 to 9 digits optional, `Z` or a
/// `+hh:mm` / `-hh:mm` offset) into microseconds since the epoch.
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let digits = |from: usize, n: usize| -> Option<i64> {
        let part = b.get(from..from + n)?;
        part.iter()
            .all(u8::is_ascii_digit)
            .then(|| part.iter().fold(0i64, |a, d| a * 10 + i64::from(d - b'0')))
    };
    let at = |i: usize, c: u8| b.get(i) == Some(&c);
    if !(at(4, b'-')
        && at(7, b'-')
        && (at(10, b'T') || at(10, b't'))
        && at(13, b':')
        && at(16, b':'))
    {
        return None;
    }
    let (y, mo, d) = (digits(0, 4)?, digits(5, 2)?, digits(8, 2)?);
    let (h, mi, sec) = (digits(11, 2)?, digits(14, 2)?, digits(17, 2)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut i = 19;
    let mut frac_us = 0i64;
    if at(i, b'.') {
        let start = i + 1;
        let mut end = start;
        while b.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if end == start || end - start > 9 {
            return None;
        }
        let mut micros_digits = s[start..end].to_string();
        micros_digits.truncate(6);
        while micros_digits.len() < 6 {
            micros_digits.push('0');
        }
        frac_us = micros_digits.parse().ok()?;
        i = end;
    }
    let offset_secs = match b.get(i)? {
        b'Z' | b'z' if i + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if i + 6 == b.len() && at(i + 3, b':') => {
            let (oh, om) = (digits(i + 1, 2)?, digits(i + 4, 2)?);
            if oh > 23 || om > 59 {
                return None;
            }
            let v = oh * 3600 + om * 60;
            if *sign == b'+' {
                v
            } else {
                -v
            }
        }
        _ => return None,
    };
    let days = days_from_civil(y, mo, d);
    let secs = days * 86_400 + h * 3600 + mi * 60 + sec - offset_secs;
    Some(secs * 1_000_000 + frac_us)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_round_trip() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00.000000Z");
        let t = 1_797_242_523_123_456; // 2026-12-14T10:02:03.123456Z
        assert_eq!(rfc3339(t), "2026-12-14T10:02:03.123456Z");
        assert_eq!(parse_rfc3339("2026-12-14T10:02:03.123456Z"), Some(t));
        assert_eq!(parse_rfc3339("2026-12-14T11:02:03.123456+01:00"), Some(t));
        assert_eq!(parse_rfc3339("2026-12-14T10:02:03Z"), Some(t - 123_456));
        assert_eq!(
            parse_rfc3339("2999-01-01T00:00:00Z"),
            Some(32_472_144_000_000_000)
        );
        // Leap days and the century rules.
        assert_eq!(
            rfc3339(parse_rfc3339("2000-02-29T00:00:00Z").unwrap()),
            "2000-02-29T00:00:00.000000Z"
        );
        assert_eq!(
            rfc3339(parse_rfc3339("2100-03-01T12:00:00Z").unwrap()),
            "2100-03-01T12:00:00.000000Z"
        );
    }

    #[test]
    fn refuses_what_is_not_rfc_3339() {
        for bad in [
            "yesterday",
            "",
            "2026-12-14",
            "2026-12-14 09:02:03Z",
            "2026-12-14T09:02:03",
            "2026-12-14T09:02:03.Z",
            "2026-13-14T09:02:03Z",
            "2026-12-14T25:02:03Z",
            "2026-12-14T09:02:03+0100",
            "2026-12-14T09:02:03Zjunk",
        ] {
            assert_eq!(parse_rfc3339(bad), None, "{bad:?}");
        }
    }
}
