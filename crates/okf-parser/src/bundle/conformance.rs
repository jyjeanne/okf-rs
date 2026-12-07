//! OKF v0.3 conformance (§11.1), and the warnings the spec asks a validator
//! to give (`docs/decisions.md`, D7).
//!
//! Errors are the two conformance rules of §11.1:
//!
//! 1. Each frontmatter block in a `.md` file parses as a YAML mapping (§4).
//! 2. Each reserved file agrees with §8 and §9: a subdirectory `index.md`
//!    and every `log.md` have no frontmatter, and `log.md` date headings are
//!    `YYYY-MM-DD`.
//!
//! A `.md` file that isn't UTF-8 (§4) is an error too. Everything else the
//! spec says about values is a warning: the bundle stays conformant, and a
//! consumer ignores or keeps the value as §11.2 says.
//!
//! These rules know nothing about okf-rs. okf-rs's own checks (dangling
//! links, call symmetry, orphans) are in `okf-validator`.

use crate::bundle::{self, FileKind};
use crate::frontmatter::{self, Frontmatter, MappingError};
use crate::path::{self, PathSet, Resolved};
use crate::timestamp::{self, Timestamp};
use crate::{markdown, values};
use anyhow::Result;
use chrono::NaiveDate;
use serde_yaml::{Mapping, Value};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// The bundle isn't conformant (§11.1).
    Error,
    /// The bundle is conformant, but a value has the wrong shape or a
    /// SHOULD isn't followed.
    Warning,
}

/// One conformance finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    /// The file's path from the bundle root.
    pub file: String,
    pub message: String,
}

/// A `.md` file of a bundle and its bytes.
#[derive(Debug, Clone, Copy)]
pub struct MarkdownFile<'a> {
    pub relative: &'a str,
    pub bytes: &'a [u8],
}

/// Walks the bundle at `root`, reads its `.md` files, and checks them.
pub fn check_bundle(root: &Path) -> Result<Vec<Issue>> {
    let files = bundle::walk(root)?;
    let paths = PathSet::new(files.iter().map(|f| f.relative.clone()));
    let mut texts = Vec::new();
    for file in &files {
        if file.relative.ends_with(".md") {
            let bytes = fs::read(&file.path)
                .map_err(|e| anyhow::anyhow!("failed to read {}: {e}", file.relative))?;
            texts.push((file.relative.as_str(), bytes));
        }
    }
    let markdown: Vec<MarkdownFile<'_>> = texts
        .iter()
        .map(|(relative, bytes)| MarkdownFile { relative, bytes })
        .collect();
    Ok(check(&markdown, &paths))
}

/// Checks the `.md` files of a bundle. `paths` holds every file of the
/// bundle, assets included, for resolving path fields. Issues come out
/// grouped by file, in the order of `files`.
pub fn check(files: &[MarkdownFile<'_>], paths: &PathSet) -> Vec<Issue> {
    let texts: Vec<Option<&str>> = files
        .iter()
        .map(|file| std::str::from_utf8(file.bytes).ok())
        .collect();
    let kinds: HashMap<&str, FileKind> = files
        .iter()
        .zip(&texts)
        .map(|(file, text)| {
            let kind = match *text {
                Some(text) => bundle::classify(file.relative, text),
                None => {
                    bundle::kind_from_name(file.relative).unwrap_or(FileKind::NonConceptMarkdown)
                }
            };
            (file.relative, kind)
        })
        .collect();
    let context = Context {
        paths,
        kinds: &kinds,
    };
    let mut issues = Vec::new();
    for (file, text) in files.iter().zip(&texts) {
        let mut out = Out {
            file: file.relative,
            issues: &mut issues,
        };
        let Some(text) = *text else {
            // Only a frontmatter block must be read (§11.1). A file that
            // has none is not a concept, whatever its encoding (§3.2).
            match frontmatter::split(&String::from_utf8_lossy(file.bytes)) {
                Frontmatter::Missing => out.warning(
                    "not a concept: the file is not UTF-8 text, so readers skip it (§3.2, §4)"
                        .to_string(),
                ),
                _ => out.error(
                    "the file is not UTF-8 text, so its frontmatter can't be read (§4)".to_string(),
                ),
            }
            continue;
        };
        match kinds[file.relative] {
            FileKind::RootIndex => check_root_index(text, &context, &mut out),
            FileKind::Index => {
                check_no_frontmatter(text, "an `index.md` in a subdirectory", "§8", &mut out)
            }
            FileKind::Log => check_log(text, &mut out),
            FileKind::Concept | FileKind::NonConceptMarkdown => {
                check_markdown(text, &context, &mut out)
            }
            FileKind::Asset => {}
        }
    }
    issues
}

struct Context<'a> {
    paths: &'a PathSet,
    kinds: &'a HashMap<&'a str, FileKind>,
}

impl Context<'_> {
    fn is_concept(&self, relative: &str) -> bool {
        self.kinds.get(relative) == Some(&FileKind::Concept)
    }
}

struct Out<'a> {
    file: &'a str,
    issues: &'a mut Vec<Issue>,
}

impl Out<'_> {
    fn push(&mut self, severity: Severity, message: String) {
        self.issues.push(Issue {
            severity,
            file: self.file.to_string(),
            message,
        });
    }

    fn error(&mut self, message: String) {
        self.push(Severity::Error, message);
    }

    fn warning(&mut self, message: String) {
        self.push(Severity::Warning, message);
    }
}

/// The frontmatter mapping of `text`, reporting a block that doesn't parse.
/// `Ok(None)` when the file has no frontmatter.
fn parse_frontmatter(text: &str, out: &mut Out<'_>) -> Result<Option<Mapping>, ()> {
    match frontmatter::split(text) {
        Frontmatter::Missing => Ok(None),
        Frontmatter::Unterminated => {
            out.error(
                "the frontmatter has no closing `---` line, so it can't be read (§4)".to_string(),
            );
            Err(())
        }
        Frontmatter::Block { yaml, .. } => match frontmatter::mapping(yaml) {
            Ok(mapping) => Ok(Some(mapping)),
            Err(MappingError::NotAMapping) => {
                out.error("the frontmatter is not a YAML mapping (§4)".to_string());
                Err(())
            }
            Err(MappingError::Yaml(message)) => {
                out.error(format!(
                    "the frontmatter is not valid YAML, or repeats a key (§4): {message}"
                ));
                Err(())
            }
        },
    }
}

fn check_no_frontmatter(text: &str, what: &str, section: &str, out: &mut Out<'_>) {
    if frontmatter::split(text) != Frontmatter::Missing {
        out.error(format!(
            "{what} must not have frontmatter ({section}). Remove the block between the `---` lines"
        ));
    }
}

/// A `.md` file that isn't reserved: a concept if its frontmatter has a
/// non-empty `type` (§3.2).
fn check_markdown(text: &str, context: &Context<'_>, out: &mut Out<'_>) {
    let Ok(mapping) = parse_frontmatter(text, out) else {
        return;
    };
    let Some(mapping) = mapping else {
        out.warning("not a concept: the file has no frontmatter (§3.2)".to_string());
        return;
    };
    match values::present(mapping.get("type")) {
        None => {
            out.warning("not a concept: the frontmatter has no `type` (§3.2)".to_string());
            return;
        }
        Some(value) if bundle::concept_type(&mapping).is_none() => {
            out.warning(format!(
                "not a concept: `type` must be a non-empty string, not `{}` (§4.1)",
                values::display(value)
            ));
            return;
        }
        Some(_) => {}
    }
    check_concept(text, &mapping, context, out);
}

fn check_concept(text: &str, mapping: &Mapping, context: &Context<'_>, out: &mut Out<'_>) {
    check_tags(mapping, out);
    check_generated(mapping, out);
    check_verified(mapping, out);
    check_lifecycle(mapping, context, out);
    check_sources(mapping, out);
    if let Some(window) = values::present(mapping.get("usage_window")) {
        check_usage_window(window, "usage_window", out);
    }
    if bundle::concept_type(mapping) == Some("Attested Computation") {
        check_attested_computation(text, mapping, context, out);
    }
}

fn check_tags(mapping: &Mapping, out: &mut Out<'_>) {
    for tag in values::list(mapping.get("tags")) {
        if values::string(Some(tag)).is_none() {
            out.warning(format!(
                "`tags` item `{}` is not a string, so it is ignored (§4.1)",
                values::display(tag)
            ));
        }
    }
}

/// Warns about a timestamp value that isn't valid (§5).
fn check_timestamp(value: Option<&Value>, field: &str, consequence: &str, out: &mut Out<'_>) {
    if let Some(Timestamp::Malformed(raw)) = timestamp::parse(value) {
        out.warning(format!(
            "`{field}: {raw}` is not a date (`YYYY-MM-DD`) or an RFC 3339 date-time, so {consequence} (§5)"
        ));
    }
}

/// Warns about an actor that has neither form of §7.
fn check_actor(actor: &str, field: &str, out: &mut Out<'_>) {
    let tool = actor
        .split_once('/')
        .is_some_and(|(producer, version)| !producer.is_empty() && !version.is_empty());
    let scheme = actor.split_once(':').is_some_and(|(scheme, id)| {
        !id.is_empty()
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.' | '_'))
    });
    if !(tool || scheme) {
        out.warning(format!(
            "`{field}: {actor}` is not an actor: use `<producer>/<version>` for a tool or `<scheme>:<id>` such as `human:<id>` (§7)"
        ));
    }
}

fn check_generated(mapping: &Mapping, out: &mut Out<'_>) {
    let Some(generated) = values::present(mapping.get("generated")) else {
        return;
    };
    let Some(generated) = generated.as_mapping() else {
        out.warning(
            "`generated` is not a mapping with `by` and `at`, so it is ignored (§5.2)".to_string(),
        );
        return;
    };
    match values::string(generated.get("by")) {
        Some(by) => check_actor(by, "generated.by", out),
        None => out.warning(
            "`generated` has no `by`, which it requires, so it is ignored (§5.2, §11.2)"
                .to_string(),
        ),
    }
    check_timestamp(
        generated.get("at"),
        "generated.at",
        "no verification counts as current (okf-rs)",
        out,
    );
}

fn check_verified(mapping: &Mapping, out: &mut Out<'_>) {
    for (index, event) in values::list(mapping.get("verified"))
        .into_iter()
        .enumerate()
    {
        let Some(event) = event.as_mapping() else {
            out.warning(format!(
                "`verified` item {} is not a mapping with `by` and `at`, so it is ignored for trust (§5.2)",
                index + 1
            ));
            continue;
        };
        let by = values::string(event.get("by"));
        let at = timestamp::parse(event.get("at"));
        let missing: Vec<&str> = [("`by`", by.is_none()), ("`at`", at.is_none())]
            .into_iter()
            .filter_map(|(key, missing)| missing.then_some(key))
            .collect();
        if !missing.is_empty() {
            out.warning(format!(
                "`verified` item {} has no {}, so it is ignored for trust (§5.2)",
                index + 1,
                missing.join(" or ")
            ));
            continue;
        }
        if let Some(by) = by {
            check_actor(by, "verified.by", out);
        }
        if let Some(Timestamp::Malformed(raw)) = at {
            out.warning(format!(
                "`verified` item {}: `at: {raw}` is not a date or an RFC 3339 date-time, so the event is ignored for trust (§5)",
                index + 1
            ));
        }
    }
}

fn check_lifecycle(mapping: &Mapping, context: &Context<'_>, out: &mut Out<'_>) {
    let status = values::present(mapping.get("status"));
    if let Some(value) = status {
        if !matches!(value.as_str(), Some("draft" | "stable" | "deprecated")) {
            out.warning(format!(
                "`status: {}` is not `draft`, `stable` or `deprecated`, so consumers treat the concept as not stable (§5.4)",
                values::display(value)
            ));
        }
    }
    if let Some(value) = values::present(mapping.get("superseded_by")) {
        match value.as_str() {
            None => out.warning(format!(
                "`superseded_by` must be one path, not `{}` (§5.4)",
                values::display(value)
            )),
            Some(target) => {
                let resolved = path::resolve(target, out.file, context.paths);
                let is_concept =
                    matches!(&resolved, Some(Resolved::File(p)) if context.is_concept(p));
                if !is_concept {
                    out.warning(format!(
                        "`superseded_by: {target}` {} (§5.4, §6)",
                        describe_non_concept(resolved.as_ref(), context)
                    ));
                }
            }
        }
        if status.and_then(Value::as_str) != Some("deprecated") {
            out.warning(
                "`superseded_by` has a meaning only with `status: deprecated` (§5.4)".to_string(),
            );
        }
    }
    check_timestamp(
        mapping.get("stale_after"),
        "stale_after",
        "consumers never treat the concept as fresh",
        out,
    );
}

/// Why a resolved value isn't a concept, for a message.
fn describe_non_concept(resolved: Option<&Resolved>, context: &Context<'_>) -> String {
    match resolved {
        None => "is empty".to_string(),
        Some(Resolved::Url) => "is a URL, not a concept in the bundle".to_string(),
        Some(Resolved::OutsideRoot) => {
            "leaves the bundle root, so it is external and never read".to_string()
        }
        Some(Resolved::Missing(p)) => format!("resolves to `{p}`, which doesn't exist"),
        Some(Resolved::Directory(p)) => format!("resolves to the directory `{p}/`"),
        Some(Resolved::File(p)) => match context.kinds.get(p.as_str()) {
            Some(FileKind::Asset) | None => format!("resolves to `{p}`, which is an asset"),
            Some(_) => format!("resolves to `{p}`, which is not a concept"),
        },
    }
}

fn check_sources(mapping: &Mapping, out: &mut Out<'_>) {
    for (index, entry) in values::list(mapping.get("sources")).into_iter().enumerate() {
        let item = index + 1;
        let Some(entry) = entry.as_mapping() else {
            out.warning(format!(
                "`sources` item {item} is not a mapping with a `resource`, so it is ignored (§5.1)"
            ));
            continue;
        };
        if values::string(entry.get("resource")).is_none() {
            out.warning(format!(
                "`sources` item {item} has no `resource`, which it requires, so it is ignored (§5.1, §11.2)"
            ));
            continue;
        }
        if let Some(author) = values::string(entry.get("author")) {
            check_actor(author, "sources.author", out);
        }
        check_timestamp(
            entry.get("last_modified"),
            "sources.last_modified",
            "the recency signal is unknown",
            out,
        );
        if let Some(count) = values::present(entry.get("usage_count")) {
            if count.as_u64().is_none() {
                out.warning(format!(
                    "`sources` item {item}: `usage_count: {}` is not a non-negative integer (§5.1)",
                    values::display(count)
                ));
            }
        }
        if let Some(window) = values::present(entry.get("usage_window")) {
            check_usage_window(window, "sources.usage_window", out);
        }
    }
}

fn check_usage_window(window: &Value, field: &str, out: &mut Out<'_>) {
    let Some(window) = window.as_mapping() else {
        out.warning(format!(
            "`{field}` is not a `{{ from, to }}` mapping (§5.1)"
        ));
        return;
    };
    for key in ["from", "to"] {
        let value = window.get(key);
        if timestamp::parse(value).is_none() {
            out.warning(format!("`{field}` has no `{key}` (§5.1)"));
        } else {
            check_timestamp(
                value,
                &format!("{field}.{key}"),
                "the window is unknown",
                out,
            );
        }
    }
}

fn check_attested_computation(
    text: &str,
    mapping: &Mapping,
    context: &Context<'_>,
    out: &mut Out<'_>,
) {
    if values::string(mapping.get("runtime")).is_none() {
        out.warning(
            "an `Attested Computation` has no `runtime`, so it can't be attested (§10.2)"
                .to_string(),
        );
    }
    if values::present(mapping.get("attester")).is_none() {
        out.warning(
            "an `Attested Computation` has no `attester`, so its value can't be shown as attested (§10.2)"
                .to_string(),
        );
    }
    for (index, parameter) in values::list(mapping.get("parameters"))
        .into_iter()
        .enumerate()
    {
        let missing: Vec<&str> = ["name", "type"]
            .into_iter()
            .filter(|key| {
                parameter
                    .as_mapping()
                    .is_none_or(|p| values::string(p.get(*key)).is_none())
            })
            .collect();
        if !missing.is_empty() {
            out.warning(format!(
                "`parameters` item {} has no `{}`, which it requires, so it is ignored (§10.2)",
                index + 1,
                missing.join("` or `")
            ));
        }
    }
    let body = match frontmatter::split(text) {
        Frontmatter::Block { body, .. } => body,
        _ => text,
    };
    match values::string(mapping.get("computation")) {
        Some(target) => match path::resolve(target, out.file, context.paths) {
            Some(Resolved::File(_)) | Some(Resolved::Url) => {}
            resolved => out.warning(format!(
                "`computation: {target}` {}, so the computation is missing and can't be attested (§10.3)",
                describe_missing_file(resolved.as_ref())
            )),
        },
        None => {
            if markdown::section_has_fenced_block(body, "Computation") != Some(true) {
                out.warning(
                    "an `Attested Computation` has no `computation` and no fenced code block in a `Computation` section, so the computation is missing and can't be attested (§10.3)"
                        .to_string(),
                );
            }
        }
    }
}

fn describe_missing_file(resolved: Option<&Resolved>) -> String {
    match resolved {
        Some(Resolved::OutsideRoot) => {
            "leaves the bundle root, so it is external and never read".to_string()
        }
        Some(Resolved::Missing(p)) => format!("resolves to `{p}`, which doesn't exist"),
        Some(Resolved::Directory(p)) => format!("resolves to the directory `{p}/`"),
        _ => "doesn't resolve to a file".to_string(),
    }
}

fn check_root_index(text: &str, context: &Context<'_>, out: &mut Out<'_>) {
    let Ok(Some(mapping)) = parse_frontmatter(text, out) else {
        return;
    };
    if let Some(version) = values::present(mapping.get("okf_version")) {
        match version {
            Value::String(text) if is_version(text) => {
                if crate::version::parse_okf_version(text)
                    .is_some_and(|parsed| parsed > crate::version::OKF_VERSION)
                {
                    out.warning(format!(
                        "the bundle declares OKF {text}: okf-rs reads it as OKF 0.3, so fields or rules added after 0.3 may be missing or misread (§12)"
                    ));
                }
            }
            Value::String(text) => out.warning(format!(
                "`okf_version: {text}` is not a `<major>.<minor>` version such as \"0.3\" (§8.1, §12)"
            )),
            other => out.warning(format!(
                "`okf_version: {}` is not a quoted string: write `okf_version: \"0.3\"` (§4, §8.1)",
                values::display(other)
            )),
        }
    }
    for key in ["title", "description"] {
        if let Some(value) = values::present(mapping.get(key)) {
            if !value.is_string() {
                out.warning(format!(
                    "`{key}: {}` is not a string (§8.1)",
                    values::display(value)
                ));
            }
        }
    }
    if let Some(value) = values::present(mapping.get("license")) {
        match value.as_str() {
            None => out.warning(format!(
                "`license: {}` is not a string: use an SPDX expression or a path to a license file (§8.1)",
                values::display(value)
            )),
            Some(license) if looks_like_path(license) => {
                match path::resolve(license, out.file, context.paths) {
                    Some(Resolved::File(_)) | Some(Resolved::Url) => {}
                    resolved => out.warning(format!(
                        "`license: {license}` looks like a path, but it {} (§8.1)",
                        describe_missing_file(resolved.as_ref())
                    )),
                }
            }
            Some(_) => {}
        }
    }
}

fn is_version(text: &str) -> bool {
    text.split_once('.').is_some_and(|(major, minor)| {
        [major, minor]
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// An SPDX expression has no `/` and doesn't end in a file extension such
/// as `.md` or `.txt`; anything else is read as a path (§8.1).
fn looks_like_path(license: &str) -> bool {
    let lower = license.to_ascii_lowercase();
    license.contains('/') || [".md", ".txt"].iter().any(|ext| lower.ends_with(ext))
}

/// `log.md`, at any level (§9).
fn check_log(text: &str, out: &mut Out<'_>) {
    check_no_frontmatter(text, "a `log.md`", "§9", out);
    let body = match frontmatter::split(text) {
        Frontmatter::Block { body, .. } => body,
        _ => text,
    };
    let mut previous: Option<NaiveDate> = None;
    for heading in markdown::headings(body)
        .into_iter()
        .filter(|h| h.level == 2)
    {
        let date = (heading.text.len() == 10)
            .then(|| NaiveDate::parse_from_str(&heading.text, "%Y-%m-%d").ok())
            .flatten();
        let Some(date) = date else {
            out.error(format!(
                "line {}: the date heading `## {}` must be a `YYYY-MM-DD` date (§9)",
                heading.line + line_offset(text, body),
                heading.text
            ));
            continue;
        };
        if previous.is_some_and(|previous| date > previous) {
            out.warning(format!(
                "line {}: `## {date}` comes after an older date; put the newest date first (§9)",
                heading.line + line_offset(text, body)
            ));
        }
        previous = Some(date);
    }
}

/// How many lines of `text` come before `body`, a suffix of it.
fn line_offset(text: &str, body: &str) -> usize {
    text[..text.len() - body.len()].matches('\n').count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issues(files: &[(&str, &str)]) -> Vec<Issue> {
        let paths = PathSet::new(files.iter().map(|(relative, _)| relative.to_string()));
        let markdown: Vec<MarkdownFile<'_>> = files
            .iter()
            .filter(|(relative, _)| relative.ends_with(".md"))
            .map(|(relative, text)| MarkdownFile {
                relative,
                bytes: text.as_bytes(),
            })
            .collect();
        check(&markdown, &paths)
    }

    fn messages(files: &[(&str, &str)], severity: Severity) -> Vec<String> {
        issues(files)
            .into_iter()
            .filter(|i| i.severity == severity)
            .map(|i| format!("{}: {}", i.file, i.message))
            .collect()
    }

    fn errors(files: &[(&str, &str)]) -> Vec<String> {
        messages(files, Severity::Error)
    }

    fn warnings(files: &[(&str, &str)]) -> Vec<String> {
        messages(files, Severity::Warning)
    }

    fn concept(frontmatter: &str) -> String {
        format!("---\ntype: Metric\n{frontmatter}---\n\nBody.\n")
    }

    fn assert_one(found: &[String], needle: &str) {
        assert_eq!(
            found.iter().filter(|m| m.contains(needle)).count(),
            1,
            "expected one message containing {needle:?} in {found:#?}"
        );
    }

    #[test]
    fn a_minimal_concept_is_conformant() {
        assert!(issues(&[("a.md", "---\ntype: Metric\n---\n")]).is_empty());
        assert!(issues(&[("a.md", "---\r\ntype: Metric\r\n---\r\nbody")]).is_empty());
    }

    #[test]
    fn frontmatter_that_does_not_parse_as_a_mapping_is_an_error() {
        let found = errors(&[
            ("list.md", "---\n- a\n---\n"),
            ("yaml.md", "---\ntype: [\n---\n"),
            ("dup.md", "---\ntype: A\ntype: B\n---\n"),
            ("open.md", "---\ntype: Metric\n"),
        ]);
        assert_one(&found, "list.md: the frontmatter is not a YAML mapping");
        assert_one(&found, "yaml.md: the frontmatter is not valid YAML");
        assert_one(
            &found,
            "dup.md: the frontmatter is not valid YAML, or repeats a key",
        );
        assert_one(&found, "open.md: the frontmatter has no closing `---` line");
        assert_eq!(found.len(), 4);
    }

    #[test]
    fn markdown_without_frontmatter_or_type_is_not_a_concept() {
        let files = [
            ("README.md", "# Readme\n"),
            ("notype.md", "---\ntitle: x\n---\n"),
            ("emptytype.md", "---\ntype: \"\"\n---\n"),
            ("listtype.md", "---\ntype: [a]\n---\n"),
        ];
        assert!(errors(&files).is_empty());
        let found = warnings(&files);
        assert_one(
            &found,
            "README.md: not a concept: the file has no frontmatter",
        );
        assert_one(
            &found,
            "notype.md: not a concept: the frontmatter has no `type`",
        );
        assert_one(
            &found,
            "emptytype.md: not a concept: the frontmatter has no `type`",
        );
        assert_one(
            &found,
            "listtype.md: not a concept: `type` must be a non-empty string",
        );
    }

    #[test]
    fn frontmatter_that_is_not_utf8_is_an_error() {
        let paths = PathSet::new(["a.md"]);
        let found = check(
            &[MarkdownFile {
                relative: "a.md",
                bytes: b"---\ntype: Caf\xe9\n---\n",
            }],
            &paths,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].severity, Severity::Error);
        assert!(found[0].message.contains("not UTF-8"));
    }

    /// §11.1: a file without frontmatter is not a concept and doesn't
    /// affect conformance, whatever its encoding.
    #[test]
    fn a_note_that_is_not_utf8_is_a_warning() {
        let paths = PathSet::new(["NOTES.md"]);
        let found = check(
            &[MarkdownFile {
                relative: "NOTES.md",
                bytes: b"# Notes\n\nCaf\xe9\n",
            }],
            &paths,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].severity, Severity::Warning);
        assert!(found[0]
            .message
            .contains("not a concept: the file is not UTF-8"));
    }

    #[test]
    fn reserved_files_follow_sections_8_and_9() {
        let found = errors(&[
            ("index.md", "---\nokf_version: \"0.3\"\n---\n# Root\n"),
            ("a/index.md", "---\ntitle: x\n---\n# A\n"),
            ("a/log.md", "---\ntitle: x\n---\n# Log\n\n## 2026-05-22\n"),
            (
                "log.md",
                "# Log\n\n## 2026-05-22\n\n## May 15\n\n```\n## not a heading\n```\n",
            ),
            ("b/index.md", "* [x](x.md)\n"),
        ]);
        assert_one(
            &found,
            "a/index.md: an `index.md` in a subdirectory must not have frontmatter",
        );
        assert_one(&found, "a/log.md: a `log.md` must not have frontmatter");
        assert_one(
            &found,
            "log.md: line 5: the date heading `## May 15` must be a `YYYY-MM-DD` date",
        );
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn reserved_files_are_never_checked_as_concepts() {
        // A log.md with a concept's frontmatter is an error, not a concept
        // with a missing title or a bad status.
        let found = issues(&[("log.md", "---\ntype: Metric\nstatus: nope\n---\n")]);
        assert_eq!(found.len(), 1, "{found:#?}");
    }

    #[test]
    fn log_dates_out_of_order_and_invalid_dates() {
        let log = "# Log\n\n## 2026-05-15\n\n## 2026-05-22\n\n## 2026-02-30\n";
        let found = issues(&[("log.md", log)]);
        let warnings: Vec<_> = found
            .iter()
            .filter(|i| i.severity == Severity::Warning)
            .collect();
        let errors: Vec<_> = found
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .collect();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0]
            .message
            .contains("line 5: `## 2026-05-22` comes after an older date"));
        assert_eq!(errors.len(), 1);
        assert!(errors[0]
            .message
            .contains("`## 2026-02-30` must be a `YYYY-MM-DD` date"));
    }

    #[test]
    fn root_index_keys() {
        let root = "---\nokf_version: 0.3\ntitle: [x]\ndescription: ok\nlicense: /LICENSE.md\nx-acme-owner: data\ngenerator_name: okf-rs\n---\n";
        let found = warnings(&[("index.md", root)]);
        assert_one(&found, "`okf_version: 0.3` is not a quoted string");
        assert_one(&found, "`title: [x]` is not a string");
        assert_one(&found, "`license: /LICENSE.md` looks like a path, but it resolves to `LICENSE.md`, which doesn't exist");
        assert_eq!(found.len(), 3, "{found:#?}");

        let good = "---\nokf_version: \"0.3\"\nlicense: CC-BY-4.0\n---\n";
        assert!(issues(&[("index.md", good)]).is_empty());
        let path = "---\nlicense: LICENSE.md\n---\n";
        assert!(issues(&[("index.md", path), ("LICENSE.md", "MIT\n")])
            .iter()
            .all(|i| !i.message.contains("license")));
        let bad = "---\nokf_version: \"v3\"\n---\n";
        assert_one(
            &warnings(&[("index.md", bad)]),
            "is not a `<major>.<minor>` version",
        );
        let broken = "---\nokf_version: [\n---\n";
        assert_one(
            &errors(&[("index.md", broken)]),
            "index.md: the frontmatter is not valid YAML",
        );
    }

    #[test]
    fn unknown_status_shows_the_raw_value() {
        let found = warnings(&[("a.md", &concept("status: Retired\n"))]);
        assert_one(
            &found,
            "`status: Retired` is not `draft`, `stable` or `deprecated`",
        );
        assert!(issues(&[("a.md", &concept("status: \"\"\n"))]).is_empty());
    }

    #[test]
    fn superseded_by_must_be_one_path_to_a_concept_with_status_deprecated() {
        let target = ("metrics/new.md", "---\ntype: Metric\n---\n");
        let asset = ("metrics/chart.png", "");
        let ok = concept("status: deprecated\nsuperseded_by: /metrics/new.md\n");
        assert!(issues(&[("metrics/old.md", &ok), target]).is_empty());
        let relative = concept("status: deprecated\nsuperseded_by: new.md\n");
        assert!(issues(&[("metrics/old.md", &relative), target]).is_empty());

        let not_deprecated = concept("superseded_by: /metrics/new.md\n");
        assert_one(
            &warnings(&[("metrics/old.md", &not_deprecated), target]),
            "has a meaning only with `status: deprecated`",
        );
        let list = concept("status: deprecated\nsuperseded_by: [a.md, b.md]\n");
        assert_one(
            &warnings(&[("metrics/old.md", &list), target]),
            "must be one path",
        );
        let missing = concept("status: deprecated\nsuperseded_by: /metrics/gone.md\n");
        assert_one(
            &warnings(&[("metrics/old.md", &missing), target]),
            "resolves to `metrics/gone.md`, which doesn't exist",
        );
        let to_asset = concept("status: deprecated\nsuperseded_by: chart.png\n");
        assert_one(
            &warnings(&[("metrics/old.md", &to_asset), target, asset]),
            "which is an asset",
        );
        let outside = concept("status: deprecated\nsuperseded_by: ../../x.md\n");
        assert_one(
            &warnings(&[("metrics/old.md", &outside)]),
            "leaves the bundle root",
        );
        let readme = concept("status: deprecated\nsuperseded_by: README.md\n");
        assert_one(
            &warnings(&[("metrics/old.md", &readme), ("metrics/README.md", "# x\n")]),
            "which is not a concept",
        );
    }

    #[test]
    fn timestamps_accept_both_forms_and_warn_on_others() {
        let good = concept(
            "generated: { by: agent/1, at: 2026-06-30 }\nverified: { by: \"human:a\", at: \"2026-06-30T12:00:00Z\" }\nstale_after: 2026-12-31\nsources:\n  - { resource: https://x.example, last_modified: 2026-06-01T00:00:00+02:00 }\nusage_window: { from: 2026-06-01, to: \"2026-06-30\" }\n",
        );
        assert!(
            issues(&[("a.md", &good)]).is_empty(),
            "{:#?}",
            issues(&[("a.md", &good)])
        );
        let empty = concept("stale_after: \"\"\ngenerated: { by: agent/1, at: null }\n");
        assert!(issues(&[("a.md", &empty)]).is_empty());

        let bad = concept(
            "generated: { by: agent/1, at: yesterday }\nverified: { by: \"human:a\", at: soon }\nstale_after: next quarter\nsources:\n  - { resource: x, last_modified: 2026/06/01 }\nusage_window: { from: 2026-06-01, to: June }\n",
        );
        let found = warnings(&[("a.md", &bad)]);
        assert_one(&found, "`generated.at: yesterday` is not a date");
        assert_one(&found, "`verified` item 1: `at: soon` is not a date or an RFC 3339 date-time, so the event is ignored for trust");
        assert_one(&found, "`stale_after: next quarter` is not a date (`YYYY-MM-DD`) or an RFC 3339 date-time, so consumers never treat the concept as fresh");
        assert_one(&found, "`sources.last_modified: 2026/06/01`");
        assert_one(&found, "`usage_window.to: June`");
        assert_eq!(found.len(), 5, "{found:#?}");
    }

    #[test]
    fn verified_events_without_by_or_at_are_ignored_for_trust() {
        let yaml = concept(
            "verified:\n  - { by: \"human:a\" }\n  - { at: 2026-06-30 }\n  - just text\n  - { by: \"human:b\", at: 2026-06-30 }\n",
        );
        let found = warnings(&[("a.md", &yaml)]);
        assert_one(
            &found,
            "`verified` item 1 has no `at`, so it is ignored for trust",
        );
        assert_one(
            &found,
            "`verified` item 2 has no `by`, so it is ignored for trust",
        );
        assert_one(&found, "`verified` item 3 is not a mapping");
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn generated_without_by_is_ignored() {
        let found = warnings(&[("a.md", &concept("generated: { at: 2026-06-30 }\n"))]);
        assert_one(
            &found,
            "`generated` has no `by`, which it requires, so it is ignored",
        );
    }

    #[test]
    fn sources_entries_without_resource_are_ignored() {
        let yaml = concept(
            "sources:\n  - { title: no resource }\n  - { resource: all queries in project X, usage_count: -1 }\n",
        );
        let found = warnings(&[("a.md", &yaml)]);
        assert_one(
            &found,
            "`sources` item 1 has no `resource`, which it requires, so it is ignored",
        );
        assert_one(
            &found,
            "`sources` item 2: `usage_count: -1` is not a non-negative integer",
        );
        assert_eq!(found.len(), 2);
        // One entry without the list dash is a list with one item.
        let single = concept("sources: { resource: https://x.example }\n");
        assert!(issues(&[("a.md", &single)]).is_empty());
    }

    #[test]
    fn tags_may_be_a_scalar_but_items_must_be_strings() {
        assert!(issues(&[("a.md", &concept("tags: finance, revenue\n"))]).is_empty());
        let found = warnings(&[("a.md", &concept("tags: [a, 1, b]\n"))]);
        assert_one(&found, "`tags` item `1` is not a string");
    }

    #[test]
    fn any_scheme_or_tool_actor_is_accepted() {
        let yaml = concept(
            "generated: { by: reference_agent/gemini-2.5-pro }\nverified:\n  - { by: \"team:platform\", at: 2026-06-30 }\n  - { by: \"bot:ci\", at: 2026-06-30 }\n  - { by: \"human:a@acme\", at: 2026-06-30 }\n  - { by: \"process:nightly\", at: 2026-06-30 }\nsources:\n  - { resource: x, author: \"team:docs\" }\n",
        );
        assert!(issues(&[("a.md", &yaml)]).is_empty());
        let odd = concept(
            "generated: { by: some-random-name }\nverified: { by: \"human:\", at: 2026-06-30 }\n",
        );
        let found = warnings(&[("a.md", &odd)]);
        assert_one(&found, "`generated.by: some-random-name` is not an actor");
        assert_one(&found, "`verified.by: human:` is not an actor");
    }

    #[test]
    fn attested_computations() {
        let minimal = "---\ntype: Attested Computation\n---\n\nNo computation here.\n";
        let found = warnings(&[("c.md", minimal)]);
        assert_one(&found, "has no `runtime`");
        assert_one(&found, "has no `attester`");
        assert_one(&found, "no fenced code block in a `Computation` section");
        assert!(errors(&[("c.md", minimal)]).is_empty());

        let complete = "---\ntype: Attested Computation\nruntime: bigquery\nparameters:\n  - { name: year, type: integer, required: true }\n  - { name: month }\n  - plain\nattester:\n  resource: /attesters/check.py\n---\n\n# Computation\n\n```sql\nSELECT 1\n```\n";
        let found = warnings(&[("c.md", complete)]);
        assert_one(&found, "`parameters` item 2 has no `type`");
        assert_one(&found, "`parameters` item 3 has no `name` or `type`");
        assert_eq!(found.len(), 2, "{found:#?}");

        let file = "---\ntype: Attested Computation\nruntime: dbt\nattester: { resource: /a.py }\ncomputation: /sql/revenue.sql\n---\n";
        assert!(issues(&[("c.md", file), ("sql/revenue.sql", "")]).is_empty());
        assert_one(
            &warnings(&[("c.md", file)]),
            "`computation: /sql/revenue.sql` resolves to `sql/revenue.sql`, which doesn't exist",
        );
    }

    #[test]
    fn unknown_keys_and_types_are_accepted() {
        let yaml = "---\ntype: Something New\nowner: team:x\nx-acme-review: REV-1\ngenerated:\n  by: agent/1\n  x-acme-run: 7\n---\n";
        assert!(issues(&[("a.md", yaml)]).is_empty());
    }

    /// Every upstream reference bundle (`tests/fixtures/okf-reference/`)
    /// is conformant, with no warning either.
    #[test]
    fn the_upstream_reference_bundles_are_conformant() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/okf-reference");
        for bundle in ["acme_retail", "crypto_bitcoin", "ga4", "stackoverflow"] {
            let found = check_bundle(&root.join(bundle)).unwrap();
            assert!(found.is_empty(), "{bundle}: {found:#?}");
        }
    }

    /// The okf-rs 0.8 fixtures are conformant too: 0.8 wrote nothing OKF
    /// 0.3 forbids. Only `v08-edited`'s hand-written note uses keys whose
    /// meaning changed, and they are valid values.
    #[test]
    fn the_okf_rs_0_8_fixtures_are_conformant() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/upgrade-0.8");
        for bundle in ["v08-plain", "v08-edited"] {
            let found = check_bundle(&root.join(bundle)).unwrap();
            assert!(found.is_empty(), "{bundle}: {found:#?}");
        }
    }
}
