//! Instants and durations, in exact nanoseconds.
//!
//! An instant counts from the start of the clock of a contract. The harness
//! runs Go in a `testing/synctest` bubble, whose clock starts at midnight UTC
//! 2000-01-01, so that is the instant 0.

/// Go's zero `time.Time`, January 1 of year 1, from the start of the clock.
pub const ZERO_TIME: i128 = -63_082_281_600 * SECOND;

const SECOND: i128 = 1_000_000_000;

/// `a - b` as Go's `Time.Sub`, which saturates.
pub fn sub(a: i128, b: i128) -> i128 {
    (a - b).clamp(i64::MIN.into(), i64::MAX.into())
}

/// A duration as Go's `Duration.String` writes it.
pub fn show_duration(d: i128) -> String {
    if d == 0 {
        return "0s".into();
    }
    let sign = if d < 0 { "-" } else { "" };
    let d = d.abs();
    let fraction = |unit: i128, name: &str| {
        let (whole, rest) = (d / unit, d % unit);
        if rest == 0 {
            return format!("{sign}{whole}{name}");
        }
        let width = unit.to_string().len() - 1;
        let digits = format!("{rest:0width$}");
        format!("{sign}{whole}.{}{name}", digits.trim_end_matches('0'))
    };
    if d < 1_000 {
        return fraction(1, "ns");
    } else if d < 1_000_000 {
        return fraction(1_000, "us");
    } else if d < SECOND {
        return fraction(1_000_000, "ms");
    }
    let (minutes, rest) = (d / (60 * SECOND), d % (60 * SECOND));
    let mut out = String::from(sign);
    if minutes >= 60 {
        out.push_str(&format!("{}h", minutes / 60));
    }
    if minutes > 0 {
        out.push_str(&format!("{}m", minutes % 60));
    }
    let digits = format!("{:09}", rest % SECOND);
    let digits = digits.trim_end_matches('0');
    out.push_str(&(rest / SECOND).to_string());
    if !digits.is_empty() {
        out.push_str(&format!(".{digits}"));
    }
    out.push('s');
    out
}

/// Read a duration in Go's syntax (`1h30m`, `1.5s`, `-20ms`), exactly.
pub fn parse_duration(text: &str) -> Option<i128> {
    let (negative, mut rest) = match text.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, text),
    };
    if rest == "0" {
        return Some(0);
    }
    if rest.is_empty() {
        return None;
    }
    let mut total: i128 = 0;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
        let (number, tail) = rest.split_at(end);
        let end = tail
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(tail.len());
        let (unit, tail) = tail.split_at(end);
        rest = tail;
        let unit: i128 = match unit {
            "ns" => 1,
            "us" | "µs" => 1_000,
            "ms" => 1_000_000,
            "s" => SECOND,
            "m" => 60 * SECOND,
            "h" => 3600 * SECOND,
            _ => return None,
        };
        let (whole, part) = number.split_once('.').unwrap_or((number, ""));
        if whole.is_empty() || whole.len() > 19 || part.len() > 18 {
            return None;
        }
        total += whole.parse::<i128>().ok()? * unit;
        if !part.is_empty() {
            let scaled = part.parse::<i128>().ok()? * unit;
            let by = 10i128.pow(part.len() as u32);
            if scaled % by != 0 {
                return None;
            }
            total += scaled / by;
        }
    }
    let d = if negative { -total } else { total };
    i64::try_from(d).ok().map(i128::from)
}

/// An instant: `start+5m0s`, or `zero` for Go's zero time. Instants too far
/// from the start for a duration are written from the zero time.
pub fn show_time(t: i128) -> String {
    let (base, d) = if i64::try_from(t).is_ok() {
        ("start", t)
    } else {
        ("zero", t - ZERO_TIME)
    };
    match d {
        0 => base.into(),
        d if d > 0 => format!("{base}+{}", show_duration(d)),
        d => format!("{base}{}", show_duration(d)),
    }
}

/// Inverse of [`show_time`]. A duration alone counts from the start.
pub fn parse_time(text: &str) -> Option<i128> {
    let (base, rest) = match (text.strip_prefix("start"), text.strip_prefix("zero")) {
        (Some(r), _) => (0, r),
        (_, Some(r)) => (ZERO_TIME, r),
        _ => return parse_duration(text),
    };
    if rest.is_empty() {
        return Some(base);
    }
    let d = match rest.strip_prefix('+') {
        Some(r) if !r.starts_with('-') => parse_duration(r)?,
        None if rest.starts_with('-') => parse_duration(rest)?,
        _ => return None,
    };
    Some(base + d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn durations_round_trip(d in any::<i64>()) {
            let d = i128::from(d);
            prop_assert_eq!(parse_duration(&show_duration(d)), Some(d));
            prop_assert_eq!(parse_time(&show_time(d)), Some(d));
            prop_assert_eq!(parse_time(&show_time(ZERO_TIME + d / 4)), Some(ZERO_TIME + d / 4));
        }
    }

    #[test]
    fn written_like_go() {
        for (d, text) in [
            (0, "0s"),
            (1, "1ns"),
            (1_500, "1.5us"),
            (20_000_000, "20ms"),
            (1_500_000_000, "1.5s"),
            (300 * SECOND, "5m0s"),
            (-5400 * SECOND, "-1h30m0s"),
        ] {
            assert_eq!(show_duration(d), text);
        }
        assert_eq!(show_time(ZERO_TIME), "zero");
        assert_eq!(show_time(60 * SECOND), "start+1m0s");
        assert_eq!(show_time(-SECOND), "start-1s");
    }

    #[test]
    fn rejects_what_go_rejects() {
        for bad in [
            "",
            "-",
            "5",
            "m",
            "5x",
            "1..5s",
            "0.1ns",
            "9999999h",
            "start5m",
            "start+-5m",
        ] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
        assert_eq!(parse_duration("1h30m"), Some(5400 * SECOND));
    }

    #[test]
    fn differences_saturate() {
        assert_eq!(sub(0, ZERO_TIME), i128::from(i64::MAX));
        assert_eq!(sub(ZERO_TIME, 0), i128::from(i64::MIN));
    }
}
