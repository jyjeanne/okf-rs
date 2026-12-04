//! Writes a set of [`okf_parser::Concept`]s out as a conformant OKF bundle:
//! one markdown file with YAML frontmatter per concept, grouped into
//! per-kind directories, with an `index.md` at the bundle root and at each
//! directory. Each concept's relationships are rendered both into the
//! markdown body (human-readable `# Calls` / `# Imports` / ... sections,
//! cross-linked where the target is in the bundle) and into a
//! `relationships` frontmatter field (machine-readable target ids grouped
//! by kind), so `okf_parser::read_bundle` can reconstruct the full graph
//! from a bundle on disk without re-analyzing the project from source.

mod agents;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use okf_parser::{Concept, ConceptKind, RelationKind};
use okf_render::{capitalize, contains_members, group_by_kind_dir, relative_link};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

pub use agents::write_agent_entrypoints;

/// The OKF spec version `okf-rs` targets (see spec §12), declared once in
/// the bundle root's `index.md` frontmatter (the only place an `index.md`
/// may carry one).
const OKF_SPEC_VERSION: &str = "0.2";

/// The generator identity declared alongside `okf_version` in the bundle
/// root's `index.md` — see [`write_root_index`]'s reproducibility-metadata
/// docs.
const GENERATOR_NAME: &str = "okf-rs";

/// The actor identity `okf-rs` fills into every concept's `generated.by`
/// (spec §7's `<producer>/<version>` convention), since the producer of a
/// generated bundle is always `okf-rs` itself.
const PRODUCER: &str = concat!("okf-rs/", env!("CARGO_PKG_VERSION"));

/// [`PRODUCER`] without the version: what marks a concept file as written
/// by okf-rs (any version) when pruning stale output — see
/// [`prune_stale_files`].
const PRODUCER_PREFIX: &str = "okf-rs/";

#[derive(Serialize)]
struct Frontmatter {
    #[serde(rename = "type")]
    type_: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    resource: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    /// Only emitted for non-public concepts, so a bundle where everything
    /// is public (the common case) stays uncluttered; absence of the
    /// field means public, matching the natural reading of a knowledge
    /// base entry as something worth exposing.
    #[serde(skip_serializing_if = "Option::is_none")]
    visibility: Option<&'static str>,
    /// OKF v0.2 trust family (spec §5.2), superseding the v0.1 `timestamp`
    /// field (§13.1). `by` is always populated with the [`PRODUCER`] actor,
    /// since it's the only always-known half of the pair.
    generated: GeneratedFrontmatter,
    /// Target concept ids grouped by relation kind, so a bundle on disk
    /// carries the full call/import graph without needing to re-analyze
    /// the project from source (see `okf_parser::read_bundle`, the
    /// reverse of this). Only emitted when non-empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    relationships: Option<RelationshipsFrontmatter>,
}

#[derive(Serialize)]
struct GeneratedFrontmatter {
    by: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<DateTime<Utc>>,
}

/// One rendered `relationships.<kind>` entry: the target id, plus the
/// provenance/confidence metadata the "Record edge provenance"/
/// "Confidence levels" roadmap items ask for — how this edge was
/// produced (`tree-sitter`, or the language server that resolved it) and
/// how much to trust it. `okf_parser::read_bundle` also accepts a plain
/// target-id string in this position (any bundle written before this
/// field existed, or a hand-edited entry kept simple); `okf-generator`
/// itself only ever writes this richer shape.
#[derive(Serialize)]
struct RelationshipEntry {
    target: String,
    resolved_by: String,
    confidence: &'static str,
    /// The resolver's own reported version, when known — see
    /// `okf_parser::Relationship::resolver_version`. Omitted (not
    /// rendered as `resolver_version: null`) for every `tree-sitter` edge
    /// and any resolver that didn't report one.
    #[serde(skip_serializing_if = "Option::is_none")]
    resolver_version: Option<String>,
}

#[derive(Serialize, Default)]
struct RelationshipsFrontmatter {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    imports: Vec<RelationshipEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    calls: Vec<RelationshipEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    called_by: Vec<RelationshipEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    implements: Vec<RelationshipEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    inherits: Vec<RelationshipEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    depends_on: Vec<RelationshipEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    member_of: Vec<RelationshipEntry>,
}

/// Groups `concept`'s relationship targets by kind for frontmatter,
/// preserving each kind's original relative order. `None` when the
/// concept has no relationships, so the frontmatter field is omitted
/// entirely rather than emitted as an empty mapping.
///
/// A target appearing more than once under the same kind — e.g. a
/// function calling the same callee from two different call sites in its
/// body — is collapsed to its first occurrence: `relationships` records
/// *which* concepts a relationship holds toward, not how many times or
/// where, so a repeat carries no extra information and would otherwise
/// double up as a redundant line in both this frontmatter list and the
/// body section below (see `unique_by_kind_and_target`).
fn relationships_frontmatter(concept: &Concept) -> Option<RelationshipsFrontmatter> {
    if concept.relationships.is_empty() {
        return None;
    }
    let mut grouped = RelationshipsFrontmatter::default();
    for rel in unique_by_kind_and_target(concept.relationships.iter()) {
        let bucket = match rel.kind {
            RelationKind::Imports => &mut grouped.imports,
            RelationKind::Calls => &mut grouped.calls,
            RelationKind::CalledBy => &mut grouped.called_by,
            RelationKind::Implements => &mut grouped.implements,
            RelationKind::Inherits => &mut grouped.inherits,
            RelationKind::DependsOn => &mut grouped.depends_on,
            RelationKind::MemberOf => &mut grouped.member_of,
        };
        bucket.push(RelationshipEntry {
            target: rel.target.clone(),
            resolved_by: rel.resolved_by.clone(),
            confidence: rel.confidence.as_str(),
            resolver_version: rel.resolver_version.clone(),
        });
    }
    Some(grouped)
}

/// Filters `rels` down to one entry per distinct `(kind, target)` pair,
/// keeping the first occurrence and otherwise preserving relative order.
/// Shared by `relationships_frontmatter` and `render_concept`'s body
/// sections so the frontmatter's `relationships` field and the
/// human-readable `# Calls`/... sections always agree on what's listed,
/// rather than deduplicating each independently and risking drift.
fn unique_by_kind_and_target<'a>(
    rels: impl Iterator<Item = &'a okf_parser::Relationship>,
) -> Vec<&'a okf_parser::Relationship> {
    let mut seen: HashSet<(RelationKind, &str)> = HashSet::new();
    rels.filter(|rel| seen.insert((rel.kind, rel.target.as_str())))
        .collect()
}

/// Writes `concepts` to `output_dir` as an OKF bundle. Duplicate-id
/// concepts (see [`Concept::disambiguate_ids`]) are renamed rather than
/// silently overwriting one another; if a rename still can't produce a
/// fully unique set (in practice, only if a generated `-N` suffix itself
/// happens to already be a distinct concept's id), this fails fast before
/// writing anything rather than overwrite a file. Callers that already go
/// through `okf-analyzer` (which disambiguates earlier, before resolving
/// call relationships — see there for why that ordering matters) will
/// never hit this path; it's a safety net for any other caller that
/// assembles a concept list some other way.
///
/// The collision check is case-insensitive, even though ids are compared
/// exactly everywhere else: ids become file paths, and the most common
/// target filesystems (default macOS APFS, Windows NTFS) are
/// case-insensitive, so two ids differing only by case (e.g. `Run` vs.
/// `run`) would still collide on disk even though a case-sensitive check
/// wouldn't catch it.
///
/// `source_revision` is the commit this bundle was generated from
/// (`okf_core::git::head_revision`, typically), embedded into the bundle
/// root's reproducibility metadata (see [`write_root_index`]); pass
/// `None` when it's genuinely unknown (no git repository) or,
/// deliberately, from a throwaway comparison write that shouldn't claim
/// real provenance (`okf-rs generate --check-determinism`/`--check-fresh`'s
/// own scratch writes — see `okf-cli`'s `cmd_check_determinism`/
/// `cmd_check_fresh`).
///
/// Regenerating into an existing bundle also removes what the previous
/// run wrote for concepts that no longer exist (a renamed or deleted
/// function, say) — see [`prune_stale_files`] for exactly which files
/// count as okf-rs's own. The returned [`WriteSummary`] says how many
/// were removed.
pub fn write_bundle(
    concepts: &[Concept],
    output_dir: &Path,
    source_revision: Option<&str>,
) -> Result<WriteSummary> {
    let mut concepts = concepts.to_vec();
    Concept::disambiguate_ids(&mut concepts);
    let concepts = concepts.as_slice();

    let mut seen = HashSet::new();
    for concept in concepts {
        if !seen.insert(concept.id.to_ascii_lowercase()) {
            return Err(anyhow!(
                "duplicate concept id `{}` (from {}); refusing to write a bundle that would silently overwrite it (ids are compared case-insensitively, since they become file paths on filesystems that may not distinguish case)",
                concept.id,
                concept.location
            ));
        }
    }

    let bundle_ids: HashSet<&str> = concepts.iter().map(|c| c.id.as_str()).collect();
    let by_dir = group_by_kind_dir(concepts);

    fs::create_dir_all(output_dir)?;

    // Relative paths of everything this run writes, lowercased: the
    // filesystem may not distinguish case (see the collision check above),
    // and on one that doesn't, rewriting `run.md` over an existing `Run.md`
    // keeps the old spelling — comparing case-sensitively would then
    // delete the file just written.
    let mut written: HashSet<String> = HashSet::new();

    for concept in concepts {
        let relative = format!("{}.md", concept.id);
        let file_path = output_dir.join(&relative);
        if let Some(parent) = file_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = render_concept(concept, concepts, &bundle_ids)?;
        fs::write(file_path, content)?;
        written.insert(relative.to_lowercase());
    }

    for (dir, entries) in &by_dir {
        write_dir_index(output_dir, dir, entries)?;
        written.insert(format!("{dir}/index.md").to_lowercase());
    }

    write_root_index(output_dir, &by_dir, source_revision)?;

    let removed = prune_stale_files(output_dir, &written)?;
    Ok(WriteSummary { removed })
}

/// What [`write_bundle`] did beyond writing the bundle itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteSummary {
    /// Stale files removed: okf-rs's own output from an earlier run for
    /// concepts (or whole kind directories) that no longer exist.
    pub removed: usize,
}

/// Removes files an earlier run of okf-rs wrote that this run didn't,
/// then any directory left empty. Only two kinds of file ever qualify,
/// and only inside the per-kind directories okf-rs writes to
/// (`functions/`, `modules/`, ... — never the bundle root, so the root
/// `index.md` and anything a user keeps beside the bundle are untouched):
///
/// - a concept file whose frontmatter carries `generated.by: okf-rs/<any
///   version>` — the stamp every generated concept has, and one a
///   hand-written concept wouldn't (it would name its own author);
/// - a kind directory's `index.md` whose content is exactly the shape
///   [`write_dir_index`] produces (a `# <Kind>` heading followed only by
///   list items), left behind when the last concept of that kind is gone.
///
/// Anything else — other files, unstamped markdown, symlinks — is kept,
/// and a directory still holding any of it isn't removed.
fn prune_stale_files(output_dir: &Path, written: &HashSet<String>) -> Result<usize> {
    let mut kind_dirs: Vec<&str> = ConceptKind::ALL.iter().map(|k| k.bundle_dir()).collect();
    kind_dirs.sort_unstable();
    kind_dirs.dedup();

    let mut removed = 0;
    for kind_dir in kind_dirs {
        let dir = output_dir.join(kind_dir);
        if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        removed += prune_dir(&dir, kind_dir, kind_dir, written)?;
        remove_if_empty(&dir)?;
    }
    Ok(removed)
}

/// Recursive step of [`prune_stale_files`]: `dir` is `relative` under the
/// bundle root, inside the kind directory `kind_dir`.
fn prune_dir(
    dir: &Path,
    relative: &str,
    kind_dir: &str,
    written: &HashSet<String>,
) -> Result<usize> {
    let mut entries = fs::read_dir(dir)
        .with_context(|| format!("failed to list {}", dir.display()))?
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());

    let mut removed = 0;
    for entry in entries {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let path = entry.path();
        let child = format!("{relative}/{name}");
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            removed += prune_dir(&path, &child, kind_dir, written)?;
            remove_if_empty(&path)?;
            continue;
        }
        if !file_type.is_file() || !name.ends_with(".md") || written.contains(&child.to_lowercase())
        {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let stale = if child == format!("{kind_dir}/index.md") {
            is_generated_dir_index(&content, kind_dir)
        } else {
            is_generated_concept(&content)
        };
        if stale {
            fs::remove_file(&path)
                .with_context(|| format!("failed to remove stale {}", path.display()))?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn remove_if_empty(dir: &Path) -> Result<()> {
    if fs::read_dir(dir)?.next().is_none() {
        fs::remove_dir(dir).with_context(|| format!("failed to remove {}", dir.display()))?;
    }
    Ok(())
}

/// Whether `content`'s frontmatter has `generated:` with a `by:` value
/// starting `okf-rs/` — i.e. okf-rs wrote it, whichever version.
fn is_generated_concept(content: &str) -> bool {
    let mut lines = content.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return false;
    }
    let mut in_generated = false;
    for line in lines {
        let line = line.trim_end();
        if line == "---" {
            return false;
        }
        if !line.starts_with([' ', '\t']) {
            in_generated = line == "generated:";
            continue;
        }
        if in_generated {
            if let Some(value) = line.trim_start().strip_prefix("by:") {
                let value = value.trim().trim_matches(['"', '\'']);
                return value.starts_with(PRODUCER_PREFIX);
            }
        }
    }
    false
}

/// Whether `content` is exactly what [`write_dir_index`] writes for
/// `kind_dir`: its heading, then nothing but list items.
fn is_generated_dir_index(content: &str, kind_dir: &str) -> bool {
    let mut lines = content.lines().map(str::trim_end);
    if lines.next() != Some(format!("# {}", capitalize(kind_dir)).as_str()) {
        return false;
    }
    lines.all(|line| line.is_empty() || line.starts_with("- ["))
}

fn render_concept(
    concept: &Concept,
    all: &[Concept],
    bundle_ids: &HashSet<&str>,
) -> Result<String> {
    let frontmatter = Frontmatter {
        type_: concept.frontmatter_type(),
        title: concept.name.clone(),
        description: concept.description.clone(),
        resource: concept.location.to_string(),
        tags: concept.tags.clone(),
        visibility: if concept.is_public {
            None
        } else {
            Some("private")
        },
        generated: GeneratedFrontmatter {
            by: PRODUCER,
            at: concept.generated_at,
        },
        relationships: relationships_frontmatter(concept),
    };
    let yaml = serde_yaml::to_string(&frontmatter)?;
    let yaml = yaml.strip_prefix("---\n").unwrap_or(&yaml);

    let mut body = String::new();

    if let Some(signature) = &concept.signature {
        body.push_str("# Signature\n\n`");
        body.push_str(signature);
        body.push_str("`\n\n");
    }

    let members = contains_members(concept, all);
    if !members.is_empty() {
        body.push_str("# Contains\n\n");
        for member in members {
            body.push_str(&format!(
                "- [{}]({})\n",
                member.name,
                relative_link(&concept.id, &member.id, "md")
            ));
        }
        body.push('\n');
    }

    for (kind, heading) in [
        (RelationKind::Imports, "# Imports"),
        (RelationKind::Calls, "# Calls"),
        (RelationKind::CalledBy, "# Called by"),
        (RelationKind::Implements, "# Implements"),
        (RelationKind::Inherits, "# Inherits"),
        (RelationKind::DependsOn, "# Depends on"),
        (RelationKind::MemberOf, "# Member of"),
    ] {
        let rels =
            unique_by_kind_and_target(concept.relationships.iter().filter(|r| r.kind == kind));
        if rels.is_empty() {
            continue;
        }
        body.push_str(heading);
        body.push_str("\n\n");
        for rel in rels {
            if bundle_ids.contains(rel.target.as_str()) {
                body.push_str(&format!(
                    "- [{}]({})\n",
                    rel.target_display,
                    relative_link(&concept.id, &rel.target, "md")
                ));
            } else {
                body.push_str(&format!("- `{}`\n", rel.target_display));
            }
        }
        body.push('\n');
    }

    Ok(format!("---\n{yaml}---\n\n{}", body.trim_end()))
}

fn write_dir_index(output_dir: &Path, dir: &str, entries: &[&Concept]) -> Result<()> {
    let pseudo_id = format!("{dir}/index");
    let mut content = format!("# {}\n\n", capitalize(dir));
    for concept in entries {
        content.push_str(&format!(
            "- [{}]({}) — {}\n",
            concept.name,
            relative_link(&pseudo_id, &concept.id, "md"),
            concept.frontmatter_type()
        ));
    }
    fs::write(output_dir.join(dir).join("index.md"), content)?;
    Ok(())
}

/// Writes the bundle-root `index.md` — the one place OKF permits
/// frontmatter on an index file (spec §8/§12). Alongside the spec version
/// the bundle targets (`okf_version`, unchanged since before
/// reproducibility metadata existed), this now also declares the
/// generator identity/version and, when known, the source commit —
/// "reproducibility metadata," the artifact answering "which okf-rs,
/// from which commit, produced this" without needing anything outside
/// the bundle itself. Deliberately **no wall-clock timestamp**: unlike
/// `generator_name`/`generator_version`/`source_revision` (all exactly
/// reproducible given the same binary and `HEAD`), a timestamp is not
/// reproducible by definition and would make `generate
/// --check-determinism` fail on every single run — the same reasoning
/// that already keeps `Concept::generated_at` unpopulated everywhere in
/// this codebase. `source_revision` is further excluded from both
/// `--check-determinism`'s and `--check-fresh`'s own comparisons (see
/// `okf-cli`'s `diff_dirs`/`normalize_for_comparison`) for a related but
/// distinct reason: those checks ask "does re-analyzing the source
/// produce the same concepts," and a commit that moves `HEAD` without
/// touching the analyzed source tree at all (a README edit, say) would
/// otherwise make `--check-fresh` report false staleness purely from
/// this one line, never from real content drift.
fn write_root_index(
    output_dir: &Path,
    by_dir: &BTreeMap<&str, Vec<&Concept>>,
    source_revision: Option<&str>,
) -> Result<()> {
    let mut content = format!(
        "---\nokf_version: \"{OKF_SPEC_VERSION}\"\ngenerator_name: \"{GENERATOR_NAME}\"\ngenerator_version: \"{}\"\n",
        env!("CARGO_PKG_VERSION"),
    );
    if let Some(revision) = source_revision {
        content.push_str(&format!("source_revision: \"{revision}\"\n"));
    }
    content.push_str("---\n\n# Knowledge Base\n\n");
    for (dir, entries) in by_dir {
        content.push_str(&format!(
            "- [{}]({}/index.md) ({})\n",
            capitalize(dir),
            dir,
            entries.len()
        ));
    }
    fs::write(output_dir.join("index.md"), content)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use okf_parser::{ConceptKind, Language, Location, Relationship};

    fn concept(id_kind: ConceptKind, name: &str, qualified: &str, file: &str) -> Concept {
        Concept {
            id: Concept::make_id(id_kind, qualified),
            kind: id_kind,
            language: Language::Rust,
            name: name.to_string(),
            qualified_name: qualified.to_string(),
            description: None,
            location: Location {
                file: file.to_string(),
                start_line: 1,
                end_line: 1,
            },
            signature: Some(format!("fn {name}()")),
            tags: Vec::new(),
            is_public: true,
            generated_at: None,
            lifecycle: Default::default(),
            relationships: Vec::new(),
        }
    }

    #[test]
    fn writes_bundle_with_index_and_links() {
        let dir = tempfile::tempdir().unwrap();
        let mut module = concept(ConceptKind::Module, "auth", "auth", "src/auth.rs");
        let mut caller = concept(
            ConceptKind::Function,
            "verify_token",
            "auth.verify_token",
            "src/auth.rs",
        );
        let callee = concept(
            ConceptKind::Function,
            "decode_jwt",
            "auth.decode_jwt",
            "src/auth.rs",
        );

        caller.relationships.push(Relationship::new(
            RelationKind::Calls,
            callee.id.clone(),
            "decode_jwt",
        ));
        module.relationships.push(Relationship::new(
            RelationKind::Imports,
            "external/std-collections-hashmap",
            "std::collections::HashMap",
        ));

        let concepts = vec![module, caller, callee];
        write_bundle(&concepts, dir.path(), None).unwrap();

        assert!(dir.path().join("index.md").exists());
        assert!(dir.path().join("modules/index.md").exists());
        assert!(dir.path().join("functions/index.md").exists());
        assert!(dir.path().join("modules/auth.md").exists());
        // qualified_name "auth.verify_token" -> id "functions/auth/verify_token"
        assert!(dir.path().join("functions/auth/verify_token.md").exists());

        let caller_content =
            fs::read_to_string(dir.path().join("functions/auth/verify_token.md")).unwrap();
        assert!(caller_content.starts_with("---\ntype: Rust Function\n"));
        // Cross-links always resolve correctly (root-relative round trip),
        // even though they aren't the shortest possible relative path.
        assert!(caller_content.contains("[decode_jwt](../../functions/auth/decode_jwt.md)"));

        let module_content = fs::read_to_string(dir.path().join("modules/auth.md")).unwrap();
        assert!(module_content.contains("- `std::collections::HashMap`"));
        assert!(module_content.contains("[verify_token]"));
        assert!(module_content.contains("[decode_jwt]"));
    }

    #[test]
    fn root_index_always_carries_generator_identity_and_version() {
        let dir = tempfile::tempdir().unwrap();
        write_bundle(
            &[concept(ConceptKind::Module, "m", "m", "src/m.rs")],
            dir.path(),
            None,
        )
        .unwrap();

        let content = fs::read_to_string(dir.path().join("index.md")).unwrap();
        assert!(content.contains("okf_version: \"0.2\""));
        assert!(content.contains("generator_name: \"okf-rs\""));
        assert!(content.contains(&format!(
            "generator_version: \"{}\"",
            env!("CARGO_PKG_VERSION")
        )));
    }

    #[test]
    fn root_index_omits_source_revision_when_none() {
        let dir = tempfile::tempdir().unwrap();
        write_bundle(
            &[concept(ConceptKind::Module, "m", "m", "src/m.rs")],
            dir.path(),
            None,
        )
        .unwrap();

        let content = fs::read_to_string(dir.path().join("index.md")).unwrap();
        assert!(
            !content.contains("source_revision"),
            "an unknown source revision should be omitted, not rendered as null: {content}"
        );
    }

    #[test]
    fn root_index_renders_source_revision_when_given() {
        let dir = tempfile::tempdir().unwrap();
        write_bundle(
            &[concept(ConceptKind::Module, "m", "m", "src/m.rs")],
            dir.path(),
            Some("abc123def456"),
        )
        .unwrap();

        let content = fs::read_to_string(dir.path().join("index.md")).unwrap();
        assert!(content.contains("source_revision: \"abc123def456\""));
    }

    #[test]
    fn disambiguates_duplicate_ids_instead_of_overwriting() {
        // Two same-named, same-file concepts — e.g. Rust's
        // `#[cfg(feature = "x")]` / `#[cfg(not(feature = "x"))]` stub
        // pair — must both survive as distinct files rather than one
        // silently overwriting the other.
        let dir = tempfile::tempdir().unwrap();
        let a = concept(ConceptKind::Function, "run", "run", "src/a.rs");
        let b = concept(ConceptKind::Function, "run", "run", "src/a.rs");
        write_bundle(&[a, b], dir.path(), None).unwrap();

        assert!(dir.path().join("functions/run.md").exists());
        assert!(dir.path().join("functions/run-2.md").exists());
    }

    #[test]
    fn disambiguates_ids_differing_only_by_case() {
        // On case-insensitive filesystems (default macOS, Windows), `Run`
        // and `run` are the same path, so this must be disambiguated even
        // though the ids aren't byte-for-byte equal.
        let dir = tempfile::tempdir().unwrap();
        let a = concept(ConceptKind::Function, "Run", "Run", "src/a.rs");
        let b = concept(ConceptKind::Function, "run", "run", "src/b.rs");
        write_bundle(&[a, b], dir.path(), None).unwrap();

        assert!(dir.path().join("functions/Run.md").exists());
        assert!(dir.path().join("functions/run-2.md").exists());
    }

    #[test]
    fn disambiguation_order_is_deterministic_by_location_not_input_order() {
        // The concept at the earlier source location keeps the unsuffixed
        // id regardless of which order they're passed in.
        let dir = tempfile::tempdir().unwrap();
        let mut later = concept(ConceptKind::Function, "run", "run", "src/a.rs");
        later.location.start_line = 20;
        let mut earlier = concept(ConceptKind::Function, "run", "run", "src/a.rs");
        earlier.location.start_line = 10;

        // Passed in reverse of source order.
        write_bundle(&[later, earlier], dir.path(), None).unwrap();

        let first_content = fs::read_to_string(dir.path().join("functions/run.md")).unwrap();
        assert!(first_content.contains("#L10"));
        let second_content = fs::read_to_string(dir.path().join("functions/run-2.md")).unwrap();
        assert!(second_content.contains("#L20"));
    }

    #[test]
    fn omits_visibility_for_public_and_marks_private() {
        let dir = tempfile::tempdir().unwrap();
        let public = concept(ConceptKind::Function, "run", "run", "src/a.rs");
        let mut private = concept(ConceptKind::Function, "helper", "helper", "src/a.rs");
        private.is_public = false;

        write_bundle(&[public, private], dir.path(), None).unwrap();

        let public_content = fs::read_to_string(dir.path().join("functions/run.md")).unwrap();
        assert!(!public_content.contains("visibility"));

        let private_content = fs::read_to_string(dir.path().join("functions/helper.md")).unwrap();
        assert!(private_content.contains("visibility: private"));
    }

    #[test]
    fn serializes_relationships_into_frontmatter() {
        let dir = tempfile::tempdir().unwrap();
        let mut caller = concept(
            ConceptKind::Function,
            "verify_token",
            "auth.verify_token",
            "src/auth.rs",
        );
        let callee = concept(
            ConceptKind::Function,
            "decode_jwt",
            "auth.decode_jwt",
            "src/auth.rs",
        );
        caller.relationships.push(Relationship::new(
            RelationKind::Calls,
            callee.id.clone(),
            "decode_jwt",
        ));

        write_bundle(&[caller, callee], dir.path(), None).unwrap();

        let content =
            fs::read_to_string(dir.path().join("functions/auth/verify_token.md")).unwrap();
        assert!(
            content.contains("relationships:\n  calls:\n  - target: functions/auth/decode_jwt\n")
        );
        assert!(content.contains("resolved_by: tree-sitter"));
        assert!(content.contains("confidence: exact"));
        assert!(
            !content.contains("resolver_version"),
            "a tree-sitter edge has no resolver to version, so the key should be omitted \
             entirely rather than rendered as `resolver_version: null`"
        );
    }

    #[test]
    fn renders_resolver_version_when_present() {
        let dir = tempfile::tempdir().unwrap();
        let mut caller = concept(
            ConceptKind::Function,
            "verify_token",
            "auth.verify_token",
            "src/auth.rs",
        );
        let callee = concept(
            ConceptKind::Function,
            "decode_jwt",
            "auth.decode_jwt",
            "src/auth.rs",
        );
        caller.relationships.push(okf_parser::Relationship {
            kind: RelationKind::Calls,
            target: callee.id.clone(),
            target_display: "decode_jwt".to_string(),
            resolved_by: "rust-analyzer".to_string(),
            confidence: okf_parser::Confidence::Semantic,
            resolver_version: Some("1.88.0".to_string()),
        });

        write_bundle(&[caller, callee], dir.path(), None).unwrap();

        let content =
            fs::read_to_string(dir.path().join("functions/auth/verify_token.md")).unwrap();
        assert!(content.contains("resolver_version: 1.88.0"));
    }

    #[test]
    fn calling_the_same_target_twice_renders_only_one_line() {
        // A function calling the same callee from two different call
        // sites in its body produces two `Relationship` entries with the
        // same target — both the frontmatter `relationships` list and
        // the `# Calls` body section should collapse that to one entry
        // rather than rendering it twice.
        let dir = tempfile::tempdir().unwrap();
        let mut caller = concept(
            ConceptKind::Function,
            "verify_token",
            "auth.verify_token",
            "src/auth.rs",
        );
        let callee = concept(
            ConceptKind::Function,
            "decode_jwt",
            "auth.decode_jwt",
            "src/auth.rs",
        );
        for _ in 0..2 {
            caller.relationships.push(Relationship::new(
                RelationKind::Calls,
                callee.id.clone(),
                "decode_jwt",
            ));
        }

        write_bundle(&[caller, callee], dir.path(), None).unwrap();

        let content =
            fs::read_to_string(dir.path().join("functions/auth/verify_token.md")).unwrap();
        assert!(
            content.contains("relationships:\n  calls:\n  - target: functions/auth/decode_jwt\n")
        );
        assert_eq!(
            content
                .matches("[decode_jwt](../../functions/auth/decode_jwt.md)")
                .count(),
            1,
            "the `# Calls` section should list the repeated callee once: {content}"
        );
    }

    #[test]
    fn frontmatter_relationships_round_trip_through_read_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let mut caller = concept(
            ConceptKind::Function,
            "verify_token",
            "auth.verify_token",
            "src/auth.rs",
        );
        let mut callee = concept(
            ConceptKind::Function,
            "decode_jwt",
            "auth.decode_jwt",
            "src/auth.rs",
        );
        caller.relationships.push(Relationship::new(
            RelationKind::Calls,
            callee.id.clone(),
            "decode_jwt",
        ));
        // A non-default provenance/confidence/resolver_version, as
        // `okf-analyzer` would build for an `--lsp`-resolved edge --
        // confirms the round trip carries the *actual* values through,
        // not just the tree-sitter defaults every other fixture in this
        // file happens to use.
        callee.relationships.push(okf_parser::Relationship {
            kind: RelationKind::CalledBy,
            target: caller.id.clone(),
            target_display: "verify_token".to_string(),
            resolved_by: "rust-analyzer".to_string(),
            confidence: okf_parser::Confidence::Semantic,
            resolver_version: Some("1.88.0".to_string()),
        });

        write_bundle(&[caller.clone(), callee.clone()], dir.path(), None).unwrap();
        let read_back = okf_parser::read_bundle(dir.path()).unwrap();

        assert_eq!(read_back.len(), 2);
        let read_caller = read_back.iter().find(|c| c.id == caller.id).unwrap();
        assert_eq!(read_caller.relationships.len(), 1);
        assert_eq!(read_caller.relationships[0].kind, RelationKind::Calls);
        assert_eq!(read_caller.relationships[0].target, callee.id);
        assert_eq!(read_caller.relationships[0].target_display, "decode_jwt");
        assert_eq!(read_caller.relationships[0].resolved_by, "tree-sitter");
        assert_eq!(
            read_caller.relationships[0].confidence,
            okf_parser::Confidence::Exact
        );
        assert_eq!(read_caller.relationships[0].resolver_version, None);

        let read_callee = read_back.iter().find(|c| c.id == callee.id).unwrap();
        assert_eq!(read_callee.relationships[0].kind, RelationKind::CalledBy);
        assert_eq!(read_callee.relationships[0].target_display, "verify_token");
        assert_eq!(read_callee.relationships[0].resolved_by, "rust-analyzer");
        assert_eq!(
            read_callee.relationships[0].confidence,
            okf_parser::Confidence::Semantic
        );
        assert_eq!(
            read_callee.relationships[0].resolver_version.as_deref(),
            Some("1.88.0")
        );
    }

    /// OKF v0.3 §3.1: `log.md` is reserved at every level, so a function
    /// named `log` is written as `log-2.md`, and reads back as a concept.
    #[test]
    fn a_function_named_log_is_not_written_to_the_reserved_log_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = concept(ConceptKind::Function, "log", "log", "src/a.rs");
        write_bundle(&[log], dir.path(), None).unwrap();

        assert!(!dir.path().join("functions/log.md").exists());
        assert!(dir.path().join("functions/log-2.md").exists());
        let read_back = okf_parser::read_bundle(dir.path()).unwrap();
        assert_eq!(read_back.len(), 1);
        assert_eq!(read_back[0].id, "functions/log-2");
        assert_eq!(read_back[0].name, "log");
    }

    #[test]
    fn omits_relationships_field_when_concept_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let solo = concept(ConceptKind::Function, "run", "run", "src/a.rs");
        write_bundle(&[solo], dir.path(), None).unwrap();

        let content = fs::read_to_string(dir.path().join("functions/run.md")).unwrap();
        assert!(!content.contains("relationships"));
    }

    #[test]
    fn package_contains_lists_its_member_modules_via_reverse_member_of() {
        let dir = tempfile::tempdir().unwrap();
        let package = concept(ConceptKind::Package, "demo", "demo", "Cargo.toml");
        let mut module = concept(ConceptKind::Module, "lib", "lib", "src/lib.rs");
        module.relationships.push(Relationship::new(
            RelationKind::MemberOf,
            package.id.clone(),
            "demo",
        ));

        write_bundle(&[package.clone(), module.clone()], dir.path(), None).unwrap();

        let package_content = fs::read_to_string(dir.path().join("packages/demo.md")).unwrap();
        assert!(package_content.contains("# Contains"));
        assert!(package_content.contains(&format!(
            "[lib]({})",
            relative_link(&package.id, &module.id, "md")
        )));

        let module_content = fs::read_to_string(dir.path().join("modules/lib.md")).unwrap();
        assert!(
            module_content.contains("# Member of"),
            "the generic relationship rendering should show the module's own Member of section: {module_content}"
        );
    }

    #[test]
    fn regenerating_removes_files_of_concepts_that_no_longer_exist() {
        let dir = tempfile::tempdir().unwrap();
        let module = concept(ConceptKind::Module, "auth", "auth", "src/auth.rs");
        let old = concept(
            ConceptKind::Function,
            "old_name",
            "auth.old_name",
            "src/auth.rs",
        );
        let kept = concept(ConceptKind::Function, "kept", "auth.kept", "src/auth.rs");
        let gone = concept(ConceptKind::Class, "Gone", "auth.Gone", "src/auth.rs");
        let first =
            write_bundle(&[module.clone(), old, kept.clone(), gone], dir.path(), None).unwrap();
        assert_eq!(first.removed, 0);
        assert!(dir.path().join("functions/auth/old_name.md").exists());
        assert!(dir.path().join("classes/auth/Gone.md").exists());

        let renamed = concept(
            ConceptKind::Function,
            "new_name",
            "auth.new_name",
            "src/auth.rs",
        );
        let second = write_bundle(&[module, kept, renamed], dir.path(), None).unwrap();

        assert!(!dir.path().join("functions/auth/old_name.md").exists());
        assert!(dir.path().join("functions/auth/new_name.md").exists());
        assert!(dir.path().join("functions/auth/kept.md").exists());
        // The last class is gone: its file, the kind's index, and the
        // now-empty directories all go.
        assert!(!dir.path().join("classes").exists());
        assert_eq!(second.removed, 3, "old_name.md, Gone.md, classes/index.md");
        let root = fs::read_to_string(dir.path().join("index.md")).unwrap();
        assert!(!root.contains("classes"), "{root}");
    }

    #[test]
    fn pruning_keeps_files_okf_rs_did_not_write() {
        let dir = tempfile::tempdir().unwrap();
        let f = concept(ConceptKind::Function, "f", "auth.f", "src/auth.rs");
        write_bundle(std::slice::from_ref(&f), dir.path(), None).unwrap();

        let hand_written =
            "---\ntype: Note\ntitle: design\ngenerated:\n  by: alice\n---\n\nKept.\n";
        let user_files = [
            ("functions/auth/design.md", hand_written),
            ("functions/auth/notes.txt", "not markdown"),
            ("functions/plain.md", "# No frontmatter\n"),
            (
                "classes/index.md",
                "# Classes\n\nSome prose a user wrote.\n",
            ),
            (
                "extra/stale.md",
                "---\ngenerated:\n  by: okf-rs/0.1.0\n---\n",
            ),
            ("README.md", "---\ngenerated:\n  by: okf-rs/0.1.0\n---\n"),
        ];
        for (path, content) in user_files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        let summary = write_bundle(&[f], dir.path(), None).unwrap();

        assert_eq!(summary.removed, 0);
        for (path, _) in user_files {
            assert!(dir.path().join(path).exists(), "{path} was removed");
        }
    }

    #[test]
    fn recognizes_the_okf_rs_stamp_in_any_version_and_line_ending() {
        assert!(is_generated_concept(
            "---\ntype: Rust Function\ngenerated:\n  by: okf-rs/0.6.0\n---\n"
        ));
        assert!(is_generated_concept(
            "---\r\ntitle: f\r\ngenerated:\r\n  by: \"okf-rs/0.7.0\"\r\n---\r\n"
        ));
        assert!(!is_generated_concept("---\ngenerated:\n  by: alice\n---\n"));
        // `by:` under a different key, or after the frontmatter, isn't the stamp.
        assert!(!is_generated_concept(
            "---\nauthor:\n  by: okf-rs/0.7.0\n---\n"
        ));
        assert!(!is_generated_concept(
            "---\ntitle: f\n---\ngenerated:\n  by: okf-rs/0.7.0\n"
        ));
        assert!(!is_generated_concept("generated:\n  by: okf-rs/0.7.0\n"));
    }

    #[test]
    fn a_case_only_rename_keeps_the_rewritten_file() {
        let dir = tempfile::tempdir().unwrap();
        let lower = concept(ConceptKind::Function, "run", "auth.run", "src/auth.rs");
        write_bundle(&[lower], dir.path(), None).unwrap();

        let upper = concept(ConceptKind::Function, "Run", "auth.Run", "src/auth.rs");
        write_bundle(std::slice::from_ref(&upper), dir.path(), None).unwrap();

        // On a case-insensitive filesystem the file keeps its old spelling;
        // on a case-sensitive one `run.md` is stale but kept (the
        // conservative side). Either way the concept's file must exist.
        assert!(dir.path().join(format!("{}.md", upper.id)).exists());
    }
}
