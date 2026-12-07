# OKF v0.3 migration: okf-rs 0.8.0 baseline

The reference point that the OKF v0.3 migration ([`docs/migration-okf-03.md`](../../docs/migration-okf-03.md), §6.7) is measured against. D4 to D6 add a read of every existing output file, and D12 adds a full staging copy of the bundle on every `generate`. Compare against these numbers on the same machine.

Recorded on 2026-12-04 with the released okf-rs 0.8.0 binary (`okf-rs-x86_64-pc-windows-msvc.zip` from the `0.8.0` GitHub release; SHA-256 of `okf-rs.exe`: `9b7e89ac3a14cf06baf1b26f675576d73ae6da005abc1ab53ec34aeb556d2d46`), run on this repository at `10e0238`. The crate sources there are identical to tag `v0.8.0`.

Machine: Intel Core Ultra 7 265H (16 cores), 31 GB RAM, SSD, Windows 11.

| Measure | Command | Result |
|---|---|---|
| Cold `generate` | `okf-rs generate --no-cache --output <tmp>/knowledge .` | 4.42 s, 4.43 s, 4.34 s (median 4.42 s). 1,448 concepts from 59 files, 1,453 files written |
| `validate` | `okf-rs validate <tmp>/knowledge` | No issues, exit 0, 0.31 s. `--ci`: exit 0 |
| Determinism | `okf-rs generate --check-determinism .` | Byte-identical across 2 runs, exit 0, 10.7 s |

Concepts by kind: 18 packages, 59 modules, 116 structs, 23 enums, 1,086 functions, 146 methods.

Times are wall-clock times from bash's `time` builtin. They include process start. `tests/fixtures/upgrade-0.8/` is excluded from the scan by its `.ignore` file, and the run confirmed that no fixture concept appears in the bundle.

## Repeating it

From the repository root, with `BIN` pointing to the binary under test:

```sh
TIMEFORMAT='wall %R s'
for i in 1 2 3; do rm -rf /tmp/okf-baseline; time "$BIN" generate --no-cache --output /tmp/okf-baseline .; done
time "$BIN" validate /tmp/okf-baseline
"$BIN" validate --ci /tmp/okf-baseline
time "$BIN" generate --check-determinism .
```

For 0.9, add a warm run (an existing bundle at `--output`). That's the case where D4's merge and D12's staging copy cost the most.
