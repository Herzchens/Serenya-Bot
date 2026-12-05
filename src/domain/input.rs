//! Parsing of command arguments shared by slash and prefix invocations.

use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InputError {
    #[error("`{0}` is not a valid time (examples: 90s, 1m30s, 1h2m)")]
    Time(String),
    #[error("time units must be distinct and in descending order")]
    UnitOrder,
    #[error("`{0}` is not a valid position list (example: 2,5-8,12)")]
    Positions(String),
    #[error("position {0} is out of range (1-{1})")]
    OutOfRange(usize, usize),
    #[error("there are no entries to pick from")]
    NoEntries,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Unit {
    Second,
    Minute,
    Hour,
}

impl Unit {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "s" | "sec" | "secs" | "second" | "seconds" => Self::Second,
            "m" | "min" | "mins" | "minute" | "minutes" => Self::Minute,
            "h" | "hr" | "hrs" | "hour" | "hours" => Self::Hour,
            _ => return None,
        })
    }

    const fn seconds(self) -> u64 {
        match self {
            Self::Second => 1,
            Self::Minute => 60,
            Self::Hour => 3600,
        }
    }
}

/// Up to three `(amount, unit)` pairs with distinct, descending units.
pub fn compose_time(parts: &[(u64, Unit)]) -> Result<Duration, InputError> {
    if parts.is_empty() || parts.len() > 3 {
        return Err(InputError::UnitOrder);
    }
    if parts.windows(2).any(|w| w[0].1 <= w[1].1) {
        return Err(InputError::UnitOrder);
    }
    parts
        .iter()
        .try_fold(0u64, |total, (amount, unit)| {
            amount
                .checked_mul(unit.seconds())
                .and_then(|s| total.checked_add(s))
        })
        // Far beyond any media; keeps later arithmetic safe.
        .filter(|s| *s <= 1_000_000_000)
        .map(Duration::from_secs)
        .ok_or_else(|| InputError::Time("too large".into()))
}

/// Compact prefix form: `90`, `20s`, `1m30s`, `1h2m3s`.
pub fn parse_compact_time(text: &str, default_unit: Unit) -> Result<Duration, InputError> {
    let bad = || InputError::Time(text.to_owned());
    let text = text.trim();
    if text.is_empty() {
        return Err(bad());
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        let amount = text.parse().map_err(|_| bad())?;
        return compose_time(&[(amount, default_unit)]);
    }
    let mut parts = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits == 0 {
            return Err(bad());
        }
        let amount = rest[..digits].parse().map_err(|_| bad())?;
        rest = &rest[digits..];
        let letters = rest.len()
            - rest
                .trim_start_matches(|c: char| c.is_ascii_alphabetic())
                .len();
        let unit = Unit::parse(&rest[..letters]).ok_or_else(bad)?;
        rest = &rest[letters..];
        parts.push((amount, unit));
    }
    compose_time(&parts)
}

/// `2,5-8,12` into 1-based positions, bounded by `max`.
pub fn parse_positions(text: &str, max: usize) -> Result<Vec<usize>, InputError> {
    let bad = || InputError::Positions(text.to_owned());
    let mut out = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        let (from, to) = match part.split_once('-') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (part, part),
        };
        let from: usize = from.parse().map_err(|_| bad())?;
        let to: usize = to.parse().map_err(|_| bad())?;
        // The bound also prevents huge ranges from allocating.
        if from == 0 || to < from {
            return Err(bad());
        }
        if max == 0 {
            return Err(InputError::NoEntries);
        }
        if to > max {
            return Err(InputError::OutOfRange(to, max));
        }
        out.extend(from..=to);
        if out.len() > max * 2 {
            return Err(bad());
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

/// `m:ss` or `h:mm:ss`.
pub fn format_time(duration: Duration) -> String {
    let total = duration.as_secs();
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_times() {
        let secs = |t| parse_compact_time(t, Unit::Second).map(|d| d.as_secs());
        assert_eq!(secs("90"), Ok(90));
        assert_eq!(secs("1m30s"), Ok(90));
        assert_eq!(secs("1h2m3s"), Ok(3723));
        assert_eq!(
            parse_compact_time("30", Unit::Minute).map(|d| d.as_secs()),
            Ok(1800)
        );
        for bad in [
            "",
            "s",
            "1m1h",
            "1m2m",
            "1x",
            "-5",
            "1.5s",
            "99999999999999999999",
        ] {
            assert!(secs(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn position_lists() {
        assert_eq!(
            parse_positions("2,5-8,12, 5", 20),
            Ok(vec![2, 5, 6, 7, 8, 12])
        );
        let message = |text, max| parse_positions(text, max).unwrap_err().to_string();
        assert_eq!(message("21", 20), "position 21 is out of range (1-20)");
        assert_eq!(message("5", 0), "there are no entries to pick from");
        for bad in ["", "0", "3-1", "21", "1-999999999", "a", "1,,2"] {
            assert!(parse_positions(bad, 20).is_err(), "{bad}");
        }
    }

    #[test]
    fn time_format() {
        assert_eq!(format_time(Duration::from_secs(65)), "1:05");
        assert_eq!(format_time(Duration::from_secs(3661)), "1:01:01");
    }
}
