//! How the read side shows a concept's trust and lifecycle keys (OKF v0.3
//! §5.2 to §5.5), from the model in [`okf_parser::lifecycle`]. One place,
//! so `coverage`, `explore` and the JSON documents agree.

use chrono::{DateTime, SecondsFormat, Utc};
use okf_parser::lifecycle::{Lifecycle, Staleness, Status, Verification};
use okf_parser::timestamp::Timestamp;
use okf_parser::TrustTier;

/// A timestamp as the read side shows it: a valid one in RFC 3339 UTC
/// (`2026-06-30T14:00:00Z`, so a date-only value shows its midnight), a
/// malformed one as written.
pub(crate) fn timestamp_text(timestamp: &Timestamp) -> String {
    match timestamp {
        Timestamp::At(at) => instant_text(*at),
        Timestamp::Malformed(raw) => raw.clone(),
    }
}

fn instant_text(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// Whether `event` counts for the trust tier (§5.3).
pub(crate) fn is_current(lifecycle: &Lifecycle, event: &Verification) -> bool {
    lifecycle
        .current_verifications()
        .any(|current| std::ptr::eq(current, event))
}

/// The lines `explore` adds about trust and lifecycle: the trust tier
/// always, then `Status` when it isn't `stable` and `Stale` when the
/// concept is due for review. Each line ends with a newline.
pub(crate) fn explore_lines(lifecycle: &Lifecycle, now: DateTime<Utc>) -> String {
    let tier = lifecycle.trust_tier();
    let mut trust = format!("Trust: {}", tier.as_str());
    match tier {
        TrustTier::Unverified => {
            // An event whose `at` can't be read is neither current nor
            // earlier; `validate` reports it.
            let earlier = lifecycle
                .verified
                .iter()
                .filter(|event| event.at.instant().is_some())
                .count();
            if earlier > 0 {
                trust.push_str(&format!(
                    " ({earlier} {} before the last change)",
                    if earlier == 1 {
                        "verification"
                    } else {
                        "verifications"
                    }
                ));
            }
        }
        TrustTier::MachineConfirmed | TrustTier::HumanReviewed => {
            // The most recent current event that gives the tier (§5.2): a
            // person's for human-reviewed. The first of equals.
            let human = tier == TrustTier::HumanReviewed;
            let mut latest: Option<&Verification> = None;
            for event in lifecycle.current_verifications() {
                if human && !event.is_human() {
                    continue;
                }
                if latest.is_none_or(|l| event.at.instant() > l.at.instant()) {
                    latest = Some(event);
                }
            }
            if let Some(event) = latest {
                trust.push_str(&format!(
                    ", verified by {} at {}",
                    event.by,
                    timestamp_text(&event.at)
                ));
            }
        }
    }
    let mut out = format!("{trust}\n");

    let status = lifecycle.effective_status();
    if status != Status::Stable {
        out.push_str(&format!("Status: {}", status.as_str()));
        if let Some(successor) = &lifecycle.superseded_by {
            out.push_str(&format!(", superseded by {successor}"));
        }
        out.push('\n');
    }

    match (lifecycle.staleness(now), &lifecycle.stale_after) {
        (Staleness::Stale, Some(deadline)) => out.push_str(&format!(
            "Stale: due for review since {}\n",
            timestamp_text(deadline)
        )),
        (Staleness::Malformed, Some(deadline)) => out.push_str(&format!(
            "Stale: `stale_after` is malformed ({}), so the concept counts as due for review\n",
            timestamp_text(deadline)
        )),
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_yaml::Mapping;

    fn lifecycle(yaml: &str) -> Lifecycle {
        let mapping: Mapping = serde_yaml::from_str(yaml).unwrap();
        Lifecycle::from_frontmatter(&mapping)
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap()
    }

    #[test]
    fn an_unverified_concept_says_so_in_one_line() {
        assert_eq!(
            explore_lines(&lifecycle("type: Rust Function"), now()),
            "Trust: unverified\n"
        );
    }

    #[test]
    fn verifications_before_the_last_change_are_counted_but_dont_count() {
        let lifecycle = lifecycle(
            "generated: {by: okf-rs/0.9.0, at: \"2026-03-01T00:00:00Z\"}\nverified:\n  - {by: human:ana, at: \"2026-02-01T00:00:00Z\"}\n",
        );
        assert_eq!(
            explore_lines(&lifecycle, now()),
            "Trust: unverified (1 verification before the last change)\n"
        );
    }

    #[test]
    fn the_latest_verification_that_gives_the_tier_is_named() {
        let reviewed = lifecycle(
            "generated: {by: okf-rs/0.9.0, at: \"2026-03-01T00:00:00Z\"}\nverified:\n  - {by: \"human:bo\", at: \"2026-02-01\"}\n  - {by: \"human:ana\", at: \"2026-03-05\"}\n  - {by: \"process:ci\", at: \"2026-03-09T10:00:00Z\"}\n",
        );
        assert_eq!(
            explore_lines(&reviewed, now()),
            "Trust: human-reviewed, verified by human:ana at 2026-03-05T00:00:00Z\n"
        );
        assert!(!is_current(&reviewed, &reviewed.verified[0]));
        assert!(is_current(&reviewed, &reviewed.verified[1]));

        let confirmed = lifecycle(
            "verified:\n  - {by: \"process:ci\", at: \"2026-03-09T10:00:00Z\"}\n  - {by: \"team:qa\", at: \"2026-03-10T10:00:00Z\"}\n",
        );
        assert_eq!(
            explore_lines(&confirmed, now()),
            "Trust: machine-confirmed, verified by team:qa at 2026-03-10T10:00:00Z\n"
        );
    }

    #[test]
    fn status_and_staleness_are_shown_only_when_they_say_something() {
        let deprecated = lifecycle(
            "status: deprecated\nsuperseded_by: /functions/new.md\nstale_after: \"2026-06-01T00:00:00Z\"\n",
        );
        assert_eq!(
            explore_lines(&deprecated, now()),
            "Trust: unverified\nStatus: deprecated, superseded by /functions/new.md\nStale: due for review since 2026-06-01T00:00:00Z\n"
        );
        let malformed = lifecycle("status: stable\nstale_after: soon\n");
        assert_eq!(
            explore_lines(&malformed, now()),
            "Trust: unverified\nStale: `stale_after` is malformed (soon), so the concept counts as due for review\n"
        );
        let fresh = lifecycle("stale_after: \"2027-01-01\"\n");
        assert_eq!(explore_lines(&fresh, now()), "Trust: unverified\n");
    }
}
