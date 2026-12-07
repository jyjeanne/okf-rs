//! End-to-end tests for the `okf-rs` standalone executable.
//!
//! Every test here shells out to the actual compiled binary (via
//! `CARGO_BIN_EXE_okf-rs`, the same mechanism `cargo test` uses to build
//! and locate a crate's own `[[bin]]`), the same way a user invokes it
//! from a terminal — not by calling library functions directly. That's
//! the point: it exercises argument parsing, process exit codes, and
//! stdout/stderr, none of which the unit tests in the library crates
//! touch.
//!
//! The analysis target is this repository's own source tree, copied into
//! a scratch directory per test so `init`/`generate`/`docs` etc. can
//! freely write files without touching the real checkout or racing each
//! other across parallel tests.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

fn bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_okf-rs"))
}

/// This repository's root, derived from the `okf-cli` crate's own
/// manifest directory (`<repo>/crates/okf-cli`) rather than the test
/// process's current directory, which `cargo test` doesn't guarantee.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/okf-cli should be two levels below the repo root")
        .to_path_buf()
}

/// Copies this repository's source into `dst`, skipping build artifacts
/// (`target/`) and VCS metadata (`.git/`) — the same things the analyzer
/// itself ignores, and copying them would only make the fixture slower
/// and (for `.git/`) confuse `okf-rs diff`'s own git-root detection. The
/// bundle and cache a local `okf-rs generate` left in the checkout are
/// skipped too, so every run starts from the same state: without `.git/`,
/// `generate` can't retire the concepts of an older local bundle.
fn copy_repo_into(dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(repo_root()).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let generated = name == "knowledge"
            || name == ".okf-cache.json"
            || name.to_string_lossy().contains(".okf-rs-");
        if generated {
            continue;
        }
        let file_type = entry.file_type().unwrap();
        if file_type.is_dir() {
            copy_dir(&entry.path(), &dst.join(&name));
        } else if file_type.is_file() {
            fs::copy(entry.path(), dst.join(&name)).unwrap();
        }
    }
}

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "target" || name == ".git" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let file_type = entry.file_type().unwrap();
        if file_type.is_dir() {
            copy_dir(&src_path, &dst_path);
        } else if file_type.is_file() {
            fs::copy(&src_path, &dst_path).unwrap();
        }
    }
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(bin_path())
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("failed to run `okf-rs {}`: {e}", args.join(" ")))
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Whether a real, runnable `rust-analyzer` is on `PATH` — checked the
/// same way `okf-lsp::probe_available` does (a rustup proxy stub for an
/// uninstalled component is present as a file but exits immediately with
/// an "unknown binary" error, so merely finding the name isn't enough).
/// Duplicated here rather than depending on `okf-lsp` from this crate's
/// tests, since a plain subprocess probe is all a CLI-level test needs.
fn rust_analyzer_available() -> bool {
    Command::new("rust-analyzer")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn assert_success(output: &Output, args: &[&str]) {
    assert!(
        output.status.success(),
        "`okf-rs {}` failed\nstdout: {}\nstderr: {}",
        args.join(" "),
        stdout_of(output),
        stderr_of(output)
    );
}

/// Pulls the first concept id out of `okf-rs graph api` output (each
/// entry line looks like `  Rust Struct  <id>`, after a `N public
/// concepts:` header) so the graph queries below exercise a real id from
/// the generated bundle instead of hardcoding one that could drift as
/// this project's own source changes.
fn first_public_id(api_output: &str) -> String {
    api_output
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.ends_with(':') {
                None
            } else {
                trimmed.split_whitespace().last().map(str::to_string)
            }
        })
        .expect("expected at least one public concept in this project's own bundle")
}

/// Runs the full command surface of the standalone `okf-rs` executable
/// against a copy of this repository, in the order a real user would:
/// scan, init, generate (twice, to exercise the incremental cache),
/// validate, search, every `graph` subcommand, and both `docs` formats.
#[test]
fn standalone_binary_runs_the_full_command_surface_against_this_project() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    copy_repo_into(&project);

    // `--version`/`--help` need no project at all.
    let version = run(&project, &["--version"]);
    assert_success(&version, &["--version"]);
    assert!(stdout_of(&version).contains("okf-rs"));

    let help = run(&project, &["--help"]);
    assert_success(&help, &["--help"]);
    assert!(stdout_of(&help).contains("Generate, validate, and search"));

    // scan: reports the Rust workspace without writing anything.
    let scan = run(&project, &["scan", "."]);
    assert_success(&scan, &["scan"]);
    let scan_out = stdout_of(&scan);
    assert!(scan_out.contains("source files:"));
    assert!(scan_out.contains("Rust"));

    // init: writes/refreshes okf.toml plus the agent entry-point files.
    // This repository already checks in an `okf.toml` of its own (this
    // copy included it too) — `init` overwriting it in place is exactly
    // the idempotent behavior being tested here.
    let init = run(&project, &["init", ".", "--output", "knowledge"]);
    assert_success(&init, &["init"]);
    assert!(project.join("okf.toml").exists());
    assert!(project.join("CLAUDE.md").exists());
    assert!(project.join("AGENTS.md").exists());
    assert!(project.join(".github/copilot-instructions.md").exists());

    // generate: analyzes the workspace and writes the OKF bundle.
    let generate = run(&project, &["generate", "."]);
    assert_success(&generate, &["generate"]);
    let generate_out = stdout_of(&generate);
    assert!(generate_out.contains("Generated"));
    assert!(generate_out.contains("concepts into"));
    assert!(generate_out.contains("Function"));
    let bundle = project.join("knowledge");
    assert!(bundle.join("index.md").exists());
    assert!(project.join(".okf-cache.json").exists());

    // Re-running generate unchanged must reuse every file from the cache.
    let regenerate = run(&project, &["generate", "."]);
    assert_success(&regenerate, &["generate (cached)"]);
    assert!(stdout_of(&regenerate).contains("(0 files parsed,"));

    // validate: the freshly generated bundle must be conformant, with and
    // without the `--ci` orphan-warnings-as-errors gate (see the dedicated
    // `validate_ci_*` tests below for the warning-class scoping itself).
    let validate = run(&project, &["validate", "--project", "."]);
    assert_success(&validate, &["validate"]);
    assert!(stdout_of(&validate).contains("no issues found"));

    let validate_ci = run(&project, &["validate", "--project", ".", "--ci"]);
    assert_success(&validate_ci, &["validate --ci"]);

    // search: a symbol this repository is guaranteed to define
    // (`okf_core::Project`).
    let search = run(&project, &["search", "Project", "--project", "."]);
    assert_success(&search, &["search"]);
    assert!(stdout_of(&search).contains("Project"));

    // graph api: also the source of a real concept id for the queries below.
    let api = run(&project, &["graph", "api", "--project", "."]);
    assert_success(&api, &["graph api"]);
    let api_out = stdout_of(&api);
    assert!(api_out.contains("public concepts:"));
    let id = first_public_id(&api_out);

    let callers = run(&project, &["graph", "callers", &id, "--project", "."]);
    assert_success(&callers, &["graph callers"]);

    let callees = run(&project, &["graph", "callees", &id, "--project", "."]);
    assert_success(&callees, &["graph callees"]);

    let cycles = run(&project, &["graph", "cycles", "--project", "."]);
    assert_success(&cycles, &["graph cycles"]);

    let modules = run(&project, &["graph", "modules", "--project", "."]);
    assert_success(&modules, &["graph modules"]);

    // graph path: a concept's path to itself is always the trivial
    // single-node path — a deterministic assertion without needing to
    // know two ids that are actually connected.
    let path = run(&project, &["graph", "path", &id, &id, "--project", "."]);
    assert_success(&path, &["graph path"]);
    assert_eq!(stdout_of(&path).trim(), id);

    // explore: one-call context (signature/callers/callees/blast radius)
    // for a real concept id from this project's own bundle.
    let explore = run(&project, &["explore", &id, "--project", "."]);
    assert_success(&explore, &["explore"]);
    let explore_out = stdout_of(&explore);
    assert!(explore_out.starts_with(&id));
    assert!(explore_out.contains("Callers ("));
    assert!(explore_out.contains("Blast radius ("));

    // graph queries reject unknown ids with a clear, non-zero-exit error.
    let unknown = run(
        &project,
        &[
            "graph",
            "callers",
            "functions/does/not/exist",
            "--project",
            ".",
        ],
    );
    assert!(!unknown.status.success());
    assert!(stderr_of(&unknown).contains("no concept with id"));

    // docs --format markdown: a single consolidated file.
    let docs_md = run(
        &project,
        &[
            "docs",
            "--project",
            ".",
            "--format",
            "markdown",
            "--output",
            "docs.md",
        ],
    );
    assert_success(&docs_md, &["docs markdown"]);
    let docs_md_path = project.join("docs.md");
    assert!(docs_md_path.exists());
    assert!(fs::metadata(&docs_md_path).unwrap().len() > 0);

    // docs --format html: a browsable static site.
    let docs_html = run(
        &project,
        &[
            "docs",
            "--project",
            ".",
            "--format",
            "html",
            "--output",
            "docs-site",
        ],
    );
    assert_success(&docs_html, &["docs html"]);
    assert!(project.join("docs-site/index.html").exists());

    // docs --format pdf: a single paginated PDF.
    let docs_pdf = run(
        &project,
        &[
            "docs",
            "--project",
            ".",
            "--format",
            "pdf",
            "--output",
            "docs.pdf",
        ],
    );
    assert_success(&docs_pdf, &["docs pdf"]);
    let docs_pdf_path = project.join("docs.pdf");
    let pdf_bytes = fs::read(&docs_pdf_path).unwrap();
    assert!(
        pdf_bytes.starts_with(b"%PDF-"),
        "expected a well-formed PDF header"
    );
    assert!(pdf_bytes.len() > 1000, "suspiciously small PDF output");

    // docs --format dita: one DITA topic per concept plus a root map.
    let docs_dita = run(
        &project,
        &[
            "docs",
            "--project",
            ".",
            "--format",
            "dita",
            "--output",
            "docs-dita",
        ],
    );
    assert_success(&docs_dita, &["docs dita"]);
    assert!(project.join("docs-dita/root.ditamap").exists());

    // docs --format graphml: a single GraphML graph for Gephi/yEd/etc.
    let docs_graphml = run(
        &project,
        &[
            "docs",
            "--project",
            ".",
            "--format",
            "graphml",
            "--output",
            "docs.graphml",
        ],
    );
    assert_success(&docs_graphml, &["docs graphml"]);
    let docs_graphml_path = project.join("docs.graphml");
    let graphml_content = fs::read_to_string(&docs_graphml_path).unwrap();
    assert!(graphml_content.starts_with("<?xml version=\"1.0\""));
    assert!(graphml_content.contains("<node id="));

    // docs --format obsidian: one note per concept plus a root index.
    let docs_obsidian = run(
        &project,
        &[
            "docs",
            "--project",
            ".",
            "--format",
            "obsidian",
            "--output",
            "docs-obsidian",
        ],
    );
    assert_success(&docs_obsidian, &["docs obsidian"]);
    assert!(project.join("docs-obsidian/index.md").exists());
}

/// Regression test for issue #23: `validate --ci` must not fail on a
/// redundant-duplicate-link warning — only orphan warnings are promoted to
/// failures under `--ci`, matching the flag's own `--help` text and the
/// README's documented behavior. Before the fix, `--ci` failed on *any*
/// warning, including this advisory-only one (spec §11: consumers MUST NOT
/// reject a bundle over advisory link issues).
#[test]
fn validate_ci_does_not_fail_on_a_redundant_link_warning() {
    let workspace = tempfile::tempdir().unwrap();
    let bundle = workspace.path().join("knowledge");
    fs::create_dir_all(bundle.join("functions")).unwrap();
    fs::write(
        bundle.join("index.md"),
        "- [run](functions/run.md)\n- [run again](functions/run.md)\n",
    )
    .unwrap();
    fs::write(
        bundle.join("functions/run.md"),
        "---\ntype: Rust Function\ntitle: run\nresource: src/main.rs#L1\n---\n\nbody\n",
    )
    .unwrap();

    let validate = run(workspace.path(), &["validate", "knowledge"]);
    assert_success(&validate, &["validate"]);
    assert!(stdout_of(&validate).contains("redundant link"));

    let validate_ci = run(workspace.path(), &["validate", "knowledge", "--ci"]);
    assert_success(&validate_ci, &["validate --ci"]);
}

/// The other half of the issue #23 fix: `--ci` still fails on the warning
/// class its `--help` text actually names — an orphaned (unreachable)
/// concept — even though redundant links and other advisory warnings no
/// longer do.
#[test]
fn validate_ci_still_fails_on_an_orphan_warning() {
    let workspace = tempfile::tempdir().unwrap();
    let bundle = workspace.path().join("knowledge");
    fs::create_dir_all(bundle.join("functions")).unwrap();
    fs::write(bundle.join("index.md"), "- [run](functions/run.md)\n").unwrap();
    fs::write(
        bundle.join("functions/run.md"),
        "---\ntype: Rust Function\ntitle: run\nresource: src/main.rs#L1\n---\n\nbody\n",
    )
    .unwrap();
    // Never linked from index.md (or anywhere else) — an orphan.
    fs::write(
        bundle.join("functions/orphan.md"),
        "---\ntype: Rust Function\ntitle: orphan\nresource: src/main.rs#L2\n---\n\nbody\n",
    )
    .unwrap();

    let validate = run(workspace.path(), &["validate", "knowledge"]);
    assert_success(&validate, &["validate"]);
    assert!(stdout_of(&validate).contains("orphaned"));

    let validate_ci = run(workspace.path(), &["validate", "knowledge", "--ci"]);
    assert!(
        !validate_ci.status.success(),
        "an orphan warning must still fail --ci\nstdout: {}\nstderr: {}",
        stdout_of(&validate_ci),
        stderr_of(&validate_ci)
    );
}

/// A bundle okf-rs generates passes its own `validate --ci`, even when
/// concept ids hold characters that end or change a Markdown link
/// destination: a `#` (a Rust raw identifier), a space (a file name), and
/// backticks and spaces (a Kotlin function name). The generator
/// percent-encodes link targets, so every link reaches its concept.
#[test]
fn a_generated_bundle_with_unusual_names_validates() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src/lib.rs"),
        "pub fn r#match() {}\npub fn caller() { r#match(); }\n",
    )
    .unwrap();
    fs::write(
        project.join("src/my helper.py"),
        "def helper():\n    return 1\n\ndef main():\n    return helper()\n",
    )
    .unwrap();
    fs::write(
        project.join("src/Spec.kt"),
        "class Spec {\n    fun `returns true when empty`() {}\n}\n",
    )
    .unwrap();

    let generate = run(&project, &["generate", "."]);
    assert_success(&generate, &["generate"]);
    let validate = run(&project, &["validate", "--ci"]);
    assert_success(&validate, &["validate", "--ci"]);
    assert!(
        stdout_of(&validate).contains("no issues found"),
        "{}",
        stdout_of(&validate)
    );
}

/// `okf-rs generate --dita` imports a DITA corpus as `Document` concepts,
/// merged into the same bundle as concepts extracted from source — and,
/// since export and import are the two halves of one converter, this
/// exercises them together: export a tiny bundle to DITA, then import
/// that exact output back into a second project's `generate --dita` run.
#[test]
fn standalone_binary_generate_dita_imports_topics_as_document_concepts() {
    let workspace = tempfile::tempdir().unwrap();

    let source_project = workspace.path().join("source");
    fs::create_dir_all(source_project.join("src")).unwrap();
    fs::write(
        source_project.join("src/lib.rs"),
        "pub fn hello() -> &'static str {\n    \"hello\"\n}\n",
    )
    .unwrap();
    let generate = run(&source_project, &["generate", "."]);
    assert_success(&generate, &["generate (source project)"]);

    let dita_dir = workspace.path().join("dita-export");
    let export = run(
        &source_project,
        &[
            "docs",
            "--project",
            ".",
            "--format",
            "dita",
            "--output",
            dita_dir.to_str().unwrap(),
        ],
    );
    assert_success(&export, &["docs --format dita"]);

    let target_project = workspace.path().join("target");
    fs::create_dir_all(target_project.join("src")).unwrap();
    fs::write(
        target_project.join("src/lib.rs"),
        "pub fn world() -> &'static str {\n    \"world\"\n}\n",
    )
    .unwrap();
    let import = run(
        &target_project,
        &["generate", ".", "--dita", dita_dir.to_str().unwrap()],
    );
    assert_success(&import, &["generate --dita"]);
    let import_out = stdout_of(&import);
    assert!(import_out.contains("Imported 2 DITA topics as Document concepts"));
    assert!(import_out.contains("Document     2"));

    let validate = run(&target_project, &["validate", "--project", "."]);
    assert_success(&validate, &["validate"]);
    assert!(stdout_of(&validate).contains("no issues found"));

    // The imported Document concept is searchable alongside the target
    // project's own extracted code, not living in a separate system.
    let search = run(&target_project, &["search", "hello", "--project", "."]);
    assert_success(&search, &["search"]);
    assert!(stdout_of(&search).contains("DITA Document"));
}

/// A DITA topic's `shortdesc` becomes the concept's `description`, and an
/// edited `shortdesc` reaches the bundle on the next `generate`, because
/// okf-rs owns a description it wrote (`x-okf-rs-description-hash`) until a
/// person edits it.
#[test]
fn an_edited_dita_shortdesc_reaches_the_bundle() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn run() {}\n").unwrap();
    let dita = workspace.path().join("dita");
    fs::create_dir_all(&dita).unwrap();
    let topic = |shortdesc: &str| {
        format!(
            "<topic id=\"install\"><title>Install</title><shortdesc>{shortdesc}</shortdesc><body/></topic>"
        )
    };
    fs::write(dita.join("install.dita"), topic("How to install it.")).unwrap();
    let dita_arg = dita.to_str().unwrap();
    fn files_under(dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files_under(&path, out);
            } else {
                out.push(fs::read_to_string(&path).unwrap_or_default());
            }
        }
    }
    let described = |text: &str| -> Vec<String> {
        let mut files = Vec::new();
        files_under(&project.join("knowledge"), &mut files);
        files.retain(|content| content.contains(&format!("\ndescription: {text}\n")));
        files
    };

    let generate = run(&project, &["generate", ".", "--dita", dita_arg]);
    assert_success(&generate, &["generate --dita"]);
    let files = described("How to install it.");
    assert_eq!(files.len(), 1);
    assert!(files[0].contains("\nx-okf-rs-description-hash: sha256:"));

    fs::write(
        dita.join("install.dita"),
        topic("How to install and configure it."),
    )
    .unwrap();
    let fresh = run(
        &project,
        &["generate", ".", "--check-fresh", "--dita", dita_arg],
    );
    assert!(!fresh.status.success(), "{}", stdout_of(&fresh));

    let generate = run(&project, &["generate", ".", "--dita", dita_arg]);
    assert_success(&generate, &["generate --dita (edited shortdesc)"]);
    assert_eq!(described("How to install and configure it.").len(), 1);
    assert!(described("How to install it.").is_empty());
    let fresh = run(
        &project,
        &["generate", ".", "--check-fresh", "--dita", dita_arg],
    );
    assert_success(&fresh, &["generate --check-fresh --dita"]);
}

/// `okf-rs diff` compares two git refs' OKF concepts via disposable
/// worktrees. Exercised against a small synthetic repo (rather than this
/// project's own history) so the expected added/removed set is exact and
/// doesn't depend on this repository's commit history.
#[test]
fn standalone_binary_diff_reports_added_and_removed_concepts() {
    let workspace = tempfile::tempdir().unwrap();
    let repo = workspace.path().join("diff-repo");
    fs::create_dir_all(repo.join("src")).unwrap();

    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .expect("failed to run git");
        assert!(status.success(), "git {args:?} failed");
    };

    git(&["init", "-q"]);
    // Local, throwaway identity for this fixture repo's commits only —
    // it never leaves the temp directory, so it's independent of
    // whatever git identity/signing the host environment has configured.
    git(&["config", "user.name", "okf-rs e2e tests"]);
    git(&["config", "user.email", "e2e@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);

    fs::write(repo.join("src/lib.rs"), "pub fn foo() -> i32 {\n    1\n}\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c1"]);
    let c1 = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    fs::write(
        repo.join("src/lib.rs"),
        "pub fn bar() -> i32 {\n    2\n}\n\npub fn baz() -> i32 {\n    3\n}\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c2"]);
    let c2 = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let diff = run(&repo, &["diff", &c1, &c2, "."]);
    assert_success(&diff, &["diff"]);
    let diff_out = stdout_of(&diff);
    assert!(diff_out.contains("Added (2):"));
    assert!(diff_out.contains("functions/src/bar"));
    assert!(diff_out.contains("functions/src/baz"));
    assert!(diff_out.contains("Removed (1):"));
    assert!(diff_out.contains("functions/src/foo"));

    // No changes between a ref and itself.
    let no_diff = run(&repo, &["diff", &c2, &c2, "."]);
    assert_success(&no_diff, &["diff (no-op)"]);
    assert!(stdout_of(&no_diff).contains("No concept-level changes"));
}

/// `okf-rs diff --ci` against the same two commits `diff` (no `--ci`)
/// already covers above: added/removed concepts are always source-level
/// changes, so `--ci` must exit non-zero and report them under
/// `❌ SOURCE CHANGES`, while a ref diffed against itself must exit zero.
/// The resolver-change/confidence-change branches of the exit-code table
/// (`docs/improvement-plan-provenance-diff.md`'s Phase C) aren't
/// reachable this way — they need a real `--lsp`-resolved edge, and
/// `okf-rs diff`'s underlying two-ref analysis doesn't run `--lsp` at
/// all (a pre-existing limitation, not new to this test) — those are
/// covered directly against `render_ci_report` in `okf-cli`'s own
/// `diff_ci_tests` instead, with synthetic `CiSummary` data.
#[test]
fn standalone_binary_diff_ci_reports_source_changes_and_fails_the_exit_code() {
    let workspace = tempfile::tempdir().unwrap();
    let repo = workspace.path().join("diff-ci-repo");
    fs::create_dir_all(repo.join("src")).unwrap();

    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .expect("failed to run git");
        assert!(status.success(), "git {args:?} failed");
    };
    let rev_parse_head = || {
        String::from_utf8(
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&repo)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string()
    };

    git(&["init", "-q"]);
    git(&["config", "user.name", "okf-rs e2e tests"]);
    git(&["config", "user.email", "e2e@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);

    fs::write(repo.join("src/lib.rs"), "pub fn foo() -> i32 {\n    1\n}\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c1"]);
    let c1 = rev_parse_head();

    fs::write(repo.join("src/lib.rs"), "pub fn bar() -> i32 {\n    2\n}\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c2"]);
    let c2 = rev_parse_head();

    let ci = run(&repo, &["diff", &c1, &c2, ".", "--ci"]);
    assert!(
        !ci.status.success(),
        "a source-level change must fail --ci\nstdout: {}\nstderr: {}",
        stdout_of(&ci),
        stderr_of(&ci)
    );
    let ci_out = stdout_of(&ci);
    assert!(ci_out.contains("❌ SOURCE CHANGES: 2"), "{ci_out}");
    assert!(ci_out.contains("exit code: 1"), "{ci_out}");

    // No changes between a ref and itself: --ci exits 0.
    let ci_no_op = run(&repo, &["diff", &c2, &c2, ".", "--ci"]);
    assert_success(&ci_no_op, &["diff --ci (no-op)"]);
    let ci_no_op_out = stdout_of(&ci_no_op);
    assert!(
        ci_no_op_out.contains("No changes between"),
        "{ci_no_op_out}"
    );
    assert!(ci_no_op_out.contains("exit code: 0"), "{ci_no_op_out}");
}

/// `--ci` still works end-to-end when the project has an `okf.toml` with
/// a `[diff]` policy — confirms the config-loading path
/// (`okf_core::config::load`) doesn't error or get skipped just because
/// the file exists, even though this fixture can't exercise the
/// resolver/confidence *gating* itself (see the test above for why).
#[test]
fn standalone_binary_diff_ci_loads_a_configured_diff_policy_without_erroring() {
    let workspace = tempfile::tempdir().unwrap();
    let repo = workspace.path().join("diff-ci-config-repo");
    fs::create_dir_all(repo.join("src")).unwrap();

    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .expect("failed to run git");
        assert!(status.success(), "git {args:?} failed");
    };
    let rev_parse_head = || {
        String::from_utf8(
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&repo)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string()
    };

    fs::write(
        repo.join("okf.toml"),
        "output = \"knowledge\"\n\n[diff]\nresolver_changes = \"fail\"\nconfidence_changes = \"warn\"\n",
    )
    .unwrap();

    git(&["init", "-q"]);
    git(&["config", "user.name", "okf-rs e2e tests"]);
    git(&["config", "user.email", "e2e@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);

    fs::write(repo.join("src/lib.rs"), "pub fn foo() -> i32 {\n    1\n}\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c1"]);
    let c1 = rev_parse_head();

    fs::write(
        repo.join("src/lib.rs"),
        "pub fn foo() -> i32 {\n    1\n}\n\npub fn bar() -> i32 {\n    2\n}\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c2"]);
    let c2 = rev_parse_head();

    let ci = run(&repo, &["diff", &c1, &c2, ".", "--ci"]);
    assert!(
        !ci.status.success(),
        "a source change fails regardless of the configured resolver/confidence policy"
    );
    assert!(stdout_of(&ci).contains("❌ SOURCE CHANGES: 1"));
}

/// `okf-rs diff-bundles` against Phase F's own checked-in
/// `tests/fixtures/diff/resolver-change/{before,after}/` golden fixture --
/// a real bundle pair on disk (not two git refs re-analyzed) whose only
/// difference is `resolver_version`, exactly the shape this command
/// exists for: comparing two independently generated bundles directly,
/// the way two `generate --lsp` runs against two different installed
/// resolver versions would produce (see `docs/improvement-plan-provenance-diff.md`'s
/// Phase G, which this command's own real-world run against a genuine
/// rust-analyzer 1.90.0-vs-1.94.1 pair is what caught the `{:.0}%`
/// rounding bug `render_ci_report`'s own tests now cover directly).
#[test]
fn standalone_binary_diff_bundles_reports_the_resolver_only_rate_from_a_real_fixture_pair() {
    let bundle_a = repo_root().join("tests/fixtures/diff/resolver-change/before");
    let bundle_b = repo_root().join("tests/fixtures/diff/resolver-change/after");

    let result = run(
        &repo_root(),
        &[
            "diff-bundles",
            bundle_a.to_str().unwrap(),
            bundle_b.to_str().unwrap(),
        ],
    );
    assert!(
        result.status.success(),
        "a purely resolver-only change should warn, not fail, under the default policy: {}",
        stdout_of(&result)
    );
    let text = stdout_of(&result);
    assert!(text.contains("⚠️  RESOLVER CHANGES: 1"));
    assert!(text.contains("100.0% of relationship-level changes in this diff were resolver-only"));
}

/// The other direction: `diff-bundles` on two byte-identical bundle
/// directories reports no changes at all, the same "nothing to report"
/// shape `diff --ci` has for an unchanged ref pair -- confirms this isn't
/// hardwired to always find a resolver change just because it's the
/// primary use case.
#[test]
fn standalone_binary_diff_bundles_reports_no_changes_for_identical_bundles() {
    let bundle = repo_root().join("tests/fixtures/diff/resolver-change/before");
    let bundle_str = bundle.to_str().unwrap();

    let result = run(&repo_root(), &["diff-bundles", bundle_str, bundle_str]);
    assert!(result.status.success());
    assert!(stdout_of(&result).contains("No changes between"));
}

/// `okf-rs impact` extends `diff`'s concept-level added/removed/changed
/// list with blast radius (transitive callers) and structural
/// criticality. Two commits where only `callee`'s signature changes
/// (adding a parameter) — `caller`'s own signature and relationship set
/// stay identical, so `diff` (and therefore `impact`) must report
/// exactly one changed concept, with `caller` showing up in its blast
/// radius rather than as a change of its own.
#[test]
fn standalone_binary_impact_reports_the_blast_radius_between_two_refs() {
    let workspace = tempfile::tempdir().unwrap();
    let repo = workspace.path().join("impact-repo");
    fs::create_dir_all(repo.join("src")).unwrap();

    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .expect("failed to run git");
        assert!(status.success(), "git {args:?} failed");
    };

    git(&["init", "-q"]);
    git(&["config", "user.name", "okf-rs e2e tests"]);
    git(&["config", "user.email", "e2e@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);

    fs::write(
        repo.join("src/lib.rs"),
        "pub fn callee() -> i32 {\n    1\n}\n\npub fn caller() -> i32 {\n    callee()\n}\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c1"]);
    let c1 = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    fs::write(
        repo.join("src/lib.rs"),
        "pub fn callee(x: i32) -> i32 {\n    x + 1\n}\n\npub fn caller() -> i32 {\n    callee(0)\n}\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c2"]);
    let c2 = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let impact = run(&repo, &["impact", &c1, &c2, "."]);
    assert_success(&impact, &["impact"]);
    let impact_out = stdout_of(&impact);
    assert!(impact_out.contains("~ functions/src/callee"));
    assert!(impact_out.contains("blast radius: 1 concept(s): functions/src/caller"));

    // No changes between a ref and itself.
    let no_impact = run(&repo, &["impact", &c2, &c2, "."]);
    assert_success(&no_impact, &["impact (no-op)"]);
    assert!(stdout_of(&no_impact).contains("No concept-level changes"));
}

/// `okf-rs review` renders the same underlying impact analysis as
/// `impact`, but as a Markdown, PR-comment-ready report with a leading
/// sticky-comment marker, and supports `--fail-on-risk` for CI gating.
#[test]
fn standalone_binary_review_renders_markdown_and_supports_fail_on_risk_gating() {
    let workspace = tempfile::tempdir().unwrap();
    let repo = workspace.path().join("review-repo");
    fs::create_dir_all(repo.join("src")).unwrap();

    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .expect("failed to run git");
        assert!(status.success(), "git {args:?} failed");
    };

    git(&["init", "-q"]);
    git(&["config", "user.name", "okf-rs e2e tests"]);
    git(&["config", "user.email", "e2e@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);

    fs::write(
        repo.join("src/lib.rs"),
        "pub fn callee() -> i32 {\n    1\n}\n\npub fn caller() -> i32 {\n    callee()\n}\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c1"]);
    let c1 = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    fs::write(
        repo.join("src/lib.rs"),
        "pub fn callee(x: i32) -> i32 {\n    x + 1\n}\n\npub fn caller() -> i32 {\n    callee(0)\n}\n",
    )
    .unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c2"]);
    let c2 = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let review = run(&repo, &["review", &c1, &c2, "."]);
    assert_success(&review, &["review"]);
    let review_out = stdout_of(&review);
    assert!(review_out.starts_with("<!-- okf-rs-review -->"));
    assert!(review_out.contains("okf-rs impact report:"));
    assert!(review_out.contains("| ✏️ changed | `functions/src/callee` |"));
    assert!(review_out.contains("Deterministic, structural blast-radius analysis"));

    // `--fail-on-risk 1` must fail: `callee`'s blast radius is exactly 1
    // (`caller`).
    let gated_fail = run(&repo, &["review", &c1, &c2, ".", "--fail-on-risk", "1"]);
    assert!(
        !gated_fail.status.success(),
        "expected --fail-on-risk 1 to fail the command"
    );
    assert!(stdout_of(&gated_fail).contains("okf-rs impact report:"));

    // `--fail-on-risk 2` must not fail: nothing has a blast radius that big.
    let gated_pass = run(&repo, &["review", &c1, &c2, ".", "--fail-on-risk", "2"]);
    assert_success(&gated_pass, &["review --fail-on-risk 2"]);

    // No changes between a ref and itself.
    let no_review = run(&repo, &["review", &c2, &c2, "."]);
    assert_success(&no_review, &["review (no-op)"]);
    assert!(stdout_of(&no_review).contains("No concept-level changes"));
}

/// `okf-rs generate --lsp` asks a real language server
/// (`textDocument/definition`) to disambiguate call edges Tree-sitter's
/// own name-only matching can't: two `run` functions in different
/// modules (`a` and `b`), with `a::caller` calling the bare name `run()`.
/// Real Rust scoping makes that genuinely unambiguous — `a` never imports
/// `b::run` — which is exactly what `rust-analyzer` (and a real compiler)
/// resolves it to, but Tree-sitter alone can't tell the two `run`s apart
/// and drops the edge. Skipped, not failed, when `rust-analyzer` isn't
/// installed, matching how `okf-analyzer`'s and `okf-lsp`'s own tests
/// treat this optional, best-effort integration.
#[test]
fn standalone_binary_generate_lsp_disambiguates_a_call_via_rust_analyzer() {
    if !rust_analyzer_available() {
        eprintln!("skipping: rust-analyzer not installed");
        return;
    }

    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(project.join("src/lib.rs"), "mod a;\nmod b;\n").unwrap();
    fs::write(
        project.join("src/a.rs"),
        "pub fn run() {}\npub fn caller() { run(); }\n",
    )
    .unwrap();
    fs::write(project.join("src/b.rs"), "pub fn run() {}\n").unwrap();

    // Without `--lsp`: two same-named `run` functions make the call
    // genuinely ambiguous by name alone, so Tree-sitter resolution leaves
    // it unresolved rather than guessing.
    let generate = run(&project, &["generate", "."]);
    assert_success(&generate, &["generate"]);
    let callees = run(
        &project,
        &[
            "graph",
            "callees",
            "functions/src/a/caller",
            "--project",
            ".",
        ],
    );
    assert_success(&callees, &["graph callees (pre-lsp)"]);
    assert!(stdout_of(&callees).contains("doesn't call anything"));

    // With `--lsp`: rust-analyzer resolves the same call specifically to
    // `a::run`, never `b::run` — proven by regenerating in place (this
    // also exercises the LSP path alongside the incremental-index cache
    // from the prior run, which caches Tree-sitter extraction only, not
    // resolved relationships) and re-querying the same callee edge.
    let generate_lsp = run(&project, &["generate", ".", "--lsp"]);
    assert_success(&generate_lsp, &["generate --lsp"]);
    let callees_lsp = run(
        &project,
        &[
            "graph",
            "callees",
            "functions/src/a/caller",
            "--project",
            ".",
        ],
    );
    assert_success(&callees_lsp, &["graph callees (post-lsp)"]);
    let callees_lsp_out = stdout_of(&callees_lsp);
    assert!(callees_lsp_out.contains("functions/src/a/run"));
    assert!(!callees_lsp_out.contains("functions/src/b/run"));
}

/// `okf-rs cold-crate-probe` finds one ambiguous call in a `crates/foo/`
/// member of a two-crate workspace (`foo::get`/`bar::get` share a name),
/// probes `foo` -- the only crate an ambiguous call landed in -- and
/// reports a cold-vs-warm pair for it. Doesn't assert on `empty`/timing
/// (a real server's answer to a real, resolvable query should find
/// something both times, but this test only needs to confirm the crate
/// got probed and reported, not what a live rust-analyzer's timing looks
/// like on a given run). Skipped, not failed, when `rust-analyzer` isn't
/// installed, matching this file's other real-LSP tests.
#[test]
fn standalone_binary_cold_crate_probe_reports_one_pair_per_crate_with_an_ambiguous_call() {
    if !rust_analyzer_available() {
        eprintln!("skipping: rust-analyzer not installed");
        return;
    }

    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("crates/foo/src")).unwrap();
    fs::create_dir_all(project.join("crates/bar/src")).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/foo\", \"crates/bar\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    fs::write(
        project.join("crates/foo/Cargo.toml"),
        "[package]\nname = \"foo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        project.join("crates/foo/src/lib.rs"),
        "pub fn get() {}\npub fn caller() { get(); }\n",
    )
    .unwrap();
    fs::write(
        project.join("crates/bar/Cargo.toml"),
        "[package]\nname = \"bar\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(project.join("crates/bar/src/lib.rs"), "pub fn get() {}\n").unwrap();

    let probe = run(&project, &["cold-crate-probe", "."]);
    assert_success(&probe, &["cold-crate-probe"]);
    let out = stdout_of(&probe);
    assert!(
        out.contains("1 crate(s) probed"),
        "unexpected output: {out}"
    );
    assert!(out.contains("foo"), "unexpected output: {out}");
    assert!(
        !out.contains("bar"),
        "bar has no ambiguous call site of its own, so it shouldn't be probed: {out}"
    );
}

/// `--check-determinism` runs analysis twice, independently, and diffs
/// the two renders — on the default tree-sitter-only path (no `--lsp`,
/// no external process involved) that should always agree, since the
/// only input is the source text itself. Also confirms it doesn't write
/// a bundle at all: `--output` is never consulted on this path, so
/// `knowledge/` shouldn't exist afterward.
#[test]
fn standalone_binary_check_determinism_reports_deterministic_on_the_tree_sitter_path() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        project.join("src/lib.rs"),
        "pub fn callee() {}\npub fn caller() { callee(); }\n",
    )
    .unwrap();

    let check = run(&project, &["generate", ".", "--check-determinism"]);
    assert_success(&check, &["generate --check-determinism"]);
    let out = stdout_of(&check);
    assert!(out.contains("Deterministic"), "unexpected output: {out}");
    assert!(out.contains("4 concepts"), "unexpected output: {out}");
    assert!(
        !project.join("knowledge").exists(),
        "--check-determinism shouldn't write a bundle to the default output directory"
    );
}

/// `--check-determinism --enrich` is rejected up front, before any
/// analysis or network call — enrichment's own non-determinism (a live
/// endpoint's response isn't guaranteed byte-identical across calls)
/// would otherwise be reported as a false positive unrelated to what
/// this flag actually checks.
#[test]
fn standalone_binary_check_determinism_rejects_enrich() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let check = run(
        &project,
        &["generate", ".", "--check-determinism", "--enrich"],
    );
    assert!(
        !check.status.success(),
        "expected --check-determinism --enrich to fail"
    );
    let err = stderr_of(&check);
    assert!(
        err.contains("--check-determinism") && err.contains("--enrich"),
        "unexpected stderr: {err}"
    );
}

/// `--check-determinism-repeats` without `--check-determinism` is
/// rejected up front, before any analysis: the flag only means anything
/// as a modifier of `--check-determinism`.
#[test]
fn standalone_binary_check_determinism_repeats_requires_check_determinism() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let check = run(
        &project,
        &["generate", ".", "--check-determinism-repeats", "5"],
    );
    assert!(
        !check.status.success(),
        "expected --check-determinism-repeats without --check-determinism to fail"
    );
    let err = stderr_of(&check);
    assert!(
        err.contains("--check-determinism-repeats") && err.contains("--check-determinism"),
        "unexpected stderr: {err}"
    );
}

/// `--check-determinism-repeats` needs at least two runs to compare
/// anything -- `0` or `1` is rejected rather than silently treated as
/// trivially deterministic.
#[test]
fn standalone_binary_check_determinism_repeats_rejects_fewer_than_two() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let check = run(
        &project,
        &[
            "generate",
            ".",
            "--check-determinism",
            "--check-determinism-repeats",
            "1",
        ],
    );
    assert!(
        !check.status.success(),
        "expected --check-determinism-repeats 1 to fail"
    );
    let err = stderr_of(&check);
    assert!(err.contains("at least 2"), "unexpected stderr: {err}");
}

/// `--check-determinism --check-determinism-repeats N` on the
/// tree-sitter-only path: N independent runs, all expected to agree since
/// the only input is source text, and the report names the run count
/// rather than hard-coding "two".
#[test]
fn standalone_binary_check_determinism_reports_deterministic_across_more_than_two_repeats() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        project.join("src/lib.rs"),
        "pub fn callee() {}\npub fn caller() { callee(); }\n",
    )
    .unwrap();

    let check = run(
        &project,
        &[
            "generate",
            ".",
            "--check-determinism",
            "--check-determinism-repeats",
            "5",
        ],
    );
    assert_success(
        &check,
        &["generate --check-determinism --check-determinism-repeats 5"],
    );
    let out = stdout_of(&check);
    assert!(out.contains("Deterministic"), "unexpected output: {out}");
    assert!(
        out.contains('5'),
        "expected the repeat count in the report: {out}"
    );
    assert!(out.contains("4 concepts"), "unexpected output: {out}");
}

/// `--warm-crate` without `--check-determinism` is rejected up front — it
/// only means anything as a modifier of a determinism check.
#[test]
fn standalone_binary_warm_crate_requires_check_determinism() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let check = run(
        &project,
        &["generate", ".", "--lsp", "--warm-crate", "okf-graph"],
    );
    assert!(
        !check.status.success(),
        "expected --warm-crate without --check-determinism to fail"
    );
    let err = stderr_of(&check);
    assert!(
        err.contains("--warm-crate") && err.contains("--check-determinism"),
        "unexpected stderr: {err}"
    );
}

/// `--warm-crate` without `--lsp` is rejected up front — there's no
/// language-server analysis to warm up on the tree-sitter-only path.
#[test]
fn standalone_binary_warm_crate_requires_lsp() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let check = run(
        &project,
        &[
            "generate",
            ".",
            "--check-determinism",
            "--warm-crate",
            "okf-graph",
        ],
    );
    assert!(
        !check.status.success(),
        "expected --warm-crate without --lsp to fail"
    );
    let err = stderr_of(&check);
    assert!(
        err.contains("--warm-crate") && err.contains("--lsp"),
        "unexpected stderr: {err}"
    );
}

/// `--warm-queries` without `--warm-crate` is rejected up front — the
/// query budget only means anything alongside a target crate.
#[test]
fn standalone_binary_warm_queries_requires_warm_crate() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let check = run(
        &project,
        &[
            "generate",
            ".",
            "--check-determinism",
            "--lsp",
            "--warm-queries",
            "5",
        ],
    );
    assert!(
        !check.status.success(),
        "expected --warm-queries without --warm-crate to fail"
    );
    let err = stderr_of(&check);
    assert!(
        err.contains("--warm-queries") && err.contains("--warm-crate"),
        "unexpected stderr: {err}"
    );
}

/// `--check-fresh` verifies the bundle already on disk still matches a
/// fresh `generate` — the "bundle is up to date with source" CI check.
/// Right after a real `generate`, the two must agree.
#[test]
fn standalone_binary_check_fresh_reports_up_to_date_right_after_generate() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let generate = run(&project, &["generate", "."]);
    assert_success(&generate, &["generate"]);

    let check = run(&project, &["generate", ".", "--check-fresh"]);
    assert_success(&check, &["generate --check-fresh"]);
    let out = stdout_of(&check);
    assert!(out.contains("Up to date"), "unexpected output: {out}");
}

/// Adding a new function after `generate` has already run makes the
/// committed bundle stale — `--check-fresh` must catch that, exit
/// non-zero, and name the file that's out of sync, without silently
/// overwriting `knowledge/` itself.
#[test]
fn standalone_binary_check_fresh_reports_stale_after_a_source_change() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let generate = run(&project, &["generate", "."]);
    assert_success(&generate, &["generate"]);
    let bundle_before = fs::read_to_string(project.join("knowledge/functions/index.md")).unwrap();

    // Source changes (a new function) without regenerating -- the
    // committed bundle no longer reflects the project.
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\npub fn g() {}\n").unwrap();

    let check = run(&project, &["generate", ".", "--check-fresh"]);
    assert!(
        !check.status.success(),
        "expected --check-fresh to fail on a stale bundle"
    );
    let out = stdout_of(&check);
    assert!(out.contains("Stale"), "unexpected output: {out}");
    assert!(out.contains("g.md"), "unexpected output: {out}");
    // Read-only: the committed bundle itself is untouched, not
    // silently regenerated out from under the CI check.
    let bundle_after = fs::read_to_string(project.join("knowledge/functions/index.md")).unwrap();
    assert_eq!(bundle_before, bundle_after);
}

/// A Rust crate in its own git repository, for the lifecycle tests
/// (`docs/migration-okf-03.md`, §6.6): retiring a concept needs the
/// commit the bundle was generated from.
struct GitProject {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

const LIB: &str = "mod util;\n\npub fn run() {\n    util::helper();\n}\n\npub fn extra() {}\n";

impl GitProject {
    fn new() -> GitProject {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project");
        fs::create_dir_all(path.join("src")).unwrap();
        let project = GitProject { _dir: dir, path };
        project.put(
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        project.put("src/lib.rs", LIB);
        project.put("src/util.rs", "pub fn helper() {}\n");
        project.git(&["init", "-q", "-b", "main"]);
        project.git(&["config", "user.name", "okf-rs e2e tests"]);
        project.git(&["config", "user.email", "e2e@example.invalid"]);
        project.git(&["config", "commit.gpgsign", "false"]);
        project.git(&["config", "core.autocrlf", "false"]);
        project.put(".gitignore", "/knowledge/\n/.okf-cache.json\n");
        project.commit("initial");
        project
    }

    fn put(&self, relative: &str, content: &str) {
        let path = self.path.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.path)
            .output()
            .expect("failed to run git");
        assert!(output.status.success(), "git {args:?} failed: {output:?}");
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn run(&self, args: &[&str]) -> Output {
        run(&self.path, args)
    }

    fn generate(&self, args: &[&str]) -> Output {
        let mut all = vec!["generate", "."];
        all.extend_from_slice(args);
        let output = self.run(&all);
        assert_success(&output, &all);
        output
    }

    fn concept(&self, id: &str) -> String {
        fs::read_to_string(self.path.join("knowledge").join(format!("{id}.md"))).unwrap()
    }

    /// Adds a human verification to a concept file, as a person would.
    fn verify(&self, id: &str) {
        let path = self.path.join("knowledge").join(format!("{id}.md"));
        let text = fs::read_to_string(&path).unwrap();
        let text = text.replacen(
            "\n---\n",
            "\nverified:\n  - by: human:reviewer\n    at: \"2026-06-01T09:00:00Z\"\n---\n",
            1,
        );
        fs::write(path, text).unwrap();
    }

    fn bundle(&self) -> std::collections::BTreeMap<String, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        files_under(&self.path.join("knowledge"), &mut files);
        files
    }
}

fn files_under(dir: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            files_under(&entry.path(), out);
        } else {
            out.insert(
                entry.path().display().to_string(),
                fs::read(entry.path()).unwrap(),
            );
        }
    }
}

/// §6.6 A: a renamed source file leaves tombstones that point to the new
/// concepts and keep `verified`, and no read command shows them.
#[test]
fn lifecycle_a_renamed_source_file_leaves_tombstones() {
    let project = GitProject::new();
    project.generate(&[]);
    project.verify("functions/src/util/helper");

    project.git(&["mv", "src/util.rs", "src/tools.rs"]);
    project.put("src/lib.rs", &LIB.replace("util", "tools"));
    project.commit("rename util to tools");
    let generate = project.generate(&[]);
    let out = stdout_of(&generate);
    assert!(
        out.contains("Retired 2 concepts gone from the source, kept as deprecated tombstones:"),
        "{out}"
    );

    let helper = project.concept("functions/src/util/helper");
    for expected in [
        "\nstatus: deprecated\nsuperseded_by: /functions/src/tools/helper.md\nx-okf-rs-retired: renamed\n",
        "\nverified:\n  - by: human:reviewer\n",
        "\n# Deprecated\n\n`helper` moved to [helper](",
    ] {
        assert!(helper.contains(expected), "missing {expected:?} in:\n{helper}");
    }
    assert!(project
        .concept("modules/src/util")
        .contains("\nsuperseded_by: /modules/src/tools.md\n"));
    assert!(project
        .concept("functions/src/tools/helper")
        .contains("x-okf-rs-source: src/tools.rs"));

    // Read commands leave tombstones out.
    let search = project.run(&["search", "helper"]);
    assert_success(&search, &["search"]);
    assert!(stdout_of(&search).contains("functions/src/tools/helper"));
    assert!(
        !stdout_of(&search).contains("util"),
        "{}",
        stdout_of(&search)
    );
    for args in [
        &["graph", "callers", "functions/src/util/helper"][..],
        &["explore", "functions/src/util/helper"][..],
    ] {
        let output = project.run(args);
        assert!(!output.status.success(), "{args:?} found a tombstone");
        assert!(
            stderr_of(&output).contains("no concept"),
            "{}",
            stderr_of(&output)
        );
    }
    let callers = project.run(&["graph", "callers", "functions/src/tools/helper"]);
    assert_success(&callers, &["graph callers"]);
    assert!(stdout_of(&callers).contains("functions/src/run"));
    let docs = project.run(&["docs", "--format", "markdown", "--output", "docs.md"]);
    assert_success(&docs, &["docs"]);
    let docs = fs::read_to_string(project.path.join("docs.md")).unwrap();
    assert!(!docs.contains("util"), "{docs}");

    // Tombstones are exempt from the orphan check.
    let validate = project.run(&["validate", "knowledge", "--ci"]);
    assert_success(&validate, &["validate --ci"]);
    assert!(
        stdout_of(&validate).contains("no issues found"),
        "{}",
        stdout_of(&validate)
    );
    let fresh = project.run(&["generate", ".", "--check-fresh"]);
    assert_success(&fresh, &["generate --check-fresh"]);

    let before = project.bundle();
    let again = project.generate(&[]);
    assert!(!stdout_of(&again).contains("Retired"));
    assert_eq!(project.bundle(), before, "a second run changed the bundle");
}

/// §6.6 B: a removed function becomes a tombstone without
/// `superseded_by`. When it comes back, it is restored, and `--prune`
/// deletes a tombstone and lists it.
#[test]
fn lifecycle_a_removed_function_is_retired_restored_and_pruned() {
    let project = GitProject::new();
    project.generate(&[]);
    project.verify("functions/src/extra");

    project.put("src/lib.rs", &LIB.replace("\npub fn extra() {}\n", ""));
    project.commit("remove extra");
    let retired = project.generate(&[]);
    assert!(stdout_of(&retired).contains("Retired 1 concept gone from the source"));
    let tombstone = project.concept("functions/src/extra");
    assert!(
        tombstone.contains("\nstatus: deprecated\nx-okf-rs-retired: removed\n"),
        "{tombstone}"
    );
    assert!(
        tombstone.contains("\nverified:\n  - by: human:reviewer\n"),
        "{tombstone}"
    );
    assert!(!tombstone.contains("superseded_by"), "{tombstone}");
    assert!(tombstone.ends_with(
        "\n# Deprecated\n\n`extra` is no longer in the source code. It was in `src/lib.rs`.\n"
    ));

    project.put("src/lib.rs", LIB);
    project.commit("bring extra back");
    let restored = project.generate(&[]);
    assert!(
        stdout_of(&restored).contains("Restored 1 tombstone whose concept is back:"),
        "{}",
        stdout_of(&restored)
    );
    let back = project.concept("functions/src/extra");
    for gone in ["status:", "superseded_by", "x-okf-rs-retired", "Deprecated"] {
        assert!(!back.contains(gone), "{gone} in:\n{back}");
    }
    assert!(
        back.contains("\nverified:\n  - by: human:reviewer\n"),
        "{back}"
    );

    project.put("src/lib.rs", &LIB.replace("\npub fn extra() {}\n", ""));
    project.commit("remove extra again");
    project.generate(&[]);
    let pruned = project.generate(&["--prune"]);
    let out = stdout_of(&pruned);
    assert!(
        out.contains("Deleted 1 file of concepts gone from the source (--prune):"),
        "{out}"
    );
    assert!(out.contains("functions/src/extra.md"), "{out}");
    assert!(!project
        .path
        .join("knowledge/functions/src/extra.md")
        .exists());
}

/// §6.6 C: a branch switch, a file that fails to parse, and a file newly
/// excluded from the scan retire nothing.
#[test]
fn lifecycle_nothing_is_retired_while_a_concept_may_only_be_absent() {
    let project = GitProject::new();
    project.put("src/hidden.rs", "pub fn hidden() {}\n");
    project.commit("add hidden");
    project.generate(&[]);
    let extra = project.concept("functions/src/extra");

    // A branch that lacks `extra`, made from before the bundle's commit.
    project.git(&["checkout", "-q", "-b", "side", "HEAD~1"]);
    project.put("src/lib.rs", &LIB.replace("\npub fn extra() {}\n", ""));
    project.commit("side without extra");
    let side = project.generate(&[]);
    assert!(
        !stdout_of(&side).contains("Retired"),
        "{}",
        stdout_of(&side)
    );
    assert!(
        stderr_of(&side).contains("which isn't an ancestor of HEAD"),
        "{}",
        stderr_of(&side)
    );
    assert_eq!(project.concept("functions/src/extra"), extra);

    // Back on main: `extra` is removed while another file fails to parse.
    project.git(&["checkout", "-q", "main"]);
    project.generate(&[]);
    project.put("src/lib.rs", &LIB.replace("\npub fn extra() {}\n", ""));
    project.put("src/broken.rs", "pub fn ok() {}\n\nfn (\n");
    let broken = project.generate(&[]);
    let err = stderr_of(&broken);
    assert!(
        err.contains("warning: src/broken.rs has a syntax error at line 3"),
        "{err}"
    );
    assert!(
        err.contains("nothing is retired after an incomplete scan"),
        "{err}"
    );
    assert_eq!(project.concept("functions/src/extra"), extra);

    // A file newly excluded from the scan keeps its concepts as they are.
    fs::remove_file(project.path.join("src/broken.rs")).unwrap();
    project.put("src/lib.rs", LIB);
    project.generate(&[]);
    let hidden = project.concept("functions/src/hidden/hidden");
    project.put(
        ".gitignore",
        "/knowledge/\n/.okf-cache.json\n/src/hidden.rs\n",
    );
    let excluded = project.generate(&[]);
    assert!(!stdout_of(&excluded).contains("Retired"));
    assert!(
        stderr_of(&excluded).contains("functions/src/hidden/hidden.md"),
        "{}",
        stderr_of(&excluded)
    );
    assert_eq!(project.concept("functions/src/hidden/hidden"), hidden);
}

/// §6.6: retiring a function whose body was edited by hand stops, and
/// `--discard-body-edits` lets it proceed.
#[test]
fn lifecycle_retiring_an_edited_body_stops_until_discarded() {
    let project = GitProject::new();
    project.generate(&[]);
    let path = project.path.join("knowledge/functions/src/extra.md");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{text}\nMy notes about extra.\n")).unwrap();
    project.put("src/lib.rs", &LIB.replace("\npub fn extra() {}\n", ""));
    project.commit("remove extra");

    let before = project.bundle();
    let stopped = project.run(&["generate", "."]);
    assert!(!stopped.status.success());
    let err = stderr_of(&stopped);
    assert!(
        err.contains("functions/src/extra.md\n  body: edited since okf-rs generated it"),
        "{err}"
    );
    assert_eq!(project.bundle(), before);

    let discarded = project.generate(&["--discard-body-edits"]);
    assert!(stdout_of(&discarded).contains("Retired 1 concept"));
    assert!(stdout_of(&discarded).contains("Overwrote 1 hand-edited body"));
    let tombstone = project.concept("functions/src/extra");
    assert!(!tombstone.contains("My notes"), "{tombstone}");
    assert!(
        tombstone.contains("x-okf-rs-retired: removed"),
        "{tombstone}"
    );
}

/// `--check-fresh` needs an existing bundle to compare against -- on a
/// project that's never been generated, it should fail with a clear
/// message pointing at `generate`, not report every file as "stale".
#[test]
fn standalone_binary_check_fresh_fails_clearly_with_no_existing_bundle() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let check = run(&project, &["generate", ".", "--check-fresh"]);
    assert!(!check.status.success());
    let err = stderr_of(&check);
    assert!(
        err.contains("generate"),
        "expected the error to point at running generate first: {err}"
    );
}

/// `okf-rs generate` inside a real git repository stamps the bundle
/// root's reproducibility metadata with the actual current `HEAD` —
/// `docs/improvement-plan-provenance-diff.md`'s Phase D.
#[test]
fn standalone_binary_generate_records_the_real_source_revision_in_a_git_repo() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(&project)
            .status()
            .expect("failed to run git");
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "okf-rs e2e tests"]);
    git(&["config", "user.email", "e2e@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c1"]);
    let head = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&project)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let generate = run(&project, &["generate", "."]);
    assert_success(&generate, &["generate"]);

    let root_index = fs::read_to_string(project.join("knowledge/index.md")).unwrap();
    // A revision of hex digits only could read as a number, so the YAML
    // writer may quote it.
    assert!(
        root_index.contains(&format!("\n  source_revision: {head}\n"))
            || root_index.contains(&format!("\n  source_revision: '{head}'\n")),
        "expected the real HEAD ({head}) in the root index: {root_index}"
    );
    assert!(root_index.contains("\nx-okf-rs-generator:\n  name: okf-rs\n"));
    assert!(root_index.starts_with("---\nokf_version: \"0.3\"\n"));
}

/// The regression test for the false-staleness risk `--check-fresh`'s own
/// design specifically guards against: a commit that moves `HEAD` without
/// touching the analyzed source tree at all (adding an unrelated file
/// outside `src/`) must not make an otherwise up-to-date bundle newly
/// report as stale, even though the bundle's own recorded
/// `source_revision` is now genuinely one commit behind `HEAD`.
#[test]
fn standalone_binary_check_fresh_ignores_an_unrelated_commit_moving_head() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(&project)
            .status()
            .expect("failed to run git");
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "okf-rs e2e tests"]);
    git(&["config", "user.email", "e2e@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c1"]);

    let generate = run(&project, &["generate", "."]);
    assert_success(&generate, &["generate"]);
    // Commit the bundle too, so it's genuinely "already committed at this
    // HEAD" the way a real project would have it.
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c2: commit the bundle"]);

    // Move HEAD with a commit that never touches src/ at all.
    fs::write(project.join("README.md"), "unrelated docs change\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "c3: unrelated docs change"]);

    let check = run(&project, &["generate", ".", "--check-fresh"]);
    assert_success(&check, &["generate --check-fresh"]);
    let out = stdout_of(&check);
    assert!(
        out.contains("Up to date"),
        "an unrelated commit moving HEAD must not be reported as staleness: {out}"
    );
}

/// `--check-fresh --enrich` is rejected up front, for the same reason as
/// `--check-determinism --enrich`: comparing against a freshly analyzed
/// (unenriched) bundle would flag every AI-written description as
/// spurious drift, not a real staleness signal.
#[test]
fn standalone_binary_check_fresh_rejects_enrich() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let check = run(&project, &["generate", ".", "--check-fresh", "--enrich"]);
    assert!(
        !check.status.success(),
        "expected --check-fresh --enrich to fail"
    );
    let err = stderr_of(&check);
    assert!(
        err.contains("--check-fresh") && err.contains("--enrich"),
        "unexpected stderr: {err}"
    );
}

/// `--check-determinism` and `--check-fresh` check different things and
/// can't both be requested in the same invocation.
#[test]
fn standalone_binary_rejects_check_determinism_and_check_fresh_together() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src/lib.rs"), "pub fn f() {}\n").unwrap();

    let check = run(
        &project,
        &["generate", ".", "--check-determinism", "--check-fresh"],
    );
    assert!(!check.status.success());
    let err = stderr_of(&check);
    assert!(
        err.contains("--check-determinism") && err.contains("--check-fresh"),
        "unexpected stderr: {err}"
    );
}

/// `okf-rs watch` regenerates the bundle once immediately on startup and
/// then blocks watching for filesystem changes. This test only exercises
/// that baseline regenerate — it starts the real subprocess, waits for
/// its startup + first-regenerate lines (bounded by a timeout so a
/// regression that hangs the command fails the test instead of the test
/// suite itself), then kills it.
#[test]
fn standalone_binary_watch_regenerates_the_bundle_on_startup() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    copy_repo_into(&project);

    let mut child = Command::new(bin_path())
        .args(["watch", "."])
        .current_dir(&project)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn `okf-rs watch`");

    let stdout = child.stdout.take().expect("child stdout was not piped");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(line) => {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mut lines = Vec::new();
    for _ in 0..2 {
        match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(line) => lines.push(line),
            Err(_) => break,
        }
    }

    let _ = child.kill();
    let _ = child.wait();

    assert!(
        lines.iter().any(|l| l.contains("Watching")),
        "expected a startup message, got: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("Regenerated") && l.contains("concepts")),
        "expected the baseline regenerate to be reported, got: {lines:?}"
    );
    assert!(project.join("knowledge/index.md").exists());
}

/// A minimal, single-endpoint OpenAI-compatible mock server: reads one
/// HTTP/1.1 request off each accepted connection, ignores everything
/// about it except that it arrived, and replies with a canned
/// `chat.completions`-shaped JSON body — enough for `okf-rs generate
/// --enrich` to point its `--enrich-base-url` at, without a real network
/// call or a real LLM in the test environment.
/// Reads one HTTP/1.1 request off `stream` far enough to get its body
/// (headers up to the blank line, then exactly `Content-Length` bytes)
/// and discards it — shared by every mock OpenAI-compatible endpoint
/// below, which only differ in what JSON they reply with.
fn read_http_request_body(stream: &TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        if line.trim_end().is_empty() {
            break;
        }
        if let Some(value) = line.trim_end().strip_prefix("Content-Length: ") {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    let _ = reader.read_exact(&mut body);
}

/// Writes a well-formed `200 OK` HTTP/1.1 response carrying `payload` as
/// its JSON body.
fn write_json_response(mut stream: &TcpStream, payload: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    let _ = stream.write_all(response.as_bytes());
}

fn start_mock_enrich_server(reply_content: &'static str) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let request_count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&request_count);

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            counter.fetch_add(1, Ordering::SeqCst);
            read_http_request_body(&stream);
            let payload =
                format!(r#"{{"choices":[{{"message":{{"content":"{reply_content}"}}}}]}}"#);
            write_json_response(&stream, &payload);
        }
    });

    (format!("http://127.0.0.1:{port}/v1"), request_count)
}

/// A mock `/embeddings` endpoint replying with the same fixed vector for
/// every request, regardless of `input` — enough for an end-to-end smoke
/// test of the CLI's `search --semantic` wiring (real ranking behavior
/// against varying inputs is already covered by `okf-enrich`/`okf-query`'s
/// own unit tests, which use a keyed mock).
fn start_mock_embedding_server() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let request_count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&request_count);

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            counter.fetch_add(1, Ordering::SeqCst);
            read_http_request_body(&stream);
            write_json_response(&stream, r#"{"data":[{"embedding":[1.0,0.0,0.0]}]}"#);
        }
    });

    (format!("http://127.0.0.1:{port}/v1"), request_count)
}

/// `okf-rs generate --enrich` fills in missing function/module
/// descriptions via an OpenAI-compatible endpoint, and a second run
/// against the same output reuses them from the bundle already on disk
/// instead of re-querying the (mock) endpoint.
#[test]
fn standalone_binary_generate_enrich_fills_descriptions_and_a_second_run_reuses_them() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src/lib.rs"),
        "pub fn undocumented() -> i32 {\n    1\n}\n",
    )
    .unwrap();

    let (base_url, request_count) = start_mock_enrich_server("a generated description");
    let enrich_args = [
        "generate",
        ".",
        "--enrich",
        "--enrich-base-url",
        &base_url,
        "--enrich-model",
        "test-model",
    ];

    // The tiny fixture above has two enrichable concepts: the `src/lib.rs`
    // Module, and the `undocumented` Function (no manifest, so no Package).
    let first = run(&project, &enrich_args);
    assert_success(&first, &["generate --enrich"]);
    let first_out = stdout_of(&first);
    assert!(first_out.contains("Enriched 2 concepts (2 generated, 0 reused"));
    assert_eq!(request_count.load(Ordering::SeqCst), 2);

    let bundle_file = project.join("knowledge/functions/src/undocumented.md");
    let content = fs::read_to_string(&bundle_file).unwrap();
    assert!(content.contains("description: a generated description"));

    // A second run: the concepts still have no doc comment in source, but
    // the bundle written above already carries a description for both,
    // so they must be reused rather than triggering another mock-server
    // call.
    let second = run(&project, &enrich_args);
    assert_success(&second, &["generate --enrich (second run)"]);
    let second_out = stdout_of(&second);
    assert!(second_out.contains("Enriched 2 concepts (0 generated, 2 reused"));
    assert_eq!(
        request_count.load(Ordering::SeqCst),
        2,
        "the second run should not have queried the enrichment endpoint again"
    );

    let validate = run(&project, &["validate", "--project", "."]);
    assert_success(&validate, &["validate"]);
    assert!(stdout_of(&validate).contains("no issues found"));
}

/// `--enrich` without an endpoint configured (no `--enrich-base-url`/
/// `--enrich-model`, no matching env var) is a clear, non-zero-exit
/// error naming both the flag and its env var fallback — not a panic or
/// an opaque network error from a client that was never configured.
#[test]
fn standalone_binary_generate_enrich_without_an_endpoint_is_a_clear_error() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path();
    fs::write(project.join("lib.rs"), "pub fn f() {}\n").unwrap();

    let result = Command::new(bin_path())
        .args(["generate", ".", "--enrich"])
        .current_dir(project)
        .env_remove("OKF_ENRICH_BASE_URL")
        .env_remove("OKF_ENRICH_MODEL")
        .output()
        .unwrap();
    assert!(!result.status.success());
    let stderr = stderr_of(&result);
    assert!(stderr.contains("--enrich-base-url"));
    assert!(stderr.contains("OKF_ENRICH_BASE_URL"));
}

/// A late `--enrich` failure (the endpoint is configured but unreachable,
/// so it fails partway through — after analysis, and potentially after
/// enriching some concepts already) must not discard the analysis work
/// that already happened: the bundle is still written to disk from
/// whatever `result.concepts` ended up with, and only the exit code and
/// stderr report the enrichment failure.
#[test]
fn standalone_binary_generate_enrich_endpoint_failure_still_writes_the_bundle() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src/lib.rs"),
        "pub fn undocumented() -> i32 {\n    1\n}\n",
    )
    .unwrap();

    // A `127.0.0.1` port nothing is listening on: connection refused, the
    // same shape of failure a real unreachable/misconfigured endpoint
    // would produce.
    let result = Command::new(bin_path())
        .args([
            "generate",
            ".",
            "--enrich",
            "--enrich-base-url",
            "http://127.0.0.1:1/v1",
            "--enrich-model",
            "test-model",
        ])
        .current_dir(&project)
        .output()
        .unwrap();

    assert!(!result.status.success());

    let bundle_file = project.join("knowledge/functions/src/undocumented.md");
    assert!(
        bundle_file.exists(),
        "the analysis result must still be written even though enrichment failed"
    );
    let content = fs::read_to_string(&bundle_file).unwrap();
    assert!(!content.contains("description:"));

    assert!(project.join(".okf-cache.json").exists());
}

/// `okf-rs suggest-links` builds on `--enrich`: after descriptions exist
/// (via `generate --enrich`), it finds full-text-search candidates with
/// no existing relationship and asks the (mock) endpoint whether each
/// looks like a genuinely missing link.
#[test]
fn standalone_binary_suggest_links_reports_a_suggestion_from_the_endpoint() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src/lib.rs"),
        "pub fn verify_token() -> bool {\n    true\n}\n\npub fn decode_jwt() -> i32 {\n    0\n}\n",
    )
    .unwrap();

    // Step 1: populate descriptions so there's something for full-text
    // search to match candidates on.
    let (describe_url, _) = start_mock_enrich_server("handles authentication tokens");
    let generate = run(
        &project,
        &[
            "generate",
            ".",
            "--enrich",
            "--enrich-base-url",
            &describe_url,
            "--enrich-model",
            "test-model",
        ],
    );
    assert_success(&generate, &["generate --enrich"]);

    // Step 2: suggest-links, against a second mock endpoint that always
    // says the candidate pair looks related.
    let (suggest_url, suggest_requests) = start_mock_enrich_server("these likely belong together");
    let suggest = run(
        &project,
        &[
            "suggest-links",
            "--project",
            ".",
            "--enrich-base-url",
            &suggest_url,
            "--enrich-model",
            "test-model",
        ],
    );
    assert_success(&suggest, &["suggest-links"]);
    let out = stdout_of(&suggest);
    assert!(out.contains("these likely belong together"));
    assert!(
        suggest_requests.load(Ordering::SeqCst) > 0,
        "expected at least one candidate to be judged"
    );
}

/// `okf-rs search --semantic` ranks concepts by embedding-cosine
/// similarity instead of lexical/exact matching. End-to-end smoke test
/// against a mock `/embeddings` endpoint: only a described concept is
/// ever embedded and returned, and an undescribed concept never shows up
/// (real ranking-order behavior is covered by `okf-enrich`/`okf-query`'s
/// own unit tests against a keyed mock). Descriptions are hand-written
/// directly into the generated bundle (rather than via `--enrich`)
/// specifically so only one of the two concepts ends up described.
#[test]
fn standalone_binary_search_semantic_ranks_by_embedding_similarity() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src/lib.rs"),
        "pub fn verify_token() -> bool {\n    true\n}\n\npub fn undescribed() -> i32 {\n    0\n}\n",
    )
    .unwrap();

    let generate = run(&project, &["generate", "."]);
    assert_success(&generate, &["generate"]);

    let verify_token_path = project.join("knowledge/functions/src/verify_token.md");
    let content = fs::read_to_string(&verify_token_path).unwrap();
    let with_description = content.replacen(
        "---\n",
        "---\ndescription: Verifies a signed authentication token.\n",
        1,
    );
    fs::write(&verify_token_path, with_description).unwrap();

    let (embed_url, embed_requests) = start_mock_embedding_server();
    let search = run(
        &project,
        &[
            "search",
            "authentication",
            "--project",
            ".",
            "--semantic",
            "--enrich-base-url",
            &embed_url,
            "--enrich-model",
            "test-embedding-model",
        ],
    );
    assert_success(&search, &["search --semantic"]);
    let out = stdout_of(&search);
    assert!(out.contains("verify_token"));
    assert!(
        !out.contains("undescribed"),
        "an undescribed concept must never be embedded or returned: {out}"
    );
    assert!(
        embed_requests.load(Ordering::SeqCst) > 0,
        "expected at least one embedding request"
    );

    // `--ranked` and `--semantic` are mutually exclusive.
    let conflict = run(
        &project,
        &["search", "x", "--project", ".", "--ranked", "--semantic"],
    );
    assert!(!conflict.status.success());
}

/// Commands that read an existing bundle fail with a clear, non-zero-exit
/// error (rather than a panic or opaque I/O error) when `generate` hasn't
/// been run yet.
#[test]
fn standalone_binary_reports_a_clear_error_when_no_bundle_exists_yet() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path();
    fs::write(project.join("src.rs"), "pub fn f() {}\n").unwrap();

    let search = run(project, &["search", "anything", "--project", "."]);
    assert!(!search.status.success());
    assert!(stderr_of(&search).contains("okf-rs generate"));

    let validate = run(project, &["validate", "--project", "."]);
    assert!(!validate.status.success());

    let callers = run(
        project,
        &["graph", "callers", "functions/anything", "--project", "."],
    );
    assert!(!callers.status.success());
    assert!(stderr_of(&callers).contains("okf-rs generate"));
}

/// Writes the small Rust project `graph plan-change`'s golden test runs
/// against: `login` (public) calls `authenticate` (public), which calls
/// `verify_password`; `test_login` (matched by `symbol_pattern`),
/// `handle_callback` (another module), and
/// `tests::login_accepts_a_known_user` (a `#[test]` in a `#[cfg(test)]`
/// module, matched by `tag` through the Rust extractor's test tag) call
/// `login`; `tests/login.rs`'s `login_flow` (matched by `path_segment`)
/// calls it too. Written from the test rather than checked in, so this
/// repo's own bundle never picks up the fixture's `Cargo.toml` as a
/// package.
fn write_plan_change_fixture(project: &Path) {
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"plan-change-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("src/lib.rs", "pub mod auth;\npub mod oauth;\n"),
        (
            "src/auth.rs",
            "pub fn authenticate(user: &str) -> bool {\n    verify_password(user)\n}\n\nfn verify_password(user: &str) -> bool {\n    !user.is_empty()\n}\n\npub fn login(user: &str) -> bool {\n    authenticate(user)\n}\n\nfn test_login() {\n    login(\"alice\");\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn login_accepts_a_known_user() {\n        let ok = super::login(\"carol\");\n        assert!(ok);\n    }\n}\n",
        ),
        (
            "src/oauth.rs",
            "pub fn handle_callback(user: &str) -> bool {\n    crate::auth::login(user)\n}\n",
        ),
        (
            "tests/login.rs",
            "fn login_flow() {\n    plan_change_fixture::auth::login(\"bob\");\n}\n",
        ),
    ];
    for (relative, content) in files {
        let path = project.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

/// `graph plan-change` end to end: JSON output byte-identical to the
/// reviewed golden file (spec §4.1.9), deterministic across runs, a text
/// rendering, `okf.toml`'s `[plan_change]` table honored, and the two
/// error cases (unknown id with candidates, structural id).
#[test]
fn graph_plan_change_matches_the_golden_file() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("fixture");
    write_plan_change_fixture(&project);

    let generate = run(&project, &["generate", "."]);
    assert_success(&generate, &["generate"]);

    let target = "functions/src/auth/authenticate";
    let args = ["graph", "plan-change", target, "--project", "."];
    let first = run(&project, &args);
    assert_success(&first, &args);
    // A checkout with `core.autocrlf` may hand the golden file back with
    // CRLF line endings; the contract is the content, not the platform's
    // line terminator.
    let golden =
        fs::read_to_string(repo_root().join("tests/fixtures/plan-change/authenticate.json"))
            .unwrap()
            .replace("\r\n", "\n");
    assert_eq!(stdout_of(&first).replace("\r\n", "\n"), golden);

    let second = run(&project, &args);
    assert_eq!(stdout_of(&first), stdout_of(&second));

    let text = run(
        &project,
        &[
            "graph",
            "plan-change",
            target,
            "--project",
            ".",
            "--format",
            "text",
        ],
    );
    assert_success(&text, &["graph plan-change --format text"]);
    assert!(stdout_of(&text).starts_with(&format!("Change plan for {target} (Function)")));

    fs::write(
        project.join("okf.toml"),
        "output = \"knowledge\"\n\n[plan_change]\nboundary_terms = [\"oauth\"]\nlarge_blast_radius = 2\n",
    )
    .unwrap();
    let configured = run(&project, &args);
    assert_success(&configured, &args);
    let configured_out = stdout_of(&configured);
    assert!(configured_out.contains("\"signal\": \"auth_boundary\""));
    assert!(configured_out.contains("module(s) matching a boundary term: modules/src/oauth"));
    assert!(configured_out.contains("(threshold 2)"));

    // Right symbol, wrong path: rejected rather than guessed, with the
    // real id offered as a candidate.
    let unknown = run(
        &project,
        &[
            "graph",
            "plan-change",
            "functions/auth/authenticate",
            "--project",
            ".",
        ],
    );
    assert!(!unknown.status.success());
    let unknown_err = stderr_of(&unknown);
    assert!(unknown_err.contains("no concept with id `functions/auth/authenticate`"));
    assert!(unknown_err.contains(target));

    let structural = run(
        &project,
        &["graph", "plan-change", "modules/src/auth", "--project", "."],
    );
    assert!(!structural.status.success());
    assert!(stderr_of(&structural).contains("is a Module concept"));
}

/// `[agents] protocol = true` adds the OKF development-protocol directive
/// to the generated `AGENTS.md` section, and survives repeated `init` runs
/// (`init` rewrites only `okf.toml`'s `output` line). Without the flag the
/// directive is absent.
#[test]
fn init_writes_the_protocol_directive_only_when_opted_in() {
    let workspace = tempfile::tempdir().unwrap();
    let project = workspace.path().join("fixture");
    write_plan_change_fixture(&project);

    let plain = run(&project, &["init", "."]);
    assert_success(&plain, &["init"]);
    let agents = fs::read_to_string(project.join("AGENTS.md")).unwrap();
    assert!(!agents.contains("OKF development protocol"));

    fs::write(
        project.join("okf.toml"),
        "output = \"knowledge\"\n\n[agents]\nprotocol = true\n",
    )
    .unwrap();
    for _ in 0..2 {
        let opted_in = run(&project, &["init", "."]);
        assert_success(&opted_in, &["init"]);
    }
    let agents = fs::read_to_string(project.join("AGENTS.md")).unwrap();
    assert_eq!(agents.matches("OKF development protocol").count(), 1);
    assert!(agents.contains("okf-rs graph plan-change <id>"));
    let config = fs::read_to_string(project.join("okf.toml")).unwrap();
    assert!(config.contains("[agents]\nprotocol = true"));
}
