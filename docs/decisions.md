OKF v0.2 → v0.3: Migration decision review
Your new findings significantly improve the migration plan. I agree with the overall direction: the migration should be smaller, safer and more incremental than the original specification proposed.

In particular, I would separate two objectives:
1. Milestone A — Make the existing okf-rs generator and validator fully compliant with OKF v0.3.
2. Milestone B — Make okf-rs a general-purpose OKF v0.3 consumer, capable of reading bundles produced by other tools.
This separation is important. Supporting arbitrary OKF concepts is a substantial extension of the parser and internal model; it should not block the migration of your existing source-code knowledge generator.

Here is my decision review of the open points.
1. Decisions on D2, D3 and D5
D2 — Source location
GO

Decision: Move source locations to x-okf-rs-source.

I agree with your recommendation.

The current resource field should not be used to represent a source-code location relative to the scanned project root. Its semantics are different.

Recommended representation:
type: Function
title: calculate_revenue
x-okf-rs-source: src/main.rs#L4-L6


Benefits:
- Avoids misinterpreting source locations as bundle resources.
- Prevents accidental graph edges to nonexistent bundle files.
- Clearly identifies implementation-specific metadata.
- Preserves the possibility of adopting standard resource semantics later.
Additional requirement: preserve the source location as a structured internal value if the existing implementation needs file paths and line ranges separately. Serialization can still use the string representation.

D3 — Key names
GO

Decision: Namespace implementation-specific keys using x-okf-rs-.

I agree. This is especially important because OKF v0.3 explicitly supports extension fields.

Proposed naming:
Existing key	New key
relationships	x-okf-rs-relationships
visibility	x-okf-rs-visibility
Root generator metadata	x-okf-rs-generator
Source location	x-okf-rs-source

This protects your existing graph semantics from future standardization conflicts.

One distinction: the extension prefix should only be applied to non-standard metadata. Do not rename standard OKF fields such as type, title, status, generated or verified.

Important (revised 2026-12-04 by D11): there is no transition period in which readers accept both old and new names. The generator and every reader switch to the new names in the same pull request (PR 3), so readers always read exactly what the generator writes.

D5 — generated.at
GO with conditions

Decision: Preserve the previous timestamp when content is unchanged; otherwise use the HEAD commit timestamp when available.

I agree with the proposed approach, but I would add a fallback policy.

Recommended algorithm:
1. Compare meaningful concept content with the previous version.

2. If unchanged:
     Preserve generated.at.

3. If changed and tracked by Git:
     Use the commit timestamp associated with the changed content.

4. If changed and uncommitted:
     Use an explicitly documented generation timestamp
     from a deterministic build context, if available.

5. If no reliable timestamp is available:
     Do not fabricate a historical timestamp.
     Emit a diagnostic and avoid retaining an obsolete
     verification as current.


Why this matters: using the latest HEAD commit timestamp for every changed concept can be inaccurate when unrelated commits have occurred.

Ideally, use the timestamp of the commit that last changed that particular concept, rather than the repository's latest commit.

For uncommitted changes, the safest solution is to mark the generated timestamp as unavailable or require an explicit reproducible build timestamp. Do not silently use the previous verification timestamp.

2. Canonical specification: resolved
Decision confirmed
This question is no longer open.

The old GoogleCloudPlatform/knowledge-catalog repository explicitly states that OKF has moved to its own repository and that its v0.2 copy is a frozen snapshot. The canonical home is now:
open-knowledge-format/open-knowledge-formatThe old repository itself confirms this transition. 

GitHub+1

My recommendation:
- Use open-knowledge-format/open-knowledge-format as the authoritative source.
- Pin the exact Git commit used for implementation.
- Record the commit SHA in docs/specification.md.
- Keep the old v0.2 document as a historical reference, not as the active specification.
- Do not automatically follow main during builds or validation.
I would also add a small specification provenance section:
okf_specification:
  version: "0.3"
  repository: "open-knowledge-format/open-knowledge-format"
  path: "SPEC.md"
  commit: "<exact-commit-sha>"


This is project documentation metadata, not an OKF standard field.

This will make future compliance reviews reproducible.
3. D4 — Generator must preserve user-managed metadata
Critical — must fix before v0.3 generation
This is the most important implementation issue you identified.

The generator currently behaves as if it owns the entire Markdown file. That is incompatible with v0.3.

The specification explicitly requires preservation of unknown extension fields and bundle-root metadata. It also says unchanged YAML values should not be unnecessarily reserialized. 

GitHub+1

I recommend introducing a distinction between generator-managed fields and user-managed fields.
Metadata	Ownership	Generator behavior
type	Generator	Update when necessary
title	Generator	Update from source
description	Shared	Preserve manual enrichment. A description okf-rs wrote follows the source until a person edits it (x-okf-rs-description-hash)
generated	Generator	Update according to D5
verified	User/process	Always preserve
status	Shared	Preserve lifecycle decisions
superseded_by	User/process	Preserve
stale_after	User/process	Preserve
x-okf-rs-source	Generator	Update from source
x-okf-rs-relationships	Generator	Regenerate
x-okf-rs-visibility	Generator	Regenerate
x-okf-rs-description-hash	Generator	Written while the description is okf-rs's
Unknown x-* fields	User/other producers	Preserve

Recommended implementation: merge-based generation
Instead of:
Generate concept
    |
    v
Serialize complete Markdown
    |
    v
Overwrite existing file


Use:
Existing Markdown
       |
       v
Parse existing frontmatter
       |
       v
Generate new source metadata
       |
       v
Merge managed and preserved fields
       |
       v
Compare meaningful content
       |
       v
Update generated.at when required
       |
       v
Preserve historical verification
       |
       v
Serialize Markdown


This should use a parser-backed YAML mutation approach, preserving comments and unchanged values wherever possible.
Mandatory regression tests
I would require these tests before merging the generator changes:
1. Generate a concept.
2. Manually add verified.
3. Manually add x-custom-review.
4. Run generate again.
5. Verify that both fields remain.
6. Modify the source code.
7. Run generate again.
8. Verify that the previous verification remains as historical information, but the trust tier decreases.
9. Run generate again without changing the source.
10. Verify that the generated output remains unchanged.
Apply the same preservation logic to the root index.md, especially title, description, license and unknown extension fields.

My decision: DO NOT introduce native v0.3 generation until merge-based preservation is implemented.

Description ownership (decided 2026-12-07). The source can give a description: generate --dita fills it from each topic's shortdesc. Keeping every existing description would freeze it after the first run, so an edited shortdesc would never reach the bundle. So okf-rs records the hash of each description it writes in x-okf-rs-description-hash. While the description still matches that hash, it is okf-rs's: a newer description from the source replaces it, and without one it stays (a plain generate after --enrich). A description that equals the source's also counts as okf-rs's, which covers bundles from okf-rs 0.8, written before the hash. Any other description is a person's: it is kept as it is, and the hash is removed. --enrich still fills only a missing description.
4. D6 — Concept retirement and movement
Decision required
This is an important point to resolve before implementing generation and deletion handling.

I checked OKF v0.3 §5.4. Its guidance is explicit:
- Retire a concept by keeping its file and setting status: deprecated.
- If a replacement exists, set superseded_by.
- When moving or renaming a concept, keep a deprecated concept at its old path so existing links continue working. 
  
  GitHub+1
I recommend adopting this behavior in okf-rs.
Scenario A — Concept renamed or moved
Previous concept:

functions/calculate_total.md

New concept:

functions/calculate_invoice_total.md

The old file becomes a tombstone:
---
type: Function
title: calculate_total
status: deprecated
superseded_by: /functions/calculate_invoice_total.md
---
# Deprecated

This concept has been replaced by calculate_invoice_total.


The new concept gets its normal generated content.

Recommended
 Preserve the old path permanently while the replacement remains relevant.
Scenario B — Source concept deleted without replacement
If a function is removed from the source repository, the generator should not automatically erase its previous knowledge file.

Recommended behavior:
---
type: Function
title: calculate_total
status: deprecated
---
# Deprecated

This function no longer exists in the source repository.


No superseded_by is needed when there is no replacement.
Scenario C — Concept temporarily absent
A branch switch, incomplete checkout or partial scan should not cause concepts to be deprecated.

I recommend:
- Only retire concepts after a successful complete scan.
- Never retire concepts when parsing or extraction has failed.
- Never retire concepts merely because they were excluded by a filter.
- Keep an explicit --prune option for users who deliberately want destructive cleanup.
My decision
Implement lifecycle-aware generation, but do not attempt automatic semantic replacement detection using an LLM.

Use deterministic Git rename detection where possible. If a replacement cannot be identified confidently, produce a deprecated concept without superseded_by.

This gives you historical traceability without inventing relationships.
5. D5 — The correct generated.at strategy
I would slightly modify your proposal.

Your proposed use of HEAD commit time is reasonable, but it does not always represent the last meaningful change to an individual concept.

Consider:
- Monday: calculate_total() is modified.
- Tuesday: an unrelated README is modified.
- Wednesday: the generator runs.
Using Wednesday's HEAD timestamp would incorrectly report that the function changed on Tuesday.

The v0.3 specification defines generated.at as the time of the last meaningful content change. 

GitHub+1

Recommended timestamp policy
Situation	Timestamp source
Concept unchanged	Preserve previous generated.at
Concept changed in committed source	Last commit affecting that source file
Concept changed in uncommitted source	Current UTC generation time
Explicit reproducible build timestamp provided	Use the explicit timestamp
No previous concept exists	Timestamp of initial generation

For committed files, use the equivalent of:
git log -1 --format=%cI -- path/to/source.rs


For uncommitted modifications, use the current UTC time when generating the changed concept.

The important detail is that the timestamp is written only once for a given content state. Subsequent generation without changes must preserve it.
Why I recommend this compromise
It gives you:
- Correct historical information for committed changes.
- Correct invalidation of old human verification.
- Stable repeated generation.
- Support for developers working outside committed Git states.
There is one limitation: two independent clean builds of the same uncommitted working tree will produce different timestamps. This is acceptable if documented, or can be controlled through an explicit reproducible timestamp.
Verification behavior
Never remove old verification events when the source changes.

Example:
generated:
  by: okf-rs/0.4.0
  at: "2026-12-04T10:00:00Z"

verified:
  - by: "human:reviewer"
    at: "2026-12-03T10:00:00Z"


Expected trust:
Unverified
When a human reviews the new content, the verification timestamp becomes current again.

This is the core value of the v0.3 trust improvement.

6. D7 — Validator: implement conformance before quality rules
Critical
I strongly recommend separating the validator into two independent levels:
1. OKF conformance: Is this a valid OKF v0.3 bundle?
2. Project quality: Are the relationships, references and source-code concepts useful and consistent?
Your findings show that these two responsibilities are currently mixed.

The official v0.3 specification explicitly states that a bundle must not be rejected because of missing optional metadata, unknown types, broken links or missing index.md. 

GitHub+1

Required corrections
Current behavior	Correct v0.3 behavior
Reject .md without frontmatter	Accept; it is not a concept
Reject log.md without frontmatter	Accept
Require root index.md	Make it optional
Reject broken Markdown links	Accept
Resolve /target.md relative to current file	Resolve from bundle root
Reject date-only timestamps	Accept, interpreting as midnight UTC
Reject tags: foo	Accept as one tag
Reject stale_after: null	Treat as absent
Reject unknown concept types	Accept
Reject unknown extension keys	Accept
Reject missing optional metadata	Accept

There is an important nuance concerning log.md: it is a reserved file and must follow its own structure, but it must not be interpreted as a concept.
Proposed validator architecture
okf-rs validate
       |
       v
Bundle discovery
       |
       v
OKF version detection
       |
       v
+----------------------+
| OKF conformance      |
|                      |
| - Reserved files     |
| - Frontmatter        |
| - Concept detection  |
| - YAML validity      |
| - Version semantics  |
+----------------------+
       |
       v
+----------------------+
| Project quality      |
|                      |
| - Broken references  |
| - Orphan concepts    |
| - Graph symmetry     |
| - Source consistency |
| - Duplicate symbols  |
+----------------------+
       |
       v
Combined report


I would expose the distinction in the CLI:
okf-rs validate --conformance
okf-rs validate --quality
okf-rs validate --all


Keep the existing default behavior compatible with current users initially, but ensure that --conformance never reports valid OKF bundles as non-conformant.

One more detail: a broken link can be accepted by OKF while still generating a project-quality warning. These are not contradictory results.

7. D8 — General-purpose OKF consumer
Defer to Milestone B
I fully agree with moving this to a second milestone.

Your current read_bundle implementation recognizes only:
Language + Kind


For example:
- Rust Function
- Java Class
- Python Module
But OKF deliberately does not prescribe a fixed taxonomy of concept types.

A general consumer must also accept concepts such as:
- Metric
- Dataset
- Architecture Decision
- Policy
- Document
- Attested Computation
- Any user-defined type
The v0.3 specification explicitly requires consumers not to reject unknown types. 

GitHub+1

Recommended separation
Milestone A:

Keep the current typed source-code model, but make the bundle parser and validator permissive enough to accept arbitrary concept types.

Milestone B:

Introduce a general concept representation:
pub struct GenericConcept {
    pub id: String,
    pub concept_type: String,
    pub title: Option<String>,
    pub metadata: serde_yaml::Value,
    pub body: String,
}


The existing source-code model can then become a specialized interpretation:
GenericConcept
      |
      +----> Rust Function
      |
      +----> Java Class
      |
      +----> Python Module
      |
      +----> Architecture Decision
      |
      +----> Metric
      |
      +----> Custom Concept


Do not force all concepts into the existing language/kind hierarchy.

This will make okf-rs useful beyond code intelligence, while preserving its existing strength in source-code analysis.

8. Revised development phases
I would now replace the previous ten-phase plan with the following smaller, dependency-driven roadmap.
Milestone A — v0.3 producer and validator
Primary migration target
Objective: Generate valid v0.3 bundles and validate them correctly while preserving existing source-code functionality.
1. Phase 0 — Specification baseline and audit
   - Pin v0.2 and v0.3 references.
   - Identify existing behavior.
   - Record current generated bundle fixtures.
   - Establish regression tests.
   - Commit a bundle generated by okf-rs 0.8 as the upgrade test fixture.
2. Phase 1 — v0.3 parsing and metadata model
   - Shared v0.3 frontmatter parser, file classifier, path resolver and timestamp parser.
   - v0.3 relative path resolution, with no v0.2 root fallback.
   - v0.3 metadata model: verified, status, superseded_by, stale_after, root title/description/license, trust tier.
   - No v0.2 parsing, and no reading of both old and new key names.
   - Generated output and key names do not change yet.
3. Phase 2 — Validator compliance
   - Correct concept detection.
   - Correct reserved-file handling.
   - Correct timestamps and YAML scalar handling.
   - Correct body-link resolution.
   - Separate conformance from quality checks.
   - Apply v0.3 rules only; keep no v0.2 rule.
4. Phase 3 — v0.3 generation
   - Switch the generator and every reader to x-okf-rs-source, x-okf-rs-relationships and x-okf-rs-visibility in the same change.
   - Merge existing metadata.
   - Preserve verified and unknown fields.
   - Preserve root index metadata.
   - Carry user-managed metadata over from an existing v0.2 bundle (D12).
   - Stop and report metadata that cannot be carried over safely; never drop it silently.
   - Refuse to read v0.2 bundles, with a message that says to run okf-rs generate.
   - Introduce correct generated.at.
   - Make generation idempotent.
5. Phase 4 — Lifecycle
   - Implement superseded_by.
   - Implement deprecated tombstones.
   - Preserve renamed/moved concepts.
6. Phase 5 — Full integration and release
   - Update search and graph consumers.
   - Update documentation and MCP.
   - Update fixtures and CI.
   - Document that users must regenerate existing bundles when upgrading (README upgrade section and release notes).
   - Publish native v0.3 generation.

Milestone B — General-purpose OKF consumer
Separate future milestone
Objective: Support arbitrary OKF v0.3 knowledge bundles.
- Generic concept model.
- Arbitrary concept types.
- Generic frontmatter preservation.
- General-purpose graph traversal.
- Generic search.
- Import and interoperability tests with bundles from other producers.
- Generalized MCP responses.

Critical dependency rule
The order of Phases 1–4 is important.

For example, the generator must not begin writing x-okf-rs-source unless every reader switches to it in the same pull request. Under D11, no reader ever accepts both the old and the new name.

Similarly, the generator must not overwrite existing verified metadata before preservation is implemented.

Each pull request should leave the repository in a fully passing state.
9. Canonical version pinning and the 3fcbb9f question
There are two different things to preserve:
1. The historical v0.2 specification against which the existing implementation was developed.
2. The authoritative v0.3 specification against which the new implementation will be tested.
The old repository now explicitly says its OKF copy is frozen and directs users to the new repository. 

GitHub+1

I recommend recording both baselines.
Reference	Role
GoogleCloudPlatform 3fcbb9f	Historical v0.2 comparison baseline
open-knowledge-format v0.3 pinned SHA	New normative implementation target

There is one subtlety: v0.3 §13.2 explicitly documents a post-release v0.2 edit concerning date-only timestamps. v0.3 clarifies that date-only timestamps are valid and mean midnight UTC. 

GitHub+1

Therefore, keep this distinction in your migration report:
- Formal breaking changes: two.
- Clarifications and errata: several.
- Additive capabilities: three groups, including lifecycle replacement, bundle metadata and extension-key conventions.
Do not classify every necessary code correction as a breaking change.

To pin the upstream specification, obtain the exact commit from a checkout:
git clone https://github.com/open-knowledge-format/open-knowledge-format.git
cd open-knowledge-format

git log -1 --format=%H -- SPEC.md
git show HEAD:SPEC.md


Record the resulting SHA and retain the corresponding SPEC.md snapshot in your development documentation.

10. Consolidated decision register
Here is the decision set I would use to update your migration specification.
ID	Decision	Recommendation	Status
D1	Migration scope	Producer/validator first; generic consumer later	GO
D2	Source location	x-okf-rs-source	GO
D3	Custom metadata	Namespace using x-okf-rs-*	GO
D4	Metadata preservation	Merge existing frontmatter, never overwrite blindly	GO
D5	generated.at	Preserve unchanged; use per-file Git time or UTC fallback	GO
D6	Deleted concepts	Preserve deprecated tombstones, only after a complete and successful scan	GO
D7	Validator	Separate conformance and quality	GO
D8	General consumer	Separate Milestone B	GO
D9	Specification source	New official repository, pinned SHA	GO
D10	v0.2 output mode	Do not maintain a separate generator mode	GO
D11	v0.2 compatibility	None: v0.3 is the only supported format; no migrate command, no v0.2 reader or path fallback; users regenerate. A newer or malformed declared version is read as v0.3 with a warning	GO
D12	User metadata on regeneration	Carry over what is safe and unambiguous; detect every problem before writing and stop; build in staging, validate, then replace; never overwrite a hand-edited body (body hash guard)	GO

11. What I would implement first
I would prioritize three pull requests.
PR 1
v0.3 parsing and metadata model
- Implement only the v0.3 parsing and metadata model.
- No v0.2 parsing, and no reading of both old and new key names.
- Add round-trip tests.
- Do not change generated output or key names yet.


PR 2
Validator v0.3 compliance
- Validate v0.3 conformance only.
- Correct concept detection.
- Correct timestamp handling.
- Correct links and path resolution.
- Accept optional and unknown metadata.
- Separate conformance from quality diagnostics.


PR 3
Safe v0.3 generation
- Switch the generator and every reader to the x-okf-rs-* names together.
- Carry user-managed metadata over from the existing bundle; stop and report what cannot be carried over safely.
- Refuse to read v0.2 bundles, with a message that says to run okf-rs generate.
- Merge existing frontmatter.
- Preserve verification history.
- Preserve root index metadata.
- Implement generated.at.
- Add lifecycle-aware concept retirement.
- Guarantee idempotent generation.


My final assessment
Migration approved
GO — with a reduced Milestone A scope
I would not spend time rewriting the internal model or making okf-rs a universal knowledge consumer before delivering v0.3 compliance.

The immediate priority is to make the existing generator safe, preserve human-maintained knowledge and ensure that the validator accepts valid OKF bundles.

This is a much smaller and more valuable first release.

One additional recommendation: make metadata preservation and generation idempotency explicit release-blocking requirements. These two properties will protect the trust and provenance information that OKF is designed to carry.

You can now update your migration specification and ask Copilot to implement each PR independently, using the decision register as the agreed architectural baseline.

12. D11 — No backward compatibility between OKF v0.2 and v0.3
Decided 2026-12-04
GO

OKF v0.3 becomes the only bundle format okf-rs supports. okf-rs does not keep v0.2 readers, v0.2 path-resolution fallbacks or any compatibility layer between the two versions. The added complexity and long-term maintenance cost are not justified.

Not implemented:
- A migrate command.
- A v0.2 generation mode.
- v0.2 parsing.
- v0.2 path-resolution fallback logic.
- A transition period in which readers accept both old and new key names.

Users with an existing v0.2 bundle must regenerate it: the upgrade is to run okf-rs generate with the new version. Every command that opens a v0.2 bundle stops with a message telling the user to regenerate it. The README and the release notes carry an upgrade note. The exact wording is in docs/migration-okf-03.md, Appendix B.

A bundle without a declared version is treated as v0.3 only if both of these hold (confirmed 2026-12-04):
- It passes the v0.3 conformance rules.
- It contains no file written by okf-rs 0.8 or earlier, as recognized from generated.by.
Otherwise it is rejected. Existing okf-rs 0.8 bundles declare v0.2, so normal bundle-reading commands reject them, even when their root index was removed or edited. Explicit tests cover each case.

A bundle that declares a version newer than 0.3 is read, with a warning (decided 2026-12-06). So is a bundle whose okf_version is not a <major>.<minor> version, such as "v3" or "0.3.1" (decided 2026-12-06). OKF §12 says that a consumer that does not know the declared version SHOULD try best-effort consumption and SHOULD NOT refuse the bundle. okf-rs reads such a bundle with the v0.3 rules. Every command that opens it warns that it was read as OKF 0.3. For a newer version, the warning also recommends upgrading okf-rs. The command then runs as usual. MCP returns the same warning with its results, and validate reports it as a conformance warning, so it never fails a run. Versions are compared as numbers (0.10 is newer than 0.3).

Two cases are still rejected: a bundle that declares a version older than 0.3, and a bundle that contains files written by okf-rs 0.8 or earlier, as for a bundle without a declared version. So an okf-rs 0.8 bundle whose root index was edited is never read as v0.3.

13. D12 — User-managed metadata on regeneration
Decided 2026-12-04
GO

Regeneration keeps metadata that can be carried forward safely and unambiguously, including from a v0.2 bundle:
- Human verification history (verified).
- Lifecycle metadata (status, superseded_by, stale_after).
- Unknown x-* extension metadata. Other unknown keys are kept too, because v0.3 §4.1 requires it.
- User-maintained descriptions and root index metadata (title, description, license).

okf-rs does not keep the old v0.2 bundle structure and does not support its legacy metadata conventions indefinitely.

Legacy key list (confirmed 2026-12-04)
- An explicit list of the okf-rs 0.8 keys stays during the transition: resource, relationships, visibility, and in the root index generator_name, generator_version and source_revision.
- The list separates obsolete generator metadata from genuine user extensions. It is applied only to files written by okf-rs 0.8, recognized per file from generated.by (or, for the root index, from generator_name: okf-rs).
- Arbitrary unknown metadata is never removed. OKF v0.3 requires producers to keep extension metadata they do not understand.
- The list is removed in okf-rs 0.10. From then on, generate stops on files written by okf-rs 0.8 and asks the user to regenerate with 0.9 first. The README documents this transition and its limitation.

Stop before writing (confirmed 2026-12-04)
Data preservation is more important than letting unattended generation continue.
- All problems are detected before the existing bundle is modified.
- The diagnostic names every affected file and metadata key, explains the reason, and says how to fix it.
- For a relative path, it shows both readings (v0.2 from the bundle root, v0.3 from the file's folder) with their resolved targets.
- Cases that stop the run:
  - frontmatter that is not valid YAML, or whose comments cannot be kept;
  - an ambiguous relative path in a path field such as superseded_by;
  - on the upgrade, an incomplete source scan;
  - on the upgrade, a concept whose source file still exists but is no longer scanned.

No partial bundle (confirmed 2026-12-04)
- generate builds the new bundle in a staging directory next to the existing one and validates it.
- It replaces the existing bundle only after everything has succeeded.
- A failed regeneration leaves the bundle unchanged. An interrupted replacement is restored by the next run.

Concepts removed since okf-rs 0.8 (confirmed 2026-12-04)
- They become deprecated tombstones.
- Tombstones are created only after a complete and successful source scan. Partial scans, extraction errors or a failed generation never retire concepts.
- superseded_by is never invented when no replacement can be identified.
- Rename detection is not required for the upgrade and can be added later.

Body hash guard (confirmed 2026-12-04)
- okf-rs stores a SHA-256 hash of every body it writes in x-okf-rs-body-hash. Line endings are converted to LF before hashing, so Git line-ending conversion is not an edit.
- Before it rewrites a body (regeneration, retirement or restoration), okf-rs checks the hash. If the body was edited by hand, or the key was removed, generate stops like any other D12 problem.
- To proceed, the user moves the notes into description or an x- key, then runs generate --discard-body-edits. okf-rs lists every body it overwrites.
- Limitation: files written by okf-rs 0.8 have no hash, so body edits in them can't be detected on the upgrade run. The upgrade note tells users to move such notes first.
- Hashes stored in the bundle, including the generated.at fingerprint, use SHA-256 from the sha2 crate rather than std's DefaultHasher. DefaultHasher's algorithm can change between Rust releases.

Rename detection (confirmed 2026-12-04)
- Regular runs detect renamed source files with git rename detection, in PR 4.
- The upgrade run from okf-rs 0.8 doesn't detect renames. It can be added later.

Upgrade regression tests (confirmed 2026-12-04)
The upgrade tests use real bundles generated by the released okf-rs 0.8.0 binary. They verify at least:
- preservation of human verification history;
- preservation of user-managed lifecycle metadata;
- preservation of unknown user extension keys and YAML comments;
- removal of obsolete okf-rs 0.8 internal keys, whose content is regenerated under the x-okf-rs-* names;
- correct handling of ambiguous relative paths;
- detection and retirement of concepts no longer generated;
- no change to the original bundle when the upgrade fails;
- that a successful regeneration produces a valid v0.3 bundle.

The 10-step regression test in section 3 and the upgrade test suite are both release blockers.

The data-safety guarantees, and what is deliberately not protected, are listed in docs/migration-okf-03.md, section 4.1.

Change log
- 2026-12-04: added D11 and D12. Edited D3's transition note, the phase lists, the critical dependency rule, the decision register and PRs 1–3 to match. Removed the "Implement v0.2 path fallback" task.
- 2026-12-04: recorded the answers to the rev 4 review. Covers stopping before writing, staging and replacement, the per-file legacy key list, tombstone conditions, the rule for bundles without a declared version, and the upgrade test requirements.
- 2026-12-04: added the body hash guard to D12, and kept rename detection in PR 4 for regular runs.
- 2026-12-06: D11 now reads a bundle that declares a version newer than 0.3, or a malformed version, with a warning instead of refusing it, as OKF §12 asks. A bundle with okf-rs 0.8 files is still rejected. Edited the register entry and the plan's D11 rules, declared-version tests and Appendix B.2 to match.
- 2026-12-07: D4 description ownership: a description okf-rs wrote, recorded by x-okf-rs-description-hash, follows the source (a DITA shortdesc) until a person edits it.