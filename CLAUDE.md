# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

<!-- okf-rs:begin -->
@AGENTS.md
<!-- okf-rs:end -->

`okf-rs init` rewrites only the lines between the `okf-rs:begin`/`okf-rs:end` markers here, in `AGENTS.md`, and in `.github/copilot-instructions.md`. Keep hand-written content outside the markers. The generated section comes from `crates/okf-generator/src/agents.rs`.

## Commands

Rust 2021 workspace on the stable toolchain (there is no `rust-toolchain` file). It builds two binaries: `okf-rs` (crate `okf-cli`) and `okf-mcp` (crate `okf-mcp`).

- Build: `cargo build --workspace --locked` (CI always uses `--locked`; `Cargo.lock` is committed)
- Release binary: `cargo build --release` → `target/release/okf-rs`
- Test all: `cargo test --workspace --locked` (CI runs it on Linux, macOS, and Windows)
- Single test: `cargo test -p <crate> <name_filter>`, e.g. `cargo test -p okf-graph cycle`
- Integration tests (CLI end-to-end): `cargo test -p okf-cli --test e2e`. These run the built `okf-rs` binary against fixtures in `tests/fixtures/`. The `--lsp` cases (here and in `okf-lsp` and `okf-analyzer`) are skipped without a message when no working `rust-analyzer` is on `PATH`, so install it (`rustup component add rust-analyzer rust-src`) to exercise them. CI installs both on every OS and fails if `rust-analyzer` doesn't run.
- Lint + format (required before a PR; clippy runs only on the Linux CI job): `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings`
- Security: `cargo audit` (CI job; ignores are listed in `.cargo/audit.toml` with reasons)

`knowledge/` and `.okf-cache.json` are generated and gitignored. Run `cargo run -p okf-cli -- generate` (or `okf-rs generate`) before using `search`, `graph`, or `validate`, and again after source changes.

Releases are cut by running the manual `prepare-release.yml` workflow, which bumps the workspace version and pushes a `vX.Y.Z` tag. The tag triggers `release.yml`, which puts `docs/release-notes/<version>.md`, when there is one, before the notes GitHub generates.

## Architecture

`okf-rs` turns source code into an OKF bundle (markdown + YAML frontmatter) and exposes it for querying. The pipeline runs in one direction; the read-side tools never re-analyze source.

1. **Scanning**: `okf-core` discovers files (respecting `.gitignore`) and detects their language. It also holds `okf.toml` config and the git helpers used by `diff`, `impact`, and `review`.
2. **Extraction**: `okf-tree-sitter` has one module per language (Rust, Python, TypeScript/JavaScript, Go, Java, C#, PHP, Kotlin, Swift, C++). Each module returns a file's concepts and raw call candidates as `okf-parser` types. `okf-parser` is the shared `Concept`/relationship model, and its `read_bundle` loads a bundle back from disk. It also holds the OKF 0.3 reading rules every other crate should use instead of parsing files themselves: `bundle` (walker and file classification), `frontmatter`, `path` (link and path-field resolution), `timestamp`, `values` (the §11.2 empty and single-value rules), `lifecycle` (trust tiers, status, staleness) and `version`.
3. **Analysis**: `okf-analyzer` resolves call candidates project-wide into `Calls`/`CalledBy` edges. Rust receiver typing is in `receiver.rs`, and `--lsp` disambiguation goes through `okf-lsp` (`lsp.rs`). It also keeps the content-hash cache (`cache.rs`) behind `.okf-cache.json`.
4. **Graph**: `okf-graph` holds the call graph and answers cycle, path, reachability, and API-surface queries. `okf-arch` adds layers, domains, patterns, and features on top of the package dependency graph.
5. **Output**: `okf-generator` writes the bundle to `knowledge/` and the agent entry files. `okf-docs` renders HTML, Markdown, PDF, GraphML, and Obsidian output. Both share traversal helpers from `okf-render`. `okf-validator` checks conformance, and `okf-dita` exports to DITA or imports a DITA corpus.
6. **Read side**: `okf-query` is the one query layer that both `okf-cli` and `okf-mcp` call, built on `okf-search` and `okf-graph`. Add new queries there, not in one front end, so the CLI and MCP results stay identical. Its JSON documents (`okf-explore/2`, `okf-plan-change/1`, ...) are contracts pinned by golden files in `tests/fixtures/json-contracts/` and `tests/fixtures/plan-change/`: a change to their shape needs a new schema version (`docs/OKF_Agent_Integration_Spec_EN_v1.md`, §4.4). Trust tiers and staleness come from `okf_parser::lifecycle`. `okf-enrich` adds optional LLM descriptions and embedding search through any OpenAI-compatible endpoint. `okf-watch` reruns generation on file changes.
7. **Entry points**: `okf-cli` (binary `okf-rs`, all in `src/main.rs`) wires these together. `okf-mcp` serves the same queries over stdio.

The bundle on disk is the contract between the write side (`generate`) and the read side (`search`, `graph`, `validate`, `mcp`). Changes to one side should be checked against the other, and the e2e tests in `crates/okf-cli/tests/e2e.rs` and `crates/okf-cli/tests/upgrade.rs` cover that path. Bundles are OKF 0.3 only. Every reader calls `okf_parser::version::require_v03` (or `require_not_legacy` in `validate`), and okf-rs's own keys are named in `okf_parser::keys` (`x-okf-rs-*`). Never read the okf-rs 0.8 names (`resource`, `relationships`, `visibility`, `generator_name`) outside the generator's upgrade path.

`generate` merges into the existing bundle instead of overwriting it (`docs/decisions.md`, D4 and D12). Keys and comments okf-rs doesn't own are kept byte for byte. Anything it can't keep safely (invalid YAML, an edited body, a file it didn't write) stops the run before anything is written. The new bundle is built in a staging directory and swapped in. The merge is in `crates/okf-generator/src/merge.rs`, the problem report in `problems.rs`, and the swap and its `OKF_RS_FAULT` hooks (debug builds only) in `swap.rs`.

A concept missing from the scan becomes a tombstone (`status: deprecated`, `x-okf-rs-retired`) instead of being deleted (D6, `retire.rs`). Nothing is retired after a scan with a failed file, or when the bundle's `source_revision` isn't an ancestor of `HEAD`, and readers leave tombstones out (`okf_parser::bundle::is_tombstone`). `generate --prune` deletes them.

Generation must be deterministic: the same source has to give byte-identical output whether or not the cache is used. okf-rs reads the wall clock only for `generated.at` of a concept whose content changed in a file with uncommitted changes. `SOURCE_DATE_EPOCH` replaces the clock, and committed files use their last commit time (D5). `okf-rs generate --check-determinism` tests this with one clock shared by all its runs.

Design context: `docs/specification.md` (crate responsibilities), `docs/OKF_Agent_Integration_Spec_EN_v1.md` (the `plan-change` and versioned JSON output contracts used by agents), `ROADMAP.md`, and `docs/improvement-plan*.md`. `okf-server` is planned but not built.
