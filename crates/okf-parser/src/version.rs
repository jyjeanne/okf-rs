//! Versions: the OKF version a bundle declares (§8.1, §12), and the okf-rs
//! version that wrote a concept file.
//!
//! okf-rs 0.9 reads OKF 0.3 only (`docs/decisions.md`, D11). These
//! functions only read the versions; deciding what to accept is up to the
//! caller.

use crate::bundle::RootMetadata;
use anyhow::Result;
use std::fmt;
use std::path::Path;

/// The `okf_version` the bundle-root `index.md` declares, as written.
/// `None` when the bundle has no root `index.md`, the file has no
/// frontmatter, or the key is absent or empty. Fails when the root
/// `index.md` can't be read or its frontmatter isn't a YAML mapping.
///
/// §4 asks producers to quote the value. An unquoted number is read
/// through YAML first, so `0.3` gives `"0.3"` but `0.10` gives `"0.1"`.
pub fn declared(bundle_dir: &Path) -> Result<Option<String>> {
    Ok(RootMetadata::read(bundle_dir)?.okf_version)
}

/// An okf-rs release version, as recorded in a concept's `generated.by`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProducerVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl ProducerVersion {
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        ProducerVersion {
            major,
            minor,
            patch,
        }
    }
}

impl fmt::Display for ProducerVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The okf-rs version in a `generated.by` actor such as `okf-rs/0.8.0`
/// (§7). `None` when another producer or a person wrote the file, or when
/// the version isn't `MAJOR.MINOR.PATCH`. A pre-release or build suffix
/// (`0.9.0-rc.1`, `0.9.0+abc`) is ignored, so a release candidate counts
/// as the release it leads to.
pub fn producer_version(generated_by: &str) -> Option<ProducerVersion> {
    let version = generated_by.strip_prefix("okf-rs/")?;
    let core = version
        .split_once(['-', '+'])
        .map_or(version, |(core, _)| core);
    let mut parts = core.split('.');
    let mut number = || -> Option<u64> {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let parsed = ProducerVersion::new(number()?, number()?, number()?);
    parts.next().is_none().then_some(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reads_the_okf_rs_version_from_generated_by() {
        assert_eq!(
            producer_version("okf-rs/0.8.0"),
            Some(ProducerVersion::new(0, 8, 0))
        );
        assert_eq!(
            producer_version("okf-rs/0.10.2"),
            Some(ProducerVersion::new(0, 10, 2))
        );
        assert_eq!(
            producer_version("okf-rs/0.9.0-rc.1"),
            Some(ProducerVersion::new(0, 9, 0))
        );
        assert_eq!(
            producer_version("okf-rs/1.2.3+build.5"),
            Some(ProducerVersion::new(1, 2, 3))
        );
    }

    #[test]
    fn other_actors_and_odd_versions_have_no_producer_version() {
        for by in [
            "human:okf-rs",
            "reference_agent/gemini-2.5-pro",
            "okf-rs",
            "okf-rs/",
            "okf-rs/0.8",
            "okf-rs/0.8.0.1",
            "okf-rs/v0.8.0",
            "okf-rs/0.x.0",
            "okf-rs/+0.8.0",
            "OKF-RS/0.8.0",
            "x-okf-rs/0.8.0",
        ] {
            assert_eq!(producer_version(by), None, "{by}");
        }
    }

    #[test]
    fn versions_order_numerically() {
        assert!(ProducerVersion::new(0, 8, 0) < ProducerVersion::new(0, 9, 0));
        assert!(ProducerVersion::new(0, 9, 0) < ProducerVersion::new(0, 10, 0));
        assert_eq!(ProducerVersion::new(0, 8, 0).to_string(), "0.8.0");
    }

    fn bundle_with_root(content: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        if let Some(content) = content {
            fs::write(dir.path().join("index.md"), content).unwrap();
        }
        dir
    }

    #[test]
    fn reads_the_declared_version() {
        let dir = bundle_with_root(Some("---\nokf_version: \"0.3\"\n---\n# Index\n"));
        assert_eq!(declared(dir.path()).unwrap().as_deref(), Some("0.3"));
        let dir = bundle_with_root(Some("---\r\nokf_version: \"0.2\"\r\n---\r\n"));
        assert_eq!(declared(dir.path()).unwrap().as_deref(), Some("0.2"));
    }

    #[test]
    fn an_unquoted_version_is_read_through_yaml() {
        let dir = bundle_with_root(Some("---\nokf_version: 0.3\n---\n"));
        assert_eq!(declared(dir.path()).unwrap().as_deref(), Some("0.3"));
        let dir = bundle_with_root(Some("---\nokf_version: 0.10\n---\n"));
        assert_eq!(declared(dir.path()).unwrap().as_deref(), Some("0.1"));
    }

    #[test]
    fn no_declared_version() {
        let dir = bundle_with_root(None);
        assert_eq!(declared(dir.path()).unwrap(), None);
        let dir = bundle_with_root(Some("# Index\n"));
        assert_eq!(declared(dir.path()).unwrap(), None);
        let dir = bundle_with_root(Some("---\ntitle: x\n---\n"));
        assert_eq!(declared(dir.path()).unwrap(), None);
        let dir = bundle_with_root(Some("---\nokf_version: \"\"\n---\n"));
        assert_eq!(declared(dir.path()).unwrap(), None);
    }

    #[test]
    fn a_root_index_that_does_not_parse_is_an_error() {
        let dir = bundle_with_root(Some("---\nokf_version: [\n---\n"));
        let error = declared(dir.path()).unwrap_err().to_string();
        assert!(error.contains("index.md"), "{error}");
        let dir = bundle_with_root(Some("---\nokf_version: \"0.3\"\n"));
        assert!(declared(dir.path()).is_err());
    }

    #[test]
    fn the_okf_rs_0_8_fixtures_declare_0_2() {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/upgrade-0.8");
        for bundle in ["v08-plain", "v08-edited"] {
            assert_eq!(
                declared(&fixtures.join(bundle)).unwrap().as_deref(),
                Some("0.2"),
                "{bundle}"
            );
        }
    }
}
