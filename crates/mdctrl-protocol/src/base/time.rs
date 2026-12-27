//! UTC timestamps, durations and sizes.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{ValidationError, always_valid};

const MILLIS_PER_DAY: i64 = 86_400_000;
/// `0001-01-01T00:00:00.000Z`.
const MIN_MILLIS: i64 = -62_135_596_800_000;
/// `9999-12-31T23:59:59.999Z`.
const MAX_MILLIS: i64 = 253_402_300_799_999;

/// RFC 3339 UTC instant with a `Z` suffix and millisecond precision.
///
/// The canonical text has a fixed length, so byte order equals time order.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Timestamp(String);

impl Timestamp {
    /// Parses the canonical form `YYYY-MM-DDTHH:MM:SS.mmmZ`.
    pub fn new(value: impl Into<String>) -> Result<Self, ValidationError> {
        let value = value.into();
        parse_millis(&value)?;
        Ok(Self(value))
    }

    /// Converts signed milliseconds since the Unix epoch.
    ///
    /// Accepts years 0001 to 9999.
    pub fn from_unix_millis(millis: i64) -> Result<Self, ValidationError> {
        if !(MIN_MILLIS..=MAX_MILLIS).contains(&millis) {
            return Err(ValidationError::invalid(
                "timestamp is outside years 0001 to 9999",
            ));
        }
        let (year, month, day) = civil_from_days(millis.div_euclid(MILLIS_PER_DAY));
        let time = millis.rem_euclid(MILLIS_PER_DAY);
        let (hour, minute) = (time / 3_600_000, time / 60_000 % 60);
        let (second, milli) = (time / 1000 % 60, time % 1000);
        Ok(Self(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z"
        )))
    }

    /// Returns signed milliseconds since the Unix epoch.
    pub fn unix_millis(&self) -> Result<i64, ValidationError> {
        parse_millis(&self.0)
    }

    /// Returns the canonical text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn parse_millis(value: &str) -> Result<i64, ValidationError> {
    let error = || ValidationError::invalid("timestamp must be `YYYY-MM-DDTHH:MM:SS.mmmZ` in UTC");
    let bytes = value.as_bytes();
    let template = b"0000-00-00T00:00:00.000Z";
    let matches_template = bytes.len() == template.len()
        && bytes.iter().zip(template).all(|(byte, expected)| {
            if *expected == b'0' {
                byte.is_ascii_digit()
            } else {
                byte == expected
            }
        });
    if !matches_template {
        return Err(error());
    }
    let number = |start: usize, end: usize| {
        bytes[start..end]
            .iter()
            .fold(0_i64, |total, digit| total * 10 + i64::from(digit - b'0'))
    };
    let (year, month, day) = (number(0, 4), number(5, 7), number(8, 10));
    let (hour, minute, second) = (number(11, 13), number(14, 16), number(17, 19));
    if year == 0
        || !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err(error());
    }
    let seconds = hour * 3600 + minute * 60 + second;
    Ok(days_from_civil(year, month, day) * MILLIS_PER_DAY + seconds * 1000 + number(20, 23))
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 31,
    }
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar, counting years from March.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Inverse of [`days_from_civil`].
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = (shifted_month + 2) % 12 + 1;
    let year = era * 400 + year_of_era + i64::from(month <= 2);
    (year, month, day)
}

impl TryFrom<String> for Timestamp {
    type Error = ValidationError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl FromStr for Timestamp {
    type Err = ValidationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl From<Timestamp> for String {
    fn from(value: Timestamp) -> Self {
        value.0
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Non-negative duration in milliseconds.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct DurationMs(pub u64);

/// Non-negative size in bytes.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct ByteSize(pub u64);

always_valid!(Timestamp, DurationMs, ByteSize);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_known_instants_in_both_directions() {
        for (millis, text) in [
            (0, "1970-01-01T00:00:00.000Z"),
            (-1, "1969-12-31T23:59:59.999Z"),
            (951_782_400_000, "2000-02-29T00:00:00.000Z"),
            (1_766_448_000_123, "2025-12-23T00:00:00.123Z"),
            (MIN_MILLIS, "0001-01-01T00:00:00.000Z"),
            (MAX_MILLIS, "9999-12-31T23:59:59.999Z"),
        ] {
            let timestamp = Timestamp::from_unix_millis(millis).unwrap();
            assert_eq!(timestamp.as_str(), text);
            assert_eq!(Timestamp::new(text).unwrap().unix_millis(), Ok(millis));
        }
    }

    #[test]
    fn round_trips_across_the_whole_range() {
        let mut millis = MIN_MILLIS;
        while millis <= MAX_MILLIS {
            let timestamp = Timestamp::from_unix_millis(millis).unwrap();
            assert_eq!(timestamp.unix_millis(), Ok(millis));
            millis += 12_345_678_901;
        }
    }

    #[test]
    fn rejects_out_of_range_and_non_canonical_input() {
        assert!(Timestamp::from_unix_millis(MIN_MILLIS - 1).is_err());
        assert!(Timestamp::from_unix_millis(MAX_MILLIS + 1).is_err());
        for invalid in [
            "2025-12-23T00:00:00Z",
            "2025-12-23T00:00:00.000+00:00",
            "2025-12-23t00:00:00.000Z",
            "2025-02-29T00:00:00.000Z",
            "1900-02-29T00:00:00.000Z",
            "2025-13-01T00:00:00.000Z",
            "2025-04-31T00:00:00.000Z",
            "2025-12-23T24:00:00.000Z",
            "2025-12-23T23:59:60.000Z",
            "0000-01-01T00:00:00.000Z",
        ] {
            assert!(Timestamp::new(invalid).is_err(), "{invalid}");
        }
        assert!(Timestamp::new("2000-02-29T00:00:00.000Z").is_ok());
    }

    #[test]
    fn byte_order_matches_time_order() {
        let instants = [
            MIN_MILLIS,
            MIN_MILLIS + 1,
            -1,
            0,
            1,
            999,
            1_000,
            951_782_400_000,
            951_782_400_001,
            1_766_448_000_000,
            1_766_448_000_001,
            MAX_MILLIS - 1,
            MAX_MILLIS,
        ];
        let timestamps: Vec<_> = instants
            .iter()
            .map(|millis| Timestamp::from_unix_millis(*millis).unwrap())
            .collect();
        for pair in timestamps.windows(2) {
            assert!(pair[0] < pair[1]);
            assert!(pair[0].as_str() < pair[1].as_str());
            assert!(pair[0].unix_millis().unwrap() < pair[1].unix_millis().unwrap());
        }
        assert!(Timestamp::from_unix_millis(MAX_MILLIS + 1).is_err());
    }
}
