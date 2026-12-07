//! The bundle already at the output path, read as plain files
//! (`docs/migration-okf-03.md`, D4 and D12).
//!
//! `generate` never reads its output through `read_bundle`: it works on
//! any existing bundle, OKF 0.2 included, and it has to see every file,
//! including the ones a bundle walk skips, so it can copy them into the
//! new bundle unchanged.

use anyhow::{bail, Context, Result};
use okf_parser::frontmatter::{self, Frontmatter};
use okf_parser::{keys, values, version};
use serde_yaml::Mapping;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Who wrote an existing file, as far as `generate` is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    /// A concept file from okf-rs 0.8 or earlier: `generated.by` names an
    /// okf-rs version below 0.9 (D12 rule 1).
    LegacyConcept,
    /// A concept file from okf-rs 0.9 or later.
    CurrentConcept,
    /// A kind folder's `index.md`, in the shape okf-rs writes.
    DirIndex,
    /// The root `index.md` of okf-rs 0.8 or earlier.
    LegacyRoot,
    /// The root `index.md` of okf-rs 0.9 or later.
    CurrentRoot,
    /// Anything else: a person or another tool wrote it.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryType {
    File,
    Dir,
    Symlink,
}

/// One file, directory or symbolic link under the output path.
#[derive(Debug, Clone)]
pub(crate) struct ExistingEntry {
    /// The path from the output root, with `/` separators.
    pub relative: String,
    pub path: PathBuf,
    pub entry_type: EntryType,
    pub owner: Owner,
    /// The text of a `.md` file, when it is UTF-8.
    pub text: Option<String>,
    /// For a `.md` file that isn't UTF-8.
    pub not_utf8: bool,
    /// Size and modification time, to tell whether it changed during the
    /// run. `None` for a directory: its entries are compared instead.
    stamp: Option<Stamp>,
}

type Stamp = (u64, Option<SystemTime>);

fn stamp(entry_type: EntryType, metadata: &fs::Metadata) -> Option<Stamp> {
    (entry_type != EntryType::Dir).then(|| (metadata.len(), metadata.modified().ok()))
}

fn entry_type(file_type: fs::FileType) -> EntryType {
    if file_type.is_symlink() {
        EntryType::Symlink
    } else if file_type.is_dir() {
        EntryType::Dir
    } else {
        EntryType::File
    }
}

/// Every entry under `root`, without reading any file. Empty when `root`
/// is missing.
fn listing(root: &Path) -> Result<Vec<(String, EntryType, Option<Stamp>)>> {
    if fs::symlink_metadata(root).is_err() {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false).min_depth(1) {
        let entry = entry.with_context(|| format!("failed to read {}", root.display()))?;
        let kind = entry_type(entry.file_type());
        let metadata = entry
            .metadata()
            .with_context(|| format!("failed to read {}", entry.path().display()))?;
        found.push((
            relative_path(root, entry.path()),
            kind,
            stamp(kind, &metadata),
        ));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

impl ExistingEntry {
    /// The frontmatter block, with LF line endings, and the body exactly
    /// as written. `Err` holds why the block can't be read.
    pub fn split(&self) -> Result<Option<(String, &str)>, String> {
        if self.not_utf8 {
            return Err("the file isn't UTF-8 text".to_string());
        }
        let Some(text) = &self.text else {
            return Ok(None);
        };
        match frontmatter::split(text) {
            Frontmatter::Missing => Ok(None),
            Frontmatter::Unterminated => {
                Err("the frontmatter has no closing `---` line".to_string())
            }
            Frontmatter::Block { yaml, body } => Ok(Some((yaml.replace("\r\n", "\n"), body))),
        }
    }

    /// The frontmatter as a mapping, when it is one.
    pub fn mapping(&self) -> Option<Mapping> {
        let (yaml, _) = self.split().ok()??;
        frontmatter::mapping(&yaml).ok()
    }
}

/// Everything under the output path.
#[derive(Debug, Default)]
pub(crate) struct Existing {
    pub entries: Vec<ExistingEntry>,
    /// Indexes into `entries` by lowercased relative path: file systems
    /// that ignore case would treat `Run.md` and `run.md` as one file. More
    /// than one only on a file system that tells them apart.
    by_lower: HashMap<String, Vec<usize>>,
}

impl Existing {
    /// Reads the output path. A missing path is an empty bundle. Symbolic
    /// links are never followed.
    pub fn read(output: &Path, kind_dirs: &[&str]) -> Result<Existing> {
        let metadata = match fs::symlink_metadata(output) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Existing::default())
            }
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", output.display()))
            }
        };
        let root = if metadata.file_type().is_symlink() {
            fs::canonicalize(output)
                .with_context(|| format!("failed to resolve {}", output.display()))?
        } else {
            output.to_path_buf()
        };
        if !root.is_dir() {
            bail!("{} exists and isn't a directory", output.display());
        }
        let mut entries = Vec::new();
        for entry in walkdir::WalkDir::new(&root)
            .follow_links(false)
            .min_depth(1)
        {
            let entry = entry.with_context(|| format!("failed to read {}", output.display()))?;
            let relative = relative_path(&root, entry.path());
            let entry_type = entry_type(entry.file_type());
            let metadata = entry
                .metadata()
                .with_context(|| format!("failed to read {}", entry.path().display()))?;
            let stamp = stamp(entry_type, &metadata);
            let path = entry.into_path();
            let (text, not_utf8) = if entry_type == EntryType::File && relative.ends_with(".md") {
                let bytes = fs::read(&path)
                    .with_context(|| format!("failed to read {}", path.display()))?;
                match String::from_utf8(bytes) {
                    Ok(text) => (Some(text), false),
                    Err(_) => (None, true),
                }
            } else {
                (None, false)
            };
            let mut existing = ExistingEntry {
                relative,
                path,
                entry_type,
                owner: Owner::Other,
                text,
                not_utf8,
                stamp,
            };
            existing.owner = owner(&existing, kind_dirs);
            entries.push(existing);
        }
        entries.sort_by(|a, b| a.relative.cmp(&b.relative));
        let mut by_lower: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, entry) in entries.iter().enumerate() {
            by_lower
                .entry(entry.relative.to_lowercase())
                .or_default()
                .push(index);
        }
        Ok(Existing { entries, by_lower })
    }

    /// Whether `output` still holds what [`Existing::read`] found there: the
    /// same entries, each file with the same size and modification time.
    /// `generate` checks it just before the swap, which would otherwise
    /// throw away whatever was written into the bundle meanwhile.
    pub fn unchanged_on_disk(&self, output: &Path) -> Result<bool> {
        let now = listing(output)?;
        Ok(now.len() == self.entries.len()
            && now
                .iter()
                .zip(&self.entries)
                .all(|((relative, kind, stamp), entry)| {
                    *relative == entry.relative
                        && *kind == entry.entry_type
                        && *stamp == entry.stamp
                }))
    }

    /// The entry at `relative`, ignoring case: the one spelled exactly so
    /// if there is one, else the first in path order.
    pub fn get(&self, relative: &str) -> Option<&ExistingEntry> {
        let indexes = self.by_lower.get(&relative.to_lowercase())?;
        indexes
            .iter()
            .find(|&&index| self.entries[index].relative == relative)
            .or_else(|| indexes.first())
            .map(|&index| &self.entries[index])
    }
}

/// Who wrote `entry` (D12 rule 1).
fn owner(entry: &ExistingEntry, kind_dirs: &[&str]) -> Owner {
    if entry.entry_type != EntryType::File || entry.text.is_none() {
        return Owner::Other;
    }
    let text = entry.text.as_deref().unwrap_or_default();
    let relative = entry.relative.as_str();
    if relative == "index.md" {
        return root_owner(entry, text);
    }
    if let Some((dir, "index.md")) = relative.split_once('/') {
        if kind_dirs.contains(&dir) && is_generated_dir_index(text, dir) {
            return Owner::DirIndex;
        }
        return Owner::Other;
    }
    let name = relative.rsplit('/').next().unwrap_or(relative);
    // okf-rs 0.8 wrote a concept named `log` to `log.md`, which OKF 0.3
    // reserves. Such a file in a kind folder is still recognized by its
    // `generated.by`, so the upgrade moves it to its new name.
    let in_kind_dir = relative
        .split_once('/')
        .is_some_and(|(top, _)| kind_dirs.contains(&top));
    if okf_parser::bundle::RESERVED_NAMES.contains(&name) && !(name == "log.md" && in_kind_dir) {
        return Owner::Other;
    }
    match generated_by(entry) {
        Some(by) if by.starts_with("okf-rs/") => {
            if version::is_legacy_producer(&by) {
                Owner::LegacyConcept
            } else {
                Owner::CurrentConcept
            }
        }
        _ => Owner::Other,
    }
}

fn root_owner(entry: &ExistingEntry, text: &str) -> Owner {
    if let Some(mapping) = entry.mapping() {
        let generator = mapping
            .get(keys::GENERATOR)
            .and_then(|g| g.as_mapping())
            .and_then(|g| values::string(g.get("name")));
        if generator == Some("okf-rs") {
            return Owner::CurrentRoot;
        }
        if values::string(mapping.get(keys::legacy::ROOT_MARKER)) == Some("okf-rs") {
            return Owner::LegacyRoot;
        }
        if mapping.contains_key(keys::GENERATOR) {
            return Owner::Other;
        }
    }
    // okf-rs releases before reproducibility metadata wrote only
    // `okf_version` (or nothing) above the same body.
    let body = match frontmatter::split(text) {
        Frontmatter::Block { body, .. } => body,
        Frontmatter::Missing => text,
        Frontmatter::Unterminated => return Owner::Other,
    };
    let only_version = entry
        .mapping()
        .is_none_or(|m| m.keys().all(|k| k.as_str() == Some("okf_version")));
    if only_version && is_generated_root_body(body) {
        Owner::LegacyRoot
    } else {
        Owner::Other
    }
}

/// `generated.by` of a concept file. Read from the YAML when it parses,
/// and from the lines otherwise, so a file okf-rs wrote whose frontmatter
/// was broken by hand is still recognized as okf-rs's.
fn generated_by(entry: &ExistingEntry) -> Option<String> {
    let Ok(Some((yaml, _))) = entry.split() else {
        return None;
    };
    match frontmatter::mapping(&yaml) {
        Ok(mapping) => {
            let generated = mapping.get("generated")?.as_mapping()?;
            values::string(generated.get("by")).map(str::to_string)
        }
        Err(_) => generated_by_from_lines(&yaml),
    }
}

fn generated_by_from_lines(yaml: &str) -> Option<String> {
    let mut in_generated = false;
    for line in yaml.lines() {
        let line = line.trim_end();
        if !line.starts_with([' ', '\t']) {
            in_generated = line == "generated:";
            continue;
        }
        if in_generated {
            if let Some(value) = line.trim_start().strip_prefix("by:") {
                return Some(value.trim().trim_matches(['"', '\'']).to_string());
            }
        }
    }
    None
}

/// Whether `content` is what okf-rs writes as the index of `kind_dir`:
/// its heading, then nothing but list items.
pub(crate) fn is_generated_dir_index(content: &str, kind_dir: &str) -> bool {
    let mut lines = content.lines().map(str::trim_end);
    if lines.next() != Some(format!("# {}", okf_render::capitalize(kind_dir)).as_str()) {
        return false;
    }
    lines.all(|line| line.is_empty() || line.starts_with("- ["))
}

fn is_generated_root_body(body: &str) -> bool {
    let mut lines = body.lines().map(str::trim_end).skip_while(|l| l.is_empty());
    if lines.next() != Some("# Knowledge Base") {
        return false;
    }
    lines.all(|line| line.is_empty() || line.starts_with("- ["))
}

/// `path` relative to `root`, with `/` separators.
fn relative_path(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, relative: &str, content: &str) {
        let path = dir.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    #[test]
    fn classifies_who_wrote_each_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "functions/a.md",
            "---\ntype: Rust Function\ngenerated:\n  by: okf-rs/0.8.0\n---\n",
        );
        write(
            root,
            "functions/b.md",
            "---\ntype: Rust Function\ngenerated:\n  by: okf-rs/0.9.0\n---\n",
        );
        write(
            root,
            "functions/c.md",
            "---\ntype: Rust Function\ngenerated:\n  by: human:ana\n---\n",
        );
        write(
            root,
            "functions/broken.md",
            "---\ntype: [\ngenerated:\n  by: okf-rs/0.8.0\n---\n",
        );
        write(
            root,
            "functions/index.md",
            "# Functions\n\n- [a](a.md) — Rust Function\n",
        );
        write(root, "classes/index.md", "# Classes\n\nSome prose.\n");
        write(root, ".obsidian/app.json", "{}");
        write(
            root,
            "index.md",
            "---\nokf_version: \"0.2\"\ngenerator_name: \"okf-rs\"\n---\n\n# Knowledge Base\n",
        );

        let existing = Existing::read(root, &["functions", "classes"]).unwrap();
        let owner = |relative: &str| existing.get(relative).unwrap().owner;
        assert_eq!(owner("functions/a.md"), Owner::LegacyConcept);
        assert_eq!(owner("functions/B.md"), Owner::CurrentConcept);
        assert_eq!(owner("functions/c.md"), Owner::Other);
        assert_eq!(owner("functions/broken.md"), Owner::LegacyConcept);
        assert_eq!(owner("functions/index.md"), Owner::DirIndex);
        assert_eq!(owner("classes/index.md"), Owner::Other);
        assert_eq!(owner(".obsidian/app.json"), Owner::Other);
        assert_eq!(owner("index.md"), Owner::LegacyRoot);
        assert_eq!(
            existing.get(".obsidian").unwrap().entry_type,
            EntryType::Dir
        );
    }

    #[test]
    fn recognizes_root_indexes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let owner_of = |content: &str| {
            write(root, "index.md", content);
            Existing::read(root, &[])
                .unwrap()
                .get("index.md")
                .unwrap()
                .owner
        };
        assert_eq!(
            owner_of("---\nokf_version: \"0.3\"\nx-okf-rs-generator:\n  name: okf-rs\n  version: 0.9.0\n---\n"),
            Owner::CurrentRoot
        );
        assert_eq!(owner_of("---\nokf_version: \"0.2\"\n---\n\n# Knowledge Base\n\n- [Functions](functions/index.md) (2)\n"), Owner::LegacyRoot);
        assert_eq!(owner_of("# Knowledge Base\n"), Owner::LegacyRoot);
        assert_eq!(
            owner_of("---\ntitle: Mine\n---\n\n# Knowledge Base\n"),
            Owner::Other
        );
        assert_eq!(owner_of("# My notes\n"), Owner::Other);
    }

    #[test]
    fn a_missing_output_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let existing = Existing::read(&dir.path().join("knowledge"), &[]).unwrap();
        assert!(existing.entries.is_empty());
        assert!(existing
            .unchanged_on_disk(&dir.path().join("knowledge"))
            .unwrap());
    }

    #[test]
    fn notices_a_change_made_after_the_read() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        write(out, "functions/a.md", "a");
        let existing = Existing::read(out, &["functions"]).unwrap();
        assert!(existing.unchanged_on_disk(out).unwrap());

        write(out, "notes/new.md", "n");
        assert!(!existing.unchanged_on_disk(out).unwrap());
        fs::remove_dir_all(out.join("notes")).unwrap();
        assert!(existing.unchanged_on_disk(out).unwrap());

        fs::write(out.join("functions/a.md"), "edited").unwrap();
        assert!(!existing.unchanged_on_disk(out).unwrap());
    }
}
