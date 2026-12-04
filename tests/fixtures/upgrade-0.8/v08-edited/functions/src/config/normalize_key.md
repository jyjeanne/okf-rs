---
type: Rust Function
title: normalize_key
resource: src/config.rs#L47-L49
visibility: private
generated:
  by: okf-rs/0.8.0
relationships:
  called_by:
  - target: functions/src/config/parse_config
    resolved_by: tree-sitter
    confidence: exact
verified:
  - by: human:reviewer-b
    at: "2026-11-04T10:00:00Z"
---

# Signature

`fn normalize_key(key: &str) -> String`

# Called by

- [parse_config](../../../functions/src/config/parse_config.md)