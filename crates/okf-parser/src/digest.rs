//! SHA-256 digests for the values okf-rs stores in a bundle: the body hash
//! (`x-okf-rs-body-hash`) and the content fingerprint
//! (`x-okf-rs-fingerprint`). They are compared across okf-rs versions, so
//! they use a fixed algorithm, never `std`'s `DefaultHasher`
//! (`docs/migration-okf-03.md`, D5 and D12 rule 8).

use sha2::{Digest, Sha256};

/// `sha256:<lowercase hex>` of `parts`, each followed by a NUL byte so that
/// moving text from one part to the next changes the digest.
pub fn sha256(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0u8]);
    }
    let digest = hasher.finalize();
    let mut text = String::with_capacity(7 + 64);
    text.push_str("sha256:");
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// The text of `source` with every run of whitespace collapsed to one
/// space, so a change in indentation or line breaks only is not a change
/// in content (D5).
pub fn collapse_whitespace<'a>(lines: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for word in lines.into_iter().flat_map(str::split_whitespace) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// The body hash of D12 rule 8: the digest of everything after the closing
/// `---` line, with line endings converted to LF first, so a checkout that
/// converts line endings is not an edit.
pub fn body_hash(body: &str) -> String {
    sha256(&[&body.replace("\r\n", "\n")])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digests_are_fixed_and_separate_their_parts() {
        assert_eq!(
            sha256(&[""]),
            "sha256:6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d"
        );
        assert_ne!(sha256(&["ab", "c"]), sha256(&["a", "bc"]));
    }

    #[test]
    fn collapses_whitespace() {
        assert_eq!(
            collapse_whitespace(["  fn a() {", "\t  x  +  1", "}  "]),
            "fn a() { x + 1 }"
        );
    }

    #[test]
    fn the_body_hash_ignores_line_endings() {
        assert_eq!(body_hash("\n# A\n\ntext"), body_hash("\r\n# A\r\n\r\ntext"));
        assert_ne!(body_hash("\n# A\n"), body_hash("\n# B\n"));
    }
}
