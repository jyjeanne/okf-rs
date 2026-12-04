---
type: Rust Function
title: parse_config
description: Reads `key = value` lines. Unknown keys are ignored, and `retries` defaults to 3.
resource: src/config.rs#L20-L39
generated:
  by: okf-rs/0.8.0
  # Set by the review bot when it last checked this concept.
  x-acme-review-run: 4812
relationships:
  calls:
  - target: functions/src/config/normalize_key
    resolved_by: tree-sitter
    confidence: exact
  called_by:
  - target: functions/src/config/parse_config_legacy
    resolved_by: tree-sitter
    confidence: exact
  - target: functions/src/run
    resolved_by: tree-sitter
    confidence: exact
status: stable
stale_after: 2027-06-30
owner: team:platform
# Review ticket for the parsing rules.
x-acme-review: REV-142
verified:
  - by: human:reviewer-a
    at: "2026-11-02T09:30:00Z"
  - by: team:platform
    at: "2026-11-03T14:00:00Z"
---

# Signature

`pub fn parse_config(text: &str) -> Result<Config, String>`

# Calls

- [normalize_key](../../../functions/src/config/normalize_key.md)

# Called by

- [parse_config_legacy](../../../functions/src/config/parse_config_legacy.md)
- [run](../../../functions/src/run.md)