//! The upgrade from an okf-rs 0.8 bundle (`docs/migration-okf-03.md`,
//! §6.4) and the declared-version rules (§6.5), run with the real
//! `okf-rs` binary.
//!
//! Every test copies `tests/fixtures/upgrade-0.8/project-b` and one of the
//! 0.8 bundles into a scratch git repository, so the fixtures themselves
//! are never touched (see the fixture README).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/upgrade-0.8")
}

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A scratch project: source state B, committed, with `bundle` from the
/// fixtures as its `knowledge/`.
struct Scratch {
    _dir: tempfile::TempDir,
    project: PathBuf,
}

impl Scratch {
    fn new(bundle: &str) -> Scratch {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        copy_dir(&fixtures().join("project-b"), &project);
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(&project)
                .env("GIT_AUTHOR_DATE", "2026-11-15T12:00:00Z")
                .env("GIT_COMMITTER_DATE", "2026-11-15T12:00:00Z")
                .output()
                .expect("failed to run git");
            assert!(output.status.success(), "git {args:?} failed: {output:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "okf-rs fixtures"]);
        git(&["config", "user.email", "fixtures@example.invalid"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&["config", "core.autocrlf", "false"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "state B"]);
        copy_dir(&fixtures().join(bundle), &project.join("knowledge"));
        Scratch { _dir: dir, project }
    }

    fn bundle(&self) -> PathBuf {
        self.project.join("knowledge")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with(args, &[])
    }

    fn run_with(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_okf-rs"));
        command.args(args).current_dir(&self.project);
        for (key, value) in env {
            command.env(key, value);
        }
        command.env_remove("OKF_RS_FAULT");
        for (key, value) in env {
            command.env(key, value);
        }
        command.output().unwrap()
    }

    fn generate(&self) -> Output {
        let output = self.run(&["generate"]);
        assert!(
            output.status.success(),
            "generate failed\nstdout: {}\nstderr: {}",
            stdout(&output),
            stderr(&output)
        );
        output
    }

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.bundle().join(relative)).unwrap()
    }

    fn write(&self, relative: &str, content: &str) {
        fs::write(self.bundle().join(relative), content).unwrap();
    }

    fn replace(&self, relative: &str, from: &str, to: &str) {
        let text = self.read(relative);
        assert!(text.contains(from), "{relative} has no `{from}`");
        self.write(relative, &text.replacen(from, to, 1));
    }

    /// The bundle's files and bytes, and whether the cache exists.
    fn state(&self) -> (BTreeMap<String, Vec<u8>>, bool) {
        (
            snapshot(&self.bundle()),
            self.project.join(".okf-cache.json").exists(),
        )
    }

    /// "Unchanged" in §6.4: the same tree, no cache written, and no
    /// staging or previous directory left behind.
    fn assert_unchanged(&self, before: &(BTreeMap<String, Vec<u8>>, bool)) {
        assert_eq!(&self.state(), before, "the bundle or the cache changed");
        for leftover in [".knowledge.okf-rs-staging", ".knowledge.okf-rs-previous"] {
            assert!(!self.project.join(leftover).exists(), "{leftover} was left");
        }
    }
}

fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    if dir.exists() {
        collect(dir, dir, &mut files);
    }
    files
}

fn collect(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            collect(root, &path, out);
        } else {
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(relative, fs::read(&path).unwrap());
        }
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const PARSE_CONFIG: &str = "functions/src/config/parse_config.md";
const PARSE_CONFIG_LEGACY: &str = "functions/src/config/parse_config_legacy.md";

/// The okf-rs concept files of an upgraded bundle, tombstones included.
fn concept_files(scratch: &Scratch) -> Vec<(String, String)> {
    snapshot(&scratch.bundle())
        .into_iter()
        .filter(|(relative, _)| {
            relative.ends_with(".md")
                && !relative.ends_with("index.md")
                && relative != "notes/design.md"
        })
        .map(|(relative, bytes)| (relative, String::from_utf8(bytes).unwrap()))
        .collect()
}

/// The concepts state B no longer has (see the fixture README).
const REMOVED: [&str; 4] = [
    "functions/src/config/normalize_key.md",
    "functions/src/legacy/banner.md",
    "functions/src/legacy/log_start.md",
    "modules/src/legacy.md",
];

/// The frontmatter block of a bundle file, without the `---` lines.
fn frontmatter(text: &str) -> &str {
    &text[4..text[4..].find("\n---\n").unwrap() + 4]
}

/// U1, U2, U3: everything people added is kept byte for byte.
#[test]
fn u1_u2_u3_keep_what_people_added() {
    let scratch = Scratch::new("v08-edited");
    scratch.generate();

    let parse_config = scratch.read(PARSE_CONFIG);
    for kept in [
        "\ndescription: Reads `key = value` lines. Unknown keys are ignored, and `retries` defaults to 3.\n",
        "\n  # Set by the review bot when it last checked this concept.\n  x-acme-review-run: 4812\n",
        "\nstatus: stable\nstale_after: 2027-06-30\nowner: team:platform\n# Review ticket for the parsing rules.\nx-acme-review: REV-142\nverified:\n  - by: human:reviewer-a\n    at: \"2026-11-02T09:30:00Z\"\n  - by: team:platform\n    at: \"2026-11-03T14:00:00Z\"\n---\n",
    ] {
        assert!(parse_config.contains(kept), "missing {kept:?} in:\n{parse_config}");
    }

    let legacy = scratch.read(PARSE_CONFIG_LEGACY);
    let original =
        fs::read_to_string(fixtures().join("v08-edited").join(PARSE_CONFIG_LEGACY)).unwrap();
    let start = original.find("status: deprecated").unwrap();
    let end = original[start..].find("---\n").unwrap() + start;
    assert!(legacy.contains(&original[start..end]), "{legacy}");
    assert!(legacy.contains("\nsuperseded_by: /functions/src/config/parse_config.md\n"));

    let root = scratch.read("index.md");
    assert!(
        root.contains("\ntitle: \"Upgrade fixture knowledge base\"\ndescription: \"Hand-maintained metadata on top of an okf-rs 0.8.0 bundle.\"\n# Same terms as the code it describes.\nlicense: \"MIT OR Apache-2.0\"\n---\n"),
        "{root}"
    );
}

/// U4 and U18: the 0.8 keys are gone, their content is under the new
/// names, and the result is a valid OKF 0.3 bundle that regenerates to
/// the same bytes (U12).
#[test]
fn u4_u12_u18_the_upgrade_gives_a_valid_v03_bundle() {
    for bundle in ["v08-edited", "v08-plain"] {
        let scratch = Scratch::new(bundle);
        scratch.generate();

        for (relative, text) in concept_files(&scratch) {
            let frontmatter = &text[..text[4..].find("\n---\n").unwrap() + 4];
            for gone in ["\nresource:", "\nrelationships:", "\nvisibility:"] {
                assert!(
                    !frontmatter.contains(gone),
                    "{bundle}: {relative} still has {gone}"
                );
            }
            assert!(
                frontmatter.contains("\n  by: okf-rs/0.9"),
                "{bundle}: {relative}"
            );
            if REMOVED.contains(&relative.as_str()) {
                // A tombstone (U15).
                continue;
            }
            assert!(
                frontmatter.contains("\nx-okf-rs-source: "),
                "{bundle}: {relative}"
            );
            assert!(
                frontmatter.contains("\nx-okf-rs-fingerprint: sha256:"),
                "{bundle}: {relative}"
            );
            assert!(
                frontmatter.contains("\nx-okf-rs-body-hash: sha256:"),
                "{bundle}: {relative}"
            );
        }
        assert!(scratch
            .read(PARSE_CONFIG)
            .contains("\nx-okf-rs-relationships:\n  called_by:\n"));
        // Committed and clean: `generated.at` is the commit time.
        assert!(scratch
            .read(PARSE_CONFIG)
            .contains("\n  at: \"2026-11-15T12:00:00Z\"\n"));

        let root = scratch.read("index.md");
        assert!(
            root.starts_with("---\nokf_version: \"0.3\"\nx-okf-rs-generator:\n  name: okf-rs\n"),
            "{root}"
        );
        for gone in ["generator_name", "generator_version", "\nsource_revision"] {
            assert!(!root.contains(gone), "{bundle}: the root still has {gone}");
        }

        let validate = scratch.run(&["validate", "knowledge"]);
        assert!(
            validate.status.success(),
            "{bundle}: {}{}",
            stdout(&validate),
            stderr(&validate)
        );
        let search = scratch.run(&["search", "parse_config"]);
        assert!(search.status.success(), "{bundle}: {}", stderr(&search));
        assert!(stdout(&search).contains("functions/src/config/parse_config"));

        let first = snapshot(&scratch.bundle());
        scratch.generate();
        assert_eq!(
            snapshot(&scratch.bundle()),
            first,
            "{bundle}: a second run changed the bundle"
        );
    }
}

/// U15 and U18: the removed function and the concepts of the deleted
/// source file become `removed` tombstones without `superseded_by`, and
/// keep what people added.
#[test]
fn u15_u18_removed_concepts_become_tombstones() {
    for bundle in ["v08-edited", "v08-plain"] {
        let scratch = Scratch::new(bundle);
        let output = scratch.generate();
        let out = stdout(&output);
        assert!(
            out.contains("Retired 4 concepts gone from the source, kept as deprecated tombstones:"),
            "{bundle}: {out}"
        );
        for relative in REMOVED {
            assert!(
                out.contains(relative),
                "{bundle}: {relative} isn't listed in {out}"
            );
            let text = scratch.read(relative);
            let block = frontmatter(&text);
            for expected in [
                "\nstatus: deprecated\n",
                "\nx-okf-rs-retired: removed\n",
                "\nx-okf-rs-body-hash: sha256:",
            ] {
                assert!(
                    block.contains(expected),
                    "{bundle}: {relative} lacks {expected:?}:\n{text}"
                );
            }
            for gone in [
                "superseded_by",
                "resource:",
                "x-okf-rs-source",
                "x-okf-rs-fingerprint",
                "relationships:",
            ] {
                assert!(
                    !block.contains(gone),
                    "{bundle}: {relative} has {gone}:\n{text}"
                );
            }
            assert!(text.contains("\n# Deprecated\n\n"), "{bundle}: {relative}");
        }
        // The function's file still exists, so it was removed from it.
        assert!(scratch
            .read(REMOVED[0])
            .ends_with("is no longer in the source code. It was in `src/config.rs`.\n"));

        if bundle == "v08-edited" {
            // E4 and E5.
            let original = |relative: &str| {
                fs::read_to_string(fixtures().join("v08-edited").join(relative)).unwrap()
            };
            let normalize_key = scratch.read(REMOVED[0]);
            let verified = &original(REMOVED[0])[original(REMOVED[0]).find("verified:").unwrap()..];
            let verified = &verified[..verified.find("---\n").unwrap()];
            assert!(normalize_key.contains(verified), "{normalize_key}");
            let log_start = scratch.read(REMOVED[2]);
            let kept = &original(REMOVED[2])[original(REMOVED[2]).find("x-acme-owner").unwrap()..];
            let kept = &kept[..kept.find("---\n").unwrap()];
            assert!(log_start.contains(kept), "{log_start}");
        }

        // Read commands leave the tombstones out.
        let search = scratch.run(&["search", "normalize_key"]);
        assert!(search.status.success(), "{bundle}: {}", stderr(&search));
        assert!(
            !stdout(&search).contains("functions/src/config/normalize_key"),
            "{}",
            stdout(&search)
        );
    }
}

/// U16: a source file that can't be read stops the upgrade, names the
/// file, and changes nothing. A file that fails to parse does the same.
#[test]
fn u16_an_incomplete_scan_stops_the_upgrade() {
    let scratch = Scratch::new("v08-edited");
    let before = scratch.state();
    let source = scratch.project.join("src/config.rs");
    let unreadable = Unreadable::new(&source);
    assert!(unreadable.is_some() || !cfg!(windows));
    if unreadable.is_some() {
        let output = scratch.run(&["generate"]);
        assert!(!output.status.success());
        let report = stderr(&output);
        assert!(
            report.contains("\n\nsrc/config.rs\n  could not be read: "),
            "{report}"
        );
        assert!(
            report.contains("Why: the upgrade retires concepts that disappeared, and that needs a complete scan."),
            "{report}"
        );
        scratch.assert_unchanged(&before);
    }
    drop(unreadable);

    fs::write(
        scratch.project.join("src/broken.rs"),
        "pub fn ok() {}\n\nfn (\n",
    )
    .unwrap();
    let output = scratch.run(&["generate"]);
    assert!(!output.status.success());
    let report = stderr(&output);
    assert!(
        report.contains("\n\nsrc/broken.rs\n  has a syntax error at line 3.\n"),
        "{report}"
    );
    scratch.assert_unchanged(&before);
}

/// A file that this process keeps unreadable while the value lives: open
/// without sharing on Windows, mode 000 on Unix. `None` where that doesn't
/// stop a read, such as for root.
struct Unreadable {
    #[cfg(windows)]
    _handle: fs::File,
    #[cfg(unix)]
    path: PathBuf,
}

impl Unreadable {
    #[cfg(windows)]
    fn new(path: &Path) -> Option<Unreadable> {
        use std::os::windows::fs::OpenOptionsExt;
        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap();
        fs::read(path)
            .is_err()
            .then_some(Unreadable { _handle: handle })
    }

    #[cfg(unix)]
    fn new(path: &Path) -> Option<Unreadable> {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = Unreadable {
            path: path.to_path_buf(),
        };
        fs::read(path).is_err().then_some(unreadable)
    }

    #[cfg(not(any(windows, unix)))]
    fn new(_path: &Path) -> Option<Unreadable> {
        None
    }
}

#[cfg(unix)]
impl Drop for Unreadable {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o644));
    }
}

/// U17: a source file that still exists but is no longer scanned stops the
/// upgrade, which lists the 0.8 files concerned. `--prune` deletes them
/// and lists them.
#[test]
fn u17_an_excluded_source_stops_the_upgrade_until_pruned() {
    let scratch = Scratch::new("v08-plain");
    fs::write(scratch.project.join(".gitignore"), "/src/config.rs\n").unwrap();
    let before = scratch.state();
    let concerned = [
        "classes/src/config/Config.md",
        "functions/src/config/Config/validate.md",
        "functions/src/config/normalize_key.md",
        "functions/src/config/parse_config.md",
        "functions/src/config/parse_config_legacy.md",
        "modules/src/config.md",
    ];

    let output = scratch.run(&["generate"]);
    assert!(!output.status.success());
    let report = stderr(&output);
    for relative in concerned {
        assert!(
            report.contains(&format!(
                "knowledge/{relative}\n  This concept comes from src/config.rs, which still exists but is no\n  longer scanned"
            )),
            "{relative} isn't in:\n{report}"
        );
    }
    assert!(report.contains("`okf-rs generate --prune` to delete this concept file."));
    scratch.assert_unchanged(&before);

    let output = scratch.run(&["generate", "--prune"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let out = stdout(&output);
    assert!(
        out.contains("of concepts gone from the source (--prune):"),
        "{out}"
    );
    for relative in concerned {
        assert!(out.contains(relative), "{relative} isn't listed in {out}");
        assert!(
            !scratch.bundle().join(relative).exists(),
            "{relative} is still there"
        );
    }
    // The concepts of the deleted source file are gone for good too.
    assert!(!scratch
        .bundle()
        .join("functions/src/legacy/log_start.md")
        .exists());
    assert!(scratch.read("index.md").contains("okf_version: \"0.3\""));
}

/// U5: a file okf-rs didn't write keeps its `resource` and `visibility`.
#[test]
fn u5_a_hand_written_file_is_unchanged() {
    let scratch = Scratch::new("v08-edited");
    scratch.generate();
    assert_eq!(
        fs::read(scratch.bundle().join("notes/design.md")).unwrap(),
        fs::read(fixtures().join("v08-edited/notes/design.md")).unwrap()
    );
}

/// U6: a relative `superseded_by` in a nested 0.8 file stops the run.
#[test]
fn u6_an_ambiguous_relative_path_stops_until_it_is_made_absolute() {
    let scratch = Scratch::new("v08-edited");
    scratch.replace(
        PARSE_CONFIG_LEGACY,
        "superseded_by: /functions/src/config/parse_config.md",
        "superseded_by: parse_config.md",
    );
    let before = scratch.state();

    let output = scratch.run(&["generate"]);
    assert!(!output.status.success());
    let report = stderr(&output);
    assert!(
        report.contains(&format!(
            "knowledge/{PARSE_CONFIG_LEGACY}\n  key `superseded_by`: `parse_config.md` is a relative path, and OKF 0.2 and OKF 0.3 read\n  relative paths from different places.\n    OKF 0.2 reads it from the bundle root:    /parse_config.md                       (doesn't exist)\n    OKF 0.3 reads it from the file's folder:  /functions/src/config/parse_config.md  (exists)\n"
        )),
        "{report}"
    );
    assert!(
        report.contains("Nothing was changed. Fix the 1 problem below"),
        "{report}"
    );
    scratch.assert_unchanged(&before);

    scratch.replace(
        PARSE_CONFIG_LEGACY,
        "superseded_by: parse_config.md",
        "superseded_by: /functions/src/config/parse_config.md",
    );
    scratch.generate();
    assert!(scratch
        .read(PARSE_CONFIG_LEGACY)
        .contains("\nsuperseded_by: /functions/src/config/parse_config.md\n"));
}

/// U7: an absolute path (E3) and a URI are carried over without stopping.
#[test]
fn u7_unambiguous_paths_are_carried_over() {
    let scratch = Scratch::new("v08-edited");
    scratch.replace(
        PARSE_CONFIG,
        "status: stable\n",
        "status: stable\nsources:\n  - resource: https://example.com/spec\n  - resource: every config file in the repository\n",
    );
    scratch.generate();
    assert!(scratch.read(PARSE_CONFIG).contains(
        "\nsources:\n  - resource: https://example.com/spec\n  - resource: every config file in the repository\n"
    ));
    assert!(scratch
        .read(PARSE_CONFIG_LEGACY)
        .contains("\nsuperseded_by: /functions/src/config/parse_config.md\n"));
}

/// U8: every problem is reported in one run.
#[test]
fn u8_several_problems_are_reported_together() {
    let scratch = Scratch::new("v08-edited");
    scratch.replace(
        PARSE_CONFIG,
        "status: stable\n",
        "status: stable\nstatus: draft\n",
    );
    scratch.replace(
        PARSE_CONFIG_LEGACY,
        "superseded_by: /functions/src/config/parse_config.md",
        "superseded_by: parse_config.md",
    );
    let before = scratch.state();

    let output = scratch.run(&["generate"]);
    assert!(!output.status.success());
    let report = stderr(&output);
    assert!(report.starts_with("error: okf-rs can't regenerate knowledge/ without risking metadata that people added.\nNothing was changed. Fix the 2 problems below"), "{report}");
    assert!(
        report.contains(&format!(
            "knowledge/{PARSE_CONFIG}\n  frontmatter: not valid YAML ("
        )),
        "{report}"
    );
    assert!(
        report.contains(&format!(
            "knowledge/{PARSE_CONFIG_LEGACY}\n  key `superseded_by`"
        )),
        "{report}"
    );
    scratch.assert_unchanged(&before);
}

/// U9: killed while building, the bundle is unchanged, and the next run
/// removes what was left.
#[cfg(debug_assertions)]
#[test]
fn u9_a_failure_while_building_changes_nothing() {
    let scratch = Scratch::new("v08-edited");
    let before = scratch.state();
    let output = scratch.run_with(&["generate"], &[("OKF_RS_FAULT", "build")]);
    assert!(!output.status.success());
    assert_eq!(snapshot(&scratch.bundle()), before.0);
    assert!(!scratch.project.join(".okf-cache.json").exists());
    assert!(scratch.project.join(".knowledge.okf-rs-staging").exists());

    scratch.generate();
    assert!(!scratch.project.join(".knowledge.okf-rs-staging").exists());
    assert!(scratch.read("index.md").contains("okf_version: \"0.3\""));
}

/// U10: a staged bundle that fails its check is never swapped in.
#[cfg(debug_assertions)]
#[test]
fn u10_a_failed_check_changes_nothing() {
    let scratch = Scratch::new("v08-edited");
    let before = scratch.state();
    let output = scratch.run_with(&["generate"], &[("OKF_RS_FAULT", "check")]);
    assert!(!output.status.success());
    let message = stderr(&output);
    assert!(message.contains("error: the regenerated bundle failed its own check. This is a bug in okf-rs.\nknowledge/ was not changed. Please report it with these lines:\n  "), "{message}");
    scratch.assert_unchanged(&before);
}

/// U11: killed between the two renames, read commands say to run
/// `generate`, which restores the previous bundle first and then upgrades.
#[cfg(debug_assertions)]
#[test]
fn u11_an_interrupted_swap_is_restored_then_upgraded() {
    let scratch = Scratch::new("v08-edited");
    let before = snapshot(&scratch.bundle());
    let output = scratch.run_with(&["generate"], &[("OKF_RS_FAULT", "swap")]);
    assert!(!output.status.success());
    assert!(!scratch.bundle().exists());
    assert_eq!(
        snapshot(&scratch.project.join(".knowledge.okf-rs-previous")),
        before
    );

    let search = scratch.run(&["search", "parse_config"]);
    assert!(!search.status.success());
    assert!(
        stderr(&search).contains("is missing because an earlier `okf-rs generate` was interrupted while\nreplacing it. Run `okf-rs generate` to restore it."),
        "{}",
        stderr(&search)
    );

    let output = scratch.generate();
    assert!(stdout(&output).contains("Restored "), "{}", stdout(&output));
    assert!(!scratch.project.join(".knowledge.okf-rs-previous").exists());
    assert!(scratch
        .read(PARSE_CONFIG)
        .contains("\nx-acme-review: REV-142\n"));
    assert!(scratch.read("index.md").contains("okf_version: \"0.3\""));
}

/// U14: read commands refuse the unconverted bundle with the 0.2 message.
#[test]
fn u14_read_commands_refuse_an_unconverted_bundle() {
    let scratch = Scratch::new("v08-edited");
    let before = scratch.state();
    let other = fixtures().join("v08-plain");
    let other = other.to_string_lossy();
    for args in [
        vec!["search", "parse_config"],
        vec!["graph", "callers", "functions/src/run"],
        vec!["explore", "functions/src/run"],
        vec!["coverage"],
        vec!["docs", "--output", "site"],
        vec!["diff-bundles", "knowledge", &other],
        vec!["validate", "knowledge"],
    ] {
        let output = scratch.run(&args);
        assert!(!output.status.success(), "{args:?} succeeded");
        let message = stderr(&output);
        assert!(
            message.contains("is an OKF 0.2 bundle. This version of okf-rs reads OKF 0.3 only.\nIf okf-rs made this bundle, run `okf-rs generate` to rewrite it as OKF 0.3."),
            "{args:?}: {message}"
        );
    }

    let fresh = scratch.run(&["generate", "--check-fresh"]);
    assert!(!fresh.status.success());
    assert!(
        stdout(&fresh).contains(
            "is stale: it is an OKF 0.2 bundle. Run `okf-rs generate` to rewrite it as OKF 0.3."
        ),
        "{}",
        stdout(&fresh)
    );
    scratch.assert_unchanged(&before);
}

/// §6.5: a newer declared version is read with a warning, and `validate
/// --ci` reports it without failing.
#[test]
fn a_newer_or_malformed_version_is_read_with_a_warning() {
    let scratch = Scratch::new("v08-plain");
    scratch.generate();
    for (version, warning) in [
        (
            "0.4",
            "is an OKF 0.4 bundle. This version of okf-rs reads it as OKF 0.3,",
        ),
        ("0.10", "is an OKF 0.10 bundle."),
        (
            "v3",
            "declares `okf_version: v3`, which isn't an OKF version such as \"0.3\".",
        ),
        ("0.3.1", "declares `okf_version: 0.3.1`"),
    ] {
        let root = scratch.read("index.md");
        let start = root.find("okf_version: ").unwrap();
        let end = start + root[start..].find('\n').unwrap();
        scratch.write(
            "index.md",
            &format!(
                "{}okf_version: \"{version}\"{}",
                &root[..start],
                &root[end..]
            ),
        );

        let search = scratch.run(&["search", "parse_config"]);
        assert!(search.status.success(), "{version}: {}", stderr(&search));
        assert!(stderr(&search).contains("warning: "), "{version}");
        assert!(
            stderr(&search).contains(warning),
            "{version}: {}",
            stderr(&search)
        );

        let validate = scratch.run(&["validate", "--ci", "knowledge"]);
        assert!(
            validate.status.success(),
            "{version}: {}{}",
            stdout(&validate),
            stderr(&validate)
        );
    }
}

/// §6.3: `--check-determinism` on a dirty tree, with and without
/// `SOURCE_DATE_EPOCH`, and `--check-fresh` after an upgrade.
#[test]
fn determinism_and_freshness_on_a_dirty_tree() {
    let scratch = Scratch::new("v08-plain");
    scratch.generate();
    let fresh = scratch.run(&["generate", "--check-fresh"]);
    assert!(fresh.status.success(), "{}", stdout(&fresh));

    // A problem found while regenerating names the bundle, not the copy
    // `--check-fresh` regenerates.
    let original = scratch.read("functions/src/run.md");
    scratch.replace(
        "functions/src/run.md",
        "# Signature",
        "# Signature\n\nA note.",
    );
    let fresh = scratch.run(&["generate", "--check-fresh"]);
    assert!(!fresh.status.success());
    let report = stderr(&fresh);
    assert!(report.contains("can't regenerate knowledge/"), "{report}");
    assert!(
        report.contains("knowledge/functions/src/run.md"),
        "{report}"
    );
    assert!(!report.contains("check-fresh"), "{report}");
    scratch.write("functions/src/run.md", &original);

    // An uncommitted change to a source file.
    let lib = scratch.project.join("src/lib.rs");
    let source = fs::read_to_string(&lib).unwrap();
    fs::write(&lib, format!("{source}\npub fn added() {{}}\n")).unwrap();
    let determinism = scratch.run(&["generate", "--check-determinism"]);
    assert!(determinism.status.success(), "{}", stdout(&determinism));
    let determinism = scratch.run_with(
        &["generate", "--check-determinism"],
        &[("SOURCE_DATE_EPOCH", "1767225600")],
    );
    assert!(determinism.status.success(), "{}", stdout(&determinism));

    scratch.run_with(&["generate"], &[("SOURCE_DATE_EPOCH", "1767225600")]);
    let added = scratch.read("functions/src/added.md");
    assert!(
        added.contains("\n  at: \"2026-01-01T00:00:00Z\"\n"),
        "{added}"
    );
    // A file with uncommitted changes gets the epoch, an unchanged concept
    // in it keeps its time.
    assert!(scratch
        .read("functions/src/run.md")
        .contains("\n  at: \"2026-11-15T12:00:00Z\"\n"));
}

/// A mock OpenAI-compatible endpoint that answers every request with
/// `reply`, and counts them.
fn start_mock_enrich_server(
    reply: &'static str,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::atomic::Ordering;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = std::sync::Arc::clone(&count);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            counter.fetch_add(1, Ordering::SeqCst);
            let mut reader = BufReader::new(&stream);
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim_end().is_empty() {
                    break;
                }
                if let Some(value) = line.trim_end().strip_prefix("Content-Length: ") {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; length];
            let _ = reader.read_exact(&mut body);
            let payload = format!(r#"{{"choices":[{{"message":{{"content":"{reply}"}}}}]}}"#);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (format!("http://127.0.0.1:{port}/v1"), count)
}

/// U13: `--enrich` over the 0.8 fixture works, and keeps the existing
/// descriptions without asking the endpoint for them (G12).
#[test]
fn u13_enrich_over_a_0_8_bundle_keeps_existing_descriptions() {
    let scratch = Scratch::new("v08-edited");
    let (base_url, requests) = start_mock_enrich_server("A generated description.");
    let output = scratch.run(&[
        "generate",
        "--enrich",
        "--enrich-base-url",
        &base_url,
        "--enrich-model",
        "test-model",
    ]);
    assert!(
        output.status.success(),
        "{}{}",
        stdout(&output),
        stderr(&output)
    );
    let summary = stdout(&output);
    // parse_config's description, from E2.
    assert!(
        summary.contains(", 1 reused from the previous bundle)"),
        "{summary}"
    );

    let parse_config = scratch.read(PARSE_CONFIG);
    assert!(parse_config.contains(
        "\ndescription: Reads `key = value` lines. Unknown keys are ignored, and `retries` defaults to 3.\n"
    ));
    assert!(scratch
        .read("functions/src/run.md")
        .contains("\ndescription: A generated description.\n"));
    let concepts = concept_files(&scratch).len();
    // Every enrichable concept but parse_config needed a call.
    assert!(requests.load(std::sync::atomic::Ordering::SeqCst) < concepts);
}
