---
type: Rust Function
title: parse_config_legacy
resource: src/config.rs#L42-L45
generated:
  by: okf-rs/0.8.0
relationships:
  calls:
  - target: functions/src/config/parse_config
    resolved_by: tree-sitter
    confidence: exact
status: deprecated
superseded_by: /functions/src/config/parse_config.md
verified:
  - by: human:reviewer-a
    at: "2026-11-02T09:45:00Z"
---

# Signature

`pub fn parse_config_legacy(text: &str) -> Result<Config, String>`

# Calls

- [parse_config](../../../functions/src/config/parse_config.md)