//! Minimal, best-effort git helpers shared by every caller that wants to
//! stamp an artifact with *which commit produced it* — currently just
//! [`head_revision`], used by `okf-generator`'s bundle-root reproducibility
//! metadata (see `ROADMAP.md`'s "Artifact-level reproducibility metadata"
//! item). Deliberately separate from `okf-cli`'s own git shell-outs
//! (`WorktreeCheckout`, `git_repo_root`): those exist to check out and
//! compare *other* refs for `diff`/`impact`/`review`, a materially
//! different job from "what commit is the working tree at right now,"
//! and living here lets both `okf-cli` and `okf-watch` share one
//! implementation instead of each shelling out to `git` independently.

use std::path::Path;
use std::process::{Command, Stdio};

/// The commit `HEAD` currently points to at `project_root`, or `None` if
/// `project_root` isn't inside a git repository (or `git` itself isn't
/// available) — never an error, since reproducibility metadata is
/// best-effort: its absence means "unknown," not "invalid," the same
/// posture every other optional provenance field in this project already
/// takes. Says nothing about whether the working tree is clean; the
/// commit is still meaningful (and still recorded) even with local
/// modifications on top of it — see `ROADMAP.md` for why this doesn't
/// try to detect or gate on that.
pub fn head_revision(project_root: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(project_root)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let revision = String::from_utf8(output.stdout).ok()?;
    let revision = revision.trim();
    if revision.is_empty() {
        None
    } else {
        Some(revision.to_string())
    }
}

/// When each source file last changed, for `generated.at`
/// (`docs/migration-okf-03.md`, D5):
///
/// 1. a file tracked by git with no uncommitted changes: the committer
///    date of the last commit that touched it;
/// 2. otherwise `SOURCE_DATE_EPOCH`, when it is set;
/// 3. otherwise `now`, which the caller reads once per run.
///
/// On a clean checkout this never uses the clock, so the output is
/// reproducible.
#[derive(Debug, Clone)]
pub struct ChangeClock {
    project_root: Option<std::path::PathBuf>,
    now: chrono::DateTime<chrono::Utc>,
    source_date_epoch: Option<chrono::DateTime<chrono::Utc>>,
}

impl ChangeClock {
    /// The clock for the project at `project_root`. Reads
    /// `SOURCE_DATE_EPOCH` from the environment.
    pub fn new(project_root: &Path, now: chrono::DateTime<chrono::Utc>) -> Self {
        ChangeClock {
            project_root: Some(project_root.to_path_buf()),
            now,
            source_date_epoch: source_date_epoch_from_env(),
        }
    }

    /// [`ChangeClock::new`] with the current time, read once here: the
    /// clock one `generate` run uses for every concept.
    pub fn starting_now(project_root: &Path) -> Self {
        ChangeClock::new(project_root, chrono::Utc::now())
    }

    /// A clock without git history or environment: every file changed at
    /// `now`. For tests and for concepts with no project behind them.
    pub fn fixed(now: chrono::DateTime<chrono::Utc>) -> Self {
        ChangeClock {
            project_root: None,
            now,
            source_date_epoch: None,
        }
    }

    /// This clock with `SOURCE_DATE_EPOCH` replaced by `epoch`.
    pub fn with_source_date_epoch(mut self, epoch: Option<chrono::DateTime<chrono::Utc>>) -> Self {
        self.source_date_epoch = epoch;
        self
    }

    /// The time for a file whose commit time isn't usable.
    pub fn fallback(&self) -> chrono::DateTime<chrono::Utc> {
        self.source_date_epoch.unwrap_or(self.now)
    }

    /// The change time of each of `files`, paths relative to the project
    /// root. Every file gets a time.
    pub fn change_times(
        &self,
        files: &[&str],
    ) -> std::collections::HashMap<String, chrono::DateTime<chrono::Utc>> {
        let mut times: std::collections::HashMap<String, chrono::DateTime<chrono::Utc>> = files
            .iter()
            .map(|file| (file.to_string(), self.fallback()))
            .collect();
        let Some(root) = &self.project_root else {
            return times;
        };
        let committed = committed_times(root, files);
        for (file, time) in committed {
            times.insert(file, time);
        }
        times
    }
}

/// `SOURCE_DATE_EPOCH` (seconds since the Unix epoch), when it is set to a
/// valid number.
fn source_date_epoch_from_env() -> Option<chrono::DateTime<chrono::Utc>> {
    let seconds: i64 = std::env::var("SOURCE_DATE_EPOCH")
        .ok()?
        .trim()
        .parse()
        .ok()?;
    chrono::DateTime::from_timestamp(seconds, 0)
}

/// The last commit time of each of `files` that is tracked and has no
/// uncommitted changes. Files git can't answer for are left out.
fn committed_times(
    root: &Path,
    files: &[&str],
) -> std::collections::HashMap<String, chrono::DateTime<chrono::Utc>> {
    use std::collections::{HashMap, HashSet};
    use std::io::Read;

    let mut found = HashMap::new();
    let Some(prefix) = git_output(root, &["rev-parse", "--show-prefix"]) else {
        return found;
    };
    let prefix = prefix.trim_end_matches(['\n', '\r']).to_string();
    // Files with uncommitted changes, or untracked: their commit time
    // doesn't describe their content. Paths here are repository-relative.
    let Some(status) = git_output(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
            "--",
            ".",
        ],
    ) else {
        return found;
    };
    let dirty: HashSet<String> = status
        .split('\0')
        .filter(|entry| entry.len() > 3)
        .filter_map(|entry| entry[3..].strip_prefix(prefix.as_str()).map(str::to_string))
        .collect();
    let mut wanted: HashSet<&str> = files
        .iter()
        .copied()
        .filter(|file| !dirty.contains(*file))
        .collect();
    if wanted.is_empty() {
        return found;
    }

    // One walk of the history, newest first: the first commit that names a
    // file is its last change. Stops as soon as every file is found. A
    // merge names the files it changed from every parent (`-c`, the same
    // as `--diff-merges=combined`), such as a conflict resolution, which
    // is when `git log -1 -- <file>` reports the merge too. Without it, a
    // merge names no file.
    let Ok(mut child) = Command::new("git")
        .args([
            "-c",
            "core.quotepath=off",
            "log",
            "-c",
            "--format=%x01%cI",
            "--name-only",
            "--relative",
            "--no-renames",
            "-z",
            "HEAD",
        ])
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return found;
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        return found;
    };
    let mut pending: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut current: Option<chrono::DateTime<chrono::Utc>> = None;
    'read: loop {
        let read = match stdout.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        pending.extend_from_slice(&buffer[..read]);
        while let Some(end) = pending.iter().position(|&b| b == 0) {
            let token: Vec<u8> = pending.drain(..=end).collect();
            let token = String::from_utf8_lossy(&token[..token.len() - 1]);
            let token = token.trim_start_matches(['\n', '\r']);
            if let Some(date) = token.strip_prefix('\u{1}') {
                current = chrono::DateTime::parse_from_rfc3339(date.trim())
                    .ok()
                    .map(|date| date.with_timezone(&chrono::Utc));
            } else if !token.is_empty() {
                if let (Some(time), true) = (current, wanted.remove(token)) {
                    found.insert(token.to_string(), time);
                    if wanted.is_empty() {
                        break 'read;
                    }
                }
            }
        }
    }
    drop(stdout);
    let _ = child.kill();
    let _ = child.wait();
    found
}

/// Whether `revision` is an ancestor of `HEAD` at `project_root` (a
/// commit is its own ancestor). `None` when git can't tell: no
/// repository, no `HEAD`, or a revision git doesn't know, such as one from
/// rewritten or unfetched history. `generate` retires concepts only when
/// this is `Some(true)` for the revision the bundle was generated from
/// (`docs/migration-okf-03.md`, D6).
pub fn is_ancestor(project_root: &Path, revision: &str) -> Option<bool> {
    // An option-like revision would be read as a flag.
    if revision.is_empty() || revision.starts_with('-') {
        return None;
    }
    let status = Command::new("git")
        .args(["merge-base", "--is-ancestor", revision, "HEAD"])
        .current_dir(project_root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    match status.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// The files renamed between `revision` and the working tree, as
/// `old path -> new path`, both relative to `project_root`. A rename
/// staged with `git mv` counts; a file moved without telling git doesn't,
/// since git sees only the old path disappear. Renames git detects by
/// content (`--find-renames`) count too. `None` when git can't answer.
pub fn renamed_files(
    project_root: &Path,
    revision: &str,
) -> Option<std::collections::HashMap<String, String>> {
    if revision.is_empty() || revision.starts_with('-') {
        return None;
    }
    let output = git_output(
        project_root,
        &[
            "-c",
            "core.quotepath=off",
            "diff",
            "--no-ext-diff",
            "--find-renames",
            "--name-status",
            "-z",
            "--relative",
            revision,
            "--",
        ],
    )?;
    let mut renames = std::collections::HashMap::new();
    let mut tokens = output.split('\0');
    while let Some(status) = tokens.next() {
        let status = status.trim_start_matches(['\n', '\r']);
        if status.is_empty() {
            continue;
        }
        if status.starts_with('R') || status.starts_with('C') {
            let (Some(from), Some(to)) = (tokens.next(), tokens.next()) else {
                break;
            };
            if status.starts_with('R') {
                renames.insert(from.to_string(), to.to_string());
            }
        } else {
            tokens.next();
        }
    }
    Some(renames)
}

/// The stdout of `git <args>` run in `dir`, when it succeeds.
fn git_output(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;

    fn utc(text: &str) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&chrono::Utc)
    }

    fn commit_at(dir: &Path, message: &str, date: &str) {
        let status = StdCommand::new("git")
            .args(["commit", "-q", "-m", message])
            .env("GIT_COMMITTER_DATE", date)
            .env("GIT_AUTHOR_DATE", date)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn change_times_use_the_last_commit_then_the_epoch_then_now() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]);
        git(dir.path(), &["config", "user.name", "okf-rs tests"]);
        git(
            dir.path(),
            &["config", "user.email", "tests@example.invalid"],
        );
        git(dir.path(), &["config", "commit.gpgsign", "false"]);
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.rs"), "a").unwrap();
        std::fs::write(dir.path().join("src/b.rs"), "b").unwrap();
        git(dir.path(), &["add", "-A"]);
        commit_at(dir.path(), "c1", "2026-01-01T10:00:00+02:00");
        std::fs::write(dir.path().join("src/b.rs"), "b2").unwrap();
        git(dir.path(), &["add", "-A"]);
        commit_at(dir.path(), "c2", "2026-02-01T00:00:00Z");
        // Uncommitted edit, and an untracked file.
        std::fs::write(dir.path().join("src/a.rs"), "a2").unwrap();
        std::fs::write(dir.path().join("src/new.rs"), "n").unwrap();
        std::fs::write(dir.path().join("src/c.rs"), "c").unwrap();
        git(dir.path(), &["add", "src/c.rs"]);
        git(dir.path(), &["commit", "-q", "-m", "c3"]);
        git(dir.path(), &["checkout", "-q", "src/a.rs"]);

        let now = utc("2030-01-01T00:00:00Z");
        let clock = ChangeClock::new(dir.path(), now).with_source_date_epoch(None);
        let times = clock.change_times(&["src/a.rs", "src/b.rs", "src/new.rs"]);
        assert_eq!(times["src/a.rs"], utc("2026-01-01T08:00:00Z"));
        assert_eq!(times["src/b.rs"], utc("2026-02-01T00:00:00Z"));
        assert_eq!(times["src/new.rs"], now);

        std::fs::write(dir.path().join("src/b.rs"), "dirty").unwrap();
        let epoch = utc("2029-06-01T00:00:00Z");
        let clock = clock.with_source_date_epoch(Some(epoch));
        let times = clock.change_times(&["src/a.rs", "src/b.rs"]);
        assert_eq!(times["src/a.rs"], utc("2026-01-01T08:00:00Z"));
        assert_eq!(times["src/b.rs"], epoch);
    }

    #[test]
    fn a_conflict_resolved_in_a_merge_dates_from_the_merge() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.name", "okf-rs tests"]);
        git(root, &["config", "user.email", "tests@example.invalid"]);
        git(root, &["config", "commit.gpgsign", "false"]);
        git(root, &["config", "core.autocrlf", "false"]);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.rs"), "a\n").unwrap();
        std::fs::write(root.join("src/b.rs"), "b\n").unwrap();
        git(root, &["add", "-A"]);
        commit_at(root, "init", "2026-12-01T00:00:00Z");
        git(root, &["checkout", "-q", "-b", "side"]);
        std::fs::write(root.join("src/a.rs"), "side\n").unwrap();
        std::fs::write(root.join("src/b.rs"), "b side\n").unwrap();
        git(root, &["add", "-A"]);
        commit_at(root, "side", "2026-12-02T00:00:00Z");
        git(root, &["checkout", "-q", "main"]);
        std::fs::write(root.join("src/a.rs"), "main\n").unwrap();
        git(root, &["add", "-A"]);
        commit_at(root, "main", "2026-12-03T00:00:00Z");
        // Conflicts on a.rs; b.rs merges cleanly from `side`.
        let _ = StdCommand::new("git")
            .args(["merge", "-q", "side"])
            .current_dir(root)
            .output()
            .unwrap();
        std::fs::write(root.join("src/a.rs"), "resolved\n").unwrap();
        git(root, &["add", "-A"]);
        commit_at(root, "merge", "2026-12-05T00:00:00Z");

        let clock =
            ChangeClock::new(root, utc("2030-01-01T00:00:00Z")).with_source_date_epoch(None);
        let times = clock.change_times(&["src/a.rs", "src/b.rs"]);
        assert_eq!(times["src/a.rs"], utc("2026-12-05T00:00:00Z"));
        assert_eq!(times["src/b.rs"], utc("2026-12-02T00:00:00Z"));
    }

    #[test]
    fn a_clock_without_a_repository_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let now = utc("2030-01-01T00:00:00Z");
        let clock = ChangeClock::new(dir.path(), now).with_source_date_epoch(None);
        assert_eq!(clock.change_times(&["a.rs"])["a.rs"], now);
        assert_eq!(ChangeClock::fixed(now).change_times(&["a.rs"])["a.rs"], now);
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = StdCommand::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .expect("failed to run git");
        assert!(status.success(), "git {args:?} failed");
    }

    #[test]
    fn none_outside_a_git_repository() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(head_revision(dir.path()), None);
        assert_eq!(is_ancestor(dir.path(), "HEAD"), None);
        assert_eq!(renamed_files(dir.path(), "HEAD"), None);
    }

    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.name", "okf-rs tests"]);
        git(root, &["config", "user.email", "tests@example.invalid"]);
        git(root, &["config", "commit.gpgsign", "false"]);
        git(root, &["config", "core.autocrlf", "false"]);
        dir
    }

    fn head(root: &Path) -> String {
        head_revision(root).unwrap()
    }

    #[test]
    fn ancestry_follows_the_history_of_head() {
        let dir = repository();
        let root = dir.path();
        std::fs::write(root.join("a.rs"), "a\n").unwrap();
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", "c1"]);
        let first = head(root);
        assert_eq!(is_ancestor(root, &first), Some(true));

        git(root, &["checkout", "-q", "-b", "side"]);
        std::fs::write(root.join("b.rs"), "b\n").unwrap();
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", "side"]);
        let side = head(root);
        assert_eq!(is_ancestor(root, &first), Some(true));

        git(root, &["checkout", "-q", "main"]);
        assert_eq!(is_ancestor(root, &side), Some(false));
        assert_eq!(
            is_ancestor(root, "0123456789abcdef0123456789abcdef01234567"),
            None
        );
        assert_eq!(is_ancestor(root, "--all"), None);
    }

    #[test]
    fn renamed_files_include_staged_renames_relative_to_the_project() {
        let dir = repository();
        let root = dir.path();
        let project = root.join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        let body = "pub fn one() {}\npub fn two() {}\npub fn three() {}\n";
        std::fs::write(project.join("src/old.rs"), body).unwrap();
        std::fs::write(project.join("src/moved.rs"), format!("{body}// moved\n")).unwrap();
        std::fs::write(project.join("src/kept.rs"), "kept\n").unwrap();
        std::fs::write(project.join("src/deleted.rs"), "deleted\n").unwrap();
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", "c1"]);
        let first = head(root);

        // Committed rename.
        git(&project, &["mv", "src/old.rs", "src/new.rs"]);
        git(root, &["commit", "-q", "-m", "rename"]);
        // Staged, not committed.
        git(&project, &["mv", "src/moved.rs", "src/elsewhere.rs"]);
        std::fs::remove_file(project.join("src/deleted.rs")).unwrap();

        let renames = renamed_files(&project, &first).unwrap();
        assert_eq!(renames.len(), 2, "{renames:?}");
        assert_eq!(renames["src/old.rs"], "src/new.rs");
        assert_eq!(renames["src/moved.rs"], "src/elsewhere.rs");
    }

    #[test]
    fn some_the_current_head_sha_inside_a_real_repository() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]);
        git(dir.path(), &["config", "user.name", "okf-rs tests"]);
        git(
            dir.path(),
            &["config", "user.email", "tests@example.invalid"],
        );
        git(dir.path(), &["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.path().join("f"), "x").unwrap();
        git(dir.path(), &["add", "-A"]);
        git(dir.path(), &["commit", "-q", "-m", "c1"]);

        let expected = StdCommand::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(dir.path())
            .output()
            .unwrap()
            .stdout;
        let expected = String::from_utf8(expected).unwrap().trim().to_string();

        assert_eq!(head_revision(dir.path()), Some(expected));
    }

    #[test]
    fn none_in_a_freshly_initialized_repo_with_no_commits_yet() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]);
        assert_eq!(head_revision(dir.path()), None);
    }

    #[test]
    fn still_returns_the_head_sha_when_the_working_tree_is_dirty() {
        // The commit is still meaningful with local modifications on top
        // of it -- see this module's own docs for why this deliberately
        // doesn't try to detect or gate on dirtiness.
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]);
        git(dir.path(), &["config", "user.name", "okf-rs tests"]);
        git(
            dir.path(),
            &["config", "user.email", "tests@example.invalid"],
        );
        git(dir.path(), &["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.path().join("f"), "x").unwrap();
        git(dir.path(), &["add", "-A"]);
        git(dir.path(), &["commit", "-q", "-m", "c1"]);

        // Dirty the working tree without committing.
        std::fs::write(dir.path().join("f"), "y").unwrap();

        assert!(head_revision(dir.path()).is_some());
    }
}
