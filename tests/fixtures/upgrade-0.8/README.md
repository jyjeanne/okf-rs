# Upgrade fixtures: okf-rs 0.8.0 bundles

Starting points for the OKF v0.3 upgrade tests ([`docs/migration-okf-03.md`](../../../docs/migration-okf-03.md), §6.4 and §6.5). They are real bundles written by the released okf-rs 0.8.0 binary, not by a build of `main`.

| Path | What it is |
|---|---|
| `project-a/` | Source state A: a small Rust crate. okf-rs 0.8.0 generated the bundles from it |
| `project-b/` | Source state B: what the upgrade tests run okf-rs 0.9 on (see "State B" below) |
| `v08-plain/` | The bundle okf-rs 0.8.0 writes for state A, byte for byte |
| `v08-edited/` | `v08-plain/` plus the hand edits listed below |
| `generate-v08-plain.sh` | Regenerates `v08-plain/` from `project-a/` |
| `.ignore` | Keeps these Rust sources out of okf-rs's scan of this repository |
| `.gitattributes` | Turns off line-ending conversion, so the bundles stay byte-identical on every checkout |

## Rules for tests

- Copy a project and a bundle to a temporary directory before using them. Tests change files, need their own git repository, and must not pick up the `.ignore` here.
- Never edit `v08-plain/` by hand. Regenerate it with the script.
- `v08-edited/` must upgrade without stopping. Cases that have to stop are made by the tests on copies: an ambiguous relative path, invalid YAML, an edited 0.8 body, an unreadable source file, an excluded source.

## Provenance

- **Binary:** `okf-rs-x86_64-pc-windows-msvc.zip` from the [`0.8.0` release](https://github.com/jyjeanne/okf-rs/releases/tag/0.8.0).
  - SHA-256 of the zip: `5e520b275d344dd031384b89a8174719bc1860433c7498a75390cbaba654f3a3`. This matches the release's `.sha256` file.
  - SHA-256 of `okf-rs.exe`: `9b7e89ac3a14cf06baf1b26f675576d73ae6da005abc1ab53ec34aeb556d2d46`.
  - `okf-rs --version` prints `okf-rs 0.8.0`.
- **Generated on:** 2026-12-04, on Windows x86_64.
- **Command:** `bash tests/fixtures/upgrade-0.8/generate-v08-plain.sh <path-to-okf-rs.exe>`.
  - The script copies `project-a/` into a temporary git repository and commits it with a fixed author, committer and date (`okf-rs fixtures <fixtures@example.invalid>`, `2026-11-01T12:00:00Z`). The state A commit is therefore always `5c534051b82d0d2ef975f4365b9d19eb8800ca00`, which okf-rs 0.8.0 records as the root index's `source_revision`.
  - The script then runs `okf-rs generate --no-cache --output knowledge .`.
  - Two runs produced byte-identical output.
- **Result:** 12 concepts: 1 package, 3 modules, 1 struct, 6 functions and 1 method.

What okf-rs 0.8.0 `validate` reports:

- `v08-plain/`: no issues.
- `v08-edited/`: three warnings, exit 0. They are the `team:platform` and `team:ops` actors, which 0.8 doesn't recognize (OKF 0.3 does), and `notes/design.md` being orphaned.

## Hand edits in `v08-edited/`

Each edit is what a person might have added to a 0.8 bundle. Every edit is placed where a person would put it, sometimes between keys okf-rs owns, so the merge has to deal with interleaved entries.

| # | File | Edit | Used by |
|---|---|---|---|
| E1 | `index.md` | `title`, `description` and `license` after the generated keys, with a comment above `license` | U3 |
| E2 | `functions/src/config/parse_config.md` | `description` right after `title`. Inside `generated`, a comment and `x-acme-review-run: 4812`. After `relationships`: `status: stable`, `stale_after: 2027-06-30`, the unknown key `owner: team:platform`, a comment with `x-acme-review: REV-142`, and `verified` with a `human:` and a `team:` event | U1, U2, U3 |
| E3 | `functions/src/config/parse_config_legacy.md` | `status: deprecated`, the absolute `superseded_by: /functions/src/config/parse_config.md`, and a `human:` verification | U1, U2, U7 |
| E4 | `functions/src/config/normalize_key.md` | A `human:` verification. The function is removed in state B | U15 |
| E5 | `functions/src/legacy/log_start.md` | `x-acme-owner: ops` and a `team:` verification. The whole source file is deleted in state B | U15 |
| E6 | `notes/design.md` (new) | A hand-written note, not written by okf-rs, that uses the keys `resource` (a URL) and `visibility`, and links to a concept with a file-relative link | U5 |

`diff -r v08-plain v08-edited` shows exactly these edits.

## State B

Compared with state A, `project-b/`:

- deletes `src/legacy.rs`, and removes `pub mod legacy;` and the `legacy::log_start` call from `src/lib.rs`;
- removes the private function `normalize_key` from `src/config.rs` and inlines its body into `parse_config`;
- adds the public function `load_config_from_env` to `src/config.rs`.

What the 0.9 upgrade of `v08-edited/` on state B should produce:

| Concept | In state B | Expected |
|---|---|---|
| `functions/src/config/parse_config` | Body changed | Regenerated. E2 is kept byte for byte |
| `functions/src/config/parse_config_legacy` | Unchanged | Regenerated. E3 is kept |
| `functions/src/run` | Body changed | Regenerated |
| `functions/src/config/normalize_key` | Removed | `removed` tombstone without `superseded_by`. E4 is kept |
| `functions/src/legacy/log_start`, `functions/src/legacy/banner`, `modules/src/legacy` | Source file deleted | `removed` tombstones. E5 is kept on `log_start` |
| `functions/src/config/load_config_from_env` | New | Generated normally |
| `packages/upgrade-fixture`, `modules/src`, `modules/src/config`, `classes/src/config/Config`, `functions/src/config/Config/validate` | Unchanged | Regenerated |
| `notes/design.md` | Not written by okf-rs | Unchanged, including `resource` and `visibility` (E6) |
| `index.md` | — | Declares `okf_version: "0.3"`. E1 is kept, and `generator_name`, `generator_version` and `source_revision` are gone |
