//! Trust and lifecycle metadata of a concept (OKF v0.3 §5.2 to §5.5).
//!
//! These keys are managed by people and by other tools, not by okf-rs:
//! okf-rs reads them, and from OKF 0.3 on it keeps them when it regenerates
//! a concept (`docs/decisions.md`, D12).

use crate::timestamp::{self, Timestamp};
use crate::values;
use chrono::{DateTime, Utc};
use serde_yaml::{Mapping, Value};

/// The trust and lifecycle keys of one concept, as read from its
/// frontmatter. Every field is empty for a concept that has none of them,
/// which is also what okf-rs's extractors produce.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lifecycle {
    /// `generated` (§5.2). `None` when it is absent, or when it has no
    /// `by`, which §5.2 requires: §11.2 says to ignore such an entry.
    pub generated: Option<Generated>,
    /// `verified` (§5.2): the events that have both `by` and `at`, in file
    /// order. Events without both are ignored (§5.2). An event whose `at`
    /// isn't a valid timestamp is kept here so it can be shown, but never
    /// counts for trust.
    pub verified: Vec<Verification>,
    /// `status` (§5.4). `None` when absent, which means `stable`: see
    /// [`Lifecycle::effective_status`].
    pub status: Option<Status>,
    /// `superseded_by` (§5.4), when it is one non-empty string. It is a
    /// path (§6.2): resolve it with [`crate::path::resolve`].
    pub superseded_by: Option<String>,
    /// `stale_after` (§5.5).
    pub stale_after: Option<Timestamp>,
}

/// The `generated` mapping (§5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Generated {
    /// The actor that made the current content (§7).
    pub by: String,
    /// The last meaningful change to the content. `None` when absent.
    pub at: Option<Timestamp>,
}

/// One `verified` event (§5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    /// The actor that confirmed the content (§7).
    pub by: String,
    pub at: Timestamp,
}

impl Verification {
    /// Whether the actor is a person: the `human:` scheme with an id
    /// (§7). `team:`, `process:` and every other scheme are not.
    pub fn is_human(&self) -> bool {
        self.by
            .strip_prefix("human:")
            .is_some_and(|id| !id.is_empty())
    }
}

/// A `status` value (§5.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Draft,
    Stable,
    Deprecated,
    /// A value outside the vocabulary, kept as written (§11.2). It is not
    /// `stable`.
    Other(String),
}

impl Status {
    pub fn parse(text: &str) -> Status {
        match text {
            "draft" => Status::Draft,
            "stable" => Status::Stable,
            "deprecated" => Status::Deprecated,
            other => Status::Other(other.to_string()),
        }
    }

    /// The value as written in frontmatter.
    pub fn as_str(&self) -> &str {
        match self {
            Status::Draft => "draft",
            Status::Stable => "stable",
            Status::Deprecated => "deprecated",
            Status::Other(raw) => raw,
        }
    }
}

/// The trust tier of a concept (§5.3), lowest first. Advisory, not access
/// control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TrustTier {
    /// No current verification event.
    Unverified,
    /// Current events from non-`human:` actors only.
    MachineConfirmed,
    /// At least one current event from a `human:` actor.
    HumanReviewed,
}

impl TrustTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            TrustTier::Unverified => "unverified",
            TrustTier::MachineConfirmed => "machine-confirmed",
            TrustTier::HumanReviewed => "human-reviewed",
        }
    }
}

/// Whether a concept is due for review (§5.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Staleness {
    /// No `stale_after`.
    NoDeadline,
    /// `now` is before `stale_after`.
    Fresh,
    /// `now` is at or after `stale_after`.
    Stale,
    /// `stale_after` isn't a valid timestamp. Never fresh (§5.5).
    Malformed,
}

impl Lifecycle {
    /// Reads the trust and lifecycle keys from a frontmatter mapping,
    /// applying the consumer rules of §11.2.
    pub fn from_frontmatter(frontmatter: &Mapping) -> Lifecycle {
        let generated = values::present(frontmatter.get("generated"))
            .and_then(Value::as_mapping)
            .and_then(|generated| {
                Some(Generated {
                    by: values::string(generated.get("by"))?.to_string(),
                    at: timestamp::parse(generated.get("at")),
                })
            });
        let verified = values::list(frontmatter.get("verified"))
            .into_iter()
            .filter_map(Value::as_mapping)
            .filter_map(|event| {
                Some(Verification {
                    by: values::string(event.get("by"))?.to_string(),
                    at: timestamp::parse(event.get("at"))?,
                })
            })
            .collect();
        let status = values::present(frontmatter.get("status")).map(|value| match value {
            Value::String(text) => Status::parse(text),
            other => Status::Other(values::display(other)),
        });
        let superseded_by = values::string(frontmatter.get("superseded_by")).map(str::to_string);
        let stale_after = timestamp::parse(frontmatter.get("stale_after"));
        Lifecycle {
            generated,
            verified,
            status,
            superseded_by,
            stale_after,
        }
    }

    /// The `status`, with an absent value read as `stable` (§5.4).
    pub fn effective_status(&self) -> Status {
        self.status.clone().unwrap_or(Status::Stable)
    }

    /// The verification events that count for trust (§5.3): those whose
    /// `at` is at or after `generated.at`.
    ///
    /// - With no `generated`, every event with a valid `at` is current, as
    ///   §5.3 says.
    /// - With a `generated` that has no `at`, every event with a valid `at`
    ///   is current too. §5.3 doesn't cover this case; okf-rs reads it like
    ///   an absent `generated`.
    /// - With a `generated.at` that isn't a valid timestamp, no event is
    ///   current, because none can be shown to be later than the content.
    ///   This is okf-rs's choice; §5.3 doesn't cover it either.
    pub fn current_verifications(&self) -> impl Iterator<Item = &Verification> {
        let since: Option<Option<DateTime<Utc>>> = match &self.generated {
            None | Some(Generated { at: None, .. }) => Some(None),
            Some(Generated {
                at: Some(Timestamp::At(at)),
                ..
            }) => Some(Some(*at)),
            Some(Generated {
                at: Some(Timestamp::Malformed(_)),
                ..
            }) => None,
        };
        self.verified.iter().filter(move |event| {
            let (Some(since), Some(at)) = (since, event.at.instant()) else {
                return false;
            };
            since.is_none_or(|since| at >= since)
        })
    }

    /// The trust tier (§5.3). See [`Lifecycle::current_verifications`]
    /// for which events count.
    pub fn trust_tier(&self) -> TrustTier {
        let mut tier = TrustTier::Unverified;
        for event in self.current_verifications() {
            if event.is_human() {
                return TrustTier::HumanReviewed;
            }
            tier = TrustTier::MachineConfirmed;
        }
        tier
    }

    /// Whether the concept is due for review at `now` (§5.5).
    pub fn staleness(&self, now: DateTime<Utc>) -> Staleness {
        match &self.stale_after {
            None => Staleness::NoDeadline,
            Some(Timestamp::Malformed(_)) => Staleness::Malformed,
            Some(Timestamp::At(deadline)) if now >= *deadline => Staleness::Stale,
            Some(Timestamp::At(_)) => Staleness::Fresh,
        }
    }

    /// Whether the concept is stale at `now`. A `stale_after` that isn't a
    /// valid timestamp counts as stale, since it must never be treated as
    /// fresh (§5.5).
    pub fn is_stale(&self, now: DateTime<Utc>) -> bool {
        matches!(self.staleness(now), Staleness::Stale | Staleness::Malformed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn lifecycle(yaml: &str) -> Lifecycle {
        let mapping: Mapping = serde_yaml::from_str(yaml).unwrap();
        Lifecycle::from_frontmatter(&mapping)
    }

    fn tier(yaml: &str) -> TrustTier {
        lifecycle(yaml).trust_tier()
    }

    const GENERATED: &str = "generated: { by: okf-rs/0.9.0, at: \"2026-06-30T12:00:00Z\" }\n";

    // The trust matrix of docs/migration-okf-03.md §6.2.

    #[test]
    fn an_event_counts_when_it_is_at_or_after_generated_at() {
        let older =
            format!("{GENERATED}verified: [{{ by: \"human:a\", at: \"2026-06-30T11:59:59Z\" }}]");
        let equal =
            format!("{GENERATED}verified: [{{ by: \"human:a\", at: \"2026-06-30T12:00:00Z\" }}]");
        let newer =
            format!("{GENERATED}verified: [{{ by: \"human:a\", at: \"2026-07-01T00:00:00Z\" }}]");
        assert_eq!(tier(&older), TrustTier::Unverified);
        assert_eq!(tier(&equal), TrustTier::HumanReviewed);
        assert_eq!(tier(&newer), TrustTier::HumanReviewed);
        // The older event stays in the model as history.
        assert_eq!(lifecycle(&older).verified.len(), 1);
    }

    #[test]
    fn every_event_counts_without_generated_or_without_generated_at() {
        let event = "verified: [{ by: \"human:a\", at: \"2020-01-01T00:00:00Z\" }]";
        assert_eq!(tier(event), TrustTier::HumanReviewed);
        let without_at = format!("generated: {{ by: okf-rs/0.9.0 }}\n{event}");
        assert_eq!(tier(&without_at), TrustTier::HumanReviewed);
        // `generated` without its required `by` is ignored (§11.2).
        let without_by = format!("generated: {{ at: \"2026-06-30T12:00:00Z\" }}\n{event}");
        assert_eq!(lifecycle(&without_by).generated, None);
        assert_eq!(tier(&without_by), TrustTier::HumanReviewed);
    }

    #[test]
    fn no_event_counts_when_generated_at_is_malformed() {
        let yaml = "generated: { by: okf-rs/0.9.0, at: yesterday }\nverified: [{ by: \"human:a\", at: \"2026-07-01T00:00:00Z\" }]";
        assert_eq!(tier(yaml), TrustTier::Unverified);
    }

    #[test]
    fn missing_empty_and_bare_verified_values() {
        assert_eq!(tier(GENERATED), TrustTier::Unverified);
        assert_eq!(
            tier(&format!("{GENERATED}verified: []")),
            TrustTier::Unverified
        );
        assert_eq!(
            tier(&format!("{GENERATED}verified: null")),
            TrustTier::Unverified
        );
        let bare =
            format!("{GENERATED}verified: {{ by: \"human:a\", at: \"2026-07-01T00:00:00Z\" }}");
        assert_eq!(lifecycle(&bare).verified.len(), 1);
        assert_eq!(tier(&bare), TrustTier::HumanReviewed);
    }

    #[test]
    fn events_without_by_or_at_or_with_a_malformed_at_never_count() {
        let missing_by = format!("{GENERATED}verified: [{{ at: \"2026-07-01T00:00:00Z\" }}]");
        let missing_at = format!("{GENERATED}verified: [{{ by: \"human:a\" }}]");
        let empty_by =
            format!("{GENERATED}verified: [{{ by: \"\", at: \"2026-07-01T00:00:00Z\" }}]");
        let malformed_at = format!("{GENERATED}verified: [{{ by: \"human:a\", at: soon }}]");
        assert!(lifecycle(&missing_by).verified.is_empty());
        assert!(lifecycle(&missing_at).verified.is_empty());
        assert!(lifecycle(&empty_by).verified.is_empty());
        assert_eq!(lifecycle(&malformed_at).verified.len(), 1);
        for yaml in [missing_by, missing_at, empty_by, malformed_at] {
            assert_eq!(tier(&yaml), TrustTier::Unverified, "{yaml}");
        }
    }

    #[test]
    fn only_human_actors_give_the_human_tier() {
        let at = "at: \"2026-07-01T00:00:00Z\"";
        let machine = format!(
            "{GENERATED}verified:\n  - {{ by: \"team:x\", {at} }}\n  - {{ by: \"bot:x\", {at} }}\n  - {{ by: \"process:nightly\", {at} }}\n  - {{ by: reference_agent/gemini, {at} }}\n  - {{ by: \"human:\", {at} }}"
        );
        assert_eq!(tier(&machine), TrustTier::MachineConfirmed);
        let mixed = format!(
            "{GENERATED}verified:\n  - {{ by: \"team:x\", {at} }}\n  - {{ by: \"human:a\", {at} }}"
        );
        assert_eq!(tier(&mixed), TrustTier::HumanReviewed);
        // A human event older than the content doesn't count, even next to
        // a current machine event.
        let stale_human = format!(
            "{GENERATED}verified:\n  - {{ by: \"human:a\", at: \"2026-01-01T00:00:00Z\" }}\n  - {{ by: \"team:x\", {at} }}"
        );
        assert_eq!(tier(&stale_human), TrustTier::MachineConfirmed);
    }

    #[test]
    fn a_date_only_event_on_the_generation_day_at_midnight_is_current() {
        let yaml = "generated: { by: okf-rs/0.9.0, at: \"2026-06-30T00:00:00Z\" }\nverified: [{ by: \"human:a\", at: 2026-06-30 }]";
        assert_eq!(tier(yaml), TrustTier::HumanReviewed);
        let later = "generated: { by: okf-rs/0.9.0, at: \"2026-06-30T00:00:01Z\" }\nverified: [{ by: \"human:a\", at: 2026-06-30 }]";
        assert_eq!(tier(later), TrustTier::Unverified);
    }

    #[test]
    fn status_defaults_to_stable_and_keeps_unknown_values() {
        assert_eq!(lifecycle("type: x").effective_status(), Status::Stable);
        assert_eq!(lifecycle("status: \"\"").effective_status(), Status::Stable);
        assert_eq!(lifecycle("status: draft").effective_status(), Status::Draft);
        assert_eq!(
            lifecycle("status: deprecated").effective_status(),
            Status::Deprecated
        );
        let other = lifecycle("status: Retired").effective_status();
        assert_eq!(other, Status::Other("Retired".to_string()));
        assert_eq!(other.as_str(), "Retired");
        assert_ne!(other, Status::Stable);
    }

    #[test]
    fn superseded_by_is_one_path() {
        assert_eq!(
            lifecycle("superseded_by: /metrics/x.md")
                .superseded_by
                .as_deref(),
            Some("/metrics/x.md")
        );
        assert_eq!(lifecycle("superseded_by: \"\"").superseded_by, None);
        assert_eq!(lifecycle("superseded_by: [a.md, b.md]").superseded_by, None);
    }

    #[test]
    fn staleness_compares_stale_after_with_now() {
        let now = Utc.with_ymd_and_hms(2026, 9, 23, 0, 0, 0).unwrap();
        assert_eq!(lifecycle("type: x").staleness(now), Staleness::NoDeadline);
        assert_eq!(
            lifecycle("stale_after: null").staleness(now),
            Staleness::NoDeadline
        );
        assert_eq!(
            lifecycle("stale_after: \"2026-09-23T00:00:01Z\"").staleness(now),
            Staleness::Fresh
        );
        assert_eq!(
            lifecycle("stale_after: 2026-09-23").staleness(now),
            Staleness::Stale
        );
        let malformed = lifecycle("stale_after: next quarter");
        assert_eq!(malformed.staleness(now), Staleness::Malformed);
        assert!(malformed.is_stale(now));
        assert!(!lifecycle("type: x").is_stale(now));
    }
}
