//! Link targets and path fields (OKF v0.3 §6).
//!
//! 1. A value with a URI scheme (`https:`, `mailto:`) is an absolute URL.
//!    So is a network-path reference that starts with `//`.
//! 2. A value that starts with `/` resolves from the bundle root.
//! 3. Any other value resolves from the directory of the file that holds it.
//!
//! A value that resolves outside the bundle root is external and must never
//! be read from the file system. There is no fallback to the bundle root
//! for a relative value (okf-rs reads OKF 0.3 only, see
//! `docs/decisions.md`, D11).
//!
//! Values are URI references: the `#fragment` and `?query` are dropped, and
//! percent-encoded bytes are decoded (`my%20file.md` is `my file.md`). An
//! encoded `/` (`%2F`) separates segments like a plain one, and an encoded
//! dot segment (`%2E%2E`) counts as `..`, so no spelling of a value can
//! reach outside the root. Matching is case-sensitive on every file system:
//! [`resolve`] looks paths up in the set of files the bundle walker found,
//! not on disk.

use std::collections::BTreeSet;

/// The files of a bundle, as bundle-relative paths with `/` separators,
/// and the directories that hold them. Built from the bundle walker's
/// output (see [`crate::bundle::walk`]).
#[derive(Debug, Clone, Default)]
pub struct PathSet {
    files: BTreeSet<String>,
    directories: BTreeSet<String>,
}

impl PathSet {
    /// A set holding `files` and every directory above them, the bundle
    /// root (`""`) included.
    pub fn new<I, S>(files: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut set = PathSet::default();
        set.directories.insert(String::new());
        for file in files {
            let file = file.into();
            let mut end = file.len();
            while let Some(slash) = file[..end].rfind('/') {
                if !set.directories.insert(file[..slash].to_string()) {
                    break;
                }
                end = slash;
            }
            set.files.insert(file);
        }
        set
    }

    /// Whether `path` is a file of the bundle.
    pub fn is_file(&self, path: &str) -> bool {
        self.files.contains(path)
    }

    /// Whether `path` is a directory of the bundle that holds files.
    pub fn is_directory(&self, path: &str) -> bool {
        self.directories.contains(path)
    }

    /// The files, in sorted order.
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.files.iter().map(String::as_str)
    }
}

/// Where a value points, before looking it up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    /// A URL: the value has a URI scheme, or starts with `//`.
    Url,
    /// A path that leaves the bundle root. External, and never read.
    OutsideRoot,
    /// A path inside the bundle, relative to its root, with `/` separators
    /// and no `.` or `..` segments. `""` is the root itself.
    Path {
        path: String,
        /// The value ended with `/`, so it names a directory.
        directory: bool,
    },
}

/// The result of resolving a value against the files of a bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// A URL. See [`Reference::Url`].
    Url,
    /// A path that leaves the bundle root. External, and never read.
    OutsideRoot,
    /// A file of the bundle: a concept, another Markdown file, or an asset.
    File(String),
    /// A directory of the bundle.
    Directory(String),
    /// An in-bundle path with nothing at it.
    Missing(String),
}

/// Where `value`, written in the file at bundle-relative path `from_file`,
/// points (§6). `None` for an empty value, which §11.2 treats as absent.
/// A value that is only a `#fragment` or `?query` points to `from_file`.
pub fn reference(value: &str, from_file: &str) -> Option<Reference> {
    if value.is_empty() {
        return None;
    }
    if value.starts_with("//") || has_scheme(value) {
        return Some(Reference::Url);
    }
    let end = value.find(['#', '?']).unwrap_or(value.len());
    let raw = &value[..end];
    if raw.is_empty() {
        return Some(Reference::Path {
            path: from_file.to_string(),
            directory: false,
        });
    }
    let decoded = percent_decode(raw);
    let (mut segments, relative): (Vec<&str>, &str) = match decoded.strip_prefix('/') {
        Some(rest) => (Vec::new(), rest),
        None => {
            let mut base: Vec<&str> = from_file.split('/').collect();
            base.pop();
            (
                base.into_iter().filter(|s| !s.is_empty()).collect(),
                &decoded,
            )
        }
    };
    for segment in relative.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    return Some(Reference::OutsideRoot);
                }
            }
            name => segments.push(name),
        }
    }
    let directory = decoded.ends_with('/') || decoded.ends_with("/.") || decoded.ends_with("/..");
    Some(Reference::Path {
        path: segments.join("/"),
        directory,
    })
}

/// Resolves `value`, written in the file at bundle-relative path
/// `from_file`, against the bundle's files (§6). `None` for an empty value.
///
/// Only a [`Resolved::File`] or [`Resolved::Directory`] result names
/// something the bundle walker found under the root, so a caller that reads
/// the target must read only those.
pub fn resolve(value: &str, from_file: &str, paths: &PathSet) -> Option<Resolved> {
    Some(match reference(value, from_file)? {
        Reference::Url => Resolved::Url,
        Reference::OutsideRoot => Resolved::OutsideRoot,
        Reference::Path { path, directory } => {
            if !directory && paths.is_file(&path) {
                Resolved::File(path)
            } else if paths.is_directory(&path) {
                Resolved::Directory(path)
            } else {
                Resolved::Missing(path)
            }
        }
    })
}

/// Percent-encodes the bundle-relative `path` for a link target, so that
/// [`reference`] reads it back as the same path, and a Markdown reader
/// sees one link destination (§6.1). `/` stays a separator. Spaces,
/// control characters, `%`, `#`, `?`, backticks, brackets, parentheses,
/// quotes, `<`, `>`, `\`, `^`, `{`, `|` and `}` are encoded, and so is a
/// `:` before the first `/`, which would read as a URI scheme. Every other
/// character, non-ASCII ones included, is kept as written.
pub fn encode(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    let mut first_segment = true;
    for c in path.chars() {
        let escape = c.is_ascii_control()
            || matches!(
                c,
                ' ' | '"'
                    | '#'
                    | '%'
                    | '<'
                    | '>'
                    | '?'
                    | '['
                    | '\\'
                    | ']'
                    | '^'
                    | '`'
                    | '{'
                    | '|'
                    | '}'
                    | '('
                    | ')'
            )
            || (c == ':' && first_segment);
        if escape {
            encoded.push_str(&format!("%{:02X}", c as u32));
        } else {
            encoded.push(c);
        }
        if c == '/' {
            first_segment = false;
        }
    }
    encoded
}

/// RFC 3986 `scheme ":"`: a letter, then letters, digits, `+`, `-` or `.`,
/// then a colon, all before any `/`, `?` or `#`.
fn has_scheme(value: &str) -> bool {
    let Some(colon) = value.find(':') else {
        return false;
    };
    let scheme = &value[..colon];
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Decodes `%XX` sequences. A `%` that isn't followed by two hex digits is
/// kept as written. If the decoded bytes aren't UTF-8, the value is kept
/// as written.
fn percent_decode(value: &str) -> String {
    if !value.contains('%') {
        return value.to_string();
    }
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let (Some(high), Some(low)) = (
                bytes.get(i + 1).and_then(|b| hex_digit(*b)),
                bytes.get(i + 2).and_then(|b| hex_digit(*b)),
            ) {
                decoded.push(high << 4 | low);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(decoded).unwrap_or_else(|_| value.to_string())
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FROM: &str = "a/b/c.md";

    fn bundle() -> PathSet {
        PathSet::new([
            "index.md",
            "x.md",
            "refs/x.md",
            "a/x.md",
            "a/b/c.md",
            "a/b/x.md",
            "a/b/my file.md",
            "a/b/img.png",
            "a/b/sub/d.md",
        ])
    }

    fn resolved(value: &str) -> Resolved {
        resolve(value, FROM, &bundle()).unwrap()
    }

    fn file(path: &str) -> Resolved {
        Resolved::File(path.to_string())
    }

    fn missing(path: &str) -> Resolved {
        Resolved::Missing(path.to_string())
    }

    // The resolver matrix of docs/migration-okf-03.md §6.1. The symbolic
    // link case is in `bundle::tests`, where the walker runs on real files.

    #[test]
    fn a_leading_slash_resolves_from_the_bundle_root() {
        assert_eq!(resolved("/refs/x.md"), file("refs/x.md"));
    }

    #[test]
    fn other_values_resolve_from_the_containing_directory() {
        assert_eq!(resolved("x.md"), file("a/b/x.md"));
        assert_eq!(resolved("./x.md"), file("a/b/x.md"));
        assert_eq!(resolved("../x.md"), file("a/x.md"));
        assert_eq!(resolved("sub/d.md"), file("a/b/sub/d.md"));
    }

    #[test]
    fn a_relative_value_never_falls_back_to_the_root() {
        let paths = PathSet::new(["x.md", "a/b/c.md"]);
        assert_eq!(resolve("x.md", FROM, &paths), Some(missing("a/b/x.md")));
    }

    #[test]
    fn urls_are_external() {
        assert_eq!(resolved("https://example.com/x"), Resolved::Url);
        assert_eq!(resolved("mailto:someone@example.com"), Resolved::Url);
        assert_eq!(resolved("//example.com/x"), Resolved::Url);
        assert_eq!(resolved("urn:isbn:0451450523"), Resolved::Url);
    }

    #[test]
    fn values_that_leave_the_root_are_external() {
        assert_eq!(resolved("../../../../etc/passwd"), Resolved::OutsideRoot);
        assert_eq!(resolved("../../../x.md"), Resolved::OutsideRoot);
        assert_eq!(resolved("/../x.md"), Resolved::OutsideRoot);
        assert_eq!(resolved("%2E%2E/%2E%2E/%2E%2E/x.md"), Resolved::OutsideRoot);
        assert_eq!(resolved("..%2F..%2F..%2Fx.md"), Resolved::OutsideRoot);
        // Going up and back down inside the root is fine.
        assert_eq!(resolved("../../a/b/x.md"), file("a/b/x.md"));
    }

    #[test]
    fn values_are_percent_decoded() {
        assert_eq!(resolved("my%20file.md"), file("a/b/my file.md"));
        // A `%` without two hex digits is kept.
        assert_eq!(resolved("100%.md"), missing("a/b/100%.md"));
        assert_eq!(resolved("%zz.md"), missing("a/b/%zz.md"));
    }

    #[test]
    fn encoded_paths_read_back_as_themselves() {
        let names = [
            "functions/src/r#match.md",
            "functions/src/my helper.md",
            "functions/Spec/`returns true when empty`.md",
            "functions/a/operator().md",
            "functions/a/100%?[x]<y>{z}|\\^\".md",
            "functions/a/ünïcode:name.md",
            "a:b/c.md",
        ];
        for name in names {
            let encoded = encode(name);
            assert_eq!(
                reference(&encoded, "index.md"),
                Some(Reference::Path {
                    path: name.to_string(),
                    directory: false,
                }),
                "{encoded}"
            );
            // One Markdown link destination, with nothing a reader would
            // cut it at.
            let link = format!("[x]({encoded})");
            assert_eq!(crate::markdown::links(&link)[0].target, encoded);
        }
        assert_eq!(encode("functions/src/lib.md"), "functions/src/lib.md");
        assert_eq!(encode("a:b/c:d.md"), "a%3Ab/c:d.md");
        assert_eq!(encode("my helper#1.md"), "my%20helper%231.md");
    }

    #[test]
    fn matching_is_case_sensitive() {
        assert_eq!(resolved("X.md"), missing("a/b/X.md"));
    }

    #[test]
    fn fragments_and_queries_are_dropped() {
        assert_eq!(resolved("x.md#section"), file("a/b/x.md"));
        assert_eq!(resolved("x.md?plain=1"), file("a/b/x.md"));
        assert_eq!(resolved("#section"), file("a/b/c.md"));
        // An encoded `#` is part of the name.
        assert_eq!(resolved("x%23y.md"), missing("a/b/x#y.md"));
    }

    #[test]
    fn assets_and_directories_resolve() {
        assert_eq!(resolved("img.png"), file("a/b/img.png"));
        assert_eq!(resolved("sub/"), Resolved::Directory("a/b/sub".to_string()));
        assert_eq!(resolved("sub"), Resolved::Directory("a/b/sub".to_string()));
        assert_eq!(resolved("/"), Resolved::Directory(String::new()));
        // A file named with a trailing slash isn't a directory.
        assert_eq!(resolved("x.md/"), missing("a/b/x.md"));
    }

    #[test]
    fn an_empty_value_is_absent() {
        assert_eq!(resolve("", FROM, &bundle()), None);
    }

    #[test]
    fn reference_works_without_a_file_list() {
        assert_eq!(
            reference("../x.md", "a/b/c.md"),
            Some(Reference::Path {
                path: "a/x.md".to_string(),
                directory: false
            })
        );
        assert_eq!(
            reference("x.md", "c.md"),
            Some(Reference::Path {
                path: "x.md".to_string(),
                directory: false
            })
        );
    }
}
