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

/// The OKF version okf-rs reads and writes, as `(major, minor)`.
pub const OKF_VERSION: (u64, u64) = (0, 3);

/// The first okf-rs release that writes OKF 0.3. A concept file whose
/// `generated.by` names an older okf-rs comes from okf-rs 0.8 or earlier
/// (OKF 0.2).
pub const FIRST_V03_RELEASE: ProducerVersion = ProducerVersion::new(0, 9, 0);

/// Whether `generated_by` says okf-rs 0.8 or earlier wrote the file
/// (`docs/decisions.md`, D12 rule 1). `generated.by` is a standard key, so
/// this reads no okf-rs 0.8 key.
pub fn is_legacy_producer(generated_by: &str) -> bool {
    producer_version(generated_by).is_some_and(|version| version < FIRST_V03_RELEASE)
}

/// A declared `okf_version` read as `<major>.<minor>` (§12), comparing as
/// numbers: `0.10` is above `0.3`. `None` for any other text.
pub fn parse_okf_version(text: &str) -> Option<(u64, u64)> {
    let (major, minor) = text.split_once('.')?;
    let number = |part: &str| -> Option<u64> {
        (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    };
    Some((number(major)?, number(minor)?))
}

/// Decides whether okf-rs can read the bundle at `bundle_dir`
/// (`docs/decisions.md`, D11). Every command that opens a bundle calls it,
/// so they all give the same messages (`docs/migration-okf-03.md`,
/// Appendix B.2).
///
/// - `okf_version: "0.3"`: readable.
/// - A version below 0.3: an error that says to run `okf-rs generate`.
/// - A version above 0.3, or a value that isn't `<major>.<minor>`:
///   readable as OKF 0.3, and the warning to show comes back as `Some`
///   (§12: a consumer SHOULD NOT refuse a version it doesn't know). A
///   bundle with files from okf-rs 0.8 is refused all the same.
/// - No declared version: readable only when no concept file comes from
///   okf-rs 0.8 and the bundle passes the conformance rules (D7).
///
/// A missing bundle next to a `.<name>.okf-rs-previous` directory is the
/// trace of an interrupted `generate`, and gets its own message.
pub fn require_v03(bundle_dir: &Path) -> Result<Option<String>> {
    check(bundle_dir, true)
}

/// [`require_v03`] without the conformance rule for a bundle that declares
/// no version, for `validate`, whose job is to report conformance errors.
pub fn require_not_legacy(bundle_dir: &Path) -> Result<Option<String>> {
    check(bundle_dir, false)
}

fn check(bundle_dir: &Path, conformance: bool) -> Result<Option<String>> {
    let shown = bundle_dir.display();
    let target = crate::bundle::swap_target(bundle_dir);
    if !target.exists() && crate::bundle::previous_dir(&target).is_dir() {
        anyhow::bail!(
            "{shown} is missing because an earlier `okf-rs generate` was interrupted while\n\
             replacing it. Run `okf-rs generate` to restore it."
        );
    }
    if !bundle_dir.is_dir() {
        // Nothing to check: the caller reports the missing bundle.
        return Ok(None);
    }
    let declared = declared(bundle_dir)?;
    let refuse = |version: &str| -> anyhow::Error {
        anyhow::anyhow!(
            "{shown} is an OKF {version} bundle. This version of okf-rs reads OKF 0.3 only.\n\
             If okf-rs made this bundle, run `okf-rs generate` to rewrite it as OKF 0.3. Metadata\n\
             that people added (verified, status, descriptions, x- keys) is kept.\n\
             See \"Upgrading from okf-rs 0.8 or earlier\" in the README."
        )
    };
    let Some(declared) = declared else {
        if has_legacy_files(bundle_dir)? {
            return Err(refuse("0.2"));
        }
        if conformance {
            let errors: Vec<crate::bundle::conformance::Issue> =
                crate::bundle::conformance::check_bundle(bundle_dir)?
                    .into_iter()
                    .filter(|issue| issue.severity == crate::bundle::conformance::Severity::Error)
                    .collect();
            if !errors.is_empty() {
                let mut message = format!(
                    "{shown} doesn't declare an OKF version, and it isn't a valid OKF 0.3 bundle:"
                );
                for issue in errors.iter().take(3) {
                    message.push_str(&format!("\n  {}: {}", issue.file, issue.message));
                }
                let more = errors.len().saturating_sub(3);
                if more > 0 {
                    message.push_str(&format!(
                        "\n  ...and {more} more. Run `okf-rs validate --conformance {shown}` for the full list."
                    ));
                } else {
                    message.push_str(&format!(
                        "\nRun `okf-rs validate --conformance {shown}` for details."
                    ));
                }
                anyhow::bail!(message);
            }
        }
        return Ok(None);
    };
    match parse_okf_version(&declared) {
        Some(version) if version == OKF_VERSION => Ok(None),
        Some(version) if version < OKF_VERSION => Err(refuse(&declared)),
        parsed => {
            if has_legacy_files(bundle_dir)? {
                return Err(refuse("0.2"));
            }
            Ok(Some(match parsed {
                Some(_) => newer_version_warning(bundle_dir, &declared),
                None => malformed_version_warning(bundle_dir, &declared),
            }))
        }
    }
}

/// The warning for a bundle that declares a version above 0.3 (D11, §12).
pub fn newer_version_warning(bundle_dir: &Path, version: &str) -> String {
    format!(
        "{} is an OKF {version} bundle. This version of okf-rs reads it as OKF 0.3,\n\
         so fields or rules added after 0.3 may be missing or misread. Upgrade okf-rs to read it fully.",
        bundle_dir.display()
    )
}

/// The warning for a bundle whose `okf_version` isn't `<major>.<minor>`
/// (D11, §12).
pub fn malformed_version_warning(bundle_dir: &Path, version: &str) -> String {
    format!(
        "{} declares `okf_version: {version}`, which isn't an OKF version such as \"0.3\".\n\
         This version of okf-rs reads it as OKF 0.3.",
        bundle_dir.display()
    )
}

/// Prints `warning` on stderr, once per process for each bundle, however
/// many times the bundle is opened.
pub fn warn_once(bundle_dir: &Path, warning: &str) {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static SHOWN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let key = bundle_dir.display().to_string();
    let mut shown = SHOWN
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if shown.insert(key) {
        eprintln!("warning: {warning}");
    }
}

/// Whether the bundle at `bundle_dir` is an OKF 0.2 bundle as far as
/// okf-rs is concerned: it declares a version below 0.3, or a concept file
/// comes from okf-rs 0.8 or earlier (D11). `generate --check-fresh`
/// reports such a bundle as stale.
pub fn is_legacy_bundle(bundle_dir: &Path) -> Result<bool> {
    if !bundle_dir.is_dir() {
        return Ok(false);
    }
    let below = declared(bundle_dir)?
        .as_deref()
        .and_then(parse_okf_version)
        .is_some_and(|version| version < OKF_VERSION);
    Ok(below || has_legacy_files(bundle_dir)?)
}

/// Whether any concept file of the bundle comes from okf-rs 0.8 or earlier.
fn has_legacy_files(bundle_dir: &Path) -> Result<bool> {
    for file in crate::bundle::walk(bundle_dir)? {
        if !crate::bundle::is_concept_file(&file.path) {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&file.path) else {
            continue;
        };
        let Some((mapping, _)) = crate::frontmatter::read(&content) else {
            continue;
        };
        let by = crate::values::present(mapping.get("generated"))
            .and_then(|generated| crate::values::string(generated.get("by")));
        if by.is_some_and(is_legacy_producer) {
            return Ok(true);
        }
    }
    Ok(false)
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

    // §6.5: the declared-version table (`docs/migration-okf-03.md`).

    const CONCEPT: &str =
        "---\ntype: Rust Function\ntitle: run\ngenerated:\n  by: okf-rs/0.9.0\n---\n\nbody\n";

    /// A bundle with one okf-rs 0.9 concept and the given root index.
    fn v03_bundle(root: Option<&str>) -> tempfile::TempDir {
        let dir = bundle_with_root(root);
        fs::create_dir_all(dir.path().join("functions")).unwrap();
        fs::write(dir.path().join("functions/run.md"), CONCEPT).unwrap();
        dir
    }

    /// A copy of the `v08-plain` fixture, with its root index replaced by
    /// `root` (`None` deletes it).
    fn v08_bundle(root: Option<&str>) -> tempfile::TempDir {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/upgrade-0.8/v08-plain");
        let dir = tempfile::tempdir().unwrap();
        for file in crate::bundle::walk(&fixture).unwrap() {
            let target = dir.path().join(&file.relative);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(&file.path, target).unwrap();
        }
        match root {
            Some(root) => fs::write(dir.path().join("index.md"), root).unwrap(),
            None => fs::remove_file(dir.path().join("index.md")).unwrap(),
        }
        dir
    }

    fn refusal(dir: &Path) -> String {
        require_v03(dir).unwrap_err().to_string()
    }

    const OKF_02_MESSAGE: &str = "This version of okf-rs reads OKF 0.3 only.";

    #[test]
    fn a_0_3_bundle_is_read() {
        let dir = v03_bundle(Some("---\nokf_version: \"0.3\"\n---\n"));
        assert_eq!(require_v03(dir.path()).unwrap(), None);
    }

    #[test]
    fn an_older_version_is_refused_with_the_upgrade_message() {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/upgrade-0.8");
        let error = refusal(&fixtures.join("v08-plain"));
        assert!(
            error.starts_with(&format!(
                "{} is an OKF 0.2 bundle. {OKF_02_MESSAGE}\nIf okf-rs made this bundle, run `okf-rs generate`",
                fixtures.join("v08-plain").display()
            )),
            "{error}"
        );
        let dir = v03_bundle(Some("---\nokf_version: \"0.1\"\n---\n"));
        assert!(refusal(dir.path()).contains("is an OKF 0.1 bundle."));
    }

    #[test]
    fn a_newer_version_is_read_with_a_warning() {
        for version in ["0.4", "0.10", "1.0"] {
            let dir = v03_bundle(Some(&format!("---\nokf_version: \"{version}\"\n---\n")));
            let warning = require_v03(dir.path()).unwrap().unwrap();
            assert_eq!(warning, newer_version_warning(dir.path(), version));
            assert!(
                warning.contains(&format!(
                    "is an OKF {version} bundle. This version of okf-rs reads it as OKF 0.3,"
                )),
                "{warning}"
            );
        }
    }

    #[test]
    fn a_malformed_version_is_read_with_a_warning() {
        for version in ["v3", "0.3.1"] {
            let dir = v03_bundle(Some(&format!("---\nokf_version: \"{version}\"\n---\n")));
            let warning = require_v03(dir.path()).unwrap().unwrap();
            assert!(
                warning.contains(&format!("declares `okf_version: {version}`, which isn't an OKF version such as \"0.3\".")),
                "{warning}"
            );
        }
    }

    #[test]
    fn a_0_8_bundle_with_an_edited_version_is_still_refused() {
        for version in ["0.4", "v2", "0.3"] {
            let dir = v08_bundle(Some(&format!("---\nokf_version: \"{version}\"\n---\n")));
            if version == "0.3" {
                // Declaring 0.3 is a claim okf-rs takes at its word.
                assert_eq!(require_v03(dir.path()).unwrap(), None);
                continue;
            }
            let error = refusal(dir.path());
            assert!(
                error.contains(&format!("is an OKF 0.2 bundle. {OKF_02_MESSAGE}")),
                "{version}: {error}"
            );
        }
    }

    #[test]
    fn a_0_8_bundle_without_a_declared_version_is_refused() {
        // Root index deleted.
        let dir = v08_bundle(None);
        assert!(refusal(dir.path()).contains(OKF_02_MESSAGE));
        // `okf_version` line removed.
        let dir = v08_bundle(Some(
            "---\ngenerator_name: \"okf-rs\"\ngenerator_version: \"0.8.0\"\n---\n\n# Knowledge Base\n",
        ));
        assert!(refusal(dir.path()).contains(OKF_02_MESSAGE));
    }

    #[test]
    fn an_undeclared_conformant_bundle_is_read() {
        let dir = v03_bundle(None);
        assert_eq!(require_v03(dir.path()).unwrap(), None);
        let dir = v03_bundle(Some("---\ntitle: Mine\n---\n\n# Index\n"));
        assert_eq!(require_v03(dir.path()).unwrap(), None);
        // Hand-written concepts with no `generated` at all.
        let dir = bundle_with_root(None);
        fs::write(dir.path().join("note.md"), "---\ntype: Note\n---\n").unwrap();
        assert_eq!(require_v03(dir.path()).unwrap(), None);
    }

    #[test]
    fn an_undeclared_bundle_with_a_conformance_error_is_refused() {
        let dir = v03_bundle(None);
        fs::write(dir.path().join("log.md"), "---\ntitle: x\n---\n").unwrap();
        fs::write(dir.path().join("functions/bad.md"), "---\n- a list\n---\n").unwrap();
        let error = refusal(dir.path());
        assert!(
            error.starts_with(&format!(
                "{} doesn't declare an OKF version, and it isn't a valid OKF 0.3 bundle:\n  functions/bad.md: ",
                dir.path().display()
            )),
            "{error}"
        );
        assert!(error.contains("\n  log.md: "), "{error}");
        assert!(error.contains("okf-rs validate --conformance"), "{error}");
        // `validate` itself reports conformance errors instead.
        assert_eq!(require_not_legacy(dir.path()).unwrap(), None);
    }

    #[test]
    fn an_interrupted_swap_has_its_own_message() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("knowledge");
        fs::create_dir_all(crate::bundle::previous_dir(&output)).unwrap();
        let error = require_v03(&output).unwrap_err().to_string();
        assert!(
            error.contains("is missing because an earlier `okf-rs generate` was interrupted while\nreplacing it. Run `okf-rs generate` to restore it."),
            "{error}"
        );
    }

    #[test]
    fn a_legacy_bundle_is_stale() {
        let dir = v08_bundle(None);
        assert!(is_legacy_bundle(dir.path()).unwrap());
        let dir = v03_bundle(Some("---\nokf_version: \"0.2\"\n---\n"));
        assert!(is_legacy_bundle(dir.path()).unwrap());
        let dir = v03_bundle(Some("---\nokf_version: \"0.3\"\n---\n"));
        assert!(!is_legacy_bundle(dir.path()).unwrap());
    }
}
