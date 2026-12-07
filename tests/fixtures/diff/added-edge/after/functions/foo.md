---
type: Rust Function
title: foo
x-okf-rs-source: src/lib.rs#L1
x-okf-rs-relationships:
  calls:
    - target: functions/bar
      resolved_by: tree-sitter
      confidence: exact
    - target: functions/baz
      resolved_by: tree-sitter
      confidence: exact
---

# Signature

`fn foo()`
