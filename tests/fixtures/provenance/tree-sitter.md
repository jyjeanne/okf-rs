---
type: Rust Function
title: verify_token
x-okf-rs-source: src/auth.rs#L4
x-okf-rs-relationships:
  calls:
    - target: functions/auth/decode_jwt
      resolved_by: tree-sitter
      confidence: exact
---

# Signature

`fn verify_token(token: &str) -> bool`

# Calls

- [decode_jwt](decode_jwt.md)
