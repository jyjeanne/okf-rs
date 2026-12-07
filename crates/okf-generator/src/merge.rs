//! Merge-based frontmatter writing (`docs/migration-okf-03.md`, D4).
//!
//! okf-rs renders the keys it owns, in a fixed order, and copies every other
//! entry of the existing frontmatter byte for byte, with the comments above
//! it, after them. The comments of a key okf-rs owns go with that key.
//! `generated` is merged one level down: okf-rs writes `by` and `at`, and
//! keeps every other key inside it, the comments above `generated` and the
//! one on its key line. `description` is shared: the caller decides
//! whether okf-rs writes it or an existing entry is copied as it is, in the
//! description slot. A merge that would drop any other comment is refused.
//!
//! When the existing block can't be cut into entries (flow style, aliases
//! across entries, ...), okf-rs merges parsed values instead. That loses
//! comments and formatting, so it only does so for a block without
//! comments; otherwise the merge fails with [`MergeError::Unmergeable`] and
//! `generate` stops (D12).

use okf_parser::frontmatter::{self, Entries, Entry};
use serde_yaml::{Mapping, Value};

/// One part of the frontmatter okf-rs writes, in order.
#[derive(Debug, Clone)]
pub(crate) enum Slot {
    /// Entries okf-rs owns, rendered (`key: value\n` lines).
    Owned(String),
    /// The shared `description`. `Some(text)`: okf-rs writes `text`,
    /// replacing any existing entry. `None`: an existing entry is copied as
    /// it is.
    Description(Option<String>),
    /// `generated`, with okf-rs's `by` and `at` first and every other key
    /// of the existing `generated` after them.
    Generated { by: String, at: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MergeError {
    /// The existing frontmatter isn't a valid YAML mapping.
    InvalidYaml(String),
    /// The existing frontmatter can only be merged by losing comments.
    Unmergeable,
}

/// Merges the existing frontmatter block `existing` (LF line endings, or
/// `None` for a new file) with okf-rs's `slots`. `owned(key)` says whether
/// an existing top-level key belongs to okf-rs and is dropped; `description`
/// and `generated` are never dropped this way, the slots handle them.
pub(crate) fn merge(
    existing: Option<&str>,
    slots: &[Slot],
    owned: &dyn Fn(&str) -> bool,
) -> Result<String, MergeError> {
    let Some(existing) = existing else {
        return Ok(render_slots(slots, None, None, &Mapping::new()));
    };
    let original = frontmatter::mapping(existing).map_err(|error| match error {
        frontmatter::MappingError::Yaml(message) => MergeError::InvalidYaml(message),
        frontmatter::MappingError::NotAMapping => {
            MergeError::InvalidYaml("the frontmatter is not a YAML mapping".to_string())
        }
    })?;
    let keep_description = !slots
        .iter()
        .any(|slot| matches!(slot, Slot::Description(Some(_))));
    if let Some(entries) = frontmatter::entries(existing) {
        if let Some(merged) = merge_entries(&entries, slots, owned) {
            if verify(&merged, &original, slots, owned, keep_description)
                && keeps_comments(&merged, &entries, slots, owned, keep_description)
            {
                return Ok(merged);
            }
        }
    }
    if has_comments(existing) {
        return Err(MergeError::Unmergeable);
    }
    Ok(merge_values(&original, slots, owned, keep_description))
}

/// The existing `description` as text: `None` when it is absent or empty
/// (§11.2), which lets `--enrich` fill it.
pub(crate) fn kept_description(existing: &Mapping) -> Option<String> {
    okf_parser::values::present(existing.get("description")).map(|value| match value {
        Value::String(text) => text.clone(),
        other => okf_parser::values::display(other),
    })
}

/// Whether a key is handled by a slot rather than copied or dropped.
fn slotted(key: &str, slots: &[Slot]) -> bool {
    slots.iter().any(|slot| match slot {
        Slot::Description(_) => key == "description",
        Slot::Generated { .. } => key == "generated",
        Slot::Owned(_) => false,
    })
}

fn merge_entries(
    entries: &Entries<'_>,
    slots: &[Slot],
    owned: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let find = |key: &str| entries.entries.iter().find(|entry| entry.key == key);
    let mut out = String::new();
    for slot in slots {
        match slot {
            Slot::Owned(text) => out.push_str(text),
            Slot::Description(new) => {
                let entry = find("description");
                if let Some(entry) = entry {
                    out.push_str(entry.leading);
                }
                match (entry, new) {
                    (_, Some(new)) => {
                        out.push_str(&render_entry("description", &Value::String(new.clone())))
                    }
                    (Some(entry), None) => out.push_str(&with_newline(entry.text)),
                    (None, None) => {}
                }
            }
            Slot::Generated { by, at } => {
                let (indent, key_comment, children) = match find("generated") {
                    Some(entry) => {
                        out.push_str(entry.leading);
                        let (indent, children) = kept_generated_children(entry)?;
                        (indent, key_line_comment(entry.text), children)
                    }
                    None => (2, "", String::new()),
                };
                out.push_str(&render_generated(by, at, indent, key_comment, &children));
            }
        }
    }
    for entry in &entries.entries {
        if slotted(&entry.key, slots) || owned(&entry.key) {
            continue;
        }
        out.push_str(entry.leading);
        out.push_str(&with_newline(entry.text));
    }
    out.push_str(entries.trailing);
    Some(out)
}

/// The indentation and text of the keys inside an existing `generated`
/// that okf-rs keeps (everything but `by` and `at`). `None` when they
/// can't be cut out byte for byte.
fn kept_generated_children(entry: &Entry<'_>) -> Option<(usize, String)> {
    let value = frontmatter::mapping(entry.text).ok()?;
    let generated = value.get("generated");
    match generated {
        None | Some(Value::Null) => return Some((2, String::new())),
        Some(Value::Mapping(map)) if map.is_empty() => return Some((2, String::new())),
        Some(Value::Mapping(_)) => {}
        // A scalar or a list: nothing inside to keep.
        Some(_) => return Some((2, String::new())),
    }
    let children = entry.children()?;
    let indent = children
        .entries
        .first()
        .map(|child| child.text.len() - child.text.trim_start_matches(' ').len())
        .unwrap_or(2);
    let mut text = String::new();
    for child in &children.entries {
        if child.key == "by" || child.key == "at" {
            continue;
        }
        text.push_str(child.leading);
        text.push_str(&with_newline(child.text));
    }
    let trailing = children.trailing;
    if !trailing.trim().is_empty() {
        text.push_str(trailing);
    }
    Some((indent, text))
}

/// The comment at the end of an entry's key line, with the whitespace
/// before it (`"   # keep"` for `generated:   # keep`), or `""`.
fn key_line_comment(text: &str) -> &str {
    let line = text.lines().next().unwrap_or_default();
    match comment_start(line) {
        Some(start) => {
            let before = line[..start].trim_end();
            if before.ends_with(':') {
                &line[before.len()..]
            } else {
                ""
            }
        }
        None => "",
    }
}

/// Where the comment of a YAML line starts: a `#` at the start of the line
/// or after a space or tab. Conservative: a `#` like that inside a quoted
/// value also counts.
fn comment_start(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    (0..bytes.len()).find(|&i| bytes[i] == b'#' && (i == 0 || matches!(bytes[i - 1], b' ' | b'\t')))
}

fn comments(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter_map(|line| comment_start(line).map(|start| line[start..].trim_end()))
}

/// Every comment the merge must keep is in `merged`: those of the entries
/// it copies, of the kept part of `generated`, and after the last entry.
/// The comments of an entry okf-rs owns go with it, and so does an inline
/// comment on a `description` okf-rs replaces.
fn keeps_comments(
    merged: &str,
    entries: &Entries<'_>,
    slots: &[Slot],
    owned: &dyn Fn(&str) -> bool,
    keep_description: bool,
) -> bool {
    let replaces_description = !keep_description;
    let mut expected: Vec<&str> = Vec::new();
    for entry in &entries.entries {
        let key = entry.key.as_str();
        if slotted(key, slots) {
            expected.extend(comments(entry.leading));
            match key {
                "generated" => {
                    expected.extend(comments(key_line_comment(entry.text)));
                    if let Some(children) = entry.children() {
                        for child in &children.entries {
                            if child.key != "by" && child.key != "at" {
                                expected.extend(comments(child.leading));
                                expected.extend(comments(child.text));
                            }
                        }
                        expected.extend(comments(children.trailing));
                    }
                }
                _ if replaces_description => {}
                _ => expected.extend(comments(entry.text)),
            }
        } else if !owned(key) {
            expected.extend(comments(entry.leading));
            expected.extend(comments(entry.text));
        }
    }
    expected.extend(comments(entries.trailing));

    let mut found: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for comment in comments(merged) {
        *found.entry(comment).or_default() += 1;
    }
    expected
        .into_iter()
        .all(|comment| match found.get_mut(comment) {
            Some(count) if *count > 0 => {
                *count -= 1;
                true
            }
            _ => false,
        })
}

/// The merged block must parse, and hold exactly the kept values.
fn verify(
    merged: &str,
    original: &Mapping,
    slots: &[Slot],
    owned: &dyn Fn(&str) -> bool,
    keep_description: bool,
) -> bool {
    let Ok(result) = frontmatter::mapping(merged) else {
        return false;
    };
    for (key, value) in original {
        let Some(name) = key.as_str() else {
            return false;
        };
        if name == "generated" && slotted(name, slots) {
            let kept = |map: Option<&Value>| -> Mapping {
                map.and_then(Value::as_mapping)
                    .map(|m| {
                        m.iter()
                            .filter(|(k, _)| !matches!(k.as_str(), Some("by" | "at")))
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            if kept(Some(value)) != kept(result.get("generated")) {
                return false;
            }
            continue;
        }
        if owned(name) && !slotted(name, slots) {
            continue;
        }
        if name == "description" && slotted(name, slots) && !keep_description {
            continue;
        }
        if result.get(key) != Some(value) {
            return false;
        }
    }
    true
}

/// The fallback for a block without comments: render every kept value.
fn merge_values(
    original: &Mapping,
    slots: &[Slot],
    owned: &dyn Fn(&str) -> bool,
    keep_description: bool,
) -> String {
    let description = original
        .get("description")
        .filter(|_| keep_description)
        .cloned();
    let generated: Mapping = original
        .get("generated")
        .and_then(Value::as_mapping)
        .map(|m| {
            m.iter()
                .filter(|(k, _)| !matches!(k.as_str(), Some("by" | "at")))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    // A key that isn't a string (`2024: ...`) can't be okf-rs's: kept.
    let kept: Mapping = original
        .iter()
        .filter(|(key, _)| {
            key.as_str()
                .is_none_or(|name| !slotted(name, slots) && !owned(name))
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    render_slots(slots, description.as_ref(), Some(&generated), &kept)
}

fn render_slots(
    slots: &[Slot],
    description: Option<&Value>,
    generated: Option<&Mapping>,
    kept: &Mapping,
) -> String {
    let mut out = String::new();
    for slot in slots {
        match slot {
            Slot::Owned(text) => out.push_str(text),
            Slot::Description(new) => {
                if let Some(value) = description {
                    out.push_str(&render_entry("description", value));
                } else if let Some(new) = new {
                    out.push_str(&render_entry("description", &Value::String(new.clone())));
                }
            }
            Slot::Generated { by, at } => {
                let children = generated
                    .filter(|m| !m.is_empty())
                    .map(|m| indent(&render_mapping(m), 2))
                    .unwrap_or_default();
                out.push_str(&render_generated(by, at, 2, "", &children));
            }
        }
    }
    if !kept.is_empty() {
        out.push_str(&render_mapping(kept));
    }
    out
}

/// `generated`, with `at` quoted as the spec's examples write timestamps.
/// `at` is always okf-rs's own RFC 3339 text, so it needs no escaping.
/// `key_comment` is the existing key line's comment, kept as written.
fn render_generated(
    by: &str,
    at: &str,
    indent_by: usize,
    key_comment: &str,
    children: &str,
) -> String {
    let pad = " ".repeat(indent_by);
    let mut out = format!("generated:{key_comment}\n");
    out.push_str(&pad);
    out.push_str(&render_entry("by", &Value::String(by.to_string())));
    out.push_str(&format!("{pad}at: \"{at}\"\n"));
    out.push_str(children);
    out
}

/// `key: value\n` (and continuation lines), as serde_yaml writes it.
pub(crate) fn render_entry(key: &str, value: &Value) -> String {
    let mut map = Mapping::new();
    map.insert(Value::String(key.to_string()), value.clone());
    render_mapping(&map)
}

fn render_mapping(map: &Mapping) -> String {
    let text = serde_yaml::to_string(map).unwrap_or_default();
    text.strip_prefix("---\n").unwrap_or(&text).to_string()
}

fn indent(text: &str, by: usize) -> String {
    let pad = " ".repeat(by);
    text.lines()
        .map(|line| {
            if line.is_empty() {
                "\n".to_string()
            } else {
                format!("{pad}{line}\n")
            }
        })
        .collect()
}

fn with_newline(text: &str) -> String {
    if text.ends_with('\n') {
        text.to_string()
    } else {
        format!("{text}\n")
    }
}

/// Whether a block has a comment. Conservative (see [`comment_start`]),
/// which only makes okf-rs stop instead of losing one.
fn has_comments(yaml: &str) -> bool {
    comments(yaml).next().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn concept_owned(key: &str) -> bool {
        matches!(key, "type" | "title" | "tags") || key.starts_with("x-okf-rs-")
    }

    fn slots(description: Option<&str>) -> Vec<Slot> {
        vec![
            Slot::Owned("type: Rust Function\ntitle: run\n".to_string()),
            Slot::Description(description.map(str::to_string)),
            Slot::Generated {
                by: "okf-rs/0.9.0".to_string(),
                at: "2026-01-01T00:00:00Z".to_string(),
            },
            Slot::Owned("x-okf-rs-source: src/main.rs#L1-L2\n".to_string()),
        ]
    }

    #[test]
    fn a_new_file_gets_the_slots_only() {
        let merged = merge(None, &slots(Some("Runs it.")), &concept_owned).unwrap();
        assert_eq!(
            merged,
            "type: Rust Function\ntitle: run\ndescription: Runs it.\ngenerated:\n  by: okf-rs/0.9.0\n  at: \"2026-01-01T00:00:00Z\"\nx-okf-rs-source: src/main.rs#L1-L2\n"
        );
    }

    #[test]
    fn keeps_other_entries_and_their_comments_byte_for_byte() {
        let existing = "type: Old\ntitle: old\n# Why it matters.\ndescription:   \"Hand written\"\ngenerated:\n  by: okf-rs/0.9.0\n  at: 2025-01-01T00:00:00Z\n  # The run.\n  x-acme-run: 7\nx-okf-rs-source: src/old.rs#L9\n\n# Reviewed by the team.\nverified:\n  - { by: \"human:ana\", at: 2026-02-01 }\nx-custom-review:   yes   # inline\n# trailing note\n";
        let merged = merge(Some(existing), &slots(None), &concept_owned).unwrap();
        assert_eq!(
            merged,
            "type: Rust Function\ntitle: run\n# Why it matters.\ndescription:   \"Hand written\"\ngenerated:\n  by: okf-rs/0.9.0\n  at: \"2026-01-01T00:00:00Z\"\n  # The run.\n  x-acme-run: 7\nx-okf-rs-source: src/main.rs#L1-L2\n\n# Reviewed by the team.\nverified:\n  - { by: \"human:ana\", at: 2026-02-01 }\nx-custom-review:   yes   # inline\n# trailing note\n"
        );
        // Merging the result again changes nothing.
        assert_eq!(
            merge(Some(&merged), &slots(None), &concept_owned).unwrap(),
            merged
        );
    }

    #[test]
    fn a_description_okf_rs_writes_replaces_the_existing_one() {
        let existing = "type: Old\n# From the shortdesc.\ndescription: Old text.\nstatus: draft\n";
        let merged = merge(Some(existing), &slots(Some("New text.")), &concept_owned).unwrap();
        assert!(
            merged.contains(
                "title: run\n# From the shortdesc.\ndescription: New text.\ngenerated:\n"
            ),
            "{merged}"
        );
        assert!(!merged.contains("Old text."));
    }

    #[test]
    fn drops_the_keys_okf_rs_owns() {
        let existing =
            "type: Old\nx-okf-rs-visibility: private\nresource: src/a.rs#L1\nstatus: draft\n";
        let legacy = |key: &str| concept_owned(key) || key == "resource";
        let merged = merge(Some(existing), &slots(None), &legacy).unwrap();
        assert!(
            merged.ends_with("x-okf-rs-source: src/main.rs#L1-L2\nstatus: draft\n"),
            "{merged}"
        );
        assert!(!merged.contains("resource:"));
        assert!(!merged.contains("visibility"));
    }

    #[test]
    fn a_flow_generated_without_comments_is_merged_by_value() {
        let existing = "generated: { by: okf-rs/0.8.0, x-run: 3 }\nstatus: draft\n";
        let merged = merge(Some(existing), &slots(None), &concept_owned).unwrap();
        assert!(
            merged.contains(
                "generated:\n  by: okf-rs/0.9.0\n  at: \"2026-01-01T00:00:00Z\"\n  x-run: 3\n"
            ),
            "{merged}"
        );
        assert!(merged.ends_with("status: draft\n"));
    }

    #[test]
    fn unsplittable_yaml_with_comments_stops() {
        // An alias across entries can't be cut into entries.
        let existing = "x-base: &base { a: 1 }\n# keep me\nx-copy: *base\n";
        assert_eq!(
            merge(Some(existing), &slots(None), &concept_owned),
            Err(MergeError::Unmergeable)
        );
        let without_comments = "x-base: &base { a: 1 }\nx-copy: *base\n";
        let merged = merge(Some(without_comments), &slots(None), &concept_owned).unwrap();
        let parsed = frontmatter::mapping(&merged).unwrap();
        assert_eq!(parsed.get("x-copy"), parsed.get("x-base"));
    }

    #[test]
    fn keeps_keys_that_are_not_strings() {
        let existing = "type: Old\n2024: annual review\ntrue: x\n";
        let merged = merge(Some(existing), &slots(None), &concept_owned).unwrap();
        let parsed = frontmatter::mapping(&merged).unwrap();
        assert_eq!(
            parsed.get(Value::Number(2024.into())),
            Some(&Value::String("annual review".to_string())),
            "{merged}"
        );
        assert_eq!(
            parsed.get(Value::Bool(true)),
            Some(&Value::String("x".to_string()))
        );
    }

    #[test]
    fn keeps_the_comments_on_generated() {
        let existing = "type: Old\n# Pipeline run metadata.\ngenerated:   # keep\n  by: okf-rs/0.9.0\n  at: 2025-01-01T00:00:00Z\nstatus: draft\n";
        let merged = merge(Some(existing), &slots(None), &concept_owned).unwrap();
        assert!(
            merged.contains(
                "title: run\n# Pipeline run metadata.\ngenerated:   # keep\n  by: okf-rs/0.9.0\n"
            ),
            "{merged}"
        );
        assert_eq!(
            merge(Some(&merged), &slots(None), &concept_owned).unwrap(),
            merged
        );
    }

    #[test]
    fn a_comment_after_a_tab_counts() {
        let existing = "x-base: &b 1\nx-copy: *b\t# copied on purpose\n";
        assert_eq!(
            merge(Some(existing), &slots(None), &concept_owned),
            Err(MergeError::Unmergeable)
        );
    }

    #[test]
    fn a_merge_that_would_lose_a_comment_is_refused() {
        let existing = "type: Old\n# Reviewed.\nverified: []\nx-a: 1 # one\n";
        let entries = frontmatter::entries(existing).unwrap();
        let slots = slots(None);
        let full = merge_entries(&entries, &slots, &concept_owned).unwrap();
        assert!(keeps_comments(
            &full,
            &entries,
            &slots,
            &concept_owned,
            true
        ));
        let lossy = full.replace(" # one", "");
        assert!(!keeps_comments(
            &lossy,
            &entries,
            &slots,
            &concept_owned,
            true
        ));
        // The comments of a key okf-rs owns go with it.
        let owned_comment = "# Old type.\ntype: Old\n";
        let entries = frontmatter::entries(owned_comment).unwrap();
        let merged = merge_entries(&entries, &slots, &concept_owned).unwrap();
        assert!(keeps_comments(
            &merged,
            &entries,
            &slots,
            &concept_owned,
            true
        ));
    }

    #[test]
    fn invalid_yaml_is_reported() {
        assert!(matches!(
            merge(Some("a: [\n"), &slots(None), &concept_owned),
            Err(MergeError::InvalidYaml(_))
        ));
        assert!(matches!(
            merge(Some("a: 1\na: 2\n"), &slots(None), &concept_owned),
            Err(MergeError::InvalidYaml(_))
        ));
    }
}
