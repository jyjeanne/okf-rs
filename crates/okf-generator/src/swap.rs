//! Build, check, then swap (`docs/migration-okf-03.md`, D12 rule 5).
//!
//! The new bundle is built in `.<name>.okf-rs-staging` next to the output,
//! checked, and renamed into place: the output becomes
//! `.<name>.okf-rs-previous`, the staging directory becomes the output,
//! and the previous directory is deleted. Killed at any point, the output
//! is the old bundle or the new one, and [`recover`] tidies up what is
//! left on the next run. A marker file inside the staging directory tells
//! [`recover`] that the output is the new bundle, not a directory that
//! something else created after a kill.
//!
//! [`lock`] keeps a second run from writing the same bundle meanwhile.

use crate::existing::{EntryType, ExistingEntry};
use anyhow::{anyhow, bail, Context, Result};
use okf_parser::bundle::conformance::{self, Severity};
use okf_parser::bundle::{lock_file, previous_dir, staging_dir};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The file inside a staged bundle that marks it as okf-rs's finished new
/// bundle. Removed once the swap is done.
const NEW_BUNDLE_MARKER: &str = ".okf-rs-new-bundle";

/// The directory `generate` replaces: `output`, or what it links to when
/// it is a symbolic link, so the link keeps pointing at the bundle.
pub(crate) fn target(output: &Path) -> PathBuf {
    okf_parser::bundle::swap_target(output)
}

/// Holds `.<name>.okf-rs-lock` next to the output until dropped. The
/// operating system releases the lock if the process dies.
pub(crate) struct Lock {
    file: Option<fs::File>,
    path: PathBuf,
}

impl Drop for Lock {
    fn drop(&mut self) {
        // Closing releases the lock. Removing the file afterwards keeps the
        // project folder clean; if another run has it open, it stays.
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}

/// Takes the lock for `output`, or fails at once when another `generate`
/// or `watch` holds it.
pub(crate) fn lock(output: &Path, shown: &str) -> Result<Lock> {
    let path = lock_file(output);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("failed to open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Lock {
            file: Some(file),
            path,
        }),
        Err(fs::TryLockError::WouldBlock) => bail!(
            "another `okf-rs generate` or `okf-rs watch` is writing {shown}/ right now.\n\
             Wait for it to finish, then run this again."
        ),
        Err(fs::TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("failed to lock {}", path.display()))
        }
    }
}

/// Cleans up after an interrupted run. Returns whether the previous bundle
/// had to be put back, because the run was killed between the two renames.
pub(crate) fn recover(output: &Path, shown: &str) -> Result<bool> {
    let staging = staging_dir(output);
    if fs::symlink_metadata(&staging).is_ok() {
        remove_all(&staging)?;
    }
    let previous = previous_dir(output);
    let marker = output.join(NEW_BUNDLE_MARKER);
    if fs::symlink_metadata(&previous).is_err() {
        // A kill after the previous bundle was deleted can leave the marker.
        if fs::symlink_metadata(&marker).is_ok() {
            remove_all(&marker)?;
        }
        return Ok(false);
    }
    if fs::symlink_metadata(output).is_ok() {
        if fs::symlink_metadata(&marker).is_err() {
            bail!(
                "both {shown}/ and {} exist. An earlier `okf-rs generate` was interrupted\n\
                 while replacing {shown}/, and {shown}/ was created again since, so okf-rs can't\n\
                 tell which one is the bundle. Keep the one you want, delete the other, then run\n\
                 `okf-rs generate` again.",
                previous.display()
            );
        }
        // The swap finished; only deleting the previous bundle didn't.
        remove_all(&previous)?;
        remove_all(&marker)?;
        return Ok(false);
    }
    rename_with_retries(&previous, output).with_context(|| {
        format!(
            "couldn't restore {} from {}",
            output.display(),
            previous.display()
        )
    })?;
    Ok(true)
}

/// One file of the new bundle.
pub(crate) struct NewFile {
    pub relative: String,
    pub content: String,
}

/// Builds the staging directory: the files okf-rs writes, then every
/// existing entry in `kept`, copied unchanged.
pub(crate) fn build(staging: &Path, written: &[NewFile], kept: &[&ExistingEntry]) -> Result<()> {
    fs::create_dir_all(staging)
        .with_context(|| format!("failed to create {}", staging.display()))?;
    for (index, file) in written.iter().enumerate() {
        if index == written.len() / 2 {
            fault("build");
        }
        let path = staging.join(&file.relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        fs::write(&path, &file.content)
            .with_context(|| format!("failed to write {}", path.display()))?;
    }
    for entry in kept {
        let path = staging.join(&entry.relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        match entry.entry_type {
            EntryType::Dir => fs::create_dir_all(&path).map(|_| ()),
            EntryType::File => fs::copy(&entry.path, &path).map(|_| ()),
            EntryType::Symlink => copy_symlink(&entry.path, &path),
        }
        .with_context(|| format!("failed to copy {} into the new bundle", entry.relative))?;
    }
    Ok(())
}

/// Checks the staged bundle: every file okf-rs wrote must pass the
/// conformance rules. Files okf-rs only copied can't have changed, so
/// their errors are not okf-rs's to report.
pub(crate) fn check(staging: &Path, written: &[NewFile], output: &str) -> Result<()> {
    if let Some(first) = written.iter().find(|f| f.relative.ends_with(".md")) {
        if fault_is("check") {
            let _ = fs::write(staging.join(&first.relative), "---\ntype: [\n---\n");
        }
    }
    let ours: HashSet<&str> = written.iter().map(|f| f.relative.as_str()).collect();
    let errors: Vec<String> = conformance::check_bundle(staging)?
        .into_iter()
        .filter(|issue| issue.severity == Severity::Error && ours.contains(issue.file.as_str()))
        .map(|issue| format!("  {}: {}", issue.file, issue.message))
        .collect();
    if errors.is_empty() {
        return Ok(());
    }
    bail!(
        "the regenerated bundle failed its own check. This is a bug in okf-rs.\n\
         {output}/ was not changed. Please report it with these lines:\n{}",
        errors.join("\n")
    )
}

/// Puts the staged bundle in place of `output`.
pub(crate) fn swap(staging: &Path, output: &Path, shown: &str) -> Result<()> {
    let failed = |error: io::Error| {
        let why = match error.kind() {
            io::ErrorKind::ResourceBusy | io::ErrorKind::CrossesDevices => format!(
                "okf-rs replaces the bundle by renaming it, so {shown}/ must be a plain\n\
                 directory on the same file system as its parent, not a mount point. Mount the\n\
                 parent directory instead."
            ),
            io::ErrorKind::PermissionDenied if cfg!(windows) => {
                "Another program may have a file in it open. Close that program and run\n\
                 `okf-rs generate` again."
                    .to_string()
            }
            _ => "Run `okf-rs generate` again once that is fixed.".to_string(),
        };
        anyhow!("couldn't replace {shown}/: {error}. {shown}/ was not changed.\n{why}")
    };
    let marker = staging.join(NEW_BUNDLE_MARKER);
    fs::write(&marker, "").with_context(|| format!("failed to write {}", marker.display()))?;
    if fs::symlink_metadata(output).is_err() {
        rename_with_retries(staging, output).map_err(failed)?;
        let _ = remove_all(&output.join(NEW_BUNDLE_MARKER));
        return Ok(());
    }
    let previous = previous_dir(output);
    rename_with_retries(output, &previous).map_err(failed)?;
    fault("swap");
    if let Err(error) = rename_with_retries(staging, output) {
        return match rename_with_retries(&previous, output) {
            Ok(()) => Err(failed(error)),
            Err(restore) => Err(anyhow!(
                "couldn't replace {shown}/: {error}, and couldn't put the previous bundle back: \
                 {restore}. It is in {}. Run `okf-rs generate` to restore it.",
                previous.display()
            )),
        };
    }
    // The new bundle is in place. A failure to delete the old one, or the
    // marker after it (in that order), leaves them for the next run's
    // `recover`.
    if remove_all(&previous).is_ok() {
        let _ = remove_all(&output.join(NEW_BUNDLE_MARKER));
    }
    Ok(())
}

/// Removes the staging directory after a failure.
pub(crate) fn discard(staging: &Path) {
    let _ = remove_all(staging);
}

/// On Windows, a rename fails while another program has a file in the
/// directory open: retry for a short time (D12 rule 5).
fn rename_with_retries(from: &Path, to: &Path) -> io::Result<()> {
    let mut delay = Duration::from_millis(50);
    let mut attempt = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if attempt < 8 && retryable(&error) => {
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(500));
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

fn retryable(error: &io::Error) -> bool {
    cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied
}

fn remove_all(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
    .with_context(|| format!("failed to remove {}", path.display()))
}

#[cfg(unix)]
fn copy_symlink(from: &Path, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(from)?, to)
}

#[cfg(windows)]
fn copy_symlink(from: &Path, to: &Path) -> io::Result<()> {
    let target = fs::read_link(from)?;
    if fs::metadata(from).is_ok_and(|m| m.is_dir()) {
        std::os::windows::fs::symlink_dir(target, to)
    } else {
        std::os::windows::fs::symlink_file(target, to)
    }
}

#[cfg(not(any(unix, windows)))]
fn copy_symlink(from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::other(format!(
        "can't copy the symbolic link {}",
        from.display()
    )))
}

/// Fault injection for the failure tests (§6.4, U9 to U11), compiled only
/// into debug builds: `OKF_RS_FAULT=build` or `swap` ends the process at
/// that point, as a kill would.
fn fault(point: &str) {
    if fault_is(point) {
        eprintln!("okf-rs: injected fault at `{point}`");
        std::process::exit(86);
    }
}

#[cfg(debug_assertions)]
fn fault_is(point: &str) -> bool {
    std::env::var("OKF_RS_FAULT").is_ok_and(|value| value == point)
}

#[cfg(not(debug_assertions))]
fn fault_is(_point: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recover_restores_the_previous_bundle_after_a_kill_between_renames() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("knowledge");
        fs::create_dir_all(previous_dir(&output)).unwrap();
        fs::write(previous_dir(&output).join("index.md"), "old").unwrap();
        fs::create_dir_all(staging_dir(&output)).unwrap();

        assert!(recover(&output, "knowledge").unwrap());
        assert_eq!(fs::read_to_string(output.join("index.md")).unwrap(), "old");
        assert!(!previous_dir(&output).exists());
        assert!(!staging_dir(&output).exists());
    }

    #[test]
    fn recover_deletes_a_previous_bundle_left_after_the_swap() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("knowledge");
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join("index.md"), "new").unwrap();
        fs::write(output.join(NEW_BUNDLE_MARKER), "").unwrap();
        fs::create_dir_all(previous_dir(&output)).unwrap();

        assert!(!recover(&output, "knowledge").unwrap());
        assert_eq!(fs::read_to_string(output.join("index.md")).unwrap(), "new");
        assert!(!previous_dir(&output).exists());
        assert!(!output.join(NEW_BUNDLE_MARKER).exists());
    }

    #[test]
    fn recover_keeps_both_when_the_output_was_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("knowledge");
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join("index.md"), "checked out again").unwrap();
        fs::create_dir_all(previous_dir(&output)).unwrap();
        fs::write(previous_dir(&output).join("notes.md"), "only here").unwrap();

        let error = recover(&output, "knowledge").unwrap_err().to_string();
        assert!(error.starts_with("both knowledge/ and "), "{error}");
        assert!(previous_dir(&output).join("notes.md").exists());
        assert!(output.join("index.md").exists());
    }

    #[test]
    fn recover_removes_a_marker_left_after_the_previous_bundle_was_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("knowledge");
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join(NEW_BUNDLE_MARKER), "").unwrap();

        assert!(!recover(&output, "knowledge").unwrap());
        assert!(!output.join(NEW_BUNDLE_MARKER).exists());
    }

    #[test]
    fn a_second_run_cant_take_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("knowledge");
        let first = lock(&output, "knowledge").unwrap();
        let error = lock(&output, "knowledge").err().unwrap().to_string();
        assert!(error.contains("is writing knowledge/ right now"), "{error}");
        drop(first);
        assert!(!lock_file(&output).exists());
        drop(lock(&output, "knowledge").unwrap());
    }

    #[test]
    fn swap_replaces_the_output_and_removes_the_previous_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("knowledge");
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join("index.md"), "old").unwrap();
        let staging = staging_dir(&output);
        build(
            &staging,
            &[NewFile {
                relative: "index.md".to_string(),
                content: "new".to_string(),
            }],
            &[],
        )
        .unwrap();

        swap(&staging, &output, "knowledge").unwrap();
        assert_eq!(fs::read_to_string(output.join("index.md")).unwrap(), "new");
        assert!(!staging.exists());
        assert!(!previous_dir(&output).exists());
        assert!(!output.join(NEW_BUNDLE_MARKER).exists());
    }
}
