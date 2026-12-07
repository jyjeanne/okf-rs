//! Frontmatter syntax (OKF v0.3 §4).
//!
//! [`split`] finds the frontmatter block: the file starts with a line that is
//! exactly `---`, and the block ends at the next line that is exactly `---`.
//! Lines may end in `\n` or `\r\n`, a closing `---` may be the last line of
//! the file without a line break, and a leading UTF-8 byte order mark is
//! ignored.
//!
//! [`mapping`] parses the block as a YAML mapping. An empty block, or one
//! with only comments, is an empty mapping.
//!
//! [`entries`] splits a block into its top-level entries as slices of the
//! original text, so a producer can rewrite the entries it owns and copy
//! every other entry, comments included, byte for byte (§4: "A producer that
//! modifies an existing file SHOULD NOT re-serialize values that it did not
//! change"). [`Entry::children`] does the same one level down.

use serde_yaml::{Mapping, Value};
use std::fmt;

/// Where the frontmatter block is in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frontmatter<'a> {
    /// The file doesn't start with a line that is exactly `---`.
    Missing,
    /// The file starts with `---`, but no later line is exactly `---`.
    Unterminated,
    /// A complete block.
    Block {
        /// The text between the two `---` lines, with its line endings.
        yaml: &'a str,
        /// Everything after the closing `---` line.
        body: &'a str,
    },
}

/// Finds the frontmatter block of `content` (§4).
pub fn split(content: &str) -> Frontmatter<'_> {
    let text = content.strip_prefix('\u{feff}').unwrap_or(content);
    let Some(rest) = strip_delimiter_line(text) else {
        return Frontmatter::Missing;
    };
    let mut start = 0;
    while start < rest.len() {
        let (line, next) = match rest[start..].find('\n') {
            Some(i) => (&rest[start..start + i], start + i + 1),
            None => (&rest[start..], rest.len()),
        };
        if line.strip_suffix('\r').unwrap_or(line) == "---" {
            return Frontmatter::Block {
                yaml: &rest[..start],
                body: &rest[next..],
            };
        }
        start = next;
    }
    Frontmatter::Unterminated
}

/// `text` after its first line, if that line is exactly `---`.
fn strip_delimiter_line(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("---")?;
    if rest.is_empty() {
        return Some(rest);
    }
    rest.strip_prefix('\n')
        .or_else(|| rest.strip_prefix("\r\n"))
}

/// Why a frontmatter block isn't a YAML mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MappingError {
    /// The block isn't valid YAML, or has a duplicate key. The message is
    /// the YAML parser's.
    Yaml(String),
    /// The block is valid YAML, but its top level is a scalar or a list.
    NotAMapping,
}

impl fmt::Display for MappingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MappingError::Yaml(message) => write!(f, "frontmatter is not valid YAML: {message}"),
            MappingError::NotAMapping => f.write_str("frontmatter is not a YAML mapping"),
        }
    }
}

impl std::error::Error for MappingError {}

/// Parses a frontmatter block as a YAML mapping (§4). An empty block, or a
/// block with only comments, is an empty mapping. Duplicate keys are
/// rejected, which §4 allows.
pub fn mapping(yaml: &str) -> Result<Mapping, MappingError> {
    match serde_yaml::from_str::<Value>(yaml) {
        Ok(Value::Mapping(mapping)) => Ok(mapping),
        Ok(Value::Null) => Ok(Mapping::new()),
        Ok(_) => Err(MappingError::NotAMapping),
        Err(error) => Err(MappingError::Yaml(error.to_string())),
    }
}

/// The frontmatter of `content` as a mapping: `None` when the file has no
/// complete frontmatter block or the block isn't a mapping. For callers that
/// only need the values; a validator uses [`split`] and [`mapping`] to tell
/// the cases apart.
pub fn read(content: &str) -> Option<(Mapping, &str)> {
    match split(content) {
        Frontmatter::Block { yaml, body } => mapping(yaml).ok().map(|m| (m, body)),
        Frontmatter::Missing | Frontmatter::Unterminated => None,
    }
}

/// A run of mapping entries cut from a frontmatter block, as slices of the
/// original text. Concatenating `head`, then each entry's `leading` and
/// `text`, then `trailing`, gives back the original text exactly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entries<'a> {
    /// Text before the first entry's leading lines: empty at the top level,
    /// the parent's key line for [`Entry::children`].
    pub head: &'a str,
    pub entries: Vec<Entry<'a>>,
    /// Blank and comment lines after the last entry.
    pub trailing: &'a str,
}

/// One mapping entry: its key line and every line that continues its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<'a> {
    /// The entry's key.
    pub key: String,
    /// Blank and comment lines directly above the entry. They belong to it:
    /// a comment above a key describes that key.
    pub leading: &'a str,
    /// The key line and its continuation lines, ending with the last line's
    /// line break (if the text has one).
    pub text: &'a str,
    /// Indentation of the key, in spaces.
    indent: usize,
}

impl<'a> Entry<'a> {
    /// The entry's value split into its own entries, when the value is a
    /// block mapping written on the lines below the key, such as `generated`
    /// in `generated:\n  by: x\n  at: y\n`. `None` when the value is a
    /// scalar, a list, a flow mapping, or a mapping this splitter can't cut
    /// safely.
    pub fn children(&self) -> Option<Entries<'a>> {
        let text = self.text;
        let key_line_end = text.find('\n').map_or(text.len(), |i| i + 1);
        let head = &text[..key_line_end];
        let value = &text[key_line_end..];
        if !value_is_on_later_lines(head) {
            return None;
        }
        let indent = lines(value).find_map(|line| match line_class(line) {
            LineClass::Content(indent) => Some(indent),
            LineClass::Blank | LineClass::Comment(_) => None,
        })?;
        if indent <= self.indent {
            return None;
        }
        let mut split = split_entries(value, indent)?;
        split.head = head;
        // The parent's own text must parse to the same mapping the children
        // add up to, or the split isn't safe to rewrite by.
        let whole = mapping(text).ok()?;
        let (_, parent_value) = whole.iter().next()?;
        let parent_value = parent_value.as_mapping()?;
        check_entries(&split.entries, parent_value).then_some(split)
    }
}

/// Splits a frontmatter block into its top-level entries. `None` when the
/// block isn't a mapping, or uses YAML this splitter doesn't cut safely: a
/// document marker, a flow mapping at the top level, a complex (`?`) key, an
/// anchor or alias shared between entries, or a non-string key. Callers
/// that get `None` must not rewrite the block entry by entry.
pub fn entries(yaml: &str) -> Option<Entries<'_>> {
    let split = split_entries(yaml, 0)?;
    let whole = mapping(yaml).ok()?;
    check_entries(&split.entries, &whole).then_some(split)
}

/// Each entry, parsed on its own, must hold exactly the key and value the
/// whole mapping holds at the same position, and no key may be missing.
fn check_entries(entries: &[Entry<'_>], whole: &Mapping) -> bool {
    if entries.len() != whole.len() {
        return false;
    }
    entries
        .iter()
        .zip(whole.iter())
        .all(|(entry, (key, value))| {
            let Ok(alone) = mapping(entry.text) else {
                return false;
            };
            let mut alone = alone.into_iter();
            match (alone.next(), alone.next()) {
                (Some((alone_key, alone_value)), None) => {
                    alone_key == *key
                        && key.as_str() == Some(entry.key.as_str())
                        && alone_value == *value
                }
                _ => false,
            }
        })
}

/// Whether a key line leaves its value to the lines below: `key:`, possibly
/// followed by spaces and a comment.
fn value_is_on_later_lines(key_line: &str) -> bool {
    let line = key_line.trim_end_matches(['\n', '\r']);
    let Some((_, after)) = split_key(line.trim_start()) else {
        return false;
    };
    let after = after.trim_start();
    after.is_empty() || after.starts_with('#')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineClass {
    /// Only spaces, or nothing.
    Blank,
    /// A comment at this indentation.
    Comment(usize),
    /// Anything else, at this indentation.
    Content(usize),
}

fn line_class(line: &str) -> LineClass {
    let content = line.trim_end_matches(['\n', '\r']);
    let indent = content.len() - content.trim_start_matches(' ').len();
    let rest = &content[indent..];
    if rest.trim().is_empty() {
        LineClass::Blank
    } else if rest.starts_with('#') {
        LineClass::Comment(indent)
    } else {
        LineClass::Content(indent)
    }
}

/// The lines of `text`, each with its line break.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split_inclusive('\n')
}

/// Cuts `text` into the entries of a block mapping whose keys sit at
/// `indent` spaces. Blank lines and comments at or left of `indent` are
/// held until the next content line: they continue the current entry when
/// that line does, and lead the next entry when it starts one.
fn split_entries(text: &str, indent: usize) -> Option<Entries<'_>> {
    let mut entries: Vec<Entry<'_>> = Vec::new();
    // Start of the held blank and comment lines, if any.
    let mut pending: Option<usize> = None;
    let mut offset = 0;
    for line in lines(text) {
        let start = offset;
        offset += line.len();
        match line_class(line) {
            LineClass::Blank => {
                pending.get_or_insert(start);
            }
            LineClass::Comment(at) if at <= indent => {
                pending.get_or_insert(start);
            }
            LineClass::Comment(_) => {
                // Indented further than the keys: part of the current value.
                let current = entries.last_mut()?;
                pending = None;
                current.text = extend(text, current.text, offset);
            }
            LineClass::Content(at) => {
                let content = line[at..].trim_end_matches(['\n', '\r']);
                let continues = at > indent || (at == indent && is_sequence_item(content));
                if continues {
                    let current = entries.last_mut()?;
                    pending = None;
                    current.text = extend(text, current.text, offset);
                    continue;
                }
                if at < indent {
                    return None;
                }
                let key = parse_key(content)?;
                let leading_start = pending.take().unwrap_or(start);
                entries.push(Entry {
                    key,
                    leading: &text[leading_start..start],
                    text: &text[start..offset],
                    indent,
                });
            }
        }
    }
    let trailing_start = pending.unwrap_or(offset);
    if entries.is_empty() && !text[..trailing_start].trim().is_empty() {
        return None;
    }
    Some(Entries {
        head: "",
        entries,
        trailing: &text[trailing_start..],
    })
}

/// `current`, a slice of `text`, grown to end at byte `end` of `text`.
fn extend<'a>(text: &'a str, current: &'a str, end: usize) -> &'a str {
    let start = current.as_ptr() as usize - text.as_ptr() as usize;
    &text[start..end]
}

/// A block sequence item at the key's own indentation, as in
/// `tags:\n- a\n- b\n`. It continues the key above it.
fn is_sequence_item(content: &str) -> bool {
    content == "-" || content.starts_with("- ")
}

/// The key of a content line that starts an entry, if the line is a plain
/// `key: value` line this splitter handles.
fn parse_key(content: &str) -> Option<String> {
    // Document markers, complex keys, flow collections at the key position,
    // anchors, aliases, tags, directives and sequence items don't start a
    // plain mapping entry.
    if content.starts_with("---")
        || content.starts_with("...")
        || content.starts_with(['?', '{', '[', '&', '*', '!', '%', '@', '`', '|', '>', '-'])
    {
        return None;
    }
    let (key, _) = split_key(content)?;
    match serde_yaml::from_str::<Value>(key).ok()? {
        Value::String(key) => Some(key),
        _ => None,
    }
}

/// Splits `key: rest` at the colon that ends the key. Quoted keys may
/// contain colons.
fn split_key(content: &str) -> Option<(&str, &str)> {
    let bytes = content.as_bytes();
    let end_of_key = match bytes.first()? {
        quote @ (b'"' | b'\'') => {
            let mut i = 1;
            loop {
                let byte = *bytes.get(i)?;
                if byte == b'\\' && *quote == b'"' {
                    i += 2;
                    continue;
                }
                if byte == *quote {
                    if *quote == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    break i + 1;
                }
                i += 1;
            }
        }
        _ => {
            let mut i = 0;
            loop {
                let byte = *bytes.get(i)?;
                if byte == b':' && matches!(bytes.get(i + 1), None | Some(b' ' | b'\t')) {
                    break i;
                }
                if byte == b'#' && i > 0 && bytes[i - 1] == b' ' {
                    return None;
                }
                i += 1;
            }
        }
    };
    let rest = &content[end_of_key..];
    let rest = rest.trim_start_matches([' ', '\t']).strip_prefix(':')?;
    if !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    Some((&content[..end_of_key], rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(content: &str) -> (&str, &str) {
        match split(content) {
            Frontmatter::Block { yaml, body } => (yaml, body),
            other => panic!("expected a block, got {other:?}"),
        }
    }

    fn joined(entries: &Entries<'_>) -> String {
        let mut text = entries.head.to_string();
        for entry in &entries.entries {
            text.push_str(entry.leading);
            text.push_str(entry.text);
        }
        text.push_str(entries.trailing);
        text
    }

    fn keys(entries: &Entries<'_>) -> Vec<String> {
        entries.entries.iter().map(|e| e.key.clone()).collect()
    }

    #[test]
    fn splits_a_block_with_lf_line_endings() {
        let (yaml, body) = block("---\ntype: Note\n---\n\nbody\n");
        assert_eq!(yaml, "type: Note\n");
        assert_eq!(body, "\nbody\n");
    }

    #[test]
    fn splits_a_block_with_crlf_line_endings() {
        let (yaml, body) = block("---\r\ntype: Note\r\n---\r\nbody\r\n");
        assert_eq!(yaml, "type: Note\r\n");
        assert_eq!(body, "body\r\n");
        assert_eq!(mapping(yaml).unwrap()["type"], "Note");
    }

    #[test]
    fn accepts_a_closing_line_at_the_end_of_the_file() {
        let (yaml, body) = block("---\ntype: Note\n---");
        assert_eq!(yaml, "type: Note\n");
        assert_eq!(body, "");
    }

    #[test]
    fn ignores_a_byte_order_mark() {
        let (yaml, _) = block("\u{feff}---\ntype: Note\n---\n");
        assert_eq!(yaml, "type: Note\n");
    }

    #[test]
    fn delimiters_must_be_exact_lines() {
        assert_eq!(split("--- \ntype: Note\n---\n"), Frontmatter::Missing);
        assert_eq!(split("----\ntype: Note\n---\n"), Frontmatter::Missing);
        assert_eq!(split("# Title\n---\n"), Frontmatter::Missing);
        assert_eq!(split(""), Frontmatter::Missing);
        // `--- ` and `----` don't close the block; the real `---` does.
        let (yaml, body) = block("---\na: |\n  --- \n  ----\n---\nbody");
        assert_eq!(yaml, "a: |\n  --- \n  ----\n");
        assert_eq!(body, "body");
    }

    #[test]
    fn reports_an_unterminated_block() {
        assert_eq!(split("---\ntype: Note\n"), Frontmatter::Unterminated);
        assert_eq!(split("---"), Frontmatter::Unterminated);
        assert_eq!(split("---\n"), Frontmatter::Unterminated);
    }

    #[test]
    fn an_empty_block_is_an_empty_mapping() {
        let (yaml, _) = block("---\n---\nbody");
        assert_eq!(yaml, "");
        assert!(mapping(yaml).unwrap().is_empty());
        assert!(mapping("# only a comment\n").unwrap().is_empty());
    }

    #[test]
    fn rejects_blocks_that_are_not_mappings() {
        assert_eq!(mapping("- a\n- b\n"), Err(MappingError::NotAMapping));
        assert_eq!(mapping("just text\n"), Err(MappingError::NotAMapping));
        assert!(matches!(mapping("a: [\n"), Err(MappingError::Yaml(_))));
        assert!(matches!(
            mapping("a: 1\na: 2\n"),
            Err(MappingError::Yaml(_))
        ));
    }

    #[test]
    fn splits_top_level_entries_with_their_comments() {
        let yaml = "type: Rust Function\n# Reviewed in REV-142\nx-acme-review: REV-142\n\ngenerated:\n  by: okf-rs/0.8.0\n  # run id\n  x-acme-run: 4812\ntags:\n- a\n- b\n# trailing\n";
        let split = entries(yaml).unwrap();
        assert_eq!(keys(&split), ["type", "x-acme-review", "generated", "tags"]);
        assert_eq!(split.entries[1].leading, "# Reviewed in REV-142\n");
        assert_eq!(split.entries[1].text, "x-acme-review: REV-142\n");
        assert_eq!(split.entries[2].leading, "\n");
        assert_eq!(
            split.entries[2].text,
            "generated:\n  by: okf-rs/0.8.0\n  # run id\n  x-acme-run: 4812\n"
        );
        assert_eq!(split.entries[3].text, "tags:\n- a\n- b\n");
        assert_eq!(split.trailing, "# trailing\n");
        assert_eq!(joined(&split), yaml);
    }

    #[test]
    fn keeps_blank_lines_inside_a_block_scalar_with_its_entry() {
        let yaml = "description: |\n  one\n\n  # not a comment\n  two\n\ntitle: x\n";
        let split = entries(yaml).unwrap();
        assert_eq!(keys(&split), ["description", "title"]);
        assert_eq!(
            split.entries[0].text,
            "description: |\n  one\n\n  # not a comment\n  two\n"
        );
        assert_eq!(split.entries[1].leading, "\n");
        assert_eq!(joined(&split), yaml);
    }

    #[test]
    fn handles_crlf_and_a_missing_final_line_break() {
        let yaml = "type: Note\r\n# c\r\ntitle: x";
        let split = entries(yaml).unwrap();
        assert_eq!(keys(&split), ["type", "title"]);
        assert_eq!(split.entries[1].leading, "# c\r\n");
        assert_eq!(split.entries[1].text, "title: x");
        assert_eq!(joined(&split), yaml);
    }

    #[test]
    fn handles_quoted_keys_and_values_with_colons() {
        let yaml = "\"a: b\": 1\n'it''s': 2\nurl: https://example.com/x#y\nc: \"d: e\" # note\n";
        let split = entries(yaml).unwrap();
        assert_eq!(keys(&split), ["a: b", "it's", "url", "c"]);
        assert_eq!(joined(&split), yaml);
    }

    #[test]
    fn an_empty_or_comment_only_block_has_no_entries() {
        let split = entries("").unwrap();
        assert!(split.entries.is_empty());
        let split = entries("# just a note\n\n").unwrap();
        assert!(split.entries.is_empty());
        assert_eq!(split.trailing, "# just a note\n\n");
    }

    #[test]
    fn refuses_yaml_it_cannot_cut_safely() {
        for yaml in [
            "{a: 1, b: 2}\n",
            "? complex\n: value\n",
            "a: &anchor 1\nb: *anchor\n",
            "a: 1\n---\nb: 2\n",
            "1: numeric key\n",
            "- a\n- b\n",
            "a: 1\na: 2\n",
            "a: [\n",
            "  indented: 1\nb: 2\n",
        ] {
            assert!(entries(yaml).is_none(), "should refuse {yaml:?}");
        }
    }

    #[test]
    fn splits_children_one_level_down() {
        let yaml = "generated:\n  by: okf-rs/0.8.0\n  # Review run\n  x-acme-review-run: 4812\n\n  at: \"2026-11-01T12:00:00Z\"\n  # end of generated\ntitle: x\n";
        let split = entries(yaml).unwrap();
        let generated = &split.entries[0];
        let children = generated.children().unwrap();
        assert_eq!(children.head, "generated:\n");
        assert_eq!(keys(&children), ["by", "x-acme-review-run", "at"]);
        assert_eq!(children.entries[1].leading, "  # Review run\n");
        assert_eq!(children.entries[2].leading, "\n");
        assert_eq!(children.trailing, "  # end of generated\n");
        assert_eq!(joined(&children), generated.text);
    }

    #[test]
    fn children_keep_nested_values_and_lists_whole() {
        let yaml = "x-okf-rs-generator:\n    name: okf-rs\n    nested:\n      deep: 1\n    list:\n    - a\n    - b\n";
        let split = entries(yaml).unwrap();
        let children = split.entries[0].children().unwrap();
        assert_eq!(keys(&children), ["name", "nested", "list"]);
        assert_eq!(children.entries[1].text, "    nested:\n      deep: 1\n");
        assert_eq!(children.entries[2].text, "    list:\n    - a\n    - b\n");
        assert_eq!(joined(&children), split.entries[0].text);
    }

    #[test]
    fn a_key_line_with_a_comment_still_has_children() {
        let yaml = "generated: # set by okf-rs\n  by: okf-rs/0.8.0\n";
        let split = entries(yaml).unwrap();
        let children = split.entries[0].children().unwrap();
        assert_eq!(children.head, "generated: # set by okf-rs\n");
        assert_eq!(keys(&children), ["by"]);
    }

    #[test]
    fn values_that_are_not_block_mappings_have_no_children() {
        for yaml in [
            "generated: { by: okf-rs/0.8.0 }\n",
            "verified:\n  - by: human:a\n    at: 2026-01-01\n",
            "verified:\n- by: human:a\n",
            "title: x\n",
            "description: |\n  text\n",
            "empty:\n",
        ] {
            let split = entries(yaml).unwrap();
            assert!(
                split.entries[0].children().is_none(),
                "should have no children: {yaml:?}"
            );
        }
    }

    /// Every frontmatter block okf-rs 0.8.0 wrote, and every block with the
    /// hand edits of `tests/fixtures/upgrade-0.8/README.md`, splits into
    /// entries, and so does `generated` one level down: PR 3's merge (D4)
    /// depends on it.
    #[test]
    fn splits_every_block_of_the_okf_rs_0_8_fixtures() {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/upgrade-0.8");
        let mut blocks = 0;
        let mut generated = 0;
        for bundle in ["v08-plain", "v08-edited"] {
            for file in crate::bundle::walk(&fixtures.join(bundle)).unwrap() {
                let content = std::fs::read_to_string(&file.path).unwrap();
                let Frontmatter::Block { yaml, .. } = split(&content) else {
                    continue;
                };
                let where_ = format!("{bundle}/{}", file.relative);
                let split = entries(yaml).unwrap_or_else(|| panic!("{where_}"));
                assert_eq!(joined(&split), yaml, "{where_}");
                blocks += 1;
                if let Some(entry) = split.entries.iter().find(|e| e.key == "generated") {
                    let children = entry.children().unwrap_or_else(|| panic!("{where_}"));
                    assert_eq!(joined(&children), entry.text, "{where_}");
                    assert_eq!(children.entries[0].key, "by", "{where_}");
                    generated += 1;
                }
            }
        }
        // 12 concepts and the root index in each bundle, plus the
        // hand-written note in `v08-edited`.
        assert_eq!(blocks, 27);
        assert_eq!(generated, 24);
        let edited = std::fs::read_to_string(
            fixtures.join("v08-edited/functions/src/config/parse_config.md"),
        )
        .unwrap();
        let Frontmatter::Block { yaml, .. } = split(&edited) else {
            panic!("parse_config.md has no frontmatter");
        };
        let split = entries(yaml).unwrap();
        let review = split
            .entries
            .iter()
            .find(|e| e.key == "x-acme-review")
            .unwrap();
        assert_eq!(review.leading, "# Review ticket for the parsing rules.\n");
        let generated = split.entries.iter().find(|e| e.key == "generated").unwrap();
        let children = generated.children().unwrap();
        assert_eq!(
            children.entries[1].leading,
            "  # Set by the review bot when it last checked this concept.\n"
        );
        assert_eq!(children.entries[1].text, "  x-acme-review-run: 4812\n");
    }
}
