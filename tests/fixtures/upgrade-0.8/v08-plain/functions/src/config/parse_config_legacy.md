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
---

# Signature

`pub fn parse_config_legacy(text: &str) -> Result<Config, String>`

# Calls

- [parse_config](../../../functions/src/config/parse_config.md)