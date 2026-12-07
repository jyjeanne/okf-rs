//! Reading an OKF bundle from disk (OKF v0.3 §3, §8).
//!
//! - [`walk`] lists the files of a bundle: it skips files and directories
//!   whose names start with `.`, and never follows a symbolic link (§3.2).
//! - [`classify`] sorts a file into a [`FileKind`].
//! - [`RootMetadata`] holds the bundle-root `index.md` frontmatter (§8.1).
//! - [`read_bundle`] reads every okf-rs concept back into a [`Concept`],
//!   the reverse of `okf-generator::write_bundle`. It lets tools that need
//!   the relationship model (like `okf-graph`) work from a bundle on disk
//!   instead of re-analyzing the project.

pub mod conformance;

/// Where `okf-generator` builds a new bundle before swapping it in for
/// `output`: `.<name>.okf-rs-staging`, next to it on the same file system
/// (`docs/migration-okf-03.md`, D12 rule 5). The leading `.` keeps it out
/// of any bundle walk.
pub fn staging_dir(output: &Path) -> PathBuf {
    sibling_dir(output, "okf-rs-staging")
}

/// Where the previous bundle waits during the swap:
/// `.<name>.okf-rs-previous`. Found on its own, without `output`, it means
/// a swap was interrupted.
pub fn previous_dir(output: &Path) -> PathBuf {
    sibling_dir(output, "okf-rs-previous")
}

/// The lock `generate` holds while it replaces `output`:
/// `.<name>.okf-rs-lock`, so two runs never write the same bundle at once.
pub fn lock_file(output: &Path) -> PathBuf {
    sibling_dir(output, "okf-rs-lock")
}

/// The directory `generate` replaces for `output`: `output` itself, or the
/// directory it links to when it is a symbolic link, so the link keeps
/// pointing at the bundle. The link is read even when its target is
/// missing, as it is while an interrupted swap waits to be undone.
pub fn swap_target(output: &Path) -> PathBuf {
    match fs::symlink_metadata(output) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            if let Ok(resolved) = fs::canonicalize(output) {
                return resolved;
            }
            match fs::read_link(output) {
                Ok(target) if target.is_absolute() => target,
                Ok(target) => output.parent().unwrap_or(Path::new("")).join(target),
                Err(_) => output.to_path_buf(),
            }
        }
        _ => output.to_path_buf(),
    }
}

fn sibling_dir(output: &Path, suffix: &str) -> PathBuf {
    let absolute;
    let output = if output.file_name().is_some() {
        output
    } else {
        absolute = std::path::absolute(output).unwrap_or_else(|_| output.to_path_buf());
        absolute.as_path()
    };
    let name = output
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "bundle".to_string());
    output.with_file_name(format!(".{name}.{suffix}"))
}

use crate::frontmatter::{self, Frontmatter};
use crate::lifecycle::Lifecycle;
use crate::{keys, timestamp, values};
use crate::{Concept, Confidence, Location, RelationKind, Relationship};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The reserved file names (§3.1). They are never concepts, at any level.
pub const RESERVED_NAMES: [&str; 2] = ["index.md", "log.md"];

/// One file of a bundle, as found by [`walk`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleFile {
    /// The path from the bundle root, with `/` separators, e.g.
    /// `functions/src/run.md`.
    pub relative: String,
    /// The path on disk.
    pub path: PathBuf,
}

/// Lists the files of the bundle at `root`, sorted by relative path.
///
/// Files and directories whose names start with `.` are not part of the
/// bundle (§3.2), so they are skipped. Symbolic links are never followed,
/// so nothing outside the root is read; a symbolic link that stays inside
/// the root is skipped too. The root itself may be a symbolic link.
pub fn walk(root: &Path) -> Result<Vec<BundleFile>> {
    let mut files = entries(root).collect::<Result<Vec<_>>>()?;
    files.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(files)
}

/// The files of the bundle at `root`, as [`walk`] finds them but unsorted
/// and with errors per entry, for a caller that wants to skip unreadable
/// entries.
pub fn entries(root: &Path) -> impl Iterator<Item = Result<BundleFile>> + '_ {
    walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.')
        })
        .filter_map(move |entry| {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    return Some(Err(
                        anyhow::Error::new(error).context("failed to walk bundle directory")
                    ))
                }
            };
            if !entry.file_type().is_file() {
                return None;
            }
            let path = entry.into_path();
            let relative = relative_path(root, &path);
            Some(Ok(BundleFile { relative, path }))
        })
}

/// `path` relative to `root`, with `/` between components whatever the
/// platform's separator is.
fn relative_path(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let mut text = String::new();
    for component in relative.components() {
        if !text.is_empty() {
            text.push('/');
        }
        text.push_str(&component.as_os_str().to_string_lossy());
    }
    text
}

/// What a file of a bundle is (§3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    /// A `.md` file that isn't reserved and has frontmatter with a
    /// non-empty `type` (§3.2).
    Concept,
    /// The bundle-root `index.md`, which may carry bundle metadata (§8.1).
    RootIndex,
    /// An `index.md` in a subdirectory (§8).
    Index,
    /// A `log.md`, at any level (§9).
    Log,
    /// A `.md` file that isn't reserved and isn't a concept: it has no
    /// frontmatter, no `type`, or frontmatter that doesn't parse (§3.2).
    NonConceptMarkdown,
    /// A file whose name doesn't end in `.md` (§3.2).
    Asset,
}

/// The kind of a file from its name alone. `None` for a `.md` file that
/// isn't reserved: whether it is a concept depends on its frontmatter.
pub fn kind_from_name(relative: &str) -> Option<FileKind> {
    let name = relative.rsplit('/').next().unwrap_or(relative);
    if !name.ends_with(".md") {
        return Some(FileKind::Asset);
    }
    match name {
        "index.md" if relative == "index.md" => Some(FileKind::RootIndex),
        "index.md" => Some(FileKind::Index),
        "log.md" => Some(FileKind::Log),
        _ => None,
    }
}

/// The kind of the file at bundle-relative path `relative` with text
/// `content` (§3). `content` is only looked at for a `.md` file that isn't
/// reserved.
pub fn classify(relative: &str, content: &str) -> FileKind {
    if let Some(kind) = kind_from_name(relative) {
        return kind;
    }
    match frontmatter::read(content) {
        Some((mapping, _)) if concept_type(&mapping).is_some() => FileKind::Concept,
        _ => FileKind::NonConceptMarkdown,
    }
}

/// The `type` of a frontmatter mapping, when it is a non-empty string
/// (§4.1). A mapping without one isn't a concept.
pub fn concept_type(frontmatter: &serde_yaml::Mapping) -> Option<&str> {
    values::string(frontmatter.get("type")).filter(|t| !t.trim().is_empty())
}

/// Whether a concept's frontmatter marks it as a tombstone that okf-rs
/// kept for a concept gone from the source (`x-okf-rs-retired`, D6).
/// [`read_bundle`] and the other readers of the code model leave
/// tombstones out, and the orphan check exempts them.
pub fn is_tombstone(frontmatter: &serde_yaml::Mapping) -> bool {
    values::present(frontmatter.get(keys::RETIRED)).is_some()
}

/// Whether `path` could be a concept file from its name alone: a `.md`
/// file that isn't `index.md` or `log.md` (§3.1). Whether it is one
/// depends on its frontmatter (see [`classify`]). [`read_bundle`] reads
/// exactly these files, so a caller that needs to know which files it
/// would look at without parsing them (such as `okf-mcp`'s cache
/// fingerprint) shares this one definition.
pub fn is_concept_file(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    name.ends_with(".md") && !RESERVED_NAMES.contains(&name)
}

/// The frontmatter of the bundle-root `index.md` (§8.1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootMetadata {
    /// `okf_version`, as written. See [`crate::version::declared`].
    pub okf_version: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    /// An SPDX expression, or a path (§6.2) to a license file.
    pub license: Option<String>,
}

impl RootMetadata {
    /// Reads the bundle-root `index.md` of the bundle at `bundle_dir`.
    /// Every field is empty when there is no root `index.md` or it has no
    /// frontmatter. A root `index.md` that is a symbolic link counts as
    /// missing, as it does for [`walk`]: it may point outside the bundle
    /// root (§3.2, §11.2). Fails when the file can't be read, or its
    /// frontmatter is unterminated or isn't a YAML mapping.
    pub fn read(bundle_dir: &Path) -> Result<RootMetadata> {
        let path = bundle_dir.join("index.md");
        if fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Ok(RootMetadata::default());
        }
        let content = match fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(RootMetadata::default())
            }
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", path.display()))
            }
        };
        let yaml = match frontmatter::split(&content) {
            Frontmatter::Missing => return Ok(RootMetadata::default()),
            Frontmatter::Unterminated => anyhow::bail!(
                "{}: the frontmatter has no closing `---` line",
                path.display()
            ),
            Frontmatter::Block { yaml, .. } => yaml,
        };
        let mapping = frontmatter::mapping(yaml).with_context(|| format!("{}", path.display()))?;
        Ok(RootMetadata::from_frontmatter(&mapping))
    }

    /// Reads the bundle metadata keys from a root `index.md` frontmatter
    /// mapping. Empty values are absent (§11.2). A value that isn't a
    /// string is kept in its YAML text form.
    pub fn from_frontmatter(frontmatter: &serde_yaml::Mapping) -> RootMetadata {
        let text = |key: &str| values::present(frontmatter.get(key)).map(values::display);
        RootMetadata {
            okf_version: text("okf_version"),
            title: text("title"),
            description: text("description"),
            license: text("license"),
        }
    }
}

/// Walks `bundle_dir` and reads every okf-rs concept file back into a
/// [`Concept`]: its frontmatter, its trust and lifecycle keys, and its
/// `# Signature` body section where present.
///
/// Reads the files [`walk`] lists that [`is_concept_file`] accepts. Skips
/// files without frontmatter, with frontmatter that doesn't parse, and
/// concepts whose `type` isn't one okf-rs writes (`<Language> <Kind>`, such
/// as a hand-written `Design Note`): telling a user about malformed files is
/// `okf-validator`'s job, not this reader's.
///
/// Some fields written by `okf-generator` aren't recoverable from a bundle
/// alone and are filled in with best-effort placeholders: `qualified_name`
/// (not stored in frontmatter — the bundle only needs the derived `id`)
/// falls back to the id's own path segments, and a relationship target's
/// `target_display` is resolved by looking up the target concept's title
/// among the concepts just loaded, falling back to the raw target id for
/// links that point outside the bundle (e.g. external imports).
///
/// Fails unless okf-rs can read the bundle as OKF 0.3
/// ([`crate::version::require_v03`]). A newer or malformed declared
/// version is read with a warning on stderr.
pub fn read_bundle(bundle_dir: &Path) -> Result<Vec<Concept>> {
    if let Some(warning) = crate::version::require_v03(bundle_dir)? {
        crate::version::warn_once(bundle_dir, &warning);
    }
    let mut concepts = Vec::new();
    for file in walk(bundle_dir)? {
        if !is_concept_file(&file.path) {
            continue;
        }
        let relative = &file.relative;
        let id = relative.strip_suffix(".md").unwrap_or(relative).to_string();
        // Normalize CRLF to LF, so a bundle edited on Windows has its
        // `# Signature` section recognized. The frontmatter reader accepts
        // both line endings on its own.
        let content = fs::read_to_string(&file.path)
            .with_context(|| format!("failed to read {relative}"))?
            .replace("\r\n", "\n");
        if let Some(concept) = parse_concept(id, &content) {
            concepts.push(concept);
        }
    }
    concepts.sort_by(|a, b| a.id.cmp(&b.id));

    let titles: HashMap<&str, &str> = concepts
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str()))
        .collect();
    let displays: Vec<Vec<String>> = concepts
        .iter()
        .map(|c| {
            c.relationships
                .iter()
                .map(|r| {
                    titles
                        .get(r.target.as_str())
                        .map(|&t| t.to_string())
                        .unwrap_or_else(|| r.target.clone())
                })
                .collect()
        })
        .collect();
    for (concept, displays) in concepts.iter_mut().zip(displays) {
        for (rel, display) in concept.relationships.iter_mut().zip(displays) {
            rel.target_display = display;
        }
    }

    Ok(concepts)
}

fn parse_concept(id: String, content: &str) -> Option<Concept> {
    let (mapping, body) = frontmatter::read(content)?;
    if is_tombstone(&mapping) {
        return None;
    }

    let (language, kind) = Concept::parse_frontmatter_type(concept_type(&mapping)?)?;

    let name = values::string(mapping.get("title"))
        .map(str::to_string)
        .unwrap_or_else(|| id.rsplit('/').next().unwrap_or(&id).to_string());

    let description = values::string(mapping.get("description")).map(str::to_string);

    let location = values::string(mapping.get(keys::SOURCE))
        .and_then(Location::parse)
        .unwrap_or(Location {
            file: String::new(),
            start_line: 0,
            end_line: 0,
        });

    let tags = values::tags(mapping.get("tags"));

    let is_public = values::string(mapping.get(keys::VISIBILITY)) != Some("private");

    let lifecycle = Lifecycle::from_frontmatter(&mapping);

    // `generated.at` (§5.2), when it is a valid timestamp.
    let generated_at = lifecycle
        .generated
        .as_ref()
        .and_then(|generated| generated.at.as_ref())
        .and_then(timestamp::Timestamp::instant);

    let relationships = mapping
        .get(keys::RELATIONSHIPS)
        .and_then(|v| v.as_mapping())
        .map(|rel_map| {
            let mut rels = Vec::new();
            for (key, targets) in rel_map {
                let Some(kind) = key.as_str().and_then(RelationKind::from_frontmatter_key) else {
                    continue;
                };
                for entry in targets.as_sequence().into_iter().flatten() {
                    let Some((target, resolved_by, confidence, resolver_version)) =
                        parse_relationship_entry(entry)
                    else {
                        continue;
                    };
                    rels.push(Relationship {
                        kind,
                        // Patched below, once every concept in the bundle
                        // has been loaded and can be looked up by id.
                        target_display: target.clone(),
                        target,
                        resolved_by,
                        confidence,
                        resolver_version,
                    });
                }
            }
            rels
        })
        .unwrap_or_default();

    // Not stored in frontmatter (the bundle only needs the derived `id`);
    // best-effort reconstruction from the id's own path segments.
    let qualified_name = id
        .split_once('/')
        .map(|(_, rest)| rest.replace('/', "::"))
        .unwrap_or_else(|| id.clone());

    Some(Concept {
        id,
        kind,
        language,
        name,
        qualified_name,
        description,
        location,
        signature: parse_signature(body),
        tags,
        is_public,
        generated_at,
        lifecycle,
        source_digest: None,
        relationships,
    })
}

/// Parses one entry of a `relationships.<kind>` sequence, accepting both
/// shapes `okf-generator` has ever written: a bare target-id string (every
/// bundle generated before edge provenance/confidence existed, or a
/// hand-edited entry someone kept simple), and the current
/// `{target, resolved_by, confidence, resolver_version}` mapping.
/// Backward-compatible on purpose — an old bundle doesn't need
/// regenerating just to stay readable by a newer `okf-rs`, and a
/// missing/unrecognized `resolved_by`/`confidence` on an otherwise-valid
/// mapping falls back to the same "produced by Tree-sitter, exact"
/// default a bare string gets, rather than failing to parse the entry at
/// all. `resolver_version` is newer still than `resolved_by`/`confidence`
/// themselves, so it's simply absent (`None`) on every bundle written
/// before it existed, including ones that already carry the richer
/// mapping shape.
fn parse_relationship_entry(
    entry: &serde_yaml::Value,
) -> Option<(String, String, Confidence, Option<String>)> {
    if let Some(target) = entry.as_str() {
        return Some((
            target.to_string(),
            "tree-sitter".to_string(),
            Confidence::Exact,
            None,
        ));
    }
    let mapping = entry.as_mapping()?;
    let target = mapping.get("target")?.as_str()?.to_string();
    let resolved_by = mapping
        .get("resolved_by")
        .and_then(|v| v.as_str())
        .unwrap_or("tree-sitter")
        .to_string();
    let confidence = mapping
        .get("confidence")
        .and_then(|v| v.as_str())
        .and_then(Confidence::parse)
        .unwrap_or(Confidence::Exact);
    let resolver_version = mapping
        .get("resolver_version")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    Some((target, resolved_by, confidence, resolver_version))
}

fn parse_signature(body: &str) -> Option<String> {
    let marker = "# Signature\n\n`";
    let start = body.find(marker)? + marker.len();
    let rest = &body[start..];
    let end = rest.find('`')?;
    Some(rest[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConceptKind, Language};
    use chrono::Utc;

    fn write(dir: &Path, relative: &str, content: &str) {
        let path = dir.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn reads_frontmatter_signature_and_relationships() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "index.md", "nav\n");
        write(
            dir.path(),
            "functions/auth/verify_token.md",
            "---\ntype: Rust Function\ntitle: verify_token\nx-okf-rs-source: src/auth.rs#L4-L6\ntags:\n  - auth\nx-okf-rs-relationships:\n  calls:\n    - functions/auth/decode_jwt\n---\n\n# Signature\n\n`fn verify_token(&self, token: &str) -> bool`\n\n# Calls\n\n- [decode_jwt](decode_jwt.md)\n",
        );
        write(
            dir.path(),
            "functions/auth/decode_jwt.md",
            "---\ntype: Rust Function\ntitle: decode_jwt\nx-okf-rs-source: src/auth.rs#L10\nx-okf-rs-visibility: private\nx-okf-rs-relationships:\n  called_by:\n    - functions/auth/verify_token\n---\n\nbody\n",
        );

        let concepts = read_bundle(dir.path()).unwrap();
        assert_eq!(concepts.len(), 2);

        let verify = &concepts[1];
        assert_eq!(verify.id, "functions/auth/verify_token");
        assert_eq!(verify.kind, ConceptKind::Function);
        assert_eq!(verify.language, Language::Rust);
        assert_eq!(verify.name, "verify_token");
        assert!(verify.is_public);
        assert_eq!(verify.tags, vec!["auth".to_string()]);
        assert_eq!(
            verify.signature.as_deref(),
            Some("fn verify_token(&self, token: &str) -> bool")
        );
        assert_eq!(verify.location.file, "src/auth.rs");
        assert_eq!(verify.location.start_line, 4);
        assert_eq!(verify.location.end_line, 6);
        assert_eq!(verify.relationships.len(), 1);
        assert_eq!(verify.relationships[0].kind, RelationKind::Calls);
        assert_eq!(verify.relationships[0].target, "functions/auth/decode_jwt");
        assert_eq!(verify.relationships[0].target_display, "decode_jwt");
        // A bare target-id string (the format every bundle used before
        // provenance/confidence existed) falls back to the same
        // "produced by Tree-sitter, exact" default a fresh `okf-rs
        // generate` gives an ordinary edge.
        assert_eq!(verify.relationships[0].resolved_by, "tree-sitter");
        assert_eq!(verify.relationships[0].confidence, Confidence::Exact);

        let decode = &concepts[0];
        assert!(!decode.is_public);
        assert_eq!(decode.relationships[0].kind, RelationKind::CalledBy);
        assert_eq!(decode.relationships[0].target_display, "verify_token");
    }

    #[test]
    fn reads_the_object_shaped_relationship_entry_with_real_provenance() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "functions/a.md",
            "---\ntype: Rust Function\ntitle: a\nx-okf-rs-source: src/lib.rs#L1\nx-okf-rs-relationships:\n  calls:\n    - target: functions/b\n      resolved_by: rust-analyzer\n      confidence: semantic\n---\n\nbody\n",
        );

        let concepts = read_bundle(dir.path()).unwrap();
        assert_eq!(concepts.len(), 1);
        assert_eq!(concepts[0].relationships[0].target, "functions/b");
        assert_eq!(concepts[0].relationships[0].resolved_by, "rust-analyzer");
        assert_eq!(
            concepts[0].relationships[0].confidence,
            Confidence::Semantic
        );
    }

    #[test]
    fn reads_a_resolver_version_when_present() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "functions/a.md",
            "---\ntype: Rust Function\ntitle: a\nx-okf-rs-source: src/lib.rs#L1\nx-okf-rs-relationships:\n  calls:\n    - target: functions/b\n      resolved_by: rust-analyzer\n      confidence: semantic\n      resolver_version: 1.88.0\n---\n\nbody\n",
        );

        let concepts = read_bundle(dir.path()).unwrap();
        assert_eq!(
            concepts[0].relationships[0].resolver_version.as_deref(),
            Some("1.88.0")
        );
    }

    /// D6: a tombstone is kept for its history, not as part of the code
    /// model.
    #[test]
    fn tombstones_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "functions/a.md",
            "---\ntype: Rust Function\ntitle: a\nx-okf-rs-source: src/lib.rs#L1\n---\n\nbody\n",
        );
        write(
            dir.path(),
            "functions/old.md",
            "---\ntype: Rust Function\ntitle: old\nstatus: deprecated\nx-okf-rs-retired: removed\n---\n\n# Deprecated\n",
        );
        // Deprecated by a person, not retired by okf-rs: still a concept.
        write(
            dir.path(),
            "functions/legacy.md",
            "---\ntype: Rust Function\ntitle: legacy\nstatus: deprecated\nx-okf-rs-retired: \"\"\n---\n",
        );

        let ids: Vec<String> = read_bundle(dir.path())
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["functions/a", "functions/legacy"]);
    }

    #[test]
    fn resolver_version_is_none_when_absent_even_on_the_object_shaped_entry() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "functions/a.md",
            "---\ntype: Rust Function\ntitle: a\nx-okf-rs-source: src/lib.rs#L1\nx-okf-rs-relationships:\n  calls:\n    - target: functions/b\n      resolved_by: rust-analyzer\n      confidence: semantic\n---\n\nbody\n",
        );

        let concepts = read_bundle(dir.path()).unwrap();
        assert_eq!(concepts[0].relationships[0].resolver_version, None);
    }

    #[test]
    fn an_object_shaped_entry_missing_or_invalid_provenance_falls_back_to_the_default() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "functions/a.md",
            "---\ntype: Rust Function\ntitle: a\nx-okf-rs-source: src/lib.rs#L1\nx-okf-rs-relationships:\n  calls:\n    - target: functions/b\n      confidence: not-a-real-value\n---\n\nbody\n",
        );

        let concepts = read_bundle(dir.path()).unwrap();
        // Neither `resolved_by` (absent) nor `confidence` (present but
        // unrecognized) should fail parsing the entry entirely -- both
        // fall back to the same default a bare string gets.
        assert_eq!(concepts[0].relationships[0].target, "functions/b");
        assert_eq!(concepts[0].relationships[0].resolved_by, "tree-sitter");
        assert_eq!(concepts[0].relationships[0].confidence, Confidence::Exact);
    }

    #[test]
    fn an_object_shaped_entry_with_no_target_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "functions/a.md",
            "---\ntype: Rust Function\ntitle: a\nx-okf-rs-source: src/lib.rs#L1\nx-okf-rs-relationships:\n  calls:\n    - resolved_by: tree-sitter\n      confidence: exact\n---\n\nbody\n",
        );

        let concepts = read_bundle(dir.path()).unwrap();
        assert!(concepts[0].relationships.is_empty());
    }

    #[test]
    fn skips_index_files_and_unparsable_frontmatter() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "index.md", "nav\n");
        write(dir.path(), "functions/index.md", "nav\n");
        write(
            dir.path(),
            "functions/broken.md",
            "not a valid concept file\n",
        );

        let concepts = read_bundle(dir.path()).unwrap();
        assert!(concepts.is_empty());
    }

    #[test]
    fn falls_back_to_raw_target_id_for_external_relationships() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "modules/auth.md",
            "---\ntype: Rust Module\ntitle: auth\nx-okf-rs-source: src/auth.rs#L1\nx-okf-rs-relationships:\n  imports:\n    - external/std-collections-hashmap\n---\n\nbody\n",
        );

        let concepts = read_bundle(dir.path()).unwrap();
        assert_eq!(concepts.len(), 1);
        assert_eq!(
            concepts[0].relationships[0].target_display,
            "external/std-collections-hashmap"
        );
    }

    /// This repository's root, derived from `okf-parser`'s own manifest
    /// directory (`<repo>/crates/okf-parser`) — the same technique
    /// `okf-cli`'s e2e tests use to find `tests/fixtures/` at the repo
    /// root regardless of `cargo test`'s working directory.
    fn repo_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("crates/okf-parser should be two levels below the repo root")
            .to_path_buf()
    }

    /// Phase F's golden provenance fixtures
    /// (`tests/fixtures/provenance/*.md` — see
    /// `docs/improvement-plan-provenance-diff.md`): each file is read
    /// through the real `read_bundle` path and its provenance fields
    /// checked directly, so these fixtures are exercised by a real test
    /// rather than sitting unused.
    #[test]
    fn golden_provenance_fixtures_round_trip_through_read_bundle() {
        let fixtures = repo_root().join("tests/fixtures/provenance");
        let concepts = read_bundle(&fixtures).unwrap();
        assert_eq!(
            concepts.len(),
            3,
            "expected tree-sitter.md, lsp.md, mixed.md"
        );

        let tree_sitter = concepts.iter().find(|c| c.id == "tree-sitter").unwrap();
        assert_eq!(tree_sitter.relationships.len(), 1);
        assert_eq!(tree_sitter.relationships[0].resolved_by, "tree-sitter");
        assert_eq!(tree_sitter.relationships[0].confidence, Confidence::Exact);
        assert_eq!(tree_sitter.relationships[0].resolver_version, None);

        let lsp = concepts.iter().find(|c| c.id == "lsp").unwrap();
        assert_eq!(lsp.relationships.len(), 1);
        assert_eq!(lsp.relationships[0].resolved_by, "rust-analyzer");
        assert_eq!(lsp.relationships[0].confidence, Confidence::Semantic);
        assert_eq!(
            lsp.relationships[0].resolver_version.as_deref(),
            Some("1.88.0")
        );

        let mixed = concepts.iter().find(|c| c.id == "mixed").unwrap();
        assert_eq!(mixed.relationships.len(), 2);
        let tree_sitter_edge = mixed
            .relationships
            .iter()
            .find(|r| r.resolved_by == "tree-sitter")
            .unwrap();
        assert_eq!(tree_sitter_edge.confidence, Confidence::Exact);
        assert_eq!(tree_sitter_edge.resolver_version, None);
        let lsp_edge = mixed
            .relationships
            .iter()
            .find(|r| r.resolved_by == "rust-analyzer")
            .unwrap();
        assert_eq!(lsp_edge.confidence, Confidence::Semantic);
        assert_eq!(lsp_edge.resolver_version.as_deref(), Some("1.88.0"));
    }

    fn relatives(files: &[BundleFile]) -> Vec<&str> {
        files.iter().map(|f| f.relative.as_str()).collect()
    }

    #[test]
    fn walk_skips_dot_entries_and_lists_files_sorted_with_slashes() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "b/c.md", "x");
        write(dir.path(), "a.md", "x");
        write(dir.path(), "img.png", "x");
        write(dir.path(), ".hidden.md", "x");
        write(dir.path(), ".obsidian/workspace.md", "x");
        write(dir.path(), "b/.draft/d.md", "x");
        fs::create_dir_all(dir.path().join("empty")).unwrap();

        let files = walk(dir.path()).unwrap();
        assert_eq!(relatives(&files), ["a.md", "b/c.md", "img.png"]);
        assert_eq!(files[1].path, dir.path().join("b").join("c.md"));
    }

    #[test]
    fn walk_accepts_a_root_whose_own_name_starts_with_a_dot() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".knowledge/a.md", "x");
        let files = walk(&dir.path().join(".knowledge")).unwrap();
        assert_eq!(relatives(&files), ["a.md"]);
    }

    /// §6.1, last row: a symbolic link to a file outside the root is not
    /// followed, so the file is neither listed nor resolvable.
    #[cfg(unix)]
    #[test]
    fn walk_does_not_follow_symbolic_links() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::tempdir().unwrap();
        write(
            outside.path(),
            "secret.md",
            "---\ntype: Rust Function\n---\n",
        );
        write(
            outside.path(),
            "dir/inner.md",
            "---\ntype: Rust Function\n---\n",
        );
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a/b/c.md", "x");
        symlink(
            outside.path().join("secret.md"),
            dir.path().join("a/b/link.md"),
        )
        .unwrap();
        symlink(outside.path().join("dir"), dir.path().join("a/linked-dir")).unwrap();
        symlink(dir.path().join("a/b/c.md"), dir.path().join("a/inside.md")).unwrap();

        let files = walk(dir.path()).unwrap();
        assert_eq!(relatives(&files), ["a/b/c.md"]);
        let paths = crate::path::PathSet::new(files.into_iter().map(|f| f.relative));
        assert_eq!(
            crate::path::resolve("link.md", "a/b/c.md", &paths),
            Some(crate::path::Resolved::Missing("a/b/link.md".to_string()))
        );
        assert!(read_bundle(dir.path()).unwrap().is_empty());
    }

    /// A root `index.md` that is a symbolic link is missing for
    /// `RootMetadata::read`, as it is for the walker.
    #[cfg(unix)]
    #[test]
    fn root_metadata_does_not_follow_a_symbolic_link() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "index.md", "---\ntitle: Outside\n---\n");
        let dir = tempfile::tempdir().unwrap();
        symlink(outside.path().join("index.md"), dir.path().join("index.md")).unwrap();
        assert_eq!(
            RootMetadata::read(dir.path()).unwrap(),
            RootMetadata::default()
        );
    }

    #[test]
    fn classifies_files_by_name_and_frontmatter() {
        let concept = "---\ntype: Design Note\n---\nbody";
        assert_eq!(classify("index.md", concept), FileKind::RootIndex);
        assert_eq!(classify("a/index.md", concept), FileKind::Index);
        assert_eq!(classify("log.md", concept), FileKind::Log);
        assert_eq!(classify("a/b/log.md", concept), FileKind::Log);
        assert_eq!(classify("a/note.md", concept), FileKind::Concept);
        assert_eq!(classify("img.png", concept), FileKind::Asset);
        assert_eq!(classify("a/data.md.bak", concept), FileKind::Asset);
        assert_eq!(classify("myindex.md", concept), FileKind::Concept);
        for content in [
            "# README\n",
            "---\ntitle: no type\n---\n",
            "---\ntype: \"\"\n---\n",
            "---\ntype: \"  \"\n---\n",
            "---\ntype: null\n---\n",
            "---\ntype: [a]\n---\n",
            "---\ntype: [\n---\n",
            "---\ntype: Note\n",
        ] {
            assert_eq!(
                classify("README.md", content),
                FileKind::NonConceptMarkdown,
                "{content:?}"
            );
        }
        assert_eq!(
            classify("a.md", "---\r\ntype: Note\r\n---\r\n"),
            FileKind::Concept
        );
    }

    #[test]
    fn concept_candidates_exclude_both_reserved_names() {
        assert!(is_concept_file(Path::new("a/b.md")));
        assert!(!is_concept_file(Path::new("a/index.md")));
        assert!(!is_concept_file(Path::new("a/log.md")));
        assert!(!is_concept_file(Path::new("log.md")));
        assert!(!is_concept_file(Path::new("a/b.png")));
    }

    #[test]
    fn reserved_files_are_never_read_as_concepts() {
        let dir = tempfile::tempdir().unwrap();
        let concept = "---\ntype: Rust Function\ntitle: x\n---\n";
        // Declared, so the frontmatter in the reserved files below, which
        // OKF 0.3 doesn't allow, doesn't stop the read (D11).
        write(
            dir.path(),
            "index.md",
            "---\nokf_version: \"0.3\"\ntype: Rust Function\ntitle: x\n---\n",
        );
        write(dir.path(), "functions/index.md", concept);
        write(dir.path(), "log.md", concept);
        write(dir.path(), "functions/log.md", concept);
        write(dir.path(), "functions/x.md", concept);
        let concepts = read_bundle(dir.path()).unwrap();
        let ids: Vec<&str> = concepts.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["functions/x"]);
    }

    #[test]
    fn reads_root_metadata() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            RootMetadata::read(dir.path()).unwrap(),
            RootMetadata::default()
        );
        write(
            dir.path(),
            "index.md",
            "---\nokf_version: \"0.3\"\ntitle: Acme retail\ndescription: Sales and margin.\n# SPDX\nlicense: CC-BY-4.0\nx-acme-owner: data\n---\n# Index\n",
        );
        assert_eq!(
            RootMetadata::read(dir.path()).unwrap(),
            RootMetadata {
                okf_version: Some("0.3".to_string()),
                title: Some("Acme retail".to_string()),
                description: Some("Sales and margin.".to_string()),
                license: Some("CC-BY-4.0".to_string()),
            }
        );
        write(
            dir.path(),
            "index.md",
            "---\ntitle: \"\"\nlicense: /LICENSE.md\n---\n",
        );
        let metadata = RootMetadata::read(dir.path()).unwrap();
        assert_eq!(metadata.title, None);
        assert_eq!(metadata.license.as_deref(), Some("/LICENSE.md"));
        write(dir.path(), "index.md", "---\n- not\n- a mapping\n---\n");
        let error = format!("{:#}", RootMetadata::read(dir.path()).unwrap_err());
        assert!(error.contains("not a YAML mapping"), "{error}");
    }

    /// Round trip of the standard v0.3 trust and lifecycle keys, written by
    /// hand in the forms §5 and §11.2 allow.
    #[test]
    fn reads_the_v0_3_trust_and_lifecycle_keys() {
        use crate::lifecycle::{Generated, Staleness, Verification};
        use crate::timestamp::Timestamp;
        use chrono::TimeZone;

        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "functions/a.md",
            "---\r\ntype: Rust Function\r\ntitle: a\r\ntags: auth\r\ngenerated:\r\n  by: okf-rs/0.9.0\r\n  at: \"2026-06-30T12:00:00Z\"\r\n  x-acme-run: 7\r\nverified:\r\n  - { by: \"human:ahormati\", at: \"2026-07-01T09:00:00Z\" }\r\n  - { by: \"process:nightly\", at: 2026-06-01 }\r\n  - { by: \"team:x\" }\r\nstatus: deprecated\r\nsuperseded_by: /functions/b.md\r\nstale_after: 2026-09-23\r\nx-acme-owner: data\r\n---\r\n\r\n# Signature\r\n\r\n`fn a()`\r\n",
        );
        write(
            dir.path(),
            "functions/b.md",
            "---\ntype: Rust Function\ntitle: b\nverified: { by: \"team:platform\", at: \"2026-07-01T00:00:00Z\" }\nstatus: Retired\nstale_after: someday\n---\n",
        );
        write(
            dir.path(),
            "functions/c.md",
            "---\ntype: Rust Function\n---\n",
        );

        let concepts = read_bundle(dir.path()).unwrap();
        assert_eq!(concepts.len(), 3);
        let now = Utc.with_ymd_and_hms(2026, 8, 1, 0, 0, 0).unwrap();
        let generated_at = Utc.with_ymd_and_hms(2026, 6, 30, 12, 0, 0).unwrap();

        let a = &concepts[0];
        assert_eq!(a.tags, ["auth"]);
        assert_eq!(a.signature.as_deref(), Some("fn a()"));
        assert_eq!(a.generated_at, Some(generated_at));
        assert_eq!(
            a.lifecycle.generated,
            Some(Generated {
                by: "okf-rs/0.9.0".to_string(),
                at: Some(Timestamp::At(generated_at)),
            })
        );
        assert_eq!(
            a.lifecycle.verified,
            [
                Verification {
                    by: "human:ahormati".to_string(),
                    at: Timestamp::At(Utc.with_ymd_and_hms(2026, 7, 1, 9, 0, 0).unwrap()),
                },
                Verification {
                    by: "process:nightly".to_string(),
                    at: Timestamp::At(Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap()),
                },
            ]
        );
        assert_eq!(a.lifecycle.trust_tier(), crate::TrustTier::HumanReviewed);
        assert_eq!(a.lifecycle.effective_status(), crate::Status::Deprecated);
        assert_eq!(
            a.lifecycle.superseded_by.as_deref(),
            Some("/functions/b.md")
        );
        assert_eq!(a.lifecycle.staleness(now), Staleness::Fresh);

        let b = &concepts[1];
        assert_eq!(b.lifecycle.generated, None);
        assert_eq!(b.lifecycle.trust_tier(), crate::TrustTier::MachineConfirmed);
        assert_eq!(
            b.lifecycle.effective_status(),
            crate::Status::Other("Retired".to_string())
        );
        assert_eq!(b.lifecycle.staleness(now), Staleness::Malformed);
        assert!(b.lifecycle.is_stale(now));

        let c = &concepts[2];
        assert_eq!(c.lifecycle, Lifecycle::default());
        assert_eq!(c.lifecycle.trust_tier(), crate::TrustTier::Unverified);
        assert_eq!(c.lifecycle.effective_status(), crate::Status::Stable);
        assert!(!c.lifecycle.is_stale(now));
    }

    /// The frontmatter of every concept file of an okf-rs 0.8 fixture, by
    /// id. `read_bundle` refuses these OKF 0.2 bundles (D11), so the tests
    /// below read the files directly.
    fn fixture_frontmatter(bundle: &Path) -> Vec<(String, serde_yaml::Mapping, String)> {
        walk(bundle)
            .unwrap()
            .into_iter()
            .filter(|file| is_concept_file(&file.path))
            .filter_map(|file| {
                let content = fs::read_to_string(&file.path).unwrap();
                let (mapping, body) = frontmatter::read(&content)?;
                let id = file.relative.strip_suffix(".md").unwrap().to_string();
                Some((id, mapping, body.to_string()))
            })
            .collect()
    }

    /// The bundle okf-rs 0.8.0 wrote, with the hand edits listed in
    /// `tests/fixtures/upgrade-0.8/README.md`: `read_bundle` refuses it,
    /// and the lifecycle rules read every edit.
    #[test]
    fn reads_the_hand_edits_of_the_okf_rs_0_8_fixture() {
        use crate::lifecycle::Staleness;
        use crate::timestamp::Timestamp;
        use chrono::TimeZone;

        let bundle = repo_root().join("tests/fixtures/upgrade-0.8/v08-edited");
        let error = read_bundle(&bundle).unwrap_err().to_string();
        assert!(error.contains("is an OKF 0.2 bundle"), "{error}");

        let files = fixture_frontmatter(&bundle);
        // 12 okf-rs concepts and the hand-written note.
        assert_eq!(files.len(), 13);
        struct Read {
            lifecycle: Lifecycle,
            description: Option<String>,
        }
        let concept = |id: &str| {
            let (_, mapping, _) = files.iter().find(|(i, _, _)| i == id).unwrap();
            Read {
                lifecycle: Lifecycle::from_frontmatter(mapping),
                description: values::string(mapping.get("description")).map(str::to_string),
            }
        };
        let now = Utc.with_ymd_and_hms(2026, 12, 4, 0, 0, 0).unwrap();

        // E2: okf-rs 0.8 writes `generated.by` without `at`, so every
        // valid event is current.
        let parse_config = concept("functions/src/config/parse_config");
        let generated = parse_config.lifecycle.generated.as_ref().unwrap();
        assert_eq!(generated.by, "okf-rs/0.8.0");
        assert_eq!(generated.at, None);
        assert_eq!(
            crate::version::producer_version(&generated.by),
            Some(crate::version::ProducerVersion::new(0, 8, 0))
        );
        assert_eq!(parse_config.lifecycle.verified.len(), 2);
        assert_eq!(
            parse_config.lifecycle.trust_tier(),
            crate::TrustTier::HumanReviewed
        );
        assert_eq!(
            parse_config.lifecycle.effective_status(),
            crate::Status::Stable
        );
        assert_eq!(
            parse_config.lifecycle.stale_after,
            Some(Timestamp::At(
                Utc.with_ymd_and_hms(2027, 6, 30, 0, 0, 0).unwrap()
            ))
        );
        assert_eq!(parse_config.lifecycle.staleness(now), Staleness::Fresh);
        assert!(parse_config.description.is_some());

        // E3
        let legacy = concept("functions/src/config/parse_config_legacy");
        assert_eq!(
            legacy.lifecycle.effective_status(),
            crate::Status::Deprecated
        );
        assert_eq!(
            legacy.lifecycle.superseded_by.as_deref(),
            Some("/functions/src/config/parse_config.md")
        );
        let paths =
            crate::path::PathSet::new(walk(&bundle).unwrap().into_iter().map(|f| f.relative));
        assert_eq!(
            crate::path::resolve(
                legacy.lifecycle.superseded_by.as_deref().unwrap(),
                "functions/src/config/parse_config_legacy.md",
                &paths
            ),
            Some(crate::path::Resolved::File(
                "functions/src/config/parse_config.md".to_string()
            ))
        );

        // E5: a `team:` event alone is machine-confirmed.
        let log_start = concept("functions/src/legacy/log_start");
        assert_eq!(
            log_start.lifecycle.trust_tier(),
            crate::TrustTier::MachineConfirmed
        );

        // Untouched concepts have only okf-rs's `generated`.
        let run = concept("functions/src/run");
        assert!(run.lifecycle.verified.is_empty());
        assert_eq!(run.lifecycle.trust_tier(), crate::TrustTier::Unverified);

        // E1
        let root = RootMetadata::read(&bundle).unwrap();
        assert_eq!(root.okf_version.as_deref(), Some("0.2"));
        assert_eq!(
            root.title.as_deref(),
            Some("Upgrade fixture knowledge base")
        );
        assert_eq!(root.license.as_deref(), Some("MIT OR Apache-2.0"));

        // E6: a hand-written note is a concept to OKF, though not to
        // `read_bundle`.
        let note = fs::read_to_string(bundle.join("notes/design.md")).unwrap();
        assert_eq!(classify("notes/design.md", &note), FileKind::Concept);
    }

    /// The plain 0.8 bundle and the edited one hold the same okf-rs
    /// concepts: the hand edits change only the keys people manage.
    #[test]
    fn the_okf_rs_0_8_fixtures_differ_only_in_managed_keys() {
        let fixtures = repo_root().join("tests/fixtures/upgrade-0.8");
        let plain = fixture_frontmatter(&fixtures.join("v08-plain"));
        let edited: Vec<_> = fixture_frontmatter(&fixtures.join("v08-edited"))
            .into_iter()
            .filter(|(id, _, _)| id != "notes/design")
            .collect();
        assert_eq!(plain.len(), edited.len());
        for ((id, plain, plain_body), (edited_id, edited, edited_body)) in plain.iter().zip(&edited)
        {
            assert_eq!(id, edited_id);
            for key in ["type", "title", "resource", "relationships", "visibility"] {
                assert_eq!(plain.get(key), edited.get(key), "{id}: {key}");
            }
            let by =
                |m: &serde_yaml::Mapping| m.get("generated").and_then(|g| g.get("by")).cloned();
            assert_eq!(by(plain), by(edited), "{id}");
            assert_eq!(plain_body, edited_body, "{id}");
        }
    }
}
