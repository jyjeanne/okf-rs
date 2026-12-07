# okf-rs

«A fast, open-source Rust toolkit for generating, validating and serving Open Knowledge Format (OKF) knowledge bases from source code.»

## Vision

"okf-rs" aims to become the reference Rust implementation of the Open Knowledge Format ecosystem for software projects.

Unlike traditional documentation generators, "okf-rs" extracts semantic knowledge from a codebase and produces a portable OKF bundle that can be consumed by AI assistants, IDEs, documentation systems, and developer tools.

The project follows four principles:

- Open — Produce standard OKF bundles.
- Fast — Native Rust performance with parallel analysis.
- Deterministic — Generate identical output for identical source code.
- AI-ready — Create structured knowledge without requiring an LLM.

---

## About the Open Knowledge Format (OKF)

The Open Knowledge Format is an open, vendor-neutral specification for representing metadata, context, and curated knowledge in a way that is equally readable by humans and parseable by AI agents. It formalizes the "knowledge as a living wiki" pattern: a shared library of files that both people and LLMs can read, cross-reference, and keep up to date over time. "okf-rs" targets [OKF v0.3](okf-spec/SPEC-v0.3.md), declared per bundle via `okf_version: "0.3"` in the bundle root's `index.md` frontmatter.

Key characteristics of the OKF standard that "okf-rs" targets:

- **Concepts as files** — Each unit of knowledge (a module, a class, a function, a metric, an API, …) is one markdown file with a YAML frontmatter header and a markdown body.
- **One required field** — The frontmatter's only mandatory key is `type`. Everything else (`title`, `description`, `resource`, `tags`, …) is optional, which keeps the format minimally opinionated about content models.
- **Bundle as a directory** — An OKF bundle is a directory of concept files, typically grouped by kind (`modules/`, `functions/`, `apis/`, …), with optional `index.md` files for progressive disclosure and optional `log.md` files for chronological change history.
- **Graph via links** — Concepts reference each other through ordinary markdown links; the directory structure implies parent/child relationships while cross-links create a richer graph on top of the filesystem hierarchy.
- **Just files, just markdown** — A bundle is readable in any editor, renders natively on GitHub, is indexable by any search tool, and ships as a plain tarball or git repository — no proprietary runtime, database, or SDK is required to read or write it.
- **Producer/consumer independence** — The format is the contract, not the tooling. A human-authored bundle can be consumed by an AI agent, a metadata pipeline can feed a visualizer, and one LLM can synthesize knowledge that another LLM later queries — each side is free to swap implementations.
- **Format, not platform** — OKF is not tied to any cloud provider, database, model vendor, or agent framework, which is what "okf-rs" means by "Open" in its own design principles.
- **Trust, provenance, and lifecycle** — The optional `generated`, `verified`, `sources`, `status`, `superseded_by` and `stale_after` frontmatter families make "who produced this," "who confirmed it," and "is it still current" answerable without leaving the frontmatter. `okf-rs` fills in `generated` (the `okf-rs/<version>` actor, per the spec's actor convention, and the time of the last meaningful change) on every concept it emits, and keeps the rest, which people and other tools manage. A concept missing any of them is still fully valid. See [Trust and Lifecycle](#trust-and-lifecycle) for what okf-rs reads from them.

"okf-rs" applies this specification to source code: instead of documenting datasets and tables, it extracts packages, modules, types, functions, and their relationships from a codebase and emits them as a conformant OKF bundle. The spec also defines an `Attested Computation` concept type for sanctioned, verifiably-executed computations (BigQuery/dbt/Python queries and the like) — outside what static code extraction produces, so `okf-rs` doesn't generate it, but `okf-rs validate` recognizes and checks one if a bundle is hand-edited to include it.

### Specification baseline

okf-rs 0.9 implements OKF v0.3, and only v0.3 ([`decisions.md`](decisions.md), D11). It has no v0.2 reader, no v0.2 path resolution and no fallback to the okf-rs 0.8 key names. Every command refuses a bundle from okf-rs 0.8 or earlier (OKF 0.2) and says to run `okf-rs generate`, which rewrites it as OKF 0.3 and keeps what people added (see [Regenerating](#regenerating-an-existing-bundle) and the README's upgrade section). That upgrade is why 0.9 still recognizes the 0.8 key names in files okf-rs 0.8 wrote; okf-rs 0.10 drops them, so users upgrade through 0.9. [`docs/migration-okf-03.md`](migration-okf-03.md) records how the move was made. The v0.3 text okf-rs implements is pinned below, and an unmodified copy is kept in [`docs/okf-spec/SPEC-v0.3.md`](okf-spec/SPEC-v0.3.md):

```yaml
okf_specification:
  version: "0.3"
  repository: "open-knowledge-format/open-knowledge-format"
  path: "SPEC.md"
  commit: "527e81aff55992be21507e97004286789126f88c"
```

This block is project metadata, not an OKF field. Section numbers (§n) in okf-rs documentation refer to this text. okf-rs doesn't follow upstream `main`: moving to a newer commit is a deliberate change to this block and to the snapshot.

The historical v0.2 reference is [`okf/SPEC.md` in `GoogleCloudPlatform/knowledge-catalog` at `3fcbb9f`](https://github.com/GoogleCloudPlatform/knowledge-catalog/blob/3fcbb9f/okf/SPEC.md), the text okf-rs 0.8 and earlier were built against.

---

## Goals

- Generate an OKF knowledge base from any Git repository.
- Support multiple programming languages.
- Extract semantic relationships instead of plain text.
- Enable incremental updates.
- Integrate with modern AI coding assistants.
- Provide a reusable Rust library and CLI.

---

## Main Features

### Repository Analysis

- Recursive repository scanning
- Git-aware indexing
- Incremental updates
- Ignore ".gitignore"
- Workspace support (Cargo workspaces, npm/yarn workspaces, and other monorepos with multiple packages, aggregated into one bundle or one bundle per package)

Supported ecosystems:

- Rust
- Java
- Kotlin
- TypeScript
- JavaScript
- Python
- Go
- C#
- C/C++
- PHP
- Swift
- DITA XML (future)

---

### Semantic Extraction

Using Tree-sitter and Language Server Protocol (LSP), "okf-rs" extracts:

- Packages
- Modules
- Classes
- Traits
- Interfaces
- Structs
- Enums
- Functions
- Methods
- Variables
- Constants

Relationships:

- Imports
- Dependencies
- Call graph
- Inheritance
- Trait implementations
- Interface implementations
- Module hierarchy

---

### Knowledge Graph

Following the OKF convention, the graph is expressed directly in the bundle: directory structure encodes parent/child relationships (e.g. a module's functions live under it), and markdown links between concept files encode arbitrary cross-references (calls, implementations, dependencies). No separate database is required to reconstruct the graph — any OKF-aware tool can traverse it by following links.

Generate a semantic graph containing:

- Symbols
- References
- Ownership
- Dependencies
- API surface
- Cross-module links

Future enhancements:

- Architectural layers
- Domain boundaries
- Design patterns
- REST endpoints
- Database models
- Event flows

---

### OKF Generation

Produce an interoperable OKF bundle: a directory of markdown files with YAML frontmatter, one file per concept, following the Open Knowledge Format specification.

Example layout:

```
knowledge/
├── index.md
├── modules/
│   ├── index.md
│   └── auth.md
├── packages/
│   └── index.md
├── classes/
│   └── index.md
├── functions/
│   ├── index.md
│   └── verify_token.md
├── apis/
│   └── index.md
├── architecture/
│   └── index.md
├── glossary/
│   └── index.md
└── log.md
```

Each concept file contains a YAML frontmatter header plus a markdown body:

```yaml
---
type: Rust Function
title: verify_token
description: Validates a JWT and returns the decoded claims.
tags:
- auth
generated:
  by: okf-rs/0.9.0
  at: "2026-07-28T10:00:00Z"
x-okf-rs-source: src/auth/token.rs#L42-L58
x-okf-rs-fingerprint: sha256:4c1f…
x-okf-rs-body-hash: sha256:9a07…
x-okf-rs-relationships:
  calls:
  - target: functions/decode_jwt
    resolved_by: tree-sitter
    confidence: exact
---

# Signature
`fn verify_token(token: &str) -> Result<Claims, AuthError>`

# Calls
- [decode_jwt](../functions/decode_jwt.md)
- [check_expiry](../functions/check_expiry.md)

# Called by
- [authenticate_request](../functions/authenticate_request.md)
```

Bundles follow OKF v0.3, pinned in [`okf-spec/`](okf-spec/), and the bundle-root `index.md` declares `okf_version: "0.3"` next to `x-okf-rs-generator` (`name`, `version` and, in a git repository, `source_revision`). Only `type` is mandatory. `okf-rs` fills `title`, `tags` and `generated.by` and the body sections (signature, relationships) from static analysis, and cross-links concepts using regular markdown links so the bundle forms a navigable graph. Code extraction never writes a `description`. `generate --dita` fills it from each topic's `shortdesc`, and `generate --enrich` fills a missing one.

Keys okf-rs adds use the `x-okf-rs-` prefix, which OKF reserves for extensions ([`decisions.md`](decisions.md), D2 and D3):

- `x-okf-rs-source`: where the concept is defined, as `path#Lstart-Lend` relative to the project root. It isn't a path field (§6.2): it points into the source tree, not into the bundle.
- `x-okf-rs-relationships`: target concept ids by relation kind (`calls`, `called_by`, `imports`, `implements`, `inherits`, `depends_on`, `member_of`).
- `x-okf-rs-visibility: private`, only on concepts that aren't part of the public API.
- `x-okf-rs-fingerprint`: `sha256` over the concept's `type`, `title`, `description`, signature and source text with whitespace collapsed. Line numbers and relationships are left out, so moving code or gaining a caller isn't a change.
- `x-okf-rs-body-hash`: `sha256` over the body okf-rs wrote, with line endings converted to LF (see [Regenerating](#regenerating-an-existing-bundle)).
- `x-okf-rs-description-hash`: `sha256` over the `description` okf-rs wrote, only while the description is still that one (see [Regenerating](#regenerating-an-existing-bundle)).
- `x-okf-rs-retired: renamed | removed`, only on a tombstone, the file of a concept that is gone from the source (see [Retiring concepts](#retiring-concepts)).

`generated.at` is the time of the last meaningful change ([`decisions.md`](decisions.md), D5). When the fingerprint is unchanged, the existing `generated.at` is kept. Otherwise it is the committer date of the source file's last commit, if the file is tracked and has no uncommitted changes; else `SOURCE_DATE_EPOCH`, if set; else the current time, read once per run. So on a clean checkout `generate` never reads the clock, and its output is reproducible.

Every `x-okf-rs-relationships.<kind>` entry `okf-rs` writes also carries edge-level provenance and confidence — e.g. `{target: functions/decode_jwt, resolved_by: tree-sitter, confidence: exact}` instead of a bare target id. `resolved_by` names what produced the edge: `tree-sitter` for Tree-sitter's own unambiguous, project-wide name match, or the binary name of the language server that resolved it (`rust-analyzer`, `pyright-langserver`, ...) when `generate --lsp` disambiguated an otherwise-ambiguous call. `confidence` is `exact` (Tree-sitter, syntax-derived) or `semantic` (LSP-resolved) accordingly — the same distinction an earlier draft of this feature considered a separate `kind: syntax`/`kind: semantic` field for, folded into one field since `confidence` already carries it. `okf_parser::read_bundle` also accepts a bare target-id string in this position, for a hand-edited entry kept simple.

#### Regenerating an existing bundle

`generate` merges into the files it finds instead of overwriting them ([`decisions.md`](decisions.md), D4 and D12). It reads them as plain frontmatter, so this works over any bundle, including one from okf-rs 0.8 (OKF 0.2).

- okf-rs rewrites the keys it owns: `type`, `title`, `tags`, `generated.by`, `generated.at`, every `x-okf-rs-*` key and, in the root `index.md`, `okf_version`. It also rewrites the body.
- `description` is shared. okf-rs owns a description it wrote while it matches `x-okf-rs-description-hash`: a newer description from the source (a DITA `shortdesc`, or `--enrich`) replaces it, and without one it stays. A description equal to the source's counts as okf-rs's too, which covers bundles from okf-rs 0.8. Any other description is a person's, copied byte for byte with its comments, and the hash is dropped.
- Every other key is copied byte for byte, with the comments above it, after okf-rs's keys: `verified`, `status`, `superseded_by`, `stale_after`, `sources`, `x-` keys and unknown keys, at the top level and inside `generated`. In the root `index.md` that includes `title`, `description` and `license`, which okf-rs never writes. The comments above `generated` and on its key line are kept too. The comments of a key okf-rs owns go with that key.
- In a file from okf-rs 0.8, recognized by `generated.by` (or, for the root, `generator_name: okf-rs`), the 0.8 keys `resource`, `relationships` and `visibility` (root: `generator_name`, `generator_version`, `source_revision`) are dropped, since their content is regenerated under the new names. In any other file they are kept.
- okf-rs 0.8 wrote a concept named `log` to `log.md`, which OKF 0.3 reserves. Such a concept is now `log-2.md` (the next one `log-3.md`, and so on), and the upgrade moves what people added from the old file to the new one.

Before writing anything, `generate` collects every problem in the bundle and stops with a report listing all of them, leaving the bundle and `.okf-cache.json` untouched:

- frontmatter that isn't valid YAML;
- frontmatter that can only be merged by losing its comments (flow style, or an alias across entries), or any merge that would drop a comment okf-rs doesn't own;
- a body edited by hand since okf-rs wrote it, or a removed `x-okf-rs-body-hash`. `generate --discard-body-edits` overwrites such bodies and lists each one;
- a file okf-rs didn't write at a path where okf-rs writes a concept, a kind index or the root index;
- a file whose path differs only in case from one okf-rs writes, on a file system that tells them apart;
- in a file from okf-rs 0.8, a relative path in a path field (`superseded_by`, `sources[].resource`, ...), which OKF 0.2 and 0.3 read from different places.

The new bundle is built in `.<name>.okf-rs-staging` next to the output, with every file okf-rs didn't write copied in unchanged, and checked against the conformance rules. It then replaces the output by two renames, through `.<name>.okf-rs-previous`. So the output must be a directory okf-rs can rename: not a mount point, and on the same file system as its parent. A run that is killed leaves the old bundle or the new one, and the next `generate` cleans up or restores the previous bundle. If the output was created again in the meantime, it stops and asks which one to keep. The cache is written only after the swap. A run that would change nothing leaves the bundle alone.

While it works, `generate` holds a lock, `.<name>.okf-rs-lock` next to the output, so a second `generate` or `watch` on the same bundle stops at once. If a file in the bundle changes while the new one is being built, `generate` stops before the swap instead of dropping the change.

#### Retiring concepts

A concept that has a file in the bundle but is missing from the new scan isn't deleted. Its file becomes a tombstone ([`decisions.md`](decisions.md), D6), so the `verified` events and other keys people added survive the concept:

- the frontmatter is kept, `type` and `title` included. It gets `status: deprecated`, which replaces any other `status`, and `x-okf-rs-retired`: `renamed` when its source file was renamed and the concept is found in the new file, with `superseded_by: /<new id>.md`; `removed` otherwise;
- `x-okf-rs-source`, `x-okf-rs-relationships` and `x-okf-rs-fingerprint` are dropped. `generated.at` follows D5 for the source file: on a clean checkout, it is the time of the commit that last changed, deleted or renamed it;
- the body becomes a short "Deprecated" note that names the source file, or links to the new concept. The body guard applies first: a body edited by hand stops the run, and `--discard-body-edits` overwrites it.

okf-rs retires a concept only when it is sure the concept is gone:

- **The scan is complete.** Every source file and package manifest was read and parsed without error. A file that can't be read, can't be analyzed or has a syntax error is named in a warning, and nothing is retired anywhere in that run.
- **The history is known.** The root records the commit the bundle was generated from (`x-okf-rs-generator.source_revision`), and that commit is an ancestor of `HEAD`. After a branch switch or rewritten history, outside a git repository, or when the root records no commit, nothing is retired and `generate` warns. Renames are the ones `git diff --find-renames` reports between that commit and the working tree. A concept matches in the renamed file when it is the only one there with the same type and title, or, for a concept a file has only one of (its module), the only one with the same type. Concepts are never matched by similarity.
- **The source file was scanned.** When it still exists but this run didn't scan it (excluded by `.gitignore`, or a DITA topic in a run without `--dita`), the file is left as it is, and `generate` lists it.

A tombstone stays as it is on later runs. When its concept comes back, okf-rs regenerates the file and removes what retirement set: `x-okf-rs-retired`, the `superseded_by` of a `renamed` tombstone, and `status` while it says `deprecated`. A value a person set since is kept. The body guard applies to this rewrite too.

`generate --prune` deletes the file of every concept that is gone, tombstones included, and lists each one. It needs a complete scan. Files okf-rs didn't write are never deleted.

The upgrade from okf-rs 0.8 can't leave a file in the OKF 0.2 format, so it stops instead of leaving one alone. It stops on an incomplete scan, naming each file that failed, and on a concept whose source file still exists but isn't scanned, listing the files concerned. `--prune` deletes those. It finds a concept's source file from the 0.8 `resource` key. The 0.8 root stores the revision under a 0.8 key, so the upgrade has no ancestry check and no rename detection: every concept that is gone becomes a `removed` tombstone.

Tombstones aren't concepts of the code model: `read_bundle` leaves them out, and so do `search`, `graph`, `explore`, `docs`, MCP and the per-kind indexes. The validator doesn't report them as orphans.


#### Data safety

These guarantees hold for `generate`, `generate --enrich`, `watch` and the upgrade from okf-rs 0.8 ([`migration-okf-03.md`](migration-okf-03.md), §4.1):

- Keys people own keep their values, bytes and comments, or the run stops and says why.
- Unknown keys are never removed. The only keys okf-rs removes are its own 0.8 keys, only in files okf-rs 0.8 wrote, and their content is regenerated under the new names.
- Every problem is reported in one run, before anything is written.
- A failed or interrupted run leaves the previous bundle byte-identical, or the next run restores it.
- Files okf-rs didn't write are never changed or deleted.
- No concept file disappears except through `--prune`, which lists what it deletes.
- Nothing is retired after a partial scan, an extraction error or a failed run.
- A body edited by hand is never overwritten unless the user passes `--discard-body-edits`, and okf-rs lists each body it overwrites.

What isn't protected, by design:

- The bodies of files from okf-rs 0.8, on the upgrade run. They have no body hash, so okf-rs can't tell that someone edited them.
- The keys okf-rs owns, which it rewrites on every run: `type`, `title`, `tags`, `generated.by`, `generated.at` and `x-okf-rs-*`. Hand edits there, and the comments attached to them, are replaced.
- Tombstones that `--prune` deletes, with their `verified` history, because the user asked for it.
- Trust tiers. After the upgrade, a verification older than the concept's `generated.at` is kept but no longer counts (§5.3). That is v0.3's rule, not lost data.

`generate --check-fresh` regenerates over a copy of the bundle with the same merge and the same retirement rules, so a hand-written description or `verified` event isn't drift, and reports an OKF 0.2 bundle as stale. `generate --check-determinism` uses one clock for all its runs.

---

### Validation

Validate that a generated (or hand-edited) bundle is a conformant OKF bundle before it is committed, published, or consumed by an agent.

`okf-rs validate` applies the rules of OKF v0.3, as pinned in [`okf-spec/`](okf-spec/), and nothing from v0.2. Its checks fall into two classes ([`decisions.md`](decisions.md), D7):

- **Conformance**: what the OKF spec requires of any bundle, whoever wrote it. These rules live in `okf-parser` (`bundle::conformance`) so that every reader applies the same ones. A bundle that follows the spec has no conformance error, so `validate --conformance` never fails on a valid OKF bundle.
- **Quality**: what okf-rs expects of a bundle it can query well. A finding that means the bundle is broken is an error in a file okf-rs wrote and a warning in any other file, because a hand-written or third-party file isn't held to okf-rs's conventions. A file counts as okf-rs's when its `generated.by` is `okf-rs/<version>`. The root `index.md` and the per-kind `index.md` files also count when the root `index.md` names okf-rs in `x-okf-rs-generator.name`.

**Declared version.** okf-rs reads OKF 0.3 only ([`decisions.md`](decisions.md), D11). Every command that opens a bundle (`validate`, `search`, `graph`, `explore`, `coverage`, `docs`, `diff-bundles` and the MCP tools) first checks the root `index.md`'s `okf_version`, through `okf_parser::version::require_v03`:

- `"0.3"`: read.
- A version below 0.3, or a bundle with a concept file from okf-rs 0.8 or earlier: refused, with a message that says to run `okf-rs generate`, which rewrites the bundle as OKF 0.3 and keeps what people added.
- A version above 0.3, or a value that isn't `<major>.<minor>`: read as OKF 0.3, with a warning (§12). `validate` reports it as one conformance warning, so it never fails a run.
- No declared version: read only if the bundle passes the conformance rules. `validate` reports those errors instead of refusing.

`--conformance` and `--quality` run one class each, and `--all` (the default) runs both. Each finding is printed with its severity and class, as in `error[conformance]: <file>: <message>` or `warning[quality]: <file>: <message>`. The command fails when it reports any error, and when the path it is given isn't a directory or holds no `.md` file. With `--ci`, it also fails on an orphaned concept and on a missing root `index.md`. Both are quality findings, so `--ci` can't be combined with `--conformance`.

Conformance errors (§11.1):

- A frontmatter block that isn't UTF-8 text. A `.md` file without frontmatter that isn't UTF-8 is only a warning: it isn't a concept (§3.2)
- A frontmatter block that isn't closed, isn't valid YAML, has a duplicate key, or isn't a mapping (§4)
- Frontmatter on an `index.md` below the bundle root (§8) or on any `log.md` (§9)
- A `##` heading in a `log.md` that isn't a `YYYY-MM-DD` date (§9)

Conformance warnings, for values the spec tells a consumer to ignore or read in a reduced way (§11.2):

- A `.md` file with no frontmatter or no string `type`, which isn't a concept (§3.2)
- A `tags` item that isn't a string
- A `generated` that isn't a mapping or has no `by`, and an actor that is neither `<producer>/<version>` nor `<scheme>:<id>` (§7)
- A timestamp that is neither a `YYYY-MM-DD` date nor an RFC 3339 date-time (§5)
- A `verified` entry without `by` or `at`, which doesn't count toward trust (§5.2)
- An unknown `status`, a `superseded_by` that isn't one path to an existing concept or appears without `status: deprecated`, and a malformed `stale_after` (§5.4, §5.5)
- A `sources` entry without `resource` (§5.1), a `usage_count` that isn't a non-negative integer, and a `usage_window` without `from` and `to`
- An Attested Computation (§10) without `runtime` or `attester`, with a `parameters` entry that has no `name` or `type`, or with no computation: neither a `computation` path that resolves nor a fenced code block in a `Computation` section
- Root `index.md` metadata (§8.1): an `okf_version` that isn't a quoted `<major>.<minor>` string, a `title` or `description` that isn't a string, and a `license` that isn't a string or looks like a path that doesn't resolve
- `log.md` dates that aren't newest first (§9)

Quality checks:

- The bundle has a root `index.md` (always a warning)
- No two concepts have ids that differ only in case, which a case-insensitive file system can't hold
- No two concepts okf-rs wrote come from the same `x-okf-rs-source` (the same source symbol emitted twice). Modules and the symbols they contain are compared separately.
- `x-okf-rs-relationships` targets (`calls`, `called_by`, `imports`, `member_of`, ...) resolve to concepts in the bundle (external targets exempted), whether each target is written as a bare id or as a `{target, resolved_by, confidence}` mapping
- A `confidence` that isn't `exact`/`semantic`, or an explicitly empty `resolved_by`, on an `x-okf-rs-relationships` entry. A missing `resolved_by`/`confidence` isn't flagged, since it falls back to the same default a bare-string entry gets. A `resolver_version` without a resolver is always a warning.
- `calls`/`called_by` are symmetric bundle-wide: a `Calls` edge with no matching reverse `CalledBy` (or the reverse) is always a warning. This is the only relationship pair checked, since it's the only one written as two sides of the same edge.
- Markdown links (§6) resolve to files in the bundle. A link that leaves the bundle root is reported too, since a reader treats it as external and never follows it. A second link to the same Markdown file and anchor within one top-level section is redundant (always a warning). In a `log.md`, each `## YYYY-MM-DD` date is its own section. Links within a file (in-page anchors) and links to assets are never redundant.
- Every concept is reachable from the root `index.md` through links (an orphan is always a warning)

`okf-rs graph isolated` complements this with a call-graph-level check: concepts with no `Calls`/`CalledBy` edge in either direction — a different notion of "orphan" than index-reachability, since it looks at whether a concept actually participates in the call graph rather than whether it's linked into the bundle's narrative. `okf-rs coverage` reports content-completeness metrics (description/tag coverage, call-graph participation), and `okf-rs graph stats` reports topology metrics (per-kind concept counts, relationship edge counts by kind, and connected components of the `Calls`/`CalledBy` graph) — both distinct from `validate`'s pass/fail checks.

Validation is deterministic and fully offline, and is designed to run in CI (e.g. `okf-rs validate --ci`) to fail a pipeline on a broken bundle. Bundles from other producers can be checked with `okf-rs validate --conformance`, which holds them only to the spec. "Stale" here means broken by `validate`'s own checks (e.g. a dangling relationship target left behind by hand-editing); it does *not* mean "out of sync with the current source tree" — `validate` never re-reads source, so a bundle can be perfectly valid by every check above and still not reflect what the project's source currently looks like. `okf-rs generate --check-fresh` is the check for that: it re-analyzes the project and diffs the result against the bundle already on disk, reporting exactly which files are stale (or that everything's up to date) without writing anything itself — the tool for a project that commits its bundle to git and wants CI to catch a contributor who changed source without regenerating.

**Caveat: this determinism guarantee covers `validate` itself and the default, tree-sitter-only `generate` path — not a bundle produced with `generate --lsp`.** `--lsp` resolves ambiguous calls by querying a real language server (`rust-analyzer`, `pyright-langserver`, ...), whose answer can depend on that server's index state in the environment it ran in, not on source text alone. A bundle generated with `--lsp` on one machine and regenerated with `generate --no-cache` on a different (e.g. colder) CI runner can legitimately disagree on some `Calls` edges with no underlying source change — and `validate --ci` cannot yet distinguish that from a real regression (see [`ROADMAP.md`'s Phase 2 known limitations](../ROADMAP.md#phase-2--depth--integration-) for the concrete scenario, and the "Strengthen deterministic-build guarantees" item in the [AI-native platform maturity improvement plan](../ROADMAP.md#improvement-plan--ai-native-platform-maturity-community-feedback) for `generate --check-determinism`, the tool now shipped to actually check for this within one environment). Edge provenance (also shipped — see the "Record edge provenance" item in that same plan) records which resolver produced each edge, so a future diff could in principle tell "the edge set changed" apart from "the same edges are recorded, with a different resolver" — but that distinction isn't wired into `validate --ci`/`diff` yet; today's tooling still reports any content difference, including a `resolved_by` change alone, as one undifferentiated mismatch. Until it is, generate the bundle CI validates with the same `--lsp`/no-`--lsp` flags, in the same kind of environment, every time.

---

### Bundle Diffing

`okf-rs diff <ref-a> <ref-b>` compares the OKF bundle generated from two git refs (branches, tags, or commits) and reports:

- Concepts added, removed, or changed (by frontmatter and/or body content)
- Relationships added or removed (new/removed calls, imports, implementations)
- Moved or renamed concepts (tracked via source location changes)

This is primarily aimed at code review and CI: it lets a pull request show *knowledge*-level changes (new public API, removed function, changed call graph) rather than only line-level diffs, and lets agents watching a PR reason about what changed semantically.

---

### Documentation Generation

Generate documentation from the OKF bundle.

Formats:

- Markdown
- HTML
- DITA (planned)
- PDF (planned)

---

### Search Engine

Provide semantic search by:

- Symbol
- Package
- Module
- Type
- API
- Relationship
- Tag

Phase 1/2 search is exact/substring matching over these fields. Phase 3 adds a ranked, relevance-scored full-text index (via [Tantivy](https://github.com/quickwit-oss/tantivy), an embedded pure-Rust library — no new external runtime dependency) over concept names, signatures, descriptions, and body text, so a query can match on wording rather than only an exact identifier.

---

### Trust and Lifecycle

okf-rs reads the trust and lifecycle keys of every concept (§5.2 to §5.5) through one model, `okf_parser::lifecycle`. It writes only `generated`, and `status` and `superseded_by` on its tombstones; people and other tools manage the rest.

- **Trust tier** (§5.3). A `verified` event is current when its `at` is at or after `generated.at`. A bare mapping counts as a list of one, and an event without both `by` and a valid `at` never counts. No current event is `unverified`; current events from non-`human:` actors only are `machine-confirmed`; a current event from a `human:<id>` actor is `human-reviewed`. When `generated` is absent, every valid event is current, as §5.3 says. When `generated` has no `at`, okf-rs reads it the same way, which §5.3 doesn't cover. When `generated.at` can't be read, no event is current. A date-only value is the start of that day in UTC. Tiers are advisory.
- **Status** (§5.4). An absent `status` is `stable`. Any other value is shown as written. Tombstones, the `deprecated` files okf-rs keeps for concepts gone from the source, are left out of the code model, so every read command skips them. A concept a person marked `deprecated` stays in it.
- **Staleness** (§5.5). A concept is stale when `now` is at or after its `stale_after`. A value that can't be read counts as stale and is shown as written.

Where they show:

- `okf-rs coverage` (and the MCP `coverage` tool) counts the concepts in each trust tier and the stale ones.
- `explore` adds a `Trust:` line with the tier and the verification that gives it, a `Status:` line when the status isn't `stable` (with `superseded_by`), and a `Stale:` line when the concept is due for review.
- The JSON documents `okf-explore/2` and `okf-search-ranked/2` carry the same fields. Their contract is in [`OKF_Agent_Integration_Spec_EN_v1.md`](OKF_Agent_Integration_Spec_EN_v1.md), §4.4.

Search and graph results don't filter or reorder by trust or status yet, and don't follow `superseded_by`. That is part of Milestone B of the migration plan.

---

### MCP Server

Expose repository knowledge through the Model Context Protocol.

Example queries:

- Explain this module.
- Show callers of this function.
- Find REST endpoints.
- Find architectural violations.
- List public APIs.

The breadth of answerable queries grows with the roadmap: symbol, call-graph, and API-surface queries are available as soon as the MCP server ships (Phase 2); queries that depend on architecture extraction or REST-endpoint detection (e.g. "find architectural violations") become available once that analysis lands (Phase 3).

---

### AI Agent Compatibility

Because an OKF bundle is just markdown with YAML frontmatter, it is readable out of the box by any AI coding agent that can read files in a repository — no plugin or proprietary integration required. "okf-rs" additionally targets first-class integration with the major agentic coding tools:

- **Claude Code** — "okf-rs" ships an MCP server (`okf-mcp`) that Claude Code can register to query the knowledge graph directly (symbols, callers, APIs, architecture) instead of re-reading raw source. `okf-rs init` can also generate/update a `CLAUDE.md` entry point that points to the `knowledge/` bundle, and the bundle's `index.md` files are designed for the same "progressive disclosure" pattern Claude Code uses with its own memory and skills files.
- **GitHub Copilot CLI** — The MCP server is transport-agnostic, so the same `okf-mcp` process can be registered as a Copilot CLI MCP tool, giving Copilot access to call graphs, trait/interface implementations, and module hierarchy without needing repository-wide context windows. `okf-rs` can also emit a `.github/copilot-instructions.md` stub referencing the bundle for agents that only read custom-instructions files.
- **opencode** — As an open, model-agnostic agent, opencode consumes both MCP servers and plain-file context; "okf-rs" supports opencode the same way as Claude Code (MCP server) and can generate an `AGENTS.md` entry point, the emerging cross-tool convention opencode and other agents look for.
- **Any other MCP-capable or file-reading agent** — Since OKF is a format, not a platform, no agent-specific code is required for baseline compatibility. Agents that support the Model Context Protocol get live, queryable access via `okf-mcp`; agents that only read files get a browsable, linkable bundle plus optional `CLAUDE.md` / `AGENTS.md` pointers generated by `okf-rs init`.

`AGENTS.md` is the single source of truth for the generated section, and `CLAUDE.md` gets a one-line `@AGENTS.md` import rather than a duplicate copy. This matters beyond tidiness: opencode (and other AGENTS.md-first agents) use *only* `AGENTS.md` whenever both files are present in a directory, silently ignoring `CLAUDE.md` — so a duplicated `CLAUDE.md` would make any project-specific content a user later adds to it invisible to those agents the moment an `AGENTS.md` exists. Importing instead of duplicating also matches Claude Code's own documented guidance for repositories that support multiple agent tools.

This mirrors OKF's producer/consumer independence principle: "okf-rs" is a single producer of knowledge, and any current or future agent is a free-to-swap consumer of the same bundle.

---

### Optional AI Enrichment

When enabled, an LLM may generate:

- Function summaries
- Module descriptions
- Architecture explanations
- Usage examples
- Glossary entries

The generated OKF remains valid even without AI enrichment.

The enrichment backend is pluggable via any OpenAI-compatible endpoint — a local runner ([Ollama](https://ollama.com), [LM Studio](https://lmstudio.ai), LocalAI), [Crustly](https://github.com/jyjeanne/crustly) (a terminal-based Rust coding assistant with the same local-LLM-first design), or a cloud provider — so enrichment never depends on one vendor, and offline/privacy-sensitive projects can enrich entirely locally. Matches the [Design Principles](#design-principles) this project already commits to: plugin-based and offline-first, with the deterministic core (Phases 1–2) completely unaffected either way — enrichment only ever adds an explicit, optional layer on top, never mixed into base extraction.

---

## CLI

The CLI is the primary, supported way to use `okf-rs` — see [Packaging & Distribution](#packaging--distribution) for how it ships as a standalone executable.

Examples:

```
okf-rs init

okf-rs scan .

okf-rs generate

okf-rs validate

okf-rs search authentication

okf-rs serve

okf-rs diff main feature/login
```

---

## Packaging & Distribution

`okf-rs` is primarily distributed and used as a **standalone CLI executable**, not as a library that application code links against. The library crates (`okf-core`, `okf-analyzer`, `okf-generator`, …) exist so `okf-cli` itself stays a thin wrapper and so other Rust tools can embed the same logic (see [Library API](#library-api)), but the product a user downloads and runs is a single binary named `okf-rs`.

Properties of that binary:

- **Self-contained** — built from the `okf-cli` crate's `[[bin]]` target, it links only against the operating system's standard C library (e.g. `libc`, `libgcc_s`, `ld-linux` on Linux). It has no dependency on Cargo, rustc, a Tree-sitter runtime, or the source workspace at build time or run time — verified by building a release binary and running it, copied to an empty directory, against a project with no relation to the okf-rs repository.
- **No installation step required** — `cp okf-rs /usr/local/bin/` (or the Windows/macOS equivalent) is sufficient; there is no separate runtime, interpreter, or shared-library bundle to install alongside it.
- **Tuned release profile** — `[profile.release]` in the workspace `Cargo.toml` sets `strip = true`, `lto = true`, `codegen-units = 1`, and `panic = "abort"`, trading longer release-build times for a smaller, faster binary appropriate for something users download rather than iterate on locally.

Distribution channels:

- **Prebuilt binaries** — `.github/workflows/release.yml` builds and attaches release binaries for `x86_64-unknown-linux-gnu`, `x86_64-unknown-linux-musl` (fully static, no glibc dependency), `x86_64-apple-darwin`, `aarch64-apple-darwin`, and `x86_64-pc-windows-msvc` to the GitHub Release whenever a `v*` tag is pushed.
- **`cargo install`** — `cargo install --git https://github.com/jyjeanne/okf-rs okf-cli` builds the same standalone binary locally for any platform Rust supports, without needing the prebuilt-binary matrix to cover it.
- **Package managers** (Homebrew, Scoop, `cargo-binstall`, Linux distro packages) are future work once the CLI's interface stabilizes past Phase 1.

---

## Library API

```rust
let project = Project::load("./my-project")?;
let bundle = Analyzer::new().analyze(project)?;
bundle.write("./knowledge")?;
```

---

## Proposed Architecture

```
okf-rs/
└── crates/
    ├── okf-cli
    ├── okf-core
    ├── okf-parser
    ├── okf-tree-sitter
    ├── okf-lsp
    ├── okf-analyzer
    ├── okf-graph
    ├── okf-generator
    ├── okf-validator
    ├── okf-search
    ├── okf-mcp
    ├── okf-server
    └── okf-watch
```

| Crate | Responsibility |
|---|---|
| `okf-cli` | Command-line entry point (`init`, `scan`, `generate`, `validate`, `search`, `serve`, `diff`); thin wrapper over the library crates |
| `okf-core` | Shared types (`Project`, `Bundle`, `Concept`), repository scanning, git-aware indexing, workspace resolution, bundle diffing |
| `okf-parser` | Language-agnostic parsing abstraction shared by `okf-tree-sitter` and `okf-lsp` |
| `okf-tree-sitter` | Per-language Tree-sitter grammars and symbol/relationship extraction |
| `okf-lsp` | Optional LSP-backed enrichment (type resolution, precise cross-references) layered on top of Tree-sitter extraction |
| `okf-analyzer` | Orchestrates parsing + extraction into a language-agnostic semantic model consumed by `okf-generator` and `okf-graph` |
| `okf-graph` | Builds and queries the knowledge graph (cross-module links, ownership, API surface, cycle/dependency analysis) on top of the semantic model |
| `okf-generator` | Emits the OKF bundle (markdown + YAML frontmatter, cross-links) and agent entry-point files (`CLAUDE.md`, `AGENTS.md`, `.github/copilot-instructions.md`) |
| `okf-validator` | Validates bundle conformance to the OKF schema (see [Validation](#validation)) |
| `okf-search` | Indexes and queries the bundle by symbol, package, module, type, API, relationship, and tag |
| `okf-mcp` | Model Context Protocol server exposing the bundle/graph to AI agents |
| `okf-server` | REST + GraphQL API and HTTP server for browsing, visualization, and serving the bundle/search/MCP endpoints, built on `okf-graph`'s public library API |
| `okf-watch` | Filesystem watcher for continuous re-indexing during local development |

---

## Design Principles

- Modular
- Extensible
- Plugin-based
- Parallel
- Incremental
- Cross-platform
- Offline-first
- Deterministic

---

## Roadmap

Each phase builds strictly on the previous one's output; a feature is only listed once, in the phase where it first ships. Later phases assume everything in earlier phases already works.

### Phase 1 — Foundations

- `okf-cli` skeleton (`init`, `scan`, `generate`, `validate`, `search`)
- Repository scanning: recursive walk, `.gitignore` handling, git-aware indexing, single-package workspace support
- Tree-sitter parsing and core symbol extraction (packages, modules, types, functions) for an initial language set: **Rust, Python, TypeScript/JavaScript, Go**
- Direct relationship extraction (imports, call graph) for the initial language set
- OKF bundle generation (`okf-generator`): markdown + YAML frontmatter, cross-linked via markdown links — this is also where the base link-graph described in [Knowledge Graph](#knowledge-graph) is produced
- Validator (`okf-validator`): schema conformance, frontmatter validity, link integrity — see [Validation](#validation)
- Basic search (`okf-search`): by symbol, package, module, type, and tag (no relationship queries yet)

### Phase 2 — Depth & Integration

- LSP integration (`okf-lsp`) to enrich/disambiguate symbols beyond what Tree-sitter alone can resolve
- Incremental indexing: content-hash-based re-analysis of only changed files
- Extended language coverage: Java, Kotlin, C#, C/C++, PHP, Swift
- Multi-package workspace and monorepo aggregation
- Graph queries (`okf-graph`): cross-module links, ownership, API surface, cycle/dependency analysis — built on top of the link-graph already present in the bundle since Phase 1
- Relationship-aware search: extend Phase 1 search with "Relationship" and "API" queries backed by `okf-graph`
- Bundle diffing (`okf-rs diff`) — see [Bundle Diffing](#bundle-diffing)
- MCP server (`okf-mcp`) exposing symbol, call-graph, and API-surface queries
- Agent entry-point generation: `CLAUDE.md`, `AGENTS.md`, `.github/copilot-instructions.md` (see [AI Agent Compatibility](#ai-agent-compatibility))
- Basic documentation generation (Markdown, HTML) templated directly from the bundle — no LLM required
- Continuous indexing in local development (`okf-watch`)

### Phase 3 — Search, Interop & Intelligence

Ordered deterministic/offline work first (no new runtime dependency, no external service, nothing optional), then interop, then the genuinely optional AI-dependent items last — each later item builds on a stable knowledge graph the earlier ones establish, and none of them are required for the ones before to be useful:

- Full-text search engine: ranked, relevance-scored search (via [Tantivy](https://github.com/quickwit-oss/tantivy)) layered onto today's exact/substring `okf-search` — see [Search Engine](#search-engine)
- Stable, versioned public library API: `okf-graph`/`okf-query` promoted from an internal implementation detail of `okf-cli`/`okf-mcp` to a documented, semver'd crate other Rust tools — including `okf-server` in Phase 4 — can embed directly, without shelling out to the CLI
- DITA ⇄ OKF converter: export an OKF bundle to DITA (as before), plus *import* existing DITA XML as a source — so a technical-writing team with an existing DITA corpus can bring it into the same bundle/CLI/MCP/graph queries every other source already works with
- Optional AI enrichment: function summaries, module descriptions, architecture explanations, usage examples, glossary entries — pluggable via any OpenAI-compatible endpoint, never a hard dependency on one vendor; see [Optional AI Enrichment](#optional-ai-enrichment)
- Architecture extraction: architectural layers, domain boundaries, design patterns
- REST endpoint, database model, and event-flow detection (feeds the architecture-dependent MCP queries noted in [MCP Server](#mcp-server))
- PDF export

### Phase 4 — Ecosystem

The items below build directly on Phase 3's stable `okf-graph`/`okf-query` library API rather than re-implementing graph access:

- `okf-server`: REST + GraphQL API over the knowledge graph — multi-repository, organization-wide serving
- `okf-rs` as an LSP server: hover, go-to-definition, and find-references backed by the OKF bundle, reachable from any LSP-capable editor (VS Code, JetBrains, Neovim, ...) through one server implementation rather than a bespoke plugin per IDE; dedicated VS Code/JetBrains extensions remain useful afterward as thin, editor-native wrappers around it
- Visualization: interactive graph explorer over `okf-server`
- Continuous/distributed indexing at organization scale (beyond the local `okf-watch` from Phase 2)
- Extended language coverage: Elixir — module (`defmodule`)/function (`def`/`defp`) extraction, opt-out-by-default public API detection matching Elixir's actual visibility model (a `def` is public, `defp` is private — the same polarity PHP/Kotlin already established in Phase 2), and call-graph edges for both local and remote (`Module.function(...)`) calls; see [`ROADMAP.md`'s Phase 4](../ROADMAP.md#phase-4--ecosystem) for candidate `--lsp` servers ([`expert`](https://github.com/expert-lsp/expert), [`dexter`](https://github.com/remoteoss/dexter))

---

## Target Users

- Software developers
- Technical architects
- Technical writers
- DevOps engineers
- AI coding assistants
- Documentation teams

---

## Comparison with Other Tools

Two projects address adjacent problems and are worth situating "okf-rs" against. This comparison is based on public information about each project as of July 2026 and may evolve as both projects do.

### okf-rs vs. okf-generator

[okf-generator](https://github.com/UmairBaig8/okf-generator) is a Python, tree-sitter-based tool that also targets the Open Knowledge Format, extending OKF v0.1 with schema versioning and typed relationships. It supports 18 languages plus 17 dependency-manifest formats, offers optional LSP enrichment, a D3.js visualization dashboard, and can export training data for model fine-tuning.

| | okf-rs | okf-generator |
|---|---|---|
| Implementation | Rust | Python |
| Performance model | Native binary, parallel analysis by design | Interpreted; incremental re-parse via SHA256 manifests |
| Output format | Canonical OKF bundle (markdown + YAML frontmatter, `type`-only required field) | OKF v0.1 extended with custom schema-versioning and relationship typing |
| Core extraction | Deterministic, offline, no LLM required | Deterministic, offline, no LLM required for core extraction |
| Optional enrichment | LSP + optional LLM enrichment layer | LSP enrichment (4 language servers) + multi-provider LLM routing |
| Distribution | Reusable Rust library + CLI, embeddable in other tools | Standalone CLI/toolchain |
| Agent integration | Native MCP server (`okf-mcp`) plus generated `CLAUDE.md`/`AGENTS.md` entry points | Bundle is agent-readable; no dedicated MCP server described |
| Visualization | Planned, via `okf-server` | Included (self-contained D3.js dashboard) |

okf-generator is the closer relative in spirit — both aim to stay within the OKF spec rather than replace it. "okf-rs" differentiates mainly on runtime characteristics (a native, parallel Rust core versus an interpreted Python pipeline) and on being designed from the outset as an embeddable library plus a first-class MCP server, rather than primarily a standalone CLI.

### okf-rs vs. Graphify

Graphify is a commercial/YC-backed tool that converts a codebase (including SQL schemas, docs, PDFs, and other assets) into a queryable knowledge graph, using tree-sitter parsing locally and integrating with many AI coding assistants (Claude Code, Cursor, Codex, Gemini CLI, opencode, and others). Its public marketing material reports figures (GitHub star counts, language coverage) that vary between sources, so they are treated here as directional rather than verified.

| | okf-rs | Graphify |
|---|---|---|
| Output format | Open, spec-compliant OKF bundle — plain markdown files, git-diffable, readable in any editor | Proprietary `graph.json` graph plus a custom git merge driver to reconcile parallel commits |
| Openness | Format is the artifact: any OKF-aware tool can read/write it without going through Graphify's tooling | Graph structure and merge tooling are Graphify-specific; interoperability depends on their format |
| Determinism | Core extraction is deterministic and reproducible for identical source | Relationships are tagged `EXTRACTED`, `INFERRED`, or `AMBIGUOUS` — part of the graph is model-inferred, not purely deterministic |
| Storage model | Bundle lives in the repository as ordinary files, versioned by git natively | Graph committed to the repo, but requires a post-commit hook and a custom merge driver to stay consistent |
| Business model | Open-source library + CLI, offline-first, no account required | Hosted/commercial product with local parsing component |
| Agent integration | MCP server + convention files (`CLAUDE.md`, `AGENTS.md`) | MCP-style "skill" integration across 20+ assistants |

The practical trade-off: Graphify optimizes for a rich, queryable graph with confidence-scored, partly LLM-inferred edges and broad multi-assistant packaging; "okf-rs" optimizes for staying inside an open, vendor-neutral, git-native format where every artifact is a plain file anyone can read, diff, and reproduce deterministically without depending on Graphify's runtime, merge driver, or hosted components.

### Summary of advantages

- **Standards-based, not proprietary** — the output is a conformant OKF bundle, not a tool-specific graph format.
- **Deterministic core** — identical source produces identical output, with AI enrichment layered on top as an explicit, optional step rather than mixed into the base graph.
- **Native performance** — a Rust core avoids the interpreter overhead of Python-based alternatives and the runtime dependency of hosted/graph-database-backed tools.
- **No lock-in** — bundles are plain files in the repository; no proprietary merge driver, hosted service, or account is required to produce or consume them.
- **Library-first** — usable as an embeddable Rust crate, not just a CLI, so other Rust tools can build on `okf-core`/`okf-analyzer` directly.

---

## Why okf-rs?

Current repository analysis tools generally produce proprietary graphs, Markdown summaries, or AI-specific context.

"okf-rs" instead produces an open, portable, semantic knowledge base based on the Open Knowledge Format, enabling interoperability between AI assistants, IDEs, documentation generators, CI/CD pipelines, and software architecture tools.

Its combination of native Rust performance, deterministic analysis, incremental indexing, and standards-based output aims to make "okf-rs" the reference engine for software knowledge extraction in the OKF ecosystem.

---

## References

- Google Cloud Blog — [How the Open Knowledge Format can improve data sharing](https://cloud.google.com/blog/products/data-analytics/how-the-open-knowledge-format-can-improve-data-sharing?hl=en)
- [okf-generator](https://github.com/UmairBaig8/okf-generator) — Python/tree-sitter implementation extending OKF v0.1
