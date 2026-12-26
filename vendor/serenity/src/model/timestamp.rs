//! Utilities for parsing and formatting RFC 3339 timestamps.
//!
//! A [`Timestamp`] is a moment in UTC, kept to the microsecond as Discord sends it.
//!
//! # Formatting
//! ```
//! # use serenity::model::id::GuildId;
//! # use serenity::model::Timestamp;
//! #
//! let timestamp: Timestamp = GuildId::new(175928847299117063).created_at();
//! assert_eq!(timestamp.unix_timestamp(), 1462015105);
//! assert_eq!(timestamp.to_string(), "2016-04-30T11:18:25.796Z");
//! ```
//!
//! # Parsing RFC 3339 string
//! ```
//! # use serenity::model::Timestamp;
//! #
//! let timestamp = Timestamp::parse("2016-04-30T11:18:25Z").unwrap();
//! let timestamp = Timestamp::parse("2016-04-30T11:18:25+00:00").unwrap();
//! let timestamp = Timestamp::parse("2016-04-30T11:18:25.796Z").unwrap();
//!
//! let timestamp: Timestamp = "2016-04-30T11:18:25Z".parse().unwrap();
//! let timestamp: Timestamp = "2016-04-30T11:18:25+00:00".parse().unwrap();
//! let timestamp: Timestamp = "2016-04-30T11:18:25.796Z".parse().unwrap();
//!
//! assert!(Timestamp::parse("2016-04-30T11:18:25").is_err());
//! assert!(Timestamp::parse("2016-04-30T11:18").is_err());
//! ```

use std::fmt;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::Visitor;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Discord's epoch starts at "2015-01-01T00:00:00+00:00"
const DISCORD_EPOCH: u64 = 1_420_070_400_000;

const SECOND: i64 = 1_000_000;
const DAY: i64 = 86_400 * SECOND;
/// The first moment of the year 0 and the last of 9999: what RFC 3339 can write.
const RANGE: std::ops::RangeInclusive<i64> =
    days_from_civil(0, 1, 1) * DAY..=days_from_civil(10_000, 1, 1) * DAY - 1;

/// Days from 1970-01-01 to a date of the Gregorian calendar.
///
/// Years are taken to start in March, so that the leap day is their last.
/// See <https://howardhinnant.github.io/date_algorithms.html>.
const fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The year, month and day that are `days` after 1970-01-01.
const fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = (shifted_month + 2) % 12 + 1;
    let year = era * 400 + year_of_era + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

/// Reads an RFC 3339 date and time from the front of a string.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }

    fn expect(&mut self, wanted: u8) -> Option<()> {
        (self.byte()? == wanted).then_some(())
    }

    /// A number of exactly `digits` digits within `min..=max`.
    fn number(&mut self, digits: usize, min: i64, max: i64) -> Option<i64> {
        let mut value = 0;
        for _ in 0..digits {
            let digit = self.byte()?;
            digit.is_ascii_digit().then_some(())?;
            value = value * 10 + i64::from(digit - b'0');
        }
        (min..=max).contains(&value).then_some(value)
    }

    /// The part of a second after the point, in microseconds. Finer digits are dropped.
    fn fraction(&mut self) -> Option<i64> {
        let digits = self.0.iter().take_while(|b| b.is_ascii_digit()).count();
        let (fraction, rest) = self.0.split_at(digits);
        self.0 = rest;
        (digits > 0).then(|| {
            let padded = fraction.iter().copied().chain(std::iter::repeat(b'0'));
            padded.take(6).fold(0, |value, digit| value * 10 + i64::from(digit - b'0'))
        })
    }

    /// Microseconds since 1970.
    fn moment(mut self) -> Option<i64> {
        let year = self.number(4, 0, 9999)?;
        self.expect(b'-')?;
        let month = self.number(2, 1, 12)?;
        self.expect(b'-')?;
        let day = self.number(2, 1, 31)?;
        let days = days_from_civil(year, month, day);
        // A day that the month does not have runs over into the next one.
        (civil_from_days(days).1 == month).then_some(())?;
        matches!(self.byte()?, b'T' | b't' | b' ').then_some(())?;
        let hour = self.number(2, 0, 23)?;
        self.expect(b':')?;
        let minute = self.number(2, 0, 59)?;
        self.expect(b':')?;
        let second = self.number(2, 0, 60)?;
        let mut micros = 0;
        let mut next = self.byte()?;
        if next == b'.' {
            micros = self.fraction()?;
            next = self.byte()?;
        }
        // A leap second is not counted: it is the end of the one before.
        let (second, micros) = if second == 60 { (59, SECOND - 1) } else { (second, micros) };
        let offset = match next {
            b'Z' | b'z' => 0,
            b'+' | b'-' => {
                let hours = self.number(2, 0, 23)?;
                self.expect(b':')?;
                let minutes = hours * 60 + self.number(2, 0, 59)?;
                if next == b'+' { minutes } else { -minutes }
            },
            _ => return None,
        };
        let seconds = days * 86_400 + hour * 3600 + (minute - offset) * 60 + second;
        let moment = seconds * SECOND + micros;
        (self.0.is_empty() && RANGE.contains(&moment)).then_some(moment)
    }
}

/// Microseconds since 1970.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(feature = "typesize", derive(typesize::derive::TypeSize))]
pub struct Timestamp(i64);

impl Timestamp {
    /// Creates a new [`Timestamp`] from the number of milliseconds since 1970.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the value is invalid.
    pub fn from_millis(millis: i64) -> Result<Self, InvalidTimestamp> {
        let micros = millis.checked_mul(1000).filter(|micros| RANGE.contains(micros));
        micros.map(Self).ok_or(InvalidTimestamp)
    }

    pub(crate) fn from_discord_id(id: u64) -> Self {
        // This can't fail because of the bit shifting
        // `(u64::MAX >> 22) + DISCORD_EPOCH` = 5818116911103 = "Wed May 15 2154 07:35:11 GMT+0000"
        Self::from_millis(((id >> 22) + DISCORD_EPOCH) as i64).expect("can't fail")
    }

    /// Create a new `Timestamp` with the current date and time in UTC.
    #[must_use]
    pub fn now() -> Self {
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        Self(i64::try_from(since.as_micros()).unwrap_or(i64::MAX).min(*RANGE.end()))
    }

    /// Creates a new [`Timestamp`] from a UNIX timestamp (seconds since 1970).
    ///
    /// # Errors
    ///
    /// Returns `Err` if the value is invalid.
    pub fn from_unix_timestamp(secs: i64) -> Result<Self, InvalidTimestamp> {
        secs.checked_mul(1000).ok_or(InvalidTimestamp).and_then(Self::from_millis)
    }

    /// Returns the number of non-leap seconds since January 1, 1970 0:00:00 UTC
    #[must_use]
    pub fn unix_timestamp(&self) -> i64 {
        self.0.div_euclid(SECOND)
    }

    /// Parse a timestamp from an RFC 3339 date and time string.
    ///
    /// # Examples
    /// ```
    /// # use serenity::model::Timestamp;
    /// #
    /// let timestamp = Timestamp::parse("2016-04-30T11:18:25Z").unwrap();
    /// let timestamp = Timestamp::parse("2016-04-30T11:18:25+00:00").unwrap();
    /// let timestamp = Timestamp::parse("2016-04-30T11:18:25.796Z").unwrap();
    ///
    /// assert!(Timestamp::parse("2016-04-30T11:18:25").is_err());
    /// assert!(Timestamp::parse("2016-04-30T11:18").is_err());
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `Err` if the string is not a valid RFC 3339 date and time string.
    pub fn parse(input: &str) -> Result<Timestamp, ParseError> {
        Reader(input.as_bytes()).moment().map(Self).ok_or(ParseError)
    }

    #[must_use]
    pub fn to_rfc3339(&self) -> String {
        self.to_string()
    }
}

impl std::fmt::Display for Timestamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (year, month, day) = civil_from_days(self.0.div_euclid(DAY));
        let within = self.0.rem_euclid(DAY);
        let second = within / SECOND;
        let (hour, minute, second) = (second / 3600, second / 60 % 60, second % 60);
        write!(f, "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}")?;
        let (mut micros, mut digits) = (within % SECOND, 6);
        if micros > 0 {
            while micros % 10 == 0 {
                micros /= 10;
                digits -= 1;
            }
            write!(f, ".{micros:0digits$}")?;
        }
        f.write_str("Z")
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Text;

        impl Visitor<'_> for Text {
            type Value = Timestamp;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an RFC 3339 date and time")
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Self::Value, E> {
                Timestamp::parse(text).map_err(E::custom)
            }
        }

        deserializer.deserialize_str(Text)
    }
}

#[derive(Debug)]
pub struct InvalidTimestamp;

impl std::error::Error for InvalidTimestamp {}

impl fmt::Display for InvalidTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid UNIX timestamp value")
    }
}

/// Signifies the failure to parse the `Timestamp` from an RFC 3339 string.
#[derive(Debug)]
pub struct ParseError;

impl std::error::Error for ParseError {}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not an RFC 3339 date and time")
    }
}

impl FromStr for Timestamp {
    type Err = ParseError;

    /// Parses an RFC 3339 date and time string such as `2016-04-30T11:18:25.796Z`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Timestamp::parse(s)
    }
}

impl<'a> std::convert::TryFrom<&'a str> for Timestamp {
    type Error = ParseError;

    /// Parses an RFC 3339 date and time string such as `2016-04-30T11:18:25.796Z`.
    fn try_from(s: &'a str) -> Result<Self, Self::Error> {
        Timestamp::parse(s)
    }
}

impl From<&Timestamp> for Timestamp {
    fn from(ts: &Timestamp) -> Self {
        *ts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_unix_timestamp() {
        let timestamp = Timestamp::from_unix_timestamp(1462015105).unwrap();
        assert_eq!(timestamp.unix_timestamp(), 1462015105);
        assert_eq!(timestamp.to_string(), "2016-04-30T11:18:25Z");
        assert!(Timestamp::from_unix_timestamp(i64::MAX).is_err());
        assert!(Timestamp::from_millis(i64::MIN).is_err());
    }

    #[test]
    fn every_day_of_the_calendar_is_read_back() {
        for days in RANGE.start() / DAY..=RANGE.end() / DAY {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days, "{year}-{month}-{day}");
        }
        let (first, last) = (Timestamp(*RANGE.start()), Timestamp(*RANGE.end()));
        assert_eq!(first.to_string(), "0000-01-01T00:00:00Z");
        assert_eq!(last.to_string(), "9999-12-31T23:59:59.999999Z");
        assert_eq!(Timestamp::parse(&first.to_string()).unwrap(), first);
        assert_eq!(Timestamp::parse(&last.to_string()).unwrap(), last);
    }

    #[test]
    fn a_moment_is_the_same_in_every_offset() {
        let utc = Timestamp::parse("2024-02-29T23:30:00.5Z").unwrap();
        for same in [
            "2024-02-29T23:30:00.500000+00:00",
            "2024-03-01T06:30:00.5+07:00",
            "2024-02-29t18:00:00.5000009-05:30",
        ] {
            assert_eq!(Timestamp::parse(same).unwrap(), utc, "{same}");
        }
        assert_eq!(utc.to_string(), "2024-02-29T23:30:00.5Z");
    }

    #[test]
    fn what_is_no_date_is_refused() {
        for wrong in [
            "",
            "2023-02-29T00:00:00Z",
            "2024-04-31T00:00:00Z",
            "2024-13-01T00:00:00Z",
            "2024-00-01T00:00:00Z",
            "2024-01-01T24:00:00Z",
            "2024-01-01T00:60:00Z",
            "2024-01-01T00:00:61Z",
            "2024-01-01T00:00:00",
            "2024-01-01T00:00:00.Z",
            "2024-01-01T00:00:00+0700",
            "2024-01-01T00:00:00Z ",
            "+024-01-01T00:00:00Z",
            "0000-01-01T00:00:00+01:00",
        ] {
            assert!(Timestamp::parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn json_holds_the_text() {
        let json = r#""2016-04-30T11:18:25.796Z""#;
        let timestamp: Timestamp = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&timestamp).unwrap(), json);
        assert!(serde_json::from_str::<Timestamp>("5").is_err());
    }
}
