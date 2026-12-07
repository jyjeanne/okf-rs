//! Problems that stop `generate` before it writes anything
//! (`docs/migration-okf-03.md`, D12 rule 4), and the report that lists
//! them (Appendix B.2).

use std::collections::BTreeMap;
use std::fmt;

/// One thing okf-rs can't carry over safely, in one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The frontmatter of a file okf-rs merges into isn't valid YAML.
    InvalidYaml { detail: String },
    /// The frontmatter can only be merged by losing its comments.
    Unmergeable,
    /// The body okf-rs wrote was edited, or `x-okf-rs-body-hash` is gone.
    BodyEdited { hash_missing: bool },
    /// A relative path in a path field of a file from okf-rs 0.8 below the
    /// bundle root: OKF 0.2 and 0.3 read it from different places.
    AmbiguousPath {
        key: String,
        value: String,
        /// The OKF 0.2 reading, from the bundle root, and whether it exists
        /// in the new bundle.
        root_reading: (String, bool),
        /// The OKF 0.3 reading, from the file's folder.
        file_reading: (String, bool),
    },
    /// A file okf-rs didn't write is where okf-rs writes `what`.
    NotOurs { what: String },
    /// The file's path differs only in case from `written`, a path okf-rs
    /// writes, on a file system that tells them apart.
    CaseConflict { written: String },
    /// A source file the scan couldn't cover, on a run that retires or
    /// deletes concepts and so needs a complete scan (D6): the upgrade run,
    /// or `--prune` (`prune` is true).
    IncompleteScan { reason: String, prune: bool },
    /// On the upgrade run, a concept file from okf-rs 0.8 whose source file
    /// still exists but wasn't scanned (D6). `dita` when it is a DITA topic
    /// and the run imported no DITA corpus.
    NoLongerScanned { source: String, dita: bool },
}

/// The error `write_bundle` returns when it finds at least one
/// [`Problem`]. Nothing was written. Its `Display` is the full report.
#[derive(Debug, Clone)]
pub struct RegenerationBlocked {
    /// The bundle path, as the caller gave it.
    output: String,
    /// Problems by bundle-relative file.
    problems: BTreeMap<String, Vec<Problem>>,
    /// Problems by source file, relative to the project root.
    sources: BTreeMap<String, Vec<Problem>>,
}

impl RegenerationBlocked {
    pub(crate) fn new(output: String) -> Self {
        RegenerationBlocked {
            output,
            problems: BTreeMap::new(),
            sources: BTreeMap::new(),
        }
    }

    pub(crate) fn add(&mut self, file: &str, problem: Problem) {
        self.problems
            .entry(file.to_string())
            .or_default()
            .push(problem);
    }

    /// A problem in a source file of the project, not in the bundle.
    pub(crate) fn add_source(&mut self, file: &str, problem: Problem) {
        self.sources
            .entry(file.to_string())
            .or_default()
            .push(problem);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.problems.is_empty() && self.sources.is_empty()
    }

    /// The problems, by bundle-relative file.
    pub fn problems(&self) -> &BTreeMap<String, Vec<Problem>> {
        &self.problems
    }

    /// The problems in source files, by path from the project root.
    pub fn source_problems(&self) -> &BTreeMap<String, Vec<Problem>> {
        &self.sources
    }

    /// The same report, naming the bundle `output`: for a caller that
    /// regenerated a copy of it, such as `generate --check-fresh`.
    pub fn shown_as(mut self, output: &str) -> Self {
        self.output = output.to_string();
        self
    }

    fn count(&self) -> usize {
        self.problems
            .values()
            .chain(self.sources.values())
            .map(Vec::len)
            .sum()
    }
}

impl std::error::Error for RegenerationBlocked {}

impl fmt::Display for RegenerationBlocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let output = self.output.trim_end_matches(['/', '\\']);
        let count = self.count();
        writeln!(
            f,
            "okf-rs can't regenerate {output}/ without risking metadata that people added."
        )?;
        write!(
            f,
            "Nothing was changed. Fix the {count} problem{} below, then run `okf-rs generate` again.",
            if count == 1 { "" } else { "s" }
        )?;
        for (file, problems) in &self.problems {
            write!(f, "\n\n{output}/{file}")?;
            for problem in problems {
                write_problem(f, problem)?;
            }
        }
        for (file, problems) in &self.sources {
            write!(f, "\n\n{file}")?;
            for problem in problems {
                write_problem(f, problem)?;
            }
        }
        Ok(())
    }
}

fn write_problem(f: &mut fmt::Formatter<'_>, problem: &Problem) -> fmt::Result {
    match problem {
        Problem::InvalidYaml { detail } => write!(
            f,
            "\n  frontmatter: not valid YAML ({detail}).\
             \n  Why: okf-rs can't tell which keys to keep from a file it can't read.\
             \n  Fix: correct the YAML, or delete the file if nothing in it needs keeping."
        ),
        Problem::Unmergeable => write!(
            f,
            "\n  frontmatter: okf-rs can't merge it without losing its comments. It uses YAML\
             \n  that okf-rs can only read as a whole, such as a flow mapping or an alias.\
             \n  Why: okf-rs keeps the comments next to the keys people own, or stops.\
             \n  Fix: write the frontmatter in block style, one `key: value` per line, or remove\
             \n  its comments."
        ),
        Problem::BodyEdited { hash_missing } => {
            if *hash_missing {
                write!(
                    f,
                    "\n  body: can't be checked, because `x-okf-rs-body-hash` was removed."
                )?;
            } else {
                write!(
                    f,
                    "\n  body: edited since okf-rs generated it (its hash doesn't match x-okf-rs-body-hash)."
                )?;
            }
            write!(
                f,
                "\n  Why: okf-rs regenerates the body of the files it writes, so your edits would be lost.\
                 \n  Fix: move anything you want to keep into `description` or into a key starting with\
                 \n  `x-`, then run `okf-rs generate --discard-body-edits`."
            )
        }
        Problem::AmbiguousPath {
            key,
            value,
            root_reading,
            file_reading,
        } => {
            let exists = |found: bool| if found { "(exists)" } else { "(doesn't exist)" };
            let root = format!("/{}", root_reading.0);
            let file = format!("/{}", file_reading.0);
            let width = root.len().max(file.len());
            write!(
                f,
                "\n  key `{key}`: `{value}` is a relative path, and OKF 0.2 and OKF 0.3 read\
                 \n  relative paths from different places.\
                 \n    OKF 0.2 reads it from the bundle root:    {root:<width$}  {}\
                 \n    OKF 0.3 reads it from the file's folder:  {file:<width$}  {}\
                 \n  Fix: replace the value with the path you mean, starting with `/`, for example\
                 \n  `{}: {root}`.",
                exists(root_reading.1),
                exists(file_reading.1),
                // The last key of a path such as `sources[1].resource`.
                key.rsplit('.')
                    .next()
                    .and_then(|last| last.split('[').next())
                    .unwrap_or(key),
            )
        }
        Problem::NotOurs { what } => write!(
            f,
            "\n  okf-rs writes {what} here, but okf-rs didn't write this file.\
             \n  Why: okf-rs never changes or deletes a file it didn't write.\
             \n  Fix: move or rename the file, then run `okf-rs generate` again."
        ),
        Problem::CaseConflict { written } => write!(
            f,
            "\n  okf-rs writes `{written}`, whose name differs from this file's only in case.\
             \n  Why: file systems that ignore case see one file, so the bundle couldn't keep both.\
             \n  Fix: move or rename the file, then run `okf-rs generate` again."
        ),
        Problem::IncompleteScan { reason, prune } => {
            write!(f, "\n  {reason}.")?;
            if *prune {
                write!(
                    f,
                    "\n  Why: --prune deletes the files of concepts that disappeared, and that needs a\
                     \n  complete scan."
                )?;
            } else {
                write!(
                    f,
                    "\n  Why: the upgrade retires concepts that disappeared, and that needs a complete scan."
                )?;
            }
            write!(
                f,
                "\n  Fix: fix the file, or exclude it from the scan (for example in .gitignore)."
            )
        }
        Problem::NoLongerScanned {
            source,
            dita: false,
        } => write!(
            f,
            "\n  This concept comes from {source}, which still exists but is no\
             \n  longer scanned (excluded, for example by .gitignore).\
             \n  Why: okf-rs can't tell whether the exclusion is temporary, and the file can't\
             \n  stay in the OKF 0.2 format.\
             \n  Fix: scan that source file again for the upgrade, or run\
             \n  `okf-rs generate --prune` to delete this concept file."
        ),
        Problem::NoLongerScanned { source, dita: true } => write!(
            f,
            "\n  This concept comes from the DITA topic {source}, and this run imported no\
             \n  DITA corpus.\
             \n  Why: okf-rs can't tell whether the topic is gone, and the file can't stay in the\
             \n  OKF 0.2 format.\
             \n  Fix: import the corpus again with `--dita`, or run `okf-rs generate --prune` to\
             \n  delete this concept file."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_groups_problems_by_file() {
        let mut blocked = RegenerationBlocked::new("knowledge".to_string());
        blocked.add(
            "functions/src/config/bar.md",
            Problem::AmbiguousPath {
                key: "superseded_by".to_string(),
                value: "baz.md".to_string(),
                root_reading: ("baz.md".to_string(), true),
                file_reading: ("functions/src/config/baz.md".to_string(), false),
            },
        );
        blocked.add(
            "functions/src/config/foo.md",
            Problem::InvalidYaml {
                detail: "line 4: duplicate key `status`".to_string(),
            },
        );
        let report = blocked.to_string();
        assert!(report.starts_with(
            "okf-rs can't regenerate knowledge/ without risking metadata that people added.\n\
             Nothing was changed. Fix the 2 problems below, then run `okf-rs generate` again.\n\n\
             knowledge/functions/src/config/bar.md\n"
        ));
        assert!(report.contains(
            "    OKF 0.2 reads it from the bundle root:    /baz.md                       (exists)\n\
             \x20   OKF 0.3 reads it from the file's folder:  /functions/src/config/baz.md  (doesn't exist)\n\
             \x20 Fix: replace the value with the path you mean, starting with `/`, for example\n\
             \x20 `superseded_by: /baz.md`."
        ), "{report}");
        assert!(report.contains(
            "knowledge/functions/src/config/foo.md\n  frontmatter: not valid YAML (line 4: duplicate key `status`)."
        ));
    }

    #[test]
    fn source_files_come_after_the_bundle_files_without_its_path() {
        let mut blocked = RegenerationBlocked::new("knowledge".to_string());
        blocked.add_source(
            "src/parser/broken.rs",
            Problem::IncompleteScan {
                reason: "has a syntax error at line 3".to_string(),
                prune: false,
            },
        );
        blocked.add(
            "functions/src/legacy/old_helper.md",
            Problem::NoLongerScanned {
                source: "src/legacy/helpers.rs".to_string(),
                dita: false,
            },
        );
        let report = blocked.to_string();
        assert!(report.contains("Fix the 2 problems below"), "{report}");
        let concept = report
            .find("knowledge/functions/src/legacy/old_helper.md\n  This concept comes from src/legacy/helpers.rs, which still exists but is no\n")
            .unwrap();
        let source = report
            .find("\n\nsrc/parser/broken.rs\n  has a syntax error at line 3.\n  Why: the upgrade retires concepts that disappeared, and that needs a complete scan.\n")
            .unwrap();
        assert!(concept < source, "{report}");
    }
}
