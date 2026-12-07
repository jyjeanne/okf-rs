//! Basic bundle search: by symbol, package, module, type, and tag.
//!
//! Phase 1 scope only — this is deliberately not relationship-aware (no
//! "what calls X" queries); that needs the project-wide graph, which lands
//! with `okf-graph` in Phase 2. This index just matches free text against
//! each concept's title, frontmatter `type`, and tags.

use anyhow::{Context, Result};
use std::cmp::Reverse;
use std::fs;
use std::path::Path;

mod full_text;
pub use full_text::{FullTextHit, FullTextIndex};

#[derive(Debug, Clone)]
pub struct SearchEntry {
    /// Concept id (bundle-relative path without `.md`).
    pub id: String,
    pub title: String,
    /// Raw frontmatter `type` value, e.g. "Rust Function".
    pub concept_type: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Default)]
pub struct SearchIndex {
    entries: Vec<SearchEntry>,
}

#[derive(Debug)]
pub struct SearchHit<'a> {
    pub entry: &'a SearchEntry,
    pub score: u32,
}

impl SearchIndex {
    /// Walks `bundle_dir` with the shared bundle walker and indexes the
    /// frontmatter of every concept: each `.md` file that isn't a reserved
    /// `index.md` or `log.md` and has a non-empty `type` (OKF v0.3 §3.2).
    pub fn build(bundle_dir: &Path) -> Result<Self> {
        // Same version rule as `read_bundle` (D11).
        if let Some(warning) = okf_parser::version::require_v03(bundle_dir)? {
            okf_parser::version::warn_once(bundle_dir, &warning);
        }
        let mut entries = Vec::new();
        for file in okf_parser::bundle::walk(bundle_dir)? {
            if !okf_parser::is_concept_file(&file.path) {
                continue;
            }
            let relative = &file.relative;
            let id = relative.strip_suffix(".md").unwrap_or(relative).to_string();
            let content = fs::read_to_string(&file.path)
                .with_context(|| format!("failed to read {relative}"))?;
            if let Some(entry) = parse_entry(id, &content) {
                entries.push(entry);
            }
        }
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(SearchIndex { entries })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Free-text search across symbol/title, type, and tags. Case
    /// insensitive. Results are ranked (exact title match highest) and
    /// ties are broken by id for deterministic output.
    pub fn search(&self, query: &str) -> Vec<SearchHit<'_>> {
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return Vec::new();
        }

        let mut hits: Vec<SearchHit> = self
            .entries
            .iter()
            .filter_map(|entry| score(entry, &query).map(|score| SearchHit { entry, score }))
            .collect();

        hits.sort_by_key(|hit| (Reverse(hit.score), hit.entry.id.clone()));
        hits
    }
}

fn score(entry: &SearchEntry, query: &str) -> Option<u32> {
    let title = entry.title.to_ascii_lowercase();
    let concept_type = entry.concept_type.to_ascii_lowercase();
    let id = entry.id.to_ascii_lowercase();

    if title == *query {
        return Some(100);
    }
    if title.starts_with(query) {
        return Some(80);
    }
    if entry.tags.iter().any(|t| t.to_ascii_lowercase() == *query) {
        return Some(70);
    }
    if title.contains(query) {
        return Some(60);
    }
    if concept_type.contains(query) {
        return Some(40);
    }
    if id.contains(query) {
        return Some(20);
    }
    None
}

fn parse_entry(id: String, content: &str) -> Option<SearchEntry> {
    let (mapping, _) = okf_parser::frontmatter::read(content)?;
    if okf_parser::bundle::is_tombstone(&mapping) {
        return None;
    }

    let concept_type = okf_parser::bundle::concept_type(&mapping)?.to_string();
    let title = okf_parser::values::string(mapping.get("title"))
        .map(str::to_string)
        .unwrap_or_else(|| id.rsplit('/').next().unwrap_or(&id).to_string());
    let tags = okf_parser::values::tags(mapping.get("tags"));

    Some(SearchEntry {
        id,
        title,
        concept_type,
        tags,
    })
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
    fn ranks_exact_title_match_first() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "index.md", "nav");
        write(
            dir.path(),
            "functions/verify.md",
            "---\ntype: Rust Function\ntitle: verify\ntags: [auth]\n---\n\nbody\n",
        );
        write(
            dir.path(),
            "functions/verify_token.md",
            "---\ntype: Rust Function\ntitle: verify_token\n---\n\nbody\n",
        );

        let index = SearchIndex::build(dir.path()).unwrap();
        assert_eq!(index.len(), 2);

        let hits = index.search("verify");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].entry.title, "verify");
        assert_eq!(hits[0].score, 100);
        assert_eq!(hits[1].entry.title, "verify_token");
    }

    #[test]
    fn matches_by_tag_and_type() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "functions/verify.md",
            "---\ntype: Rust Function\ntitle: verify\ntags: [security]\n---\n\nbody\n",
        );

        let index = SearchIndex::build(dir.path()).unwrap();
        assert_eq!(index.search("security").len(), 1);
        assert_eq!(index.search("function").len(), 1);
        assert!(index.search("nonexistent").is_empty());
    }

    #[test]
    fn leaves_tombstones_out() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "functions/verify.md",
            "---\ntype: Rust Function\ntitle: verify\n---\n",
        );
        write(
            dir.path(),
            "functions/verify_old.md",
            "---\ntype: Rust Function\ntitle: verify_old\nstatus: deprecated\nx-okf-rs-retired: renamed\nsuperseded_by: /functions/verify.md\n---\n",
        );
        let index = SearchIndex::build(dir.path()).unwrap();
        let ids: Vec<&str> = index
            .search("verify")
            .iter()
            .map(|hit| hit.entry.id.as_str())
            .collect();
        assert_eq!(ids, ["functions/verify"]);
    }

    #[test]
    fn indexes_only_concepts_as_okf_0_3_defines_them() {
        let dir = tempfile::tempdir().unwrap();
        let concept = "---\ntype: Rust Function\ntitle: verify\n---\n";
        // Declared, so the frontmatter in the reserved files below, which
        // OKF 0.3 doesn't allow, doesn't stop the read (D11).
        write(
            dir.path(),
            "index.md",
            "---\nokf_version: \"0.3\"\ntype: Rust Function\ntitle: verify\n---\n",
        );
        write(dir.path(), "functions/log.md", concept);
        write(dir.path(), ".drafts/verify.md", concept);
        write(dir.path(), "README.md", "# Readme\n");
        write(dir.path(), "empty-type.md", "---\ntype: \"\"\n---\n");
        write(
            dir.path(),
            "notes/design.md",
            "---\r\ntype: Design Note\r\ntags: config, parsing\r\n---\r\nbody\r\n",
        );

        let index = SearchIndex::build(dir.path()).unwrap();
        assert_eq!(index.len(), 1);
        let hits = index.search("config, parsing");
        assert_eq!(hits.len(), 1);
        let entry = hits[0].entry;
        assert_eq!(entry.id, "notes/design");
        assert_eq!(entry.title, "design");
        assert_eq!(entry.concept_type, "Design Note");
        // A scalar `tags` value is one tag, never split at commas (§11.2).
        assert_eq!(entry.tags, ["config, parsing"]);
    }
}
