//! A small RFC3339 timestamp value with Go time.Time zero-value semantics.

use serde::de::Error as DeError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// JSON representation of Go's zero time.Time value.
pub const GO_ZERO_TIME: &str = "0001-01-01T00:00:00Z";

/// RFC3339 timestamp serialized as a JSON string.
///
/// A missing or null input becomes the zero timestamp, and the value is still
/// serialized. This matches Go encoding/json: time.Time is a struct and is not
/// omitted by omitempty, even when its value is zero.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoTime(String);

impl GoTime {
    /// Constructs a timestamp after validating its RFC3339 calendar and offset.
    pub fn parse(value: impl Into<String>) -> Result<Self, &'static str> {
        let value = value.into();
        if is_rfc3339(&value) {
            Ok(Self(canonicalize_rfc3339(&value)))
        } else {
            Err("timestamp must be RFC3339")
        }
    }

    /// Returns the canonical Go RFC3339Nano representation.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Reports whether this timestamp denotes Go's zero time instant.
    ///
    /// The original offset is retained for JSON compatibility, so compare the
    /// represented instant rather than the RFC3339 spelling.
    pub fn is_zero(&self) -> bool {
        let bytes = self.0.as_bytes();
        // Canonicalization removes an all-zero fraction. Any remaining fraction
        // is non-zero nanoseconds and therefore cannot denote Go's zero instant.
        if bytes.contains(&b'.') {
            return false;
        }

        let Some(year) = digits(bytes, 0, 4) else {
            return false;
        };
        let Some(month) = digits(bytes, 5, 2) else {
            return false;
        };
        let Some(day) = digits(bytes, 8, 2) else {
            return false;
        };
        let Some(hour) = digits(bytes, 11, 2) else {
            return false;
        };
        let Some(minute) = digits(bytes, 14, 2) else {
            return false;
        };
        let Some(second) = digits(bytes, 17, 2) else {
            return false;
        };

        let mut zone_start = 19;
        while zone_start < bytes.len() && !matches!(bytes[zone_start], b'Z' | b'+' | b'-') {
            zone_start += 1;
        }
        let offset_seconds = match bytes.get(zone_start) {
            Some(b'Z') => 0_i64,
            Some(sign @ (b'+' | b'-')) => {
                let Some(offset_hour) = digits(bytes, zone_start + 1, 2) else {
                    return false;
                };
                let Some(offset_minute) = digits(bytes, zone_start + 4, 2) else {
                    return false;
                };
                let magnitude = i64::from(offset_hour) * 3_600 + i64::from(offset_minute) * 60;
                if *sign == b'+' { magnitude } else { -magnitude }
            }
            _ => return false,
        };

        let local_days = days_from_civil(i64::from(year), i64::from(month), i64::from(day));
        let local_seconds = local_days * 86_400
            + i64::from(hour) * 3_600
            + i64::from(minute) * 60
            + i64::from(second);
        let utc_seconds = local_seconds - offset_seconds;
        let zero_seconds = days_from_civil(1, 1, 1) * 86_400;
        utc_seconds == zero_seconds
    }
}

impl Default for GoTime {
    fn default() -> Self {
        Self(GO_ZERO_TIME.to_owned())
    }
}

impl Serialize for GoTime {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for GoTime {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match Option::<String>::deserialize(deserializer)? {
            None => Ok(Self::default()),
            Some(value) if is_rfc3339(&value) => Ok(Self(canonicalize_rfc3339(&value))),
            Some(_) => Err(D::Error::custom("timestamp must be RFC3339")),
        }
    }
}

/// Canonicalizes a validated timestamp the way Go's time.Time JSON marshaler does.
/// Go stores nanoseconds (at most nine fractional digits), trims trailing zeroes,
/// and renders a zero UTC offset with the RFC3339 'Z' marker.
fn canonicalize_rfc3339(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut zone_start = 19;
    while zone_start < bytes.len() && !matches!(bytes[zone_start], b'Z' | b'+' | b'-') {
        zone_start += 1;
    }

    let local = &value[..zone_start];
    let zone = &value[zone_start..];
    let mut canonical = String::with_capacity(value.len());

    if let Some(fraction_start) = local.find('.') {
        let fraction = &local[fraction_start + 1..];
        let nanoseconds_length = fraction.len().min(9);
        let nanoseconds = fraction.get(..nanoseconds_length).unwrap_or_default();
        let trimmed = nanoseconds.trim_end_matches('0');

        canonical.push_str(&local[..fraction_start]);
        if !trimmed.is_empty() {
            canonical.push('.');
            canonical.push_str(trimmed);
        }
    } else {
        canonical.push_str(local);
    }

    if zone == "+00:00" || zone == "-00:00" {
        canonical.push('Z');
    } else {
        canonical.push_str(zone);
    }

    canonical
}

/// Returns whole days since 1970-01-01 for a validated Gregorian date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let adjusted_year = if month <= 2 { year - 1 } else { year };
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn digits(bytes: &[u8], start: usize, length: usize) -> Option<u32> {
    let end = start.checked_add(length)?;
    let slice = bytes.get(start..end)?;
    if slice.is_empty() || !slice.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(slice).ok()?.parse().ok()
}

fn is_rfc3339(value: &str) -> bool {
    if value == GO_ZERO_TIME {
        return true;
    }

    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return false;
    }

    let Some(year) = digits(bytes, 0, 4) else {
        return false;
    };
    let Some(month) = digits(bytes, 5, 2) else {
        return false;
    };
    let Some(day) = digits(bytes, 8, 2) else {
        return false;
    };
    let Some(hour) = digits(bytes, 11, 2) else {
        return false;
    };
    let Some(minute) = digits(bytes, 14, 2) else {
        return false;
    };
    let Some(second) = digits(bytes, 17, 2) else {
        return false;
    };

    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return false;
    }

    let leap_year = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap_year => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day == 0 || day > days_in_month {
        return false;
    }

    let mut zone = 19;
    if bytes.get(zone) == Some(&b'.') {
        zone += 1;
        let fraction_start = zone;
        while bytes.get(zone).is_some_and(u8::is_ascii_digit) {
            zone += 1;
        }
        if zone == fraction_start {
            return false;
        }
    }

    match bytes.get(zone) {
        Some(&b'Z') => zone + 1 == bytes.len(),
        Some(&b'+') | Some(&b'-') => {
            if bytes.len() != zone + 6 || bytes.get(zone + 3) != Some(&b':') {
                return false;
            }
            let Some(offset_hour) = digits(bytes, zone + 1, 2) else {
                return false;
            };
            let Some(offset_minute) = digits(bytes, zone + 4, 2) else {
                return false;
            };
            offset_hour <= 23 && offset_minute <= 59
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{GO_ZERO_TIME, GoTime};

    #[test]
    fn accepts_rfc3339_and_keeps_zero_value() {
        let parsed = GoTime::parse("2026-12-06T06:00:00Z");
        assert!(parsed.is_ok());
        assert_eq!(GoTime::default().as_str(), GO_ZERO_TIME);
        assert!(GoTime::default().is_zero());
    }

    #[test]
    fn serializes_fractional_timestamps_like_go_rfc3339nano() {
        let cases = [
            (
                "2026-12-06T06:00:00.1200+05:30",
                "2026-12-06T06:00:00.12+05:30",
            ),
            ("2026-12-06T06:00:00.000000+00:00", "2026-12-06T06:00:00Z"),
            (
                "2026-12-06T06:00:00.123456789Z",
                "2026-12-06T06:00:00.123456789Z",
            ),
            (
                "2026-12-06T06:00:00.000000001Z",
                "2026-12-06T06:00:00.000000001Z",
            ),
            ("0001-01-01T00:00:00+00:00", GO_ZERO_TIME),
        ];

        for (input, expected) in cases {
            let decoded =
                serde_json::from_value::<GoTime>(serde_json::Value::String(input.to_owned()));
            assert!(decoded.is_ok(), "rejected {input}");
            if let Ok(timestamp) = decoded {
                assert_eq!(timestamp.as_str(), expected);
                let serialized = serde_json::to_value(&timestamp);
                assert_eq!(
                    serialized.ok(),
                    Some(serde_json::Value::String(expected.to_owned()))
                );
                if expected == GO_ZERO_TIME {
                    assert!(timestamp.is_zero());
                }
            }
        }
    }

    #[test]
    fn detects_zero_instant_independent_of_local_offset() {
        let equivalent = GoTime::parse("0001-01-01T01:00:00+01:00");
        assert!(equivalent.is_ok());
        if let Ok(timestamp) = equivalent {
            assert_eq!(timestamp.as_str(), "0001-01-01T01:00:00+01:00");
            assert!(timestamp.is_zero());
        }

        let equivalent_across_day_boundary = GoTime::parse("0000-12-31T19:00:00-05:00");
        assert!(equivalent_across_day_boundary.is_ok());
        if let Ok(timestamp) = equivalent_across_day_boundary {
            assert!(timestamp.is_zero());
        }

        let nearby = GoTime::parse("0001-01-01T01:00:01+01:00");
        assert!(nearby.is_ok());
        if let Ok(timestamp) = nearby {
            assert!(!timestamp.is_zero());
        }

        let fractional = GoTime::parse("0001-01-01T01:00:00.000000001+01:00");
        assert!(fractional.is_ok());
        if let Ok(timestamp) = fractional {
            assert!(!timestamp.is_zero());
        }
    }

    #[test]
    fn rejects_invalid_calendar_clock_and_offsets() {
        for invalid in [
            "2026-99-99T25:61:61Z",
            "2026-02-29T12:00:00Z",
            "2026-04-31T12:00:00Z",
            "2026-12-06T24:00:00Z",
            "2026-12-06T12:00:00+99:00",
            "2026-12-06T12:00:00. +00:00",
        ] {
            assert!(GoTime::parse(invalid).is_err(), "accepted {invalid}");
        }
    }
}
