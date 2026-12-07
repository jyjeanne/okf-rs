//! Concepts that are gone from the source (`docs/migration-okf-03.md`, D6).
//!
//! When a concept that has a file in the bundle is missing from a run's
//! scan, its file becomes a tombstone: the existing frontmatter is kept,
//! with `status: deprecated`, `x-okf-rs-retired` and, when its source file
//! was renamed, `superseded_by`; the body becomes a short note. Nothing is
//! retired unless okf-rs is sure the concept is gone:
//!
//! - the scan must be complete;
//! - on a regular run, the commit the bundle was generated from must be an
//!   ancestor of `HEAD`, so a branch switch retires nothing;
//! - a source file that still exists but wasn't scanned leaves its
//!   concepts alone.
//!
//! The upgrade run from okf-rs 0.8 can't leave a file in the OKF 0.2
//! format, so it stops instead of leaving one (D12 rule 4). `--prune`
//! deletes the files of every concept that is gone, tombstones included.

use crate::existing::{Existing, ExistingEntry, Owner};
use crate::merge::{self, MergeError, Slot};
use crate::problems::{Problem, RegenerationBlocked};
use crate::swap::NewFile;
use crate::{body_edited, previous_file, render_yaml, Previous, WriteOptions, PRODUCER};
use okf_parser::{bundle, digest, frontmatter, keys, values};
use okf_parser::{Concept, ConceptKind, Language};
use serde_yaml::{Mapping, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// What a `generate` run scanned, so that the concepts missing from it can
/// be retired (`docs/migration-okf-03.md`, D6).
#[derive(Debug, Clone, Default)]
pub struct SourceScan {
    /// The project root. Source paths are relative to it, and git runs in
    /// it.
    pub root: PathBuf,
    /// Every file the scan covered, relative to the root, failed ones
    /// included: source files and package manifests.
    pub files: HashSet<String>,
    /// Each file the scan couldn't cover completely, relative to the root,
    /// with what went wrong as a phrase that follows the file name, such
    /// as `has a syntax error at line 12`. Nothing is retired after a scan
    /// with a failure.
    pub failures: Vec<(String, String)>,
    /// The DITA corpus the run imported: its directory, and the topics it
    /// read, relative to that directory (the `file` of their concepts).
    /// `None` when the run imported none: DITA concepts then count as not
    /// scanned.
    pub dita: Option<(PathBuf, HashSet<String>)>,
}

/// Where a missing concept's source file stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceState {
    /// The scan read the file, so the concept is gone from it.
    Scanned,
    /// The file may still exist, but this run didn't scan it.
    NotScanned { dita: bool },
    /// The file is gone, or the concept doesn't name one.
    Gone,
}

impl SourceScan {
    fn state(&self, concept_type: Option<&str>, file: Option<&str>) -> SourceState {
        let Some(file) = file.filter(|file| !file.is_empty()) else {
            return SourceState::Gone;
        };
        let dita = concept_type
            .and_then(Concept::parse_frontmatter_type)
            .is_some_and(|(language, _)| language == Language::Dita);
        let (base, files) = if dita {
            match &self.dita {
                Some((base, files)) => (base, files),
                None => return SourceState::NotScanned { dita: true },
            }
        } else {
            (&self.root, &self.files)
        };
        if files.contains(file) {
            SourceState::Scanned
        } else if std::fs::symlink_metadata(base.join(file)).is_ok() {
            SourceState::NotScanned { dita }
        } else {
            SourceState::Gone
        }
    }
}

/// What happens to the files of concepts that are gone.
#[derive(Default)]
pub(crate) struct Retirement<'e> {
    /// Copied into the new bundle unchanged.
    pub kept: Vec<&'e ExistingEntry>,
    /// Rewritten as tombstones.
    pub tombstones: Vec<Tombstone<'e>>,
    /// Deleted by `--prune`, bundle-relative.
    pub pruned: Vec<String>,
    /// Why concepts that are gone were left as they are.
    pub warnings: Vec<String>,
}

/// A concept file on its way to becoming a tombstone.
pub(crate) struct Tombstone<'e> {
    pub previous: Previous<'e>,
    /// The concept's source file, relative to the project root.
    pub source: Option<String>,
    /// The concept's new file, when its source file was renamed.
    pub successor: Option<Successor>,
}

pub(crate) struct Successor {
    id: String,
    title: String,
    file: String,
}

/// Whether the previous bundle's revision allows retiring concepts on a
/// regular run.
enum History {
    /// It is an ancestor of `HEAD`: these files were renamed since.
    Known(HashMap<String, String>),
    /// Retire nothing, for this reason.
    Unknown(String),
}

impl History {
    fn read(existing: &Existing, root: &std::path::Path) -> History {
        let revision = existing
            .get("index.md")
            .filter(|entry| entry.owner == Owner::CurrentRoot)
            .and_then(ExistingEntry::mapping)
            .and_then(|mapping| {
                let generator = mapping.get(keys::GENERATOR)?.as_mapping()?;
                values::string(generator.get("source_revision")).map(str::to_string)
            });
        let Some(revision) = revision else {
            return History::Unknown(
                "the bundle doesn't record the commit it was generated from".to_string(),
            );
        };
        let short: String = revision.chars().take(12).collect();
        match okf_core::git::is_ancestor(root, &revision) {
            Some(true) => match okf_core::git::renamed_files(root, &revision) {
                Some(renames) => History::Known(renames),
                None => History::Unknown(format!(
                    "git couldn't list the files renamed since {short}, the commit the bundle \
                     was generated from"
                )),
            },
            Some(false) => History::Unknown(format!(
                "the bundle was generated from {short}, which isn't an ancestor of HEAD \
                 (another branch, or rewritten history)"
            )),
            None => History::Unknown(format!(
                "git can't tell whether {short}, the commit the bundle was generated from, is \
                 an ancestor of HEAD"
            )),
        }
    }
}

/// The source file of a `x-okf-rs-source` (or okf-rs 0.8 `resource`)
/// value such as `src/auth.rs#L4-L6`.
fn source_file(value: &str) -> String {
    match value.rsplit_once('#') {
        Some((file, lines)) if lines.starts_with('L') => file.to_string(),
        _ => value.to_string(),
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// At most ten of `files`, one per line, then how many more.
fn listing(files: &[&str]) -> String {
    let mut text = String::new();
    for file in files.iter().take(10) {
        text.push_str("\n  ");
        text.push_str(file);
    }
    if files.len() > 10 {
        text.push_str(&format!("\n  ...and {} more", files.len() - 10));
    }
    text
}

/// Decides, for each okf-rs concept file of the previous bundle that this
/// run doesn't write, whether it is kept, retired or pruned. Problems that
/// stop the run are added to `blocked`; a tombstone whose hand-edited body
/// is overwritten (`--discard-body-edits`) is added to `discarded`.
pub(crate) fn decide<'e>(
    gone: Vec<&'e ExistingEntry>,
    existing: &'e Existing,
    concepts: &[Concept],
    options: &WriteOptions<'_>,
    blocked: &mut RegenerationBlocked,
    discarded: &mut Vec<String>,
) -> Retirement<'e> {
    let scan = options.scan;
    // The upgrade run: okf-rs 0.8 wrote the root index or a concept file in
    // a kind folder (D12 rule 1). One elsewhere is never rewritten, so it
    // doesn't make every run an upgrade.
    let kind_dirs = crate::kind_dirs();
    let upgrade = existing.entries.iter().any(|entry| match entry.owner {
        Owner::LegacyRoot => true,
        Owner::LegacyConcept => entry
            .relative
            .split_once('/')
            .is_some_and(|(top, _)| kind_dirs.contains(&top)),
        _ => false,
    });
    let complete = scan.failures.is_empty();
    if !complete && (upgrade || options.prune) {
        for (file, reason) in &scan.failures {
            blocked.add_source(
                file,
                Problem::IncompleteScan {
                    reason: reason.clone(),
                    prune: !upgrade,
                },
            );
        }
    }

    let mut by_file: HashMap<&str, Vec<&Concept>> = HashMap::new();
    for concept in concepts {
        by_file
            .entry(concept.location.file.as_str())
            .or_default()
            .push(concept);
    }

    let mut result = Retirement::default();
    let mut history: Option<History> = None;
    let mut after_incomplete_scan = 0;
    let mut without_history = 0;
    let mut not_scanned: Vec<&str> = Vec::new();
    for entry in gone {
        let mapping = entry.mapping();
        if options.prune {
            result.pruned.push(entry.relative.clone());
            continue;
        }
        let legacy = entry.owner == Owner::LegacyConcept;
        if !legacy && mapping.as_ref().is_some_and(bundle::is_tombstone) {
            result.kept.push(entry);
            continue;
        }
        if !complete {
            // The upgrade run has already stopped (see above).
            after_incomplete_scan += 1;
            result.kept.push(entry);
            continue;
        }
        let source_key = if legacy {
            keys::legacy::SOURCE
        } else {
            keys::SOURCE
        };
        let source = mapping
            .as_ref()
            .and_then(|m| values::string(m.get(source_key)))
            .map(source_file);
        let concept_type = mapping.as_ref().and_then(bundle::concept_type);
        match scan.state(concept_type, source.as_deref()) {
            SourceState::NotScanned { dita } => {
                if legacy {
                    blocked.add(
                        &entry.relative,
                        Problem::NoLongerScanned {
                            source: source.clone().unwrap_or_default(),
                            dita,
                        },
                    );
                } else {
                    not_scanned.push(&entry.relative);
                }
                result.kept.push(entry);
                continue;
            }
            SourceState::Scanned | SourceState::Gone => {}
        }
        // The upgrade run has no rename detection and no ancestry check:
        // the previous revision is stored under an okf-rs 0.8 key.
        let successor = if legacy {
            None
        } else {
            match history.get_or_insert_with(|| History::read(existing, &scan.root)) {
                History::Unknown(_) => {
                    without_history += 1;
                    result.kept.push(entry);
                    continue;
                }
                History::Known(renames) => source
                    .as_deref()
                    .and_then(|old| renames.get(old))
                    .and_then(|new_file| successor(mapping.as_ref(), new_file, &by_file)),
            }
        };
        let what = format!("the tombstone of `{}`", entry.relative);
        let Some(previous) = previous_file(existing, &entry.relative, &what, blocked, |_| true)
        else {
            continue;
        };
        if !legacy && body_edited(&previous, &entry.relative, options, blocked) {
            discarded.push(entry.relative.clone());
        }
        result.tombstones.push(Tombstone {
            previous,
            source,
            successor,
        });
    }

    if after_incomplete_scan > 0 {
        result.warnings.push(format!(
            "{} missing from the source, but nothing is retired after an incomplete scan. \
             Their files were left as they are.",
            plural(after_incomplete_scan, "concept is", "concepts are"),
        ));
    }
    if without_history > 0 {
        let reason = match &history {
            Some(History::Unknown(reason)) => reason.as_str(),
            _ => "",
        };
        result.warnings.push(format!(
            "{} missing from the source, but okf-rs didn't retire them: {reason}. Their files \
             were left as they are. If the concepts are gone for good, \
             `okf-rs generate --prune` deletes them.",
            plural(without_history, "concept is", "concepts are"),
        ));
    }
    if !not_scanned.is_empty() {
        result.warnings.push(format!(
            "{} left as {} because {} source wasn't scanned in this run (excluded from the \
             scan, or a DITA corpus that wasn't imported). `okf-rs generate --prune` deletes \
             them:{}",
            plural(not_scanned.len(), "concept file was", "concept files were"),
            if not_scanned.len() == 1 {
                "it is,"
            } else {
                "they are,"
            },
            if not_scanned.len() == 1 {
                "its"
            } else {
                "their"
            },
            listing(&not_scanned),
        ));
    }
    result
}

/// The concept that replaces the one whose source file was renamed to
/// `new_file`: the only one there with the same type and title. For a
/// concept a file has only one of, such as its module, the only one with
/// the same type, since its title follows the file name. Never a guess:
/// `None` when there isn't exactly one.
fn successor(
    mapping: Option<&Mapping>,
    new_file: &str,
    by_file: &HashMap<&str, Vec<&Concept>>,
) -> Option<Successor> {
    let mapping = mapping?;
    let old_type = bundle::concept_type(mapping)?;
    let old_title = values::string(mapping.get("title"));
    let candidates: Vec<&Concept> = by_file
        .get(new_file)?
        .iter()
        .copied()
        .filter(|concept| concept.frontmatter_type() == old_type)
        .collect();
    let titled: Vec<&Concept> = candidates
        .iter()
        .copied()
        .filter(|concept| Some(concept.name.as_str()) == old_title)
        .collect();
    let chosen = match (titled.as_slice(), candidates.as_slice()) {
        ([one], _) => *one,
        ([], [only])
            if matches!(
                only.kind,
                ConceptKind::Module | ConceptKind::Package | ConceptKind::Document
            ) =>
        {
            *only
        }
        _ => return None,
    };
    Some(Successor {
        id: chosen.id.clone(),
        title: chosen.name.clone(),
        file: new_file.to_string(),
    })
}

/// `text` as inline code, with a fence longer than any run of backticks in
/// it.
fn code(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat(longest + 1);
    if longest > 0 {
        format!("{fence} {text} {fence}")
    } else {
        format!("{fence}{text}{fence}")
    }
}

/// The comment lines and blank lines above `key` in `yaml`.
fn leading<'y>(yaml: &'y str, key: &str) -> &'y str {
    frontmatter::entries(yaml)
        .and_then(|entries| {
            entries
                .entries
                .iter()
                .find(|entry| entry.key == key)
                .map(|entry| entry.leading)
        })
        .unwrap_or("")
}

/// The tombstone of `tombstone`, with `generated.at` set to `at` (D5: the
/// last commit of its deleted or renamed source file).
pub(crate) fn render(tombstone: &Tombstone<'_>, at: &str) -> Result<NewFile, MergeError> {
    let previous = &tombstone.previous;
    let relative = previous.entry.relative.clone();
    let mapping = &previous.mapping;
    let id = relative.strip_suffix(".md").unwrap_or(&relative);
    let title = values::string(mapping.get("title"))
        .map(str::to_string)
        .unwrap_or_else(|| id.rsplit('/').next().unwrap_or(id).to_string());

    let note = match (&tombstone.successor, tombstone.source.as_deref()) {
        (Some(successor), Some(old_file)) => format!(
            "{} moved to [{}]({}) when {} was renamed to {}.",
            code(&title),
            successor.title,
            okf_render::relative_link(id, &successor.id, "md"),
            code(old_file),
            code(&successor.file),
        ),
        (_, Some(file)) => format!(
            "{} is no longer in the source code. It was in {}.",
            code(&title),
            code(file)
        ),
        (_, None) => format!("{} is no longer in the source code.", code(&title)),
    };
    let after = format!("\n# Deprecated\n\n{note}\n");
    let body_hash = digest::body_hash(&after);

    let pick = |names: &[&str]| -> Mapping {
        names
            .iter()
            .filter_map(|&name| {
                let value = mapping.get(name)?;
                Some((Value::String(name.to_string()), value.clone()))
            })
            .collect()
    };
    let head = render_yaml(&pick(&["type", "title"]))?;
    let tags = render_yaml(&pick(&["tags"]))?;

    let yaml = previous.yaml.as_str();
    let mut tail = String::new();
    tail.push_str(leading(yaml, "status"));
    tail.push_str("status: deprecated\n");
    let mut retired = Mapping::new();
    if let Some(successor) = &tombstone.successor {
        tail.push_str(leading(yaml, "superseded_by"));
        let mut superseded = Mapping::new();
        superseded.insert(
            "superseded_by".into(),
            Value::String(format!("/{}.md", successor.id)),
        );
        tail.push_str(&render_yaml(&superseded)?);
        retired.insert(keys::RETIRED.into(), "renamed".into());
    } else {
        retired.insert(keys::RETIRED.into(), "removed".into());
    }
    retired.insert(keys::BODY_HASH.into(), Value::String(body_hash));
    // While the description is the one okf-rs wrote, it stays okf-rs's,
    // for when the concept comes back.
    if let Some(hash) = values::string(mapping.get(keys::DESCRIPTION_HASH)) {
        retired.insert(
            keys::DESCRIPTION_HASH.into(),
            Value::String(hash.to_string()),
        );
    }
    tail.push_str(&render_yaml(&retired)?);

    let slots = [
        Slot::Owned(head),
        Slot::Description(None),
        Slot::Owned(tags),
        Slot::Generated {
            by: PRODUCER.to_string(),
            at: at.to_string(),
        },
        Slot::Owned(tail),
    ];
    let legacy = previous.entry.owner == Owner::LegacyConcept;
    let renamed = tombstone.successor.is_some();
    let owned = move |key: &str| {
        crate::concept_key_is_owned(key, legacy)
            || key == "status"
            || (renamed && key == "superseded_by")
    };
    let frontmatter = merge::merge(Some(yaml), &slots, &owned)?;
    Ok(NewFile {
        relative,
        content: format!("---\n{frontmatter}---\n{after}"),
    })
}

/// For a tombstone whose concept is back: the keys okf-rs set when it
/// retired it, which it now removes (D6). `status` only while it still
/// says `deprecated`; `superseded_by` only when okf-rs wrote it, for a
/// renamed source file.
pub(crate) fn set_on_retirement(mapping: &Mapping) -> Option<(bool, bool)> {
    let retired = values::string(mapping.get(keys::RETIRED))?;
    let status = values::string(mapping.get("status")) == Some("deprecated");
    Some((status, retired == "renamed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_code_fences_backticks() {
        assert_eq!(code("run"), "`run`");
        assert_eq!(code("a`b"), "`` a`b ``");
    }

    #[test]
    fn the_source_file_drops_the_line_range() {
        assert_eq!(source_file("src/a.rs#L4-L6"), "src/a.rs");
        assert_eq!(source_file("src/a.rs#L4"), "src/a.rs");
        assert_eq!(source_file("Cargo.toml"), "Cargo.toml");
        assert_eq!(source_file("docs/a#b.dita"), "docs/a#b.dita");
    }
}
