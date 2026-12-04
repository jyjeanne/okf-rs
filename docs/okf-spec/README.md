# OKF specification snapshot

`SPEC-v0.3.md` is an unmodified copy of the OKF v0.3 specification. It is the text the OKF v0.3 migration ([`docs/migration-okf-03.md`](../migration-okf-03.md)) implements, and the source of every section number (§n) in okf-rs documentation.

| | |
|---|---|
| Repository | [`open-knowledge-format/open-knowledge-format`](https://github.com/open-knowledge-format/open-knowledge-format) |
| File | `SPEC.md` |
| Commit | `527e81aff55992be21507e97004286789126f88c` (2026-11-18, the latest commit to touch `SPEC.md` when it was pinned on 2026-12-04) |
| SHA-256 of `SPEC-v0.3.md` | `ea695a16e6ec6ad07e78061ea4bd802d39b8de79caa9b7626d89981b19c2eb36` |
| License | Apache License 2.0, copied unmodified as [`LICENSE.md`](LICENSE.md) |

The pinned commit is also recorded in the `okf_specification` block of [`docs/specification.md`](../specification.md). okf-rs doesn't follow upstream `main`. Moving to a newer commit is a deliberate change to both this snapshot and that block.

To check the snapshot against upstream:

```sh
git clone https://github.com/open-knowledge-format/open-knowledge-format.git
git -C open-knowledge-format show 527e81aff55992be21507e97004286789126f88c:SPEC.md | cmp - docs/okf-spec/SPEC-v0.3.md
```

The historical v0.2 text, which okf-rs 0.8 and earlier implement, is not copied here. It is [`okf/SPEC.md` in `GoogleCloudPlatform/knowledge-catalog` at `3fcbb9f`](https://github.com/GoogleCloudPlatform/knowledge-catalog/blob/3fcbb9f/okf/SPEC.md).
