---
type: Rust Function
title: run
resource: src/lib.rs#L10-L15
generated:
  by: okf-rs/0.8.0
relationships:
  calls:
  - target: functions/src/config/parse_config
    resolved_by: tree-sitter
    confidence: exact
  - target: functions/src/config/Config/validate
    resolved_by: tree-sitter
    confidence: exact
  - target: functions/src/legacy/log_start
    resolved_by: tree-sitter
    confidence: exact
---

# Signature

`pub fn run(text: &str) -> Result<Config, String>`

# Calls

- [parse_config](../../functions/src/config/parse_config.md)
- [validate](../../functions/src/config/Config/validate.md)
- [log_start](../../functions/src/legacy/log_start.md)