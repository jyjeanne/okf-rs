---
type: Rust Function
title: log_start
resource: src/legacy.rs#L4-L6
generated:
  by: okf-rs/0.8.0
relationships:
  calls:
  - target: functions/src/legacy/banner
    resolved_by: tree-sitter
    confidence: exact
  called_by:
  - target: functions/src/run
    resolved_by: tree-sitter
    confidence: exact
---

# Signature

`pub fn log_start(name: &str)`

# Calls

- [banner](../../../functions/src/legacy/banner.md)

# Called by

- [run](../../../functions/src/run.md)