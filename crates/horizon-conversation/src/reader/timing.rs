//! Shared duration and completion-timestamp parsers for conversation readers.
//!
//! Covers the exact elapsed-duration and clock-timestamp forms emitted by
//! Codex (`FinalMessageSeparator`, `fmt_elapsed_compact`, `format_duration`)
//! and sibling timing chrome rows across line-format and Claude Code readers.

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Return `true` when `s` is an exact agent duration token:
/// - `"<1s"`
/// - `"<digits>ms"`
/// - `"<digits>s"` or `"<digits>.<digits>s"`
/// - `"<digits>m"` or `"<digits>m <0..=59>s"`
/// - `"<digits>h"`, `"<digits>h <0..=59>m"`, or `"<digits>h <0..=59>m <0..=59>s"`
#[must_use]
pub(crate) fn is_duration_token(s: &str) -> bool {
    if s == "<1s" {
        return true;
    }
    let mut parts = s.split(' ');
    let Some(first) = parts.next() else {
        return false;
    };
    let second = parts.next();
    let third = parts.next();
    if parts.next().is_some() {
        return false;
    }
    match (second, third) {
        (None, None) => {
            parse_digits_unit(first, "ms")
                || parse_seconds_unit(first)
                || parse_digits_unit(first, "m")
                || parse_digits_unit(first, "h")
        }
        (Some(sec), None) => {
            (parse_digits_unit(first, "m") && parse_sub_60_unit(sec, "s"))
                || (parse_digits_unit(first, "h") && parse_sub_60_unit(sec, "m"))
        }
        (Some(min), Some(sec)) => {
            parse_digits_unit(first, "h") && parse_sub_60_unit(min, "m") && parse_sub_60_unit(sec, "s")
        }
        (None, Some(_)) => false,
    }
}

/// Return `true` when `s` is a Codex completion timestamp token:
/// - 12-hour clock (`3:38 AM`, `10:57 PM`)
/// - 24-hour clock (`00:47`, `22:55`)
/// - Date-prefixed restored timestamp (`Dec 10 at 3:38 AM`, `Dec 10, 2025 at 15:38`)
#[must_use]
pub(crate) fn is_codex_timestamp_token(s: &str) -> bool {
    if let Some((date_part, time_part)) = s.split_once(" at ") {
        is_codex_date_prefix(date_part) && is_clock_time_token(time_part)
    } else {
        is_clock_time_token(s)
    }
}

fn is_clock_time_token(s: &str) -> bool {
    let Some((hour_str, rest)) = s.split_once(':') else {
        return false;
    };
    if !(1..=2).contains(&hour_str.len()) || !hour_str.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Some(minute_str) = rest.get(..2) else {
        return false;
    };
    if !minute_str.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Ok(hour) = hour_str.parse::<u8>() else {
        return false;
    };
    let Ok(minute) = minute_str.parse::<u8>() else {
        return false;
    };
    if minute > 59 {
        return false;
    }
    let suffix = &rest[2..];
    if suffix.is_empty() {
        hour <= 23
    } else if suffix.eq_ignore_ascii_case(" am") || suffix.eq_ignore_ascii_case(" pm") {
        (1..=12).contains(&hour)
    } else {
        false
    }
}

fn is_codex_date_prefix(s: &str) -> bool {
    let Some((month, rest)) = s.split_once(' ') else {
        return false;
    };
    if !MONTHS.contains(&month) {
        return false;
    }
    if let Some((day_str, year_str)) = rest.split_once(", ") {
        is_day_of_month(day_str) && year_str.len() == 4 && year_str.bytes().all(|b| b.is_ascii_digit())
    } else {
        is_day_of_month(rest)
    }
}

fn is_day_of_month(s: &str) -> bool {
    (1..=2).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<u8>().is_ok_and(|day| (1..=31).contains(&day))
}

fn parse_digits_unit(s: &str, unit: &str) -> bool {
    let Some(num) = s.strip_suffix(unit) else {
        return false;
    };
    !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit())
}

fn parse_seconds_unit(s: &str) -> bool {
    let Some(num) = s.strip_suffix('s') else {
        return false;
    };
    if let Some((whole, frac)) = num.split_once('.') {
        !whole.is_empty()
            && !frac.is_empty()
            && whole.bytes().all(|b| b.is_ascii_digit())
            && frac.bytes().all(|b| b.is_ascii_digit())
    } else {
        !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit())
    }
}

fn parse_sub_60_unit(s: &str, unit: &str) -> bool {
    let Some(num) = s.strip_suffix(unit) else {
        return false;
    };
    (1..=2).contains(&num.len())
        && num.bytes().all(|b| b.is_ascii_digit())
        && num.parse::<u8>().is_ok_and(|value| value < 60)
}

#[cfg(test)]
mod tests {
    use super::{is_codex_timestamp_token, is_duration_token};

    #[test]
    fn duration_token_accepts_all_real_forms() {
        for valid in [
            "<1s",
            "0s",
            "1s",
            "47s",
            "59s",
            "5.3s",
            "1.50s",
            "250ms",
            "2m",
            "1m 0s",
            "1m 00s",
            "1m 9s",
            "1m 05s",
            "2m 24s",
            "59m 59s",
            "1h",
            "1h 0m",
            "1h 0m 0s",
            "1h 00m 00s",
            "1h 2m 3s",
            "1h 02m 03s",
            "12h 59m 59s",
        ] {
            assert!(is_duration_token(valid), "expected valid duration token: {valid:?}");
        }
    }

    #[test]
    fn duration_token_rejects_prose_and_malformed_strings() {
        for invalid in [
            "",
            " ",
            "<1s on this",
            "<2s",
            "<0s",
            "<1m",
            "1foo",
            "2 apples",
            "5s extra",
            "1.2.3s",
            "1.s",
            ".5s",
            "1s 2s",
            "1m 60s",
            "1h 60m 0s",
            "1h 0m 60s",
            "1m 2h",
            "1h 2s",
            " 1s",
            "1s ",
            "1m  2s",
            "ms",
            "s",
            "m",
            "h",
        ] {
            assert!(
                !is_duration_token(invalid),
                "expected invalid duration token: {invalid:?}"
            );
        }
    }

    #[test]
    fn codex_timestamp_token_accepts_12h_24h_and_dated_forms_and_rejects_invalid() {
        for valid in [
            "3:38 AM",
            "10:57 PM",
            "12:00 am",
            "00:47",
            "01:02",
            "22:55",
            "23:59",
            "Dec 10 at 3:38 AM",
            "Dec 10 at 15:38",
            "Dec 10, 2025 at 3:38 AM",
            "Jan 1, 2026 at 00:05",
        ] {
            assert!(is_codex_timestamp_token(valid), "expected valid timestamp: {valid:?}");
        }

        for invalid in [
            "",
            "0:38 AM",
            "13:00 PM",
            "24:00",
            "12:60",
            "3:38 AM extra",
            "Foo 10 at 3:38 AM",
            "Dec 32 at 3:38 AM",
            "Dec 10, 25 at 3:38 AM",
            "on this",
        ] {
            assert!(
                !is_codex_timestamp_token(invalid),
                "expected invalid timestamp: {invalid:?}"
            );
        }
    }
}
