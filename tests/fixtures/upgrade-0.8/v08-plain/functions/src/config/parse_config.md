---
type: Rust Function
title: parse_config
resource: src/config.rs#L20-L39
generated:
  by: okf-rs/0.8.0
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
---

# Signature

`pub fn parse_config(text: &str) -> Result<Config, String>`

# Calls

- [normalize_key](../../../functions/src/config/normalize_key.md)

# Called by

- [parse_config_legacy](../../../functions/src/config/parse_config_legacy.md)
- [run](../../../functions/src/run.md)