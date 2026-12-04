//! Timestamps (OKF v0.3 §5).
//!
//! A timestamp is an RFC 3339 `date-time` (`2026-06-30T14:00:00Z`) or
//! `full-date` (`2026-06-30`, the start of that day in UTC). No other form
//! is valid. YAML 1.2 has no timestamp type, so both a quoted and an
//! unquoted value reach us as a string.

use chrono::{DateTime, NaiveDate, Utc};
use serde_yaml::Value;

/// A timestamp value that was present in frontmatter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Timestamp {
    /// A valid date-time or date, as an instant.
    At(DateTime<Utc>),
    /// A value that isn't a valid timestamp, kept as written so it can be
    /// shown. §5.5: a malformed `stale_after` is never fresh.
    Malformed(String),
}

impl Timestamp {
    /// The instant, if the value was valid.
    pub fn instant(&self) -> Option<DateTime<Utc>> {
        match self {
            Timestamp::At(at) => Some(*at),
            Timestamp::Malformed(_) => None,
        }
    }
}

/// Reads a timestamp value. `None` when the value is absent, null, or an
/// empty string (§11.2). A number, a boolean, a list or a mapping is
/// [`Timestamp::Malformed`].
pub fn parse(value: Option<&Value>) -> Option<Timestamp> {
    match crate::values::present(value)? {
        Value::String(text) => Some(parse_str(text)),
        Value::Tagged(tagged) => parse(Some(&tagged.value)),
        other => Some(Timestamp::Malformed(crate::values::display(other))),
    }
}

/// Reads a timestamp from its text.
pub fn parse_str(text: &str) -> Timestamp {
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Timestamp::At(at.with_timezone(&Utc));
    }
    // `full-date` is exactly `YYYY-MM-DD`. chrono's `%Y` also takes signs
    // and more than four digits, so check the shape first.
    let is_full_date = text.len() == 10
        && text.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        });
    if is_full_date {
        if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
            if let Some(midnight) = date.and_hms_opt(0, 0, 0) {
                return Timestamp::At(midnight.and_utc());
            }
        }
    }
    Timestamp::Malformed(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn yaml(text: &str) -> Value {
        serde_yaml::from_str(text).unwrap()
    }

    #[test]
    fn reads_a_date_time_with_an_offset() {
        assert_eq!(
            parse_str("2026-06-30T14:00:00Z"),
            Timestamp::At(Utc.with_ymd_and_hms(2026, 6, 30, 14, 0, 0).unwrap())
        );
        assert_eq!(
            parse_str("2026-06-30T16:00:00+02:00"),
            Timestamp::At(Utc.with_ymd_and_hms(2026, 6, 30, 14, 0, 0).unwrap())
        );
    }

    #[test]
    fn reads_a_date_as_the_start_of_the_day_in_utc() {
        assert_eq!(
            parse_str("2026-06-30"),
            Timestamp::At(Utc.with_ymd_and_hms(2026, 6, 30, 0, 0, 0).unwrap())
        );
    }

    #[test]
    fn quoted_and_unquoted_values_read_the_same() {
        let quoted = parse(Some(&yaml("\"2026-06-30\""))).unwrap();
        let unquoted = parse(Some(&yaml("2026-06-30"))).unwrap();
        assert_eq!(quoted, unquoted);
        assert!(quoted.instant().is_some());
        let quoted = parse(Some(&yaml("\"2026-06-30T14:00:00Z\""))).unwrap();
        let unquoted = parse(Some(&yaml("2026-06-30T14:00:00Z"))).unwrap();
        assert_eq!(quoted, unquoted);
    }

    #[test]
    fn other_forms_are_malformed() {
        for text in [
            "2026-06-30T14:00:00",
            "2026-6-30",
            "30/06/2026",
            "+02026-06-30",
            "2026-02-30",
            "next week",
            " 2026-06-30",
        ] {
            assert_eq!(
                parse_str(text),
                Timestamp::Malformed(text.to_string()),
                "{text:?}"
            );
        }
        assert_eq!(
            parse(Some(&yaml("20260630"))),
            Some(Timestamp::Malformed("20260630".to_string()))
        );
        assert_eq!(
            parse(Some(&yaml("true"))),
            Some(Timestamp::Malformed("true".to_string()))
        );
    }

    #[test]
    fn null_and_empty_values_are_absent() {
        assert_eq!(parse(None), None);
        assert_eq!(parse(Some(&yaml("null"))), None);
        assert_eq!(parse(Some(&yaml("\"\""))), None);
        assert_eq!(parse(Some(&yaml("[]"))), None);
    }
}
