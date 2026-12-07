---
type: Rust Function
title: verify_token
description: Checks a bearer token and returns its claims.
tags:
  - auth
generated:
  by: okf-rs/0.9.0
  at: "2026-03-01T00:00:00Z"
verified:
  - by: human:ana
    at: "2026-02-01T09:00:00Z"
  - by: process:nightly-check
    at: "2026-03-02T02:00:00Z"
  - by: human:bo
    at: "2026-03-05"
status: draft
stale_after: "2026-06-01T00:00:00Z"
x-okf-rs-source: src/auth.rs#L4-L12
x-okf-rs-relationships:
  calls:
    - target: functions/auth/decode_jwt
      resolved_by: tree-sitter
      confidence: exact
---

# Signature

`pub fn verify_token(token: &str) -> Result<Claims, AuthError>`

# Calls

- [decode_jwt](decode_jwt.md)
