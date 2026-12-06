//! Writes a set of [`okf_parser::Concept`]s out as an OKF 0.3 bundle: one
//! markdown file with YAML frontmatter per concept, grouped into per-kind
//! directories, with an `index.md` at the bundle root and at each
//! directory. Each concept's relationships are rendered both into the
//! markdown body (human-readable `# Calls` / `# Imports` / ... sections,
//! cross-linked where the target is in the bundle) and into the
//! `x-okf-rs-relationships` frontmatter key (machine-readable target ids
//! grouped by kind), so `okf_parser::read_bundle` can reconstruct the full
//! graph from a bundle on disk without re-analyzing the project.
//!
//! Regenerating into an existing bundle merges instead of overwriting
//! (`docs/migration-okf-03.md`, D4 and D12): okf-rs rewrites the keys and
//! bodies it owns, keeps every other key byte for byte, and stops before
//! writing anything when it can't do that safely. The new bundle is built
//! next to the old one and swapped in only once it passes its check.

mod agents;
mod existing;
mod merge;
mod problems;
mod swap;

use anyhow::{anyhow, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use existing::{EntryType, Existing, ExistingEntry, Owner};
use merge::{MergeError, Slot};
use okf_core::git::ChangeClock;
use okf_parser::path::{PathSet, Reference};
use okf_parser::{digest, keys, timestamp, values};
use okf_parser::{Concept, ConceptKind, RelationKind};
use okf_render::{capitalize, contains_members, group_by_kind_dir, relative_link};
use serde::Serialize;
use serde_yaml::Mapping;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use swap::NewFile;

pub use agents::write_agent_entrypoints;
pub use problems::{Problem, RegenerationBlocked};

/// The OKF spec version `okf-rs` writes (spec §12), declared once in the
/// bundle root's `index.md` frontmatter.
const OKF_SPEC_VERSION: &str = "0.3";

/// The generator name in the root's `x-okf-rs-generator`.
const GENERATOR_NAME: &str = "okf-rs";

/// The actor identity `okf-rs` fills into every concept's `generated.by`
/// (spec §7's `<producer>/<version>` convention).
const PRODUCER: &str = concat!("okf-rs/", env!("CARGO_PKG_VERSION"));

/// How [`write_bundle`] writes.
#[derive(Debug, Clone, Copy)]
pub struct WriteOptions<'a> {
    /// The commit the bundle is generated from
    /// (`okf_core::git::head_revision`, typically), recorded as
    /// `x-okf-rs-generator.source_revision` in the root `index.md`. `None`
    /// when it's unknown (no git repository), or for a scratch write that
    /// shouldn't claim real provenance (`--check-determinism`,
    /// `--check-fresh`).
    pub source_revision: Option<&'a str>,
    /// Where `generated.at` comes from for a new or changed concept (D5).
    pub clock: &'a ChangeClock,
    /// Overwrite bodies that were edited by hand instead of stopping
    /// (D12 rule 8). Each one is listed in [`WriteSummary::discarded_bodies`].
    pub discard_body_edits: bool,
}

/// What [`write_bundle`] did beyond writing the bundle itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteSummary {
    /// Stale files removed: okf-rs's own output from an earlier run for
    /// concepts (or whole kind directories) that no longer exist.
    pub removed: usize,
    /// Bundle-relative files whose hand-edited body was overwritten,
    /// because of [`WriteOptions::discard_body_edits`].
    pub discarded_bodies: Vec<String>,
    /// An earlier run was killed while swapping the bundle in, and this
    /// run first put the previous bundle back (D12 rule 5).
    pub restored: bool,
}

#[derive(Serialize)]
struct ConceptHead<'a> {
    #[serde(rename = "type")]
    type_: &'a str,
    title: &'a str,
}

#[derive(Serialize)]
struct ConceptTags<'a> {
    tags: &'a [String],
}

/// The `x-okf-rs-*` keys of a concept file, in the order they're written.
#[derive(Serialize)]
struct ConceptTail<'a> {
    /// The concept's location, relative to the project root (not a path
    /// field: it doesn't point into the bundle).
    #[serde(rename = "x-okf-rs-source")]
    source: String,
    /// Only written for non-public concepts: absence means public.
    #[serde(
        rename = "x-okf-rs-visibility",
        skip_serializing_if = "Option::is_none"
    )]
    visibility: Option<&'static str>,
    #[serde(rename = "x-okf-rs-fingerprint")]
    fingerprint: &'a str,
    #[serde(rename = "x-okf-rs-body-hash")]
    body_hash: &'a str,
    /// Only written while the `description` is one okf-rs wrote (D4).
    #[serde(
        rename = "x-okf-rs-description-hash",
        skip_serializing_if = "Option::is_none"
    )]
    description_hash: Option<&'a str>,
    /// Target concept ids grouped by relation kind, so a bundle on disk
    /// carries the full call/import graph (see `okf_parser::read_bundle`,
    /// the reverse of this). Only written when non-empty.
    #[serde(
        rename = "x-okf-rs-relationships",
        skip_serializing_if = "Option::is_none"
    )]
    relationships: Option<RelationshipsFrontmatter>,
}

#[derive(Serialize)]
struct RootGenerator<'a> {
    #[serde(rename = "x-okf-rs-generator")]
    generator: GeneratorFields<'a>,
    #[serde(rename = "x-okf-rs-body-hash")]
    body_hash: &'a str,
}

#[derive(Serialize)]
struct GeneratorFields<'a> {
    name: &'static str,
    version: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_revision: Option<&'a str>,
}

/// One rendered `x-okf-rs-relationships.<kind>` entry: the target id, plus
/// how this edge was produced (`tree-sitter`, or the language server that
/// resolved it) and how much to trust it. `okf_parser::read_bundle` also
/// accepts a plain target-id string in this position (a hand-edited entry
/// kept simple); `okf-generator` itself only ever writes this shape.
#[derive(Serialize)]
struct RelationshipEntry {
    target: String,
    resolved_by: String,
    confidence: &'static str,
    /// The resolver's own reported version, when known — see
    /// `okf_parser::Relationship::resolver_version`. Omitted for every
    /// `tree-sitter` edge and any resolver that didn't report one.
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
/// concept has no relationships, so the key is omitted entirely rather
/// than written as an empty mapping.
///
/// A target appearing more than once under the same kind — e.g. a
/// function calling the same callee from two call sites — is collapsed to
/// its first occurrence: the key records *which* concepts a relationship
/// holds toward, not how many times or where (see
/// `unique_by_kind_and_target`).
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
/// Shared by `relationships_frontmatter` and `render_body` so the
/// frontmatter key and the human-readable sections always agree.
fn unique_by_kind_and_target<'a>(
    rels: impl Iterator<Item = &'a okf_parser::Relationship>,
) -> Vec<&'a okf_parser::Relationship> {
    let mut seen: HashSet<(RelationKind, &str)> = HashSet::new();
    rels.filter(|rel| seen.insert((rel.kind, rel.target.as_str())))
        .collect()
}

/// Writes `concepts` to `output_dir` as an OKF 0.3 bundle
/// (`docs/migration-okf-03.md`, D4, D5 and D12).
///
/// 1. An earlier run killed while swapping is cleaned up first
///    ([`WriteSummary::restored`]).
/// 2. The existing bundle is read as plain files, so this works over any
///    bundle, OKF 0.2 included. Every file okf-rs is about to write is
///    merged with the file already there: okf-rs's keys and body are
///    regenerated, every other key is kept byte for byte with its
///    comments.
/// 3. Anything that can't be carried over safely is collected for the
///    whole bundle first. If there is anything, this returns a
///    [`RegenerationBlocked`] error listing all of it, and nothing on disk
///    has changed.
/// 4. The new bundle is built in `.<name>.okf-rs-staging`, with every file
///    okf-rs didn't write copied in unchanged, checked against the
///    conformance rules, and swapped in for the old one.
///
/// Duplicate-id concepts (see [`Concept::disambiguate_ids`]) are renamed
/// rather than silently overwriting one another; if a rename still can't
/// produce a fully unique set, this fails before writing anything. The
/// check is case-insensitive, because ids become file paths and the most
/// common file systems ignore case.
///
/// Files okf-rs wrote in an earlier run for concepts that no longer exist
/// are left out of the new bundle; [`WriteSummary::removed`] counts them.
pub fn write_bundle(
    concepts: &[Concept],
    output_dir: &Path,
    options: &WriteOptions<'_>,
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

    let shown = shown_path(output_dir);
    let output = swap::target(output_dir);
    let _lock = swap::lock(&output, &shown)?;
    let restored = swap::recover(&output, &shown)?;
    let existing = Existing::read(&output, &kind_dirs())?;
    let plan = plan(concepts, &existing, options, &shown)?;
    if plan.removed == 0 && plan.moved == 0 && unchanged(&plan.written, &existing) {
        // Nothing to write: leave the bundle, and its timestamps, alone.
        return Ok(WriteSummary {
            removed: 0,
            discarded_bodies: plan.discarded,
            restored,
        });
    }

    let staging = okf_parser::bundle::staging_dir(&output);
    let built = swap::build(&staging, &plan.written, &plan.kept)
        .and_then(|()| swap::check(&staging, &plan.written, &shown))
        .and_then(|()| {
            if existing.unchanged_on_disk(&output)? {
                Ok(())
            } else {
                Err(anyhow!(
                    "{shown}/ changed while `okf-rs generate` was running, so it was left as it \
                     was.\nRun `okf-rs generate` again."
                ))
            }
        })
        .and_then(|()| swap::swap(&staging, &output, &shown));
    if let Err(error) = built {
        swap::discard(&staging);
        return Err(error);
    }
    Ok(WriteSummary {
        removed: plan.removed,
        discarded_bodies: plan.discarded,
        restored,
    })
}

/// The `description` of every existing file under `output_dir`, by concept
/// id, read the way [`write_bundle`] reads them (G12): plain frontmatter,
/// so it works over any bundle, OKF 0.2 included. A missing directory has
/// none. After an interrupted swap, they come from the previous bundle,
/// which `write_bundle` is about to put back.
pub fn existing_descriptions(output_dir: &Path) -> Result<HashMap<String, String>> {
    let output = swap::target(output_dir);
    let previous = okf_parser::bundle::previous_dir(&output);
    let dir = if std::fs::symlink_metadata(&output).is_err() && previous.is_dir() {
        previous
    } else {
        output
    };
    let existing = Existing::read(&dir, &kind_dirs())?;
    Ok(existing
        .entries
        .iter()
        .filter(|entry| entry.relative.ends_with(".md"))
        .filter_map(|entry| {
            let description = merge::kept_description(&entry.mapping()?)?;
            let id = entry.relative.strip_suffix(".md")?.to_string();
            Some((id, description))
        })
        .collect())
}

/// Whether every file of the new bundle is already on disk, byte for byte
/// and with the same spelling.
fn unchanged(written: &[NewFile], existing: &Existing) -> bool {
    written.iter().all(|file| {
        existing.get(&file.relative).is_some_and(|entry| {
            entry.relative == file.relative && entry.text.as_deref() == Some(file.content.as_str())
        })
    })
}

/// The output path as the user wrote it, without a trailing separator.
fn shown_path(output_dir: &Path) -> String {
    let text = output_dir.display().to_string();
    let trimmed = text.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        text
    } else {
        trimmed.to_string()
    }
}

/// The per-kind directories okf-rs writes to (`functions/`, ...).
fn kind_dirs() -> Vec<&'static str> {
    let mut dirs: Vec<&str> = ConceptKind::ALL.iter().map(|k| k.bundle_dir()).collect();
    dirs.sort_unstable();
    dirs.dedup();
    dirs
}

/// The new bundle, ready to build.
struct Plan<'e> {
    written: Vec<NewFile>,
    kept: Vec<&'e ExistingEntry>,
    removed: usize,
    /// Files from okf-rs 0.8 whose content now lives under another name.
    moved: usize,
    discarded: Vec<String>,
}

/// What okf-rs knows about the file it is about to replace.
struct Previous<'e> {
    entry: &'e ExistingEntry,
    /// The frontmatter block, with LF line endings.
    yaml: String,
    mapping: Mapping,
}

/// One concept on its way to a file.
struct PendingConcept<'c, 'e> {
    concept: &'c Concept,
    relative: String,
    previous: Option<Previous<'e>>,
    after: String,
    body_hash: String,
    description: DescriptionPlan,
    fingerprint: String,
    /// `generated.at`, when it can be kept from the previous file (D5).
    kept_at: Option<String>,
}

/// What happens to a concept's `description` (D4).
#[derive(Debug, PartialEq, Eq)]
struct DescriptionPlan {
    /// The text okf-rs writes, replacing any existing entry. `None` copies
    /// the existing entry, if any, as it is.
    write: Option<String>,
    /// The description the file ends up with, for the fingerprint.
    text: String,
    /// `x-okf-rs-description-hash`, while the description is okf-rs's.
    hash: Option<String>,
}

/// okf-rs owns a description it wrote, as long as it still matches
/// `x-okf-rs-description-hash`: a newer one from the source (a DITA
/// `shortdesc`, or `--enrich`) replaces it, and without one it stays. A
/// description that matches the source's counts as okf-rs's too, which
/// covers a bundle from okf-rs 0.8, written before the hash. Any other
/// description is a person's: kept as it is, with no hash.
fn plan_description(existing: Option<&Mapping>, source: Option<&str>) -> DescriptionPlan {
    let hash = |text: &str| digest::sha256(&[text]);
    let current = existing.and_then(merge::kept_description);
    let Some(current) = current else {
        // Absent or empty: the source's, if there is one.
        return match source {
            Some(new) => DescriptionPlan {
                write: Some(new.to_string()),
                text: new.to_string(),
                hash: Some(hash(new)),
            },
            None => DescriptionPlan {
                write: None,
                text: String::new(),
                hash: None,
            },
        };
    };
    let stored = existing.and_then(|m| values::string(m.get(keys::DESCRIPTION_HASH)));
    let ours = stored == Some(hash(&current).as_str()) || source == Some(current.as_str());
    match source {
        Some(new) if ours && new != current => DescriptionPlan {
            write: Some(new.to_string()),
            text: new.to_string(),
            hash: Some(hash(new)),
        },
        _ => DescriptionPlan {
            write: None,
            hash: ours.then(|| hash(&current)),
            text: current,
        },
    }
}

fn plan<'e>(
    concepts: &[Concept],
    existing: &'e Existing,
    options: &WriteOptions<'_>,
    shown: &str,
) -> Result<Plan<'e>> {
    let bundle_ids: HashSet<&str> = concepts.iter().map(|c| c.id.as_str()).collect();
    let by_dir = group_by_kind_dir(concepts);
    let mut blocked = RegenerationBlocked::new(shown.to_string());
    let mut discarded = Vec::new();

    // Every path this run writes, by its lowercased form (see
    // `Existing::get`).
    let mut written_paths: HashMap<String, String> = HashMap::new();
    let mut add_written = |path: String| {
        written_paths.insert(path.to_lowercase(), path);
    };
    add_written("index.md".to_string());
    for concept in concepts {
        add_written(format!("{}.md", concept.id));
    }
    for dir in by_dir.keys() {
        add_written(format!("{dir}/index.md"));
    }

    // Files from okf-rs 0.8 whose content moves to another name.
    let mut moved: HashSet<String> = HashSet::new();
    let mut pending = Vec::with_capacity(concepts.len());
    for concept in concepts {
        let relative = format!("{}.md", concept.id);
        let what = format!("the concept `{}`", concept.id);
        let previous = match log_shift(concept, existing) {
            Some(old) => {
                // The file at the new name, if any, must be okf-rs's.
                if let Some(own) = existing.get(&relative) {
                    if own.entry_type != EntryType::File || own.owner == Owner::Other {
                        blocked.add(&own.relative, Problem::NotOurs { what: what.clone() });
                    }
                }
                match existing.get(&old) {
                    Some(entry) if entry.owner == Owner::LegacyConcept => {
                        moved.insert(entry.relative.to_lowercase());
                        previous_file(existing, &old, &what, &mut blocked, |_| true)
                    }
                    _ => None,
                }
            }
            None => previous_file(existing, &relative, &what, &mut blocked, |owner| {
                matches!(owner, Owner::LegacyConcept | Owner::CurrentConcept)
            }),
        };
        let body = render_body(concept, concepts, &bundle_ids);
        let after = if body.is_empty() {
            String::new()
        } else {
            format!("\n{body}\n")
        };
        let body_hash = digest::body_hash(&after);
        if let Some(previous) = &previous {
            if previous.entry.owner == Owner::CurrentConcept
                && body_edited(previous, &relative, options, &mut blocked)
            {
                discarded.push(relative.clone());
            }
        }
        let frontmatter_type = concept.frontmatter_type();
        let description = plan_description(
            previous.as_ref().map(|p| &p.mapping),
            concept.description.as_deref(),
        );
        let fingerprint = digest::sha256(&[
            &frontmatter_type,
            &concept.name,
            &description.text,
            concept.signature.as_deref().unwrap_or_default(),
            concept.source_digest.as_deref().unwrap_or_default(),
        ]);
        let kept_at = previous
            .as_ref()
            .filter(|p| p.entry.owner == Owner::CurrentConcept)
            .filter(|p| values::string(p.mapping.get(keys::FINGERPRINT)) == Some(&fingerprint))
            .and_then(|p| p.mapping.get("generated")?.as_mapping()?.get("at").cloned())
            .and_then(|at| timestamp::parse(Some(&at))?.instant())
            .map(format_time);
        pending.push(PendingConcept {
            concept,
            relative,
            previous,
            after,
            body_hash,
            description,
            fingerprint,
            kept_at,
        });
    }

    // D5: one batched lookup for every concept that needs a change time.
    let mut files: Vec<&str> = pending
        .iter()
        .filter(|p| p.kept_at.is_none())
        .map(|p| p.concept.location.file.as_str())
        .filter(|file| !file.is_empty())
        .collect();
    files.sort_unstable();
    files.dedup();
    let times = options.clock.change_times(&files);

    let mut written = Vec::with_capacity(pending.len() + by_dir.len() + 1);
    for item in &pending {
        let at = item.kept_at.clone().unwrap_or_else(|| {
            format_time(
                times
                    .get(&item.concept.location.file)
                    .copied()
                    .unwrap_or_else(|| options.clock.fallback()),
            )
        });
        match render_concept_frontmatter(item, &at) {
            Ok(frontmatter) => written.push(NewFile {
                relative: item.relative.clone(),
                content: format!("---\n{frontmatter}---\n{}", item.after),
            }),
            Err(error) => blocked.add(&item.relative, merge_problem(error)),
        }
    }

    for (dir, entries) in &by_dir {
        let relative = format!("{dir}/index.md");
        let what = format!("the index of `{dir}/`");
        previous_file(existing, &relative, &what, &mut blocked, |owner| {
            owner == Owner::DirIndex
        });
        written.push(NewFile {
            content: render_dir_index(dir, entries),
            relative,
        });
    }

    let root_previous = previous_file(
        existing,
        "index.md",
        "the bundle's root index",
        &mut blocked,
        |owner| matches!(owner, Owner::LegacyRoot | Owner::CurrentRoot),
    );
    if let Some(previous) = &root_previous {
        if previous.entry.owner == Owner::CurrentRoot
            && body_edited(previous, "index.md", options, &mut blocked)
        {
            discarded.push("index.md".to_string());
        }
    }
    match render_root_index(&by_dir, root_previous.as_ref(), options.source_revision) {
        Ok(content) => written.push(NewFile {
            relative: "index.md".to_string(),
            content,
        }),
        Err(error) => blocked.add("index.md", merge_problem(error)),
    }

    // What else goes into the new bundle: every existing entry that isn't
    // replaced, except okf-rs's own files for concepts that are gone.
    let kind_dirs = kind_dirs();
    let has_children: HashSet<&str> = existing
        .entries
        .iter()
        .filter_map(|e| e.relative.rsplit_once('/').map(|(parent, _)| parent))
        .collect();
    let mut kept = Vec::new();
    let mut removed = 0;
    let mut moved_away = 0;
    for entry in &existing.entries {
        let lower = entry.relative.to_lowercase();
        if let Some(written) = written_paths.get(&lower) {
            // The entry okf-rs replaces, or another spelled differently
            // that okf-rs would otherwise drop without a word.
            let replaced = existing
                .get(written)
                .is_some_and(|replaced| std::ptr::eq(replaced, entry));
            if !replaced {
                blocked.add(
                    &entry.relative,
                    Problem::CaseConflict {
                        written: written.clone(),
                    },
                );
            }
            continue;
        }
        if moved.contains(&lower) {
            moved_away += 1;
            continue;
        }
        let in_kind_dir = entry
            .relative
            .split_once('/')
            .is_some_and(|(top, _)| kind_dirs.contains(&top));
        if in_kind_dir
            && matches!(
                entry.owner,
                Owner::LegacyConcept | Owner::CurrentConcept | Owner::DirIndex
            )
        {
            removed += 1;
            continue;
        }
        // A directory is created for whatever ends up in it; only an empty
        // one is copied as such.
        if entry.entry_type == EntryType::Dir && has_children.contains(entry.relative.as_str()) {
            continue;
        }
        kept.push(entry);
    }

    // D12 rule 4: relative paths in files from okf-rs 0.8.
    let new_paths = PathSet::new(
        written.iter().map(|f| f.relative.clone()).chain(
            kept.iter()
                .filter(|e| e.entry_type == EntryType::File)
                .filter(|e| !e.relative.split('/').any(|part| part.starts_with('.')))
                .map(|e| e.relative.clone()),
        ),
    );
    for item in &pending {
        if let Some(previous) = &item.previous {
            if previous.entry.owner == Owner::LegacyConcept {
                ambiguous_paths(&item.relative, &previous.mapping, &new_paths, &mut blocked);
            }
        }
    }

    if !blocked.is_empty() {
        return Err(blocked.into());
    }
    Ok(Plan {
        written,
        kept,
        removed,
        moved: moved_away,
        discarded,
    })
}

/// okf-rs 0.8 wrote the concepts named `log` in one folder to `log.md`,
/// `log-2.md`, ... OKF 0.3 reserves `log.md`, so they are now `log-2.md`,
/// `log-3.md`, ... (`Concept::disambiguate_ids`). When the folder still
/// has the `log.md` okf-rs 0.8 wrote, the file a concept now named
/// `log-<n>` comes from is the one before it: `log.md` for `log-2`.
fn log_shift(concept: &Concept, existing: &Existing) -> Option<String> {
    let (prefix, last) = concept.id.rsplit_once('/')?;
    let (stem, number) = last.rsplit_once('-')?;
    if !stem.eq_ignore_ascii_case("log") || !concept.name.eq_ignore_ascii_case("log") {
        return None;
    }
    let number: u32 = number.parse().ok().filter(|&n| n >= 2)?;
    let old_naming = existing
        .get(&format!("{prefix}/{stem}.md"))
        .is_some_and(|entry| entry.owner == Owner::LegacyConcept);
    if !old_naming {
        return None;
    }
    Some(if number == 2 {
        format!("{prefix}/{stem}.md")
    } else {
        format!("{prefix}/{stem}-{}.md", number - 1)
    })
}

/// The file okf-rs is about to replace at `relative`, when it can be
/// merged into. Records a problem when the file is there but okf-rs
/// didn't write it (`ours` is false for its owner), or its frontmatter
/// can't be read.
fn previous_file<'e>(
    existing: &'e Existing,
    relative: &str,
    what: &str,
    blocked: &mut RegenerationBlocked,
    ours: impl Fn(Owner) -> bool,
) -> Option<Previous<'e>> {
    let entry = existing.get(relative)?;
    let not_ours = |blocked: &mut RegenerationBlocked| {
        blocked.add(
            &entry.relative,
            Problem::NotOurs {
                what: what.to_string(),
            },
        );
    };
    if entry.entry_type != EntryType::File {
        not_ours(blocked);
        return None;
    }
    let yaml = match entry.split() {
        Err(detail) => {
            blocked.add(&entry.relative, Problem::InvalidYaml { detail });
            return None;
        }
        Ok(Some((yaml, _))) => Some(yaml),
        Ok(None) => None,
    };
    let mapping = match yaml.as_deref().map(okf_parser::frontmatter::mapping) {
        Some(Err(error)) => {
            blocked.add(
                &entry.relative,
                Problem::InvalidYaml {
                    detail: yaml_detail(&error),
                },
            );
            return None;
        }
        Some(Ok(mapping)) => mapping,
        None => Mapping::new(),
    };
    if !ours(entry.owner) {
        not_ours(blocked);
        return None;
    }
    Some(Previous {
        entry,
        yaml: yaml.unwrap_or_default(),
        mapping,
    })
}

fn yaml_detail(error: &okf_parser::frontmatter::MappingError) -> String {
    match error {
        okf_parser::frontmatter::MappingError::Yaml(message) => message.clone(),
        okf_parser::frontmatter::MappingError::NotAMapping => {
            "the frontmatter is not a YAML mapping".to_string()
        }
    }
}

fn merge_problem(error: MergeError) -> Problem {
    match error {
        MergeError::InvalidYaml(detail) => Problem::InvalidYaml { detail },
        MergeError::Unmergeable => Problem::Unmergeable,
    }
}

/// D12 rule 8: whether the body of a file okf-rs 0.9 or later wrote was
/// edited, or its hash removed. Records a problem unless the user asked to
/// discard such edits; returns true when the edited body will be
/// overwritten.
fn body_edited(
    previous: &Previous<'_>,
    relative: &str,
    options: &WriteOptions<'_>,
    blocked: &mut RegenerationBlocked,
) -> bool {
    let body = match previous.entry.split() {
        Ok(Some((_, body))) => body,
        _ => return false,
    };
    let stored = values::string(previous.mapping.get(keys::BODY_HASH));
    if stored == Some(digest::body_hash(body).as_str()) {
        return false;
    }
    if options.discard_body_edits {
        return true;
    }
    blocked.add(
        relative,
        Problem::BodyEdited {
            hash_missing: stored.is_none(),
        },
    );
    false
}

/// D12 rule 4: a relative value in a path field (§6.2) of a file from
/// okf-rs 0.8 below the bundle root. OKF 0.2 read it from the bundle root
/// and OKF 0.3 reads it from the file's folder.
fn ambiguous_paths<'m>(
    relative: &str,
    mapping: &'m Mapping,
    new_paths: &PathSet,
    blocked: &mut RegenerationBlocked,
) {
    if !relative.contains('/') {
        return;
    }
    let mut fields: Vec<(String, &str)> = Vec::new();
    let mut add = |key: String, value: Option<&'m serde_yaml::Value>| {
        if let Some(text) = values::string(value) {
            fields.push((key, text));
        }
    };
    add("superseded_by".to_string(), mapping.get("superseded_by"));
    add("computation".to_string(), mapping.get("computation"));
    for parent in ["executor", "attester"] {
        if let Some(inner) = mapping.get(parent).and_then(|v| v.as_mapping()) {
            add(format!("{parent}.resource"), inner.get("resource"));
        }
    }
    for (index, source) in values::list(mapping.get("sources")).into_iter().enumerate() {
        if let Some(inner) = source.as_mapping() {
            add(format!("sources[{index}].resource"), inner.get("resource"));
        }
    }
    for (key, value) in fields {
        if value.starts_with('/') {
            continue;
        }
        // A `resource` may be a scope descriptor, which isn't a path (§5.1,
        // §6.2). `superseded_by` and `computation` are always paths.
        if key.ends_with("resource") && value.chars().any(char::is_whitespace) {
            continue;
        }
        let reading = |text: &str| -> Option<(String, bool)> {
            match okf_parser::path::reference(text, relative)? {
                Reference::Url => None,
                Reference::OutsideRoot => Some((value.to_string(), false)),
                Reference::Path { path, .. } => {
                    let exists = new_paths.is_file(&path) || new_paths.is_directory(&path);
                    Some((path, exists))
                }
            }
        };
        let (Some(file_reading), Some(root_reading)) =
            (reading(value), reading(&format!("/{value}")))
        else {
            continue;
        };
        if file_reading.0 == root_reading.0 {
            continue;
        }
        blocked.add(
            relative,
            Problem::AmbiguousPath {
                key,
                value: value.to_string(),
                root_reading,
                file_reading,
            },
        );
    }
}

fn format_time(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// A serde value as YAML entries, without the document marker; empty for
/// a value with no entries.
fn render_yaml<T: Serialize>(value: &T) -> Result<String, MergeError> {
    let text =
        serde_yaml::to_string(value).map_err(|error| MergeError::InvalidYaml(error.to_string()))?;
    let text = text.strip_prefix("---\n").unwrap_or(&text);
    Ok(if text.trim() == "{}" {
        String::new()
    } else {
        text.to_string()
    })
}

/// Whether okf-rs owns, and drops, a top-level key of an existing concept
/// file (D4; D12 rule 3 for files from okf-rs 0.8).
fn concept_key_is_owned(key: &str, legacy: bool) -> bool {
    matches!(key, "type" | "title" | "tags")
        || key.starts_with(keys::PREFIX)
        || (legacy && keys::legacy::CONCEPT_KEYS.contains(&key))
}

fn render_concept_frontmatter(
    item: &PendingConcept<'_, '_>,
    at: &str,
) -> Result<String, MergeError> {
    let concept = item.concept;
    let frontmatter_type = concept.frontmatter_type();
    let head = render_yaml(&ConceptHead {
        type_: &frontmatter_type,
        title: &concept.name,
    })?;
    let tags = if concept.tags.is_empty() {
        String::new()
    } else {
        render_yaml(&ConceptTags {
            tags: &concept.tags,
        })?
    };
    let tail = render_yaml(&ConceptTail {
        source: concept.location.to_string(),
        visibility: (!concept.is_public).then_some("private"),
        fingerprint: &item.fingerprint,
        body_hash: &item.body_hash,
        description_hash: item.description.hash.as_deref(),
        relationships: relationships_frontmatter(concept),
    })?;
    let slots = [
        Slot::Owned(head),
        Slot::Description(item.description.write.clone()),
        Slot::Owned(tags),
        Slot::Generated {
            by: PRODUCER.to_string(),
            at: at.to_string(),
        },
        Slot::Owned(tail),
    ];
    let legacy = item
        .previous
        .as_ref()
        .is_some_and(|p| p.entry.owner == Owner::LegacyConcept);
    let owned = move |key: &str| concept_key_is_owned(key, legacy);
    merge::merge(
        item.previous.as_ref().map(|p| p.yaml.as_str()),
        &slots,
        &owned,
    )
}

fn render_body(concept: &Concept, all: &[Concept], bundle_ids: &HashSet<&str>) -> String {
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

    body.trim_end().to_string()
}

/// A kind directory's `index.md`. A subdirectory index has no
/// frontmatter (§8), so it has no body hash: okf-rs recognizes it by its
/// shape instead (see `existing::is_generated_dir_index`).
fn render_dir_index(dir: &str, entries: &[&Concept]) -> String {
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
    content
}

/// The bundle-root `index.md`, the one index file with frontmatter (§8.1).
/// okf-rs owns `okf_version` and `x-okf-rs-generator`, which says which
/// okf-rs, from which commit, produced the bundle; `title`, `description`,
/// `license` and every other key are kept (D4).
///
/// No wall-clock time is written here. `source_revision` is left out of
/// `--check-determinism`'s and `--check-fresh`'s comparisons (see
/// `okf-cli`), because a commit that doesn't touch the analyzed source
/// would otherwise make the bundle look stale.
fn render_root_index(
    by_dir: &BTreeMap<&str, Vec<&Concept>>,
    previous: Option<&Previous<'_>>,
    source_revision: Option<&str>,
) -> Result<String, MergeError> {
    let mut body = String::from("# Knowledge Base\n\n");
    for (dir, entries) in by_dir {
        body.push_str(&format!(
            "- [{}]({}/index.md) ({})\n",
            capitalize(dir),
            dir,
            entries.len()
        ));
    }
    let after = format!("\n{body}");
    let body_hash = digest::body_hash(&after);
    let mut owned = format!("okf_version: \"{OKF_SPEC_VERSION}\"\n");
    owned.push_str(&render_yaml(&RootGenerator {
        generator: GeneratorFields {
            name: GENERATOR_NAME,
            version: env!("CARGO_PKG_VERSION"),
            source_revision,
        },
        body_hash: &body_hash,
    })?);
    let legacy = previous.is_some_and(|p| p.entry.owner == Owner::LegacyRoot);
    let is_owned = move |key: &str| {
        key == "okf_version"
            || key.starts_with(keys::PREFIX)
            || (legacy && keys::legacy::ROOT_KEYS.contains(&key))
    };
    let frontmatter = merge::merge(
        previous.map(|p| p.yaml.as_str()),
        &[Slot::Owned(owned)],
        &is_owned,
    )?;
    Ok(format!("---\n{frontmatter}---\n{after}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use okf_parser::{ConceptKind, Language, Location, Relationship};
    use std::fs;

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
            source_digest: Some(digest::sha256(&[name])),
            relationships: Vec::new(),
        }
    }

    fn time(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, day, 12, 0, 0).unwrap()
    }

    fn write_at(concepts: &[Concept], output: &Path, day: u32) -> Result<WriteSummary> {
        let clock = ChangeClock::fixed(time(day));
        write_bundle(
            concepts,
            output,
            &WriteOptions {
                source_revision: None,
                clock: &clock,
                discard_body_edits: false,
            },
        )
    }

    fn write(concepts: &[Concept], output: &Path) -> Result<WriteSummary> {
        write_at(concepts, output, 1)
    }

    fn discarding(concepts: &[Concept], output: &Path) -> Result<WriteSummary> {
        let clock = ChangeClock::fixed(time(1));
        write_bundle(
            concepts,
            output,
            &WriteOptions {
                source_revision: None,
                clock: &clock,
                discard_body_edits: true,
            },
        )
    }

    /// Every file under `dir`, with its bytes.
    fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        walkdir::WalkDir::new(dir)
            .into_iter()
            .map(Result::unwrap)
            .filter(|e| e.file_type().is_file())
            .map(|e| {
                let relative = e
                    .path()
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                (relative, fs::read(e.path()).unwrap())
            })
            .collect()
    }

    fn read(output: &Path, relative: &str) -> String {
        fs::read_to_string(output.join(relative)).unwrap()
    }

    fn edit(output: &Path, relative: &str, from: &str, to: &str) {
        let text = read(output, relative);
        assert!(text.contains(from), "{relative} has no `{from}`:\n{text}");
        fs::write(output.join(relative), text.replacen(from, to, 1)).unwrap();
    }

    fn blocked(error: anyhow::Error) -> RegenerationBlocked {
        error
            .downcast::<RegenerationBlocked>()
            .expect("a RegenerationBlocked error")
    }

    fn assert_unchanged(output: &Path, before: &BTreeMap<String, Vec<u8>>) {
        assert_eq!(&snapshot(output), before, "the bundle changed");
        assert!(!okf_parser::bundle::staging_dir(output).exists());
        assert!(!okf_parser::bundle::previous_dir(output).exists());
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
        write(&concepts, dir.path()).unwrap();

        assert!(dir.path().join("index.md").exists());
        assert!(dir.path().join("modules/index.md").exists());
        assert!(dir.path().join("functions/index.md").exists());
        assert!(dir.path().join("modules/auth.md").exists());
        // qualified_name "auth.verify_token" -> id "functions/auth/verify_token"
        assert!(dir.path().join("functions/auth/verify_token.md").exists());

        let caller_content = read(dir.path(), "functions/auth/verify_token.md");
        assert!(caller_content.starts_with("---\ntype: Rust Function\n"));
        // Cross-links always resolve correctly (root-relative round trip),
        // even though they aren't the shortest possible relative path.
        assert!(caller_content.contains("[decode_jwt](../../functions/auth/decode_jwt.md)"));

        let module_content = read(dir.path(), "modules/auth.md");
        assert!(module_content.contains("- `std::collections::HashMap`"));
        assert!(module_content.contains("[verify_token]"));
        assert!(module_content.contains("[decode_jwt]"));
    }

    #[test]
    fn writes_the_okf_0_3_keys_in_a_fixed_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = concept(ConceptKind::Function, "run", "run", "src/main.rs");
        run.tags = vec!["entry".to_string()];
        run.location.start_line = 4;
        run.location.end_line = 6;
        write(&[run], dir.path()).unwrap();

        let content = read(dir.path(), "functions/run.md");
        let after = "\n# Signature\n\n`fn run()`\n";
        let fingerprint = digest::sha256(&[
            "Rust Function",
            "run",
            "",
            "fn run()",
            &digest::sha256(&["run"]),
        ]);
        assert_eq!(
            content,
            format!(
                "---\ntype: Rust Function\ntitle: run\ntags:\n- entry\ngenerated:\n  by: {PRODUCER}\n  at: \"2026-01-01T12:00:00Z\"\nx-okf-rs-source: src/main.rs#L4-L6\nx-okf-rs-fingerprint: {fingerprint}\nx-okf-rs-body-hash: {}\n---\n{after}",
                digest::body_hash(after)
            )
        );
        assert!(!content.contains("\nresource:"));
    }

    #[test]
    fn root_index_carries_the_version_and_generator() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &[concept(ConceptKind::Module, "m", "m", "src/m.rs")],
            dir.path(),
        )
        .unwrap();

        let content = read(dir.path(), "index.md");
        assert!(
            content.starts_with(&format!(
                "---\nokf_version: \"0.3\"\nx-okf-rs-generator:\n  name: okf-rs\n  version: {}\nx-okf-rs-body-hash: sha256:",
                env!("CARGO_PKG_VERSION")
            )),
            "{content}"
        );
        assert!(
            !content.contains("source_revision"),
            "an unknown source revision should be omitted, not rendered as null: {content}"
        );
        assert!(!content.contains("generator_name"));
        assert_eq!(
            okf_parser::version::declared(dir.path())
                .unwrap()
                .as_deref(),
            Some("0.3")
        );
    }

    #[test]
    fn root_index_renders_source_revision_when_given() {
        let dir = tempfile::tempdir().unwrap();
        let clock = ChangeClock::fixed(time(1));
        write_bundle(
            &[concept(ConceptKind::Module, "m", "m", "src/m.rs")],
            dir.path(),
            &WriteOptions {
                source_revision: Some("abc123def456"),
                clock: &clock,
                discard_body_edits: false,
            },
        )
        .unwrap();

        let content = read(dir.path(), "index.md");
        assert!(
            content.contains("\n  source_revision: abc123def456\n"),
            "{content}"
        );
    }

    #[test]
    fn the_generated_bundle_is_conformant() {
        let dir = tempfile::tempdir().unwrap();
        let mut caller = concept(ConceptKind::Function, "a", "m.a", "src/m.rs");
        let callee = concept(ConceptKind::Function, "b", "m.b", "src/m.rs");
        caller.relationships.push(Relationship::new(
            RelationKind::Calls,
            callee.id.clone(),
            "b",
        ));
        write(&[caller, callee], dir.path()).unwrap();
        let issues = okf_parser::bundle::conformance::check_bundle(dir.path()).unwrap();
        assert!(issues.is_empty(), "{issues:?}");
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
        write(&[a, b], dir.path()).unwrap();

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
        write(&[a, b], dir.path()).unwrap();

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
        write(&[later, earlier], dir.path()).unwrap();

        assert!(read(dir.path(), "functions/run.md").contains("#L10"));
        assert!(read(dir.path(), "functions/run-2.md").contains("#L20"));
    }

    #[test]
    fn omits_visibility_for_public_and_marks_private() {
        let dir = tempfile::tempdir().unwrap();
        let public = concept(ConceptKind::Function, "run", "run", "src/a.rs");
        let mut private = concept(ConceptKind::Function, "helper", "helper", "src/a.rs");
        private.is_public = false;

        write(&[public, private], dir.path()).unwrap();

        assert!(!read(dir.path(), "functions/run.md").contains("visibility"));
        assert!(
            read(dir.path(), "functions/helper.md").contains("\nx-okf-rs-visibility: private\n")
        );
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

        write(&[caller, callee], dir.path()).unwrap();

        let content = read(dir.path(), "functions/auth/verify_token.md");
        assert!(content.contains(
            "x-okf-rs-relationships:\n  calls:\n  - target: functions/auth/decode_jwt\n"
        ));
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

        write(&[caller, callee], dir.path()).unwrap();

        assert!(
            read(dir.path(), "functions/auth/verify_token.md").contains("resolver_version: 1.88.0")
        );
    }

    #[test]
    fn calling_the_same_target_twice_renders_only_one_line() {
        // A function calling the same callee from two different call
        // sites in its body produces two `Relationship` entries with the
        // same target — both the frontmatter list and the `# Calls` body
        // section should collapse that to one entry.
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

        write(&[caller, callee], dir.path()).unwrap();

        let content = read(dir.path(), "functions/auth/verify_token.md");
        assert!(content.contains(
            "x-okf-rs-relationships:\n  calls:\n  - target: functions/auth/decode_jwt\n"
        ));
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
        // `okf-analyzer` would build for an `--lsp`-resolved edge.
        callee.relationships.push(okf_parser::Relationship {
            kind: RelationKind::CalledBy,
            target: caller.id.clone(),
            target_display: "verify_token".to_string(),
            resolved_by: "rust-analyzer".to_string(),
            confidence: okf_parser::Confidence::Semantic,
            resolver_version: Some("1.88.0".to_string()),
        });

        write(&[caller.clone(), callee.clone()], dir.path()).unwrap();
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
        assert_eq!(read_caller.location, caller.location);
        assert_eq!(read_caller.generated_at, Some(time(1)));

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
        write(&[log], dir.path()).unwrap();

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
        write(&[solo], dir.path()).unwrap();

        assert!(!read(dir.path(), "functions/run.md").contains("relationships"));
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

        write(&[package.clone(), module.clone()], dir.path()).unwrap();

        let package_content = read(dir.path(), "packages/demo.md");
        assert!(package_content.contains("# Contains"));
        assert!(package_content.contains(&format!(
            "[lib]({})",
            relative_link(&package.id, &module.id, "md")
        )));

        let module_content = read(dir.path(), "modules/lib.md");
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
        let first = write(&[module.clone(), old, kept.clone(), gone], dir.path()).unwrap();
        assert_eq!(first.removed, 0);
        assert!(dir.path().join("functions/auth/old_name.md").exists());
        assert!(dir.path().join("classes/auth/Gone.md").exists());

        let renamed = concept(
            ConceptKind::Function,
            "new_name",
            "auth.new_name",
            "src/auth.rs",
        );
        let second = write(&[module, kept, renamed], dir.path()).unwrap();

        assert!(!dir.path().join("functions/auth/old_name.md").exists());
        assert!(dir.path().join("functions/auth/new_name.md").exists());
        assert!(dir.path().join("functions/auth/kept.md").exists());
        // The last class is gone: its file, the kind's index, and the
        // now-empty directories all go.
        assert!(!dir.path().join("classes").exists());
        assert_eq!(second.removed, 3, "old_name.md, Gone.md, classes/index.md");
        assert!(!read(dir.path(), "index.md").contains("classes"));
    }

    #[test]
    fn pruning_keeps_files_okf_rs_did_not_write() {
        let dir = tempfile::tempdir().unwrap();
        let f = concept(ConceptKind::Function, "f", "auth.f", "src/auth.rs");
        write(std::slice::from_ref(&f), dir.path()).unwrap();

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
            (".obsidian/app.json", "{}"),
            ("log.md", "# Log\n\n## 2026-01-01\n\nStarted.\n"),
        ];
        for (path, content) in user_files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        fs::create_dir_all(dir.path().join("empty/inner")).unwrap();

        let summary = write(&[f], dir.path()).unwrap();

        assert_eq!(summary.removed, 0);
        for (path, content) in user_files {
            assert_eq!(read(dir.path(), path), content, "{path} changed");
        }
        assert!(dir.path().join("empty/inner").is_dir());
    }

    #[test]
    fn a_case_only_rename_rewrites_the_file_under_the_new_name() {
        let dir = tempfile::tempdir().unwrap();
        let lower = concept(ConceptKind::Function, "run", "auth.run", "src/auth.rs");
        write(&[lower], dir.path()).unwrap();

        let upper = concept(ConceptKind::Function, "Run", "auth.Run", "src/auth.rs");
        write(std::slice::from_ref(&upper), dir.path()).unwrap();

        let names: Vec<String> = fs::read_dir(dir.path().join("functions/auth"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["Run.md"]);
    }

    /// §6.3, steps 1 to 10.
    #[test]
    fn keeps_metadata_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        let mut run = concept(ConceptKind::Function, "run", "run", "src/main.rs");
        write_at(std::slice::from_ref(&run), out, 1).unwrap();

        let file = "functions/run.md";
        let verified = "# Checked against the spec.\nverified:\n  - by: human:ana\n    at: \"2026-01-02T00:00:00Z\"\n";
        let custom = "# Ticket for the review.\nx-custom-review: REV-1   # inline\n";
        edit(
            out,
            file,
            "x-okf-rs-source:",
            &format!("{verified}{custom}x-okf-rs-source:"),
        );
        edit(
            out,
            file,
            "  at: \"2026-01-01T12:00:00Z\"\n",
            "  at: \"2026-01-01T12:00:00Z\"\n  # The bot's run.\n  x-custom-review: 7\n",
        );

        write_at(std::slice::from_ref(&run), out, 3).unwrap();
        let content = read(out, file);
        assert!(content.contains(verified), "{content}");
        assert!(content.contains(custom), "{content}");
        assert!(
            content.contains("  # The bot's run.\n  x-custom-review: 7\n"),
            "{content}"
        );
        // Unchanged concept: generated.at is kept.
        assert!(
            content.contains("  at: \"2026-01-01T12:00:00Z\"\n"),
            "{content}"
        );

        // The function body changes, with the same signature and calls.
        run.source_digest = Some(digest::sha256(&["run, changed"]));
        write_at(std::slice::from_ref(&run), out, 5).unwrap();
        let step_7 = snapshot(out);
        let content = read(out, file);
        assert!(content.contains(verified), "{content}");
        assert!(
            content.contains("  at: \"2026-01-05T12:00:00Z\"\n"),
            "{content}"
        );
        let read_back = okf_parser::read_bundle(out).unwrap();
        assert_eq!(read_back[0].generated_at, Some(time(5)));
        assert_eq!(
            read_back[0].lifecycle.trust_tier(),
            okf_parser::lifecycle::TrustTier::Unverified
        );

        write_at(std::slice::from_ref(&run), out, 9).unwrap();
        assert_eq!(snapshot(out), step_7);
    }

    #[test]
    fn root_metadata_survives_regeneration() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        let concepts = [concept(ConceptKind::Function, "run", "run", "src/main.rs")];
        write(&concepts, out).unwrap();
        let added = "title: \"My bundle\"\ndescription: About it.\n# Same terms as the code.\nlicense: MIT\nx-team: platform\n";
        edit(
            out,
            "index.md",
            "---\n\n# Knowledge Base",
            &format!("{added}---\n\n# Knowledge Base"),
        );

        write(&concepts, out).unwrap();
        let root = read(out, "index.md");
        assert!(root.contains(added), "{root}");
        assert!(root.starts_with("---\nokf_version: \"0.3\"\n"), "{root}");
    }

    #[test]
    fn a_description_follows_the_source_until_a_person_edits_it() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        let with = |text: Option<&str>| {
            let mut run = concept(ConceptKind::Function, "run", "run", "src/main.rs");
            run.description = text.map(str::to_string);
            run
        };
        let hash_of =
            |text: &str| format!("\nx-okf-rs-description-hash: {}\n", digest::sha256(&[text]));
        write(&[with(Some("Runs the program."))], out).unwrap();
        let file = read(out, "functions/run.md");
        assert!(
            file.contains("\ndescription: Runs the program.\n"),
            "{file}"
        );
        assert!(file.contains(&hash_of("Runs the program.")), "{file}");

        // Without a description from the source (a plain run after
        // `--enrich`), okf-rs's own stays.
        write(&[with(None)], out).unwrap();
        let file = read(out, "functions/run.md");
        assert!(file.contains("\ndescription: Runs the program.\n"));
        assert!(file.contains(&hash_of("Runs the program.")));
        assert_eq!(
            existing_descriptions(out)
                .unwrap()
                .get("functions/run")
                .map(String::as_str),
            Some("Runs the program.")
        );

        // A newer one from the source (an edited DITA shortdesc) replaces
        // it, and `generated.at` moves with it.
        write_at(&[with(Some("Starts the program."))], out, 2).unwrap();
        let file = read(out, "functions/run.md");
        assert!(
            file.contains("\ndescription: Starts the program.\n"),
            "{file}"
        );
        assert!(file.contains(&hash_of("Starts the program.")));
        assert!(file.contains("  at: \"2026-01-02T12:00:00Z\"\n"), "{file}");

        // Edited by a person, it is theirs: kept, and the hash goes.
        edit(
            out,
            "functions/run.md",
            "description: Starts the program.",
            "description: Starts the program, then waits.",
        );
        write(&[with(Some("Starts it."))], out).unwrap();
        let file = read(out, "functions/run.md");
        assert!(
            file.contains("\ndescription: Starts the program, then waits.\n"),
            "{file}"
        );
        assert!(!file.contains("x-okf-rs-description-hash"), "{file}");

        // An empty one is missing, so it is filled.
        edit(
            out,
            "functions/run.md",
            "description: Starts the program, then waits.",
            "description: \"\"",
        );
        write(&[with(Some("Starts it."))], out).unwrap();
        assert!(read(out, "functions/run.md").contains("\ndescription: Starts it.\n"));
    }

    #[test]
    fn plan_description_decides_who_owns_the_description() {
        let mapping = |yaml: &str| okf_parser::frontmatter::mapping(yaml).unwrap();
        let hash = |text: &str| digest::sha256(&[text]);
        // A file from okf-rs 0.8 has no hash: a description equal to the
        // source's is okf-rs's from now on.
        let old = mapping("description: Uses bold text.\n");
        assert_eq!(
            plan_description(Some(&old), Some("Uses bold text.")),
            DescriptionPlan {
                write: None,
                text: "Uses bold text.".to_string(),
                hash: Some(hash("Uses bold text.")),
            }
        );
        // One that differs is a person's.
        assert_eq!(
            plan_description(Some(&old), Some("Uses italic text.")),
            DescriptionPlan {
                write: None,
                text: "Uses bold text.".to_string(),
                hash: None,
            }
        );
        // No description anywhere.
        assert_eq!(
            plan_description(None, None),
            DescriptionPlan {
                write: None,
                text: String::new(),
                hash: None,
            }
        );
    }

    #[test]
    fn invalid_yaml_stops_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        let concepts = [
            concept(ConceptKind::Function, "a", "a", "src/main.rs"),
            concept(ConceptKind::Function, "b", "b", "src/main.rs"),
        ];
        write(&concepts, out).unwrap();
        edit(out, "functions/a.md", "title: a\n", "title: a\nstatus: [\n");
        let before = snapshot(out);

        let error = blocked(write_at(&concepts, out, 2).unwrap_err());
        assert_eq!(
            error.problems().keys().collect::<Vec<_>>(),
            ["functions/a.md"]
        );
        assert!(matches!(
            error.problems()["functions/a.md"][0],
            Problem::InvalidYaml { .. }
        ));
        assert_unchanged(out, &before);
    }

    #[test]
    fn frontmatter_that_only_merges_by_losing_comments_stops() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        let concepts = [concept(ConceptKind::Function, "a", "a", "src/main.rs")];
        write(&concepts, out).unwrap();
        edit(
            out,
            "functions/a.md",
            "title: a\n",
            "title: a\nx-base: &base { team: ops }\n# Same owner.\nx-owner: *base\n",
        );
        let before = snapshot(out);

        let error = blocked(write(&concepts, out).unwrap_err());
        assert_eq!(error.problems()["functions/a.md"], [Problem::Unmergeable]);
        assert_unchanged(out, &before);
    }

    #[test]
    fn a_body_edit_stops_until_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        let concepts = [
            concept(ConceptKind::Function, "a", "a", "src/main.rs"),
            concept(ConceptKind::Function, "b", "b", "src/main.rs"),
        ];
        write(&concepts, out).unwrap();
        edit(
            out,
            "functions/a.md",
            "# Signature",
            "My notes.\n\n# Signature",
        );
        edit(
            out,
            "functions/b.md",
            "title: b\n",
            "title: b\nx-note: kept\n",
        );
        let before = snapshot(out);

        let error = blocked(write(&concepts, out).unwrap_err());
        assert_eq!(
            error.problems().keys().collect::<Vec<_>>(),
            ["functions/a.md"],
            "a frontmatter edit is not a body edit"
        );
        assert_eq!(
            error.problems()["functions/a.md"],
            [Problem::BodyEdited {
                hash_missing: false
            }]
        );
        assert_unchanged(out, &before);

        let summary = discarding(&concepts, out).unwrap();
        assert_eq!(summary.discarded_bodies, ["functions/a.md"]);
        assert!(!read(out, "functions/a.md").contains("My notes."));
        assert!(read(out, "functions/b.md").contains("\nx-note: kept\n"));
        // The next run is quiet again.
        assert!(write(&concepts, out).unwrap().discarded_bodies.is_empty());
    }

    #[test]
    fn a_removed_body_hash_stops() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        let concepts = [concept(ConceptKind::Function, "a", "a", "src/main.rs")];
        write(&concepts, out).unwrap();
        let text = read(out, "functions/a.md");
        let start = text.find("x-okf-rs-body-hash:").unwrap();
        let end = start + text[start..].find('\n').unwrap() + 1;
        fs::write(
            out.join("functions/a.md"),
            format!("{}{}", &text[..start], &text[end..]),
        )
        .unwrap();

        let error = blocked(write(&concepts, out).unwrap_err());
        assert_eq!(
            error.problems()["functions/a.md"],
            [Problem::BodyEdited { hash_missing: true }]
        );
    }

    #[test]
    fn crlf_line_endings_are_not_edits() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        let mut caller = concept(ConceptKind::Function, "a", "a", "src/main.rs");
        let callee = concept(ConceptKind::Function, "b", "b", "src/main.rs");
        caller.relationships.push(Relationship::new(
            RelationKind::Calls,
            callee.id.clone(),
            "b",
        ));
        let concepts = [caller, callee];
        write(&concepts, out).unwrap();
        edit(out, "index.md", "---\n\n#", "title: Mine\n---\n\n#");
        let lf = snapshot(out);
        for (relative, bytes) in &lf {
            let text = String::from_utf8(bytes.clone()).unwrap();
            fs::write(out.join(relative), text.replace('\n', "\r\n")).unwrap();
        }

        write_at(&concepts, out, 4).unwrap();
        assert_eq!(snapshot(out), lf);
    }

    #[test]
    fn a_file_okf_rs_did_not_write_at_its_path_stops() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        fs::create_dir_all(out.join("functions")).unwrap();
        fs::write(
            out.join("functions/a.md"),
            "---\ntype: Note\n---\n\nMine.\n",
        )
        .unwrap();
        fs::write(out.join("index.md"), "# My notes\n").unwrap();
        // A kind index with a line okf-rs doesn't write.
        fs::write(
            out.join("functions/index.md"),
            "# Functions\n\nSee also the design notes.\n\n- [a](a.md)\n",
        )
        .unwrap();
        let before = snapshot(out);

        let error = blocked(
            write(
                &[concept(ConceptKind::Function, "a", "a", "src/main.rs")],
                out,
            )
            .unwrap_err(),
        );
        assert_eq!(
            error.problems()["functions/a.md"],
            [Problem::NotOurs {
                what: "the concept `functions/a`".to_string()
            }]
        );
        assert_eq!(
            error.problems()["index.md"],
            [Problem::NotOurs {
                what: "the bundle's root index".to_string()
            }]
        );
        assert_eq!(
            error.problems()["functions/index.md"],
            [Problem::NotOurs {
                what: "the index of `functions/`".to_string()
            }]
        );
        assert_unchanged(out, &before);
    }

    #[test]
    fn the_upgrade_moves_concepts_named_log_out_of_log_md() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        fs::create_dir_all(out.join("functions/util")).unwrap();
        let old = |who: &str, line: u32| {
            format!(
                "---\ntype: Rust Function\ntitle: log\nresource: src/util.rs#L{line}\ngenerated:\n  by: okf-rs/0.8.0\nverified:\n  - by: \"human:{who}\"\n    at: 2025-06-01\n---\n\n# Signature\n"
            )
        };
        // okf-rs 0.8 named two overloads `log` and `log-2`.
        fs::write(out.join("functions/util/log.md"), old("ana", 1)).unwrap();
        fs::write(out.join("functions/util/log-2.md"), old("bo", 5)).unwrap();
        let mut first = concept(ConceptKind::Function, "log", "util.log", "src/util.rs");
        let mut second = first.clone();
        first.location.start_line = 1;
        second.location.start_line = 5;
        second.location.end_line = 5;
        let concepts = [first, second];

        let summary = write(&concepts, out).unwrap();
        assert_eq!(summary.removed, 0);
        assert!(!out.join("functions/util/log.md").exists());
        let log2 = read(out, "functions/util/log-2.md");
        let log3 = read(out, "functions/util/log-3.md");
        assert!(
            log2.contains("human:ana") && !log2.contains("resource:"),
            "{log2}"
        );
        assert!(log3.contains("human:bo"), "{log3}");

        // The next run finds nothing to move.
        let before = snapshot(out);
        write(&concepts, out).unwrap();
        assert_eq!(snapshot(out), before);
    }

    #[test]
    fn a_file_differing_only_in_case_from_one_okf_rs_writes_stops() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        fs::create_dir_all(out.join("functions")).unwrap();
        fs::write(
            out.join("functions/Run.md"),
            "---\ntype: Note\n---\n\nMine.\n",
        )
        .unwrap();
        fs::write(
            out.join("functions/run.md"),
            "---\ntype: Rust Function\ngenerated:\n  by: okf-rs/0.8.0\n---\n",
        )
        .unwrap();
        if fs::read_dir(out.join("functions")).unwrap().count() < 2 {
            // This file system ignores case: the two names are one file.
            return;
        }
        let before = snapshot(out);

        let error = blocked(
            write(
                &[concept(ConceptKind::Function, "run", "run", "src/main.rs")],
                out,
            )
            .unwrap_err(),
        );
        assert_eq!(
            error.problems()["functions/Run.md"],
            [Problem::CaseConflict {
                written: "functions/run.md".to_string()
            }]
        );
        assert_eq!(error.problems().len(), 1);
        assert_unchanged(out, &before);
    }

    #[test]
    fn upgrades_a_file_from_okf_rs_0_8() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        fs::create_dir_all(out.join("functions")).unwrap();
        fs::write(
            out.join("index.md"),
            "---\nokf_version: \"0.2\"\ngenerator_name: \"okf-rs\"\ngenerator_version: \"0.8.0\"\nsource_revision: \"abc\"\ntitle: \"Kept\"\n---\n\n# Knowledge Base\n\n- [Functions](functions/index.md) (1)\n",
        )
        .unwrap();
        fs::write(
            out.join("functions/run.md"),
            "---\ntype: Rust Function\ntitle: run\ndescription: Kept.\nresource: src/main.rs#L1\nvisibility: private\ngenerated:\n  by: okf-rs/0.8.0\n  # Bot.\n  x-run: 1\nrelationships:\n  calls:\n  - target: functions/old\n    resolved_by: tree-sitter\n    confidence: exact\nstatus: deprecated\nsuperseded_by: /functions/run.md\nowner: team:ops\n---\n\nOld body.",
        )
        .unwrap();
        fs::write(
            out.join("notes.md"),
            "---\ntype: Note\nresource: https://example.com\nvisibility: internal\n---\n",
        )
        .unwrap();

        write(
            &[concept(ConceptKind::Function, "run", "run", "src/main.rs")],
            out,
        )
        .unwrap();

        let run = read(out, "functions/run.md");
        assert!(
            run.starts_with(&format!(
                "---\ntype: Rust Function\ntitle: run\ndescription: Kept.\ngenerated:\n  by: {PRODUCER}\n  at: \"2026-01-01T12:00:00Z\"\n  # Bot.\n  x-run: 1\nx-okf-rs-source: src/main.rs#L1\nx-okf-rs-fingerprint: "
            )),
            "{run}"
        );
        assert!(
            run.contains(
                "\nstatus: deprecated\nsuperseded_by: /functions/run.md\nowner: team:ops\n---\n"
            ),
            "{run}"
        );
        for gone in [
            "\nresource:",
            "\nvisibility:",
            "\nrelationships:",
            "Old body.",
        ] {
            assert!(!run.contains(gone), "{gone} is still in:\n{run}");
        }
        let root = read(out, "index.md");
        assert!(root.contains("\ntitle: \"Kept\"\n"), "{root}");
        for gone in [
            "generator_name",
            "generator_version",
            "\nsource_revision",
            "\"0.2\"",
        ] {
            assert!(!root.contains(gone), "{gone} is still in:\n{root}");
        }
        assert!(read(out, "notes.md")
            .contains("\nresource: https://example.com\nvisibility: internal\n"));
    }

    #[test]
    fn an_ambiguous_relative_path_in_a_0_8_file_stops() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        fs::create_dir_all(out.join("functions/src")).unwrap();
        let file = |superseded_by: &str| {
            format!(
                "---\ntype: Rust Function\ntitle: run\ngenerated:\n  by: okf-rs/0.8.0\nstatus: deprecated\nsuperseded_by: {superseded_by}\nsources:\n  - resource: all tables in the warehouse\n  - resource: https://example.com/x\n---\n"
            )
        };
        fs::write(
            out.join("functions/src/run.md"),
            file("functions/src/other.md"),
        )
        .unwrap();
        let before = snapshot(out);
        let concepts = [
            concept(ConceptKind::Function, "run", "src.run", "src/main.rs"),
            concept(ConceptKind::Function, "other", "src.other", "src/main.rs"),
        ];

        let error = blocked(write(&concepts, out).unwrap_err());
        assert_eq!(
            error.problems()["functions/src/run.md"],
            [Problem::AmbiguousPath {
                key: "superseded_by".to_string(),
                value: "functions/src/other.md".to_string(),
                root_reading: ("functions/src/other.md".to_string(), true),
                file_reading: ("functions/src/functions/src/other.md".to_string(), false),
            }]
        );
        assert_unchanged(out, &before);

        // Replaced with the reading people meant, it is carried over.
        fs::write(
            out.join("functions/src/run.md"),
            file("/functions/src/other.md"),
        )
        .unwrap();
        write(&concepts, out).unwrap();
        assert!(read(out, "functions/src/run.md")
            .contains("\nsuperseded_by: /functions/src/other.md\n"));

        // `superseded_by` is always a path, even with a space in it.
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        fs::create_dir_all(out.join("functions/src")).unwrap();
        fs::write(out.join("functions/src/run.md"), file("old notes/b.md")).unwrap();
        let error = blocked(write(&concepts, out).unwrap_err());
        assert!(matches!(
            error.problems()["functions/src/run.md"].as_slice(),
            [Problem::AmbiguousPath { key, .. }] if key == "superseded_by"
        ));
    }

    #[test]
    fn every_problem_is_reported_in_one_run() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        fs::create_dir_all(out.join("functions")).unwrap();
        fs::write(
            out.join("functions/a.md"),
            "---\ntype: Rust Function\ngenerated:\n  by: okf-rs/0.8.0\nstatus: [\n---\n",
        )
        .unwrap();
        fs::write(
            out.join("functions/b.md"),
            "---\ntype: Rust Function\ngenerated:\n  by: okf-rs/0.8.0\nstatus: deprecated\nsuperseded_by: a.md\n---\n",
        )
        .unwrap();
        let before = snapshot(out);
        let concepts = [
            concept(ConceptKind::Function, "a", "a", "src/main.rs"),
            concept(ConceptKind::Function, "b", "b", "src/main.rs"),
        ];

        let error = blocked(write(&concepts, out).unwrap_err());
        assert_eq!(
            error.problems().keys().collect::<Vec<_>>(),
            ["functions/a.md", "functions/b.md"]
        );
        let report = error.to_string();
        assert!(report.contains("Fix the 2 problems below"), "{report}");
        assert_unchanged(out, &before);
    }

    #[test]
    fn a_leftover_staging_directory_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("knowledge");
        let staging = okf_parser::bundle::staging_dir(&out);
        fs::create_dir_all(staging.join("functions")).unwrap();
        fs::write(staging.join("functions/half.md"), "half").unwrap();

        let summary = write(
            &[concept(ConceptKind::Function, "a", "a", "src/main.rs")],
            &out,
        )
        .unwrap();
        assert!(!summary.restored);
        assert!(!staging.exists());
        assert!(out.join("functions/a.md").exists());
    }

    #[test]
    fn an_interrupted_swap_is_restored_before_regenerating() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("knowledge");
        let concepts = [concept(ConceptKind::Function, "a", "a", "src/main.rs")];
        write(&concepts, &out).unwrap();
        edit(
            &out,
            "functions/a.md",
            "title: a\n",
            "title: a\ndescription: Kept.\nx-note: kept\n",
        );
        fs::rename(&out, okf_parser::bundle::previous_dir(&out)).unwrap();
        assert!(okf_parser::version::require_v03(&out)
            .unwrap_err()
            .to_string()
            .contains("was interrupted"));
        // `--enrich` reads the descriptions of the bundle about to be put back.
        assert_eq!(existing_descriptions(&out).unwrap()["functions/a"], "Kept.");

        let summary = write(&concepts, &out).unwrap();
        assert!(summary.restored);
        assert!(read(&out, "functions/a.md").contains("\nx-note: kept\n"));
        assert!(!okf_parser::bundle::previous_dir(&out).exists());
    }

    #[test]
    fn a_linked_bundle_is_restored_after_a_kill_between_renames() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("kb");
        let link = dir.path().join("knowledge");
        let concepts = [concept(ConceptKind::Function, "a", "a", "src/main.rs")];
        write(&concepts, &target).unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&target, &link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&target, &link).is_ok();
        if !linked {
            // Creating symbolic links needs a privilege this account lacks.
            return;
        }
        // Killed after the bundle the link points to was renamed away.
        fs::rename(&target, okf_parser::bundle::previous_dir(&target)).unwrap();
        assert!(okf_parser::version::require_v03(&link)
            .unwrap_err()
            .to_string()
            .contains("was interrupted"));

        let summary = write(&concepts, &link).unwrap();
        assert!(summary.restored);
        assert!(target.join("functions/a.md").is_file());
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
    }
}
