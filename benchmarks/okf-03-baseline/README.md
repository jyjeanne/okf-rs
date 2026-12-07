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

## okf-rs 0.9 against 0.8.0

Recorded on 2026-12-07 on the same machine, for the release check of the migration plan (§6.7). Both binaries were built from source with rustc 1.99.1 (`cargo build --release -p okf-cli --locked`): 0.8.0 from `10e0238`, and 0.9.0-dev from branch `okf-03/pr5-trust-and-release` on top of `e9b45b6`. Both ran on a checkout of `10e0238`, so they read the same 59 files and write the same 1,448 concepts. The two binaries ran alternately, five times each, and the table gives the median. This session's machine was slower than the day of the baseline above (0.8.0 cold: 5.01 s here, 4.42 s there), so compare within the table only.

| Measure | 0.8.0 | 0.9 | Change |
|---|---|---|---|
| Cold `generate --no-cache` into a new output | 5.01 s | 5.45 s | +9% |
| Warm `generate`, nothing changed | 5.05 s | 1.13 s | −78% |
| Warm `generate` after a change to one file | 4.68 s | 6.58 s | +41% |
| `watch`, from a change to one file to its `Regenerated` line (300 ms debounce included, 4 cycles) | 7.45 s | 6.92 s | −7% |
| `validate` | 0.45 s | 0.49 s | |
| `generate --check-determinism` (one run) | 12.2 s | 12.1 s | |
| Bundle size (apparent) | 1,738,706 bytes | 2,087,163 bytes | +20% |

Both bundles have 1,453 files. `validate` reports no issue on either, and `--check-determinism` passes for both.

What explains the differences:

- **Nothing changed**: 0.9 compares what it would write with the bundle and writes nothing, where 0.8.0 rewrote every file. Most `watch` wake-ups and CI reruns are this case.
- **One file changed**: 0.9 reads every existing file to merge it (D4), writes a complete new bundle in a staging directory, checks it against the conformance rules, swaps it in and deletes the previous one (D12). 0.8.0 overwrote the files in place. Deleting a bundle copy takes 0.5 s on this machine and `validate --conformance` 0.3 s. The rest is reading the existing files and creating 1,453 new files rather than overwriting them. This is the cost of D12's guarantee that a failed or interrupted run leaves the bundle as it was (§7, "Staging costs time and disk").
- **Cold**: no existing bundle to merge, but still the staging write, the conformance check and the per-file commit times for `generated.at` (D5).
- **Size**: the fingerprint, body hash and `generated.at` of each concept, and the provenance of each relationship.
- **Disk**: during a run that changes anything, the staging copy and the bundle both exist, so a run needs room for about twice the bundle.

`watch` came out slightly faster with 0.9, even though one regeneration with a changed file is slower on the command line. The cause wasn't investigated. Its cycle times vary by about a second, so read the `watch` row as "no slower", not as a gain.
