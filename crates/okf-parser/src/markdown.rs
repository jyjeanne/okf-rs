//! The parts of a Markdown body that OKF gives a meaning to: links (§6.1),
//! headings (§9 log dates, §10.3 the `Computation` section) and fenced code
//! blocks (§10.3).
//!
//! This is not a full CommonMark parser. It knows enough to leave code
//! alone: text inside fenced code blocks (```` ``` ```` or `~~~`) and inline
//! code spans is never read as a link or a heading. Indented code blocks
//! aren't recognized.

/// A link target found in a body (§6.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The target as written, without angle brackets or title. Resolve it
    /// with [`crate::path::resolve`].
    pub target: String,
    /// 1-based line number in the text that was scanned.
    pub line: usize,
}

/// An ATX heading (`# Title`, `## 2026-05-22`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// 1 to 6.
    pub level: usize,
    /// The heading text, trimmed, without a closing `#` sequence.
    pub text: String,
    /// 1-based line number in the text that was scanned.
    pub line: usize,
}

/// One line of a body, and whether it belongs to a fenced code block.
#[derive(Debug, Clone, Copy)]
struct Line<'a> {
    text: &'a str,
    number: usize,
    kind: LineKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineKind {
    Text,
    /// An opening or closing fence line.
    Fence,
    /// A line inside a fenced code block.
    Code,
}

fn lines(text: &str) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    // The open fence's character and length.
    let mut open: Option<(char, usize)> = None;
    for (index, raw) in text.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_start();
        let fence = ['`', '~'].into_iter().find_map(|c| {
            let run = trimmed.len() - trimmed.trim_start_matches(c).len();
            (run >= 3).then_some((c, run))
        });
        let kind = match (open, fence) {
            (None, Some((c, run))) => {
                // An info string can't contain a backtick in a backtick fence.
                if c == '`' && trimmed[run..].contains('`') {
                    LineKind::Text
                } else {
                    open = Some((c, run));
                    LineKind::Fence
                }
            }
            (Some((c, run)), Some((close_c, close_run)))
                if c == close_c && close_run >= run && trimmed[close_run..].trim().is_empty() =>
            {
                open = None;
                LineKind::Fence
            }
            (Some(_), _) => LineKind::Code,
            (None, None) => LineKind::Text,
        };
        lines.push(Line {
            text: line,
            number: index + 1,
            kind,
        });
    }
    lines
}

/// The ATX headings of `text`, outside fenced code blocks.
pub fn headings(text: &str) -> Vec<Heading> {
    lines(text)
        .into_iter()
        .filter(|line| line.kind == LineKind::Text)
        .filter_map(|line| heading(line.text).map(|(level, text)| (line.number, level, text)))
        .map(|(line, level, text)| Heading { level, text, line })
        .collect()
}

/// Parses an ATX heading line: up to three spaces, one to six `#`, then a
/// space or the end of the line.
fn heading(line: &str) -> Option<(usize, String)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let level = rest.len() - rest.trim_start_matches('#').len();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &rest[level..];
    if !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    let mut text = rest.trim();
    // A closing sequence of `#` is not part of the text when a space
    // precedes it.
    let without_closing = text.trim_end_matches('#');
    if without_closing.is_empty() {
        text = "";
    } else if without_closing.ends_with([' ', '\t']) {
        text = without_closing.trim_end();
    }
    Some((level, text.to_string()))
}

/// The link targets of `text` (§6.1): inline links and images
/// (`[text](target)`, `![alt](target)`) and reference definitions
/// (`[label]: target`). Footnote definitions (`[^id]: text`) and wikilinks
/// (`[[page]]`) are not links. Links inside code are skipped.
pub fn links(text: &str) -> Vec<Link> {
    let mut links = Vec::new();
    for line in lines(text) {
        if line.kind != LineKind::Text {
            continue;
        }
        let visible = without_code_spans(line.text);
        if let Some(target) = reference_definition(&visible) {
            links.push(Link {
                target,
                line: line.number,
            });
            continue;
        }
        let mut rest = visible.as_str();
        while let Some(at) = rest.find("](") {
            rest = &rest[at + 2..];
            if let Some((target, after)) = inline_destination(rest) {
                if !target.is_empty() {
                    links.push(Link {
                        target,
                        line: line.number,
                    });
                }
                rest = after;
            }
        }
    }
    links
}

/// Whether the section whose heading text is `title` (at any level) has a
/// fenced code block before the next heading of the same or a higher level
/// (§10.3). `None` when there is no such section.
pub fn section_has_fenced_block(text: &str, title: &str) -> Option<bool> {
    let lines = lines(text);
    let start = lines.iter().position(|line| {
        line.kind == LineKind::Text && heading(line.text).is_some_and(|(_, t)| t == title)
    })?;
    let (level, _) = heading(lines[start].text)?;
    for line in &lines[start + 1..] {
        match line.kind {
            LineKind::Fence | LineKind::Code => return Some(true),
            LineKind::Text => {
                if heading(line.text).is_some_and(|(other, _)| other <= level) {
                    return Some(false);
                }
            }
        }
    }
    Some(false)
}

/// `line` with each inline code span replaced by spaces, so nothing in it
/// reads as a link.
fn without_code_spans(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'`' {
            let next = line[i..].find('`').map_or(line.len(), |n| i + n);
            out.push_str(&line[i..next]);
            i = next;
            continue;
        }
        let run = line[i..].len() - line[i..].trim_start_matches('`').len();
        let closing = "`".repeat(run);
        // The span closes at the next run of exactly `run` backticks.
        let mut search = i + run;
        let mut close = None;
        while let Some(found) = line[search..].find(&closing) {
            let at = search + found;
            let len = line[at..].len() - line[at..].trim_start_matches('`').len();
            if len == run {
                close = Some(at);
                break;
            }
            search = at + len;
        }
        match close {
            Some(at) => {
                let end = at + run;
                out.extend(std::iter::repeat_n(' ', line[i..end].chars().count()));
                i = end;
            }
            None => {
                out.push_str(&line[i..i + run]);
                i += run;
            }
        }
    }
    out
}

/// The destination of an inline link, given the text after `](`, and the
/// text after the link. `None` when the link isn't closed on this line.
fn inline_destination(text: &str) -> Option<(String, &str)> {
    let text = text.trim_start_matches([' ', '\t']);
    if let Some(rest) = text.strip_prefix('<') {
        let end = rest.find('>')?;
        let after = &rest[end + 1..];
        let close = after.find(')')?;
        return Some((rest[..end].to_string(), &after[close + 1..]));
    }
    let mut depth = 0usize;
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some((text[..i].to_string(), &text[i + 1..])),
            ')' => depth -= 1,
            ' ' | '\t' if depth == 0 => {
                // A title follows; the link ends at the next `)`.
                let close = text[i..].find(')')?;
                return Some((text[..i].to_string(), &text[i + close + 1..]));
            }
            _ => {}
        }
    }
    None
}

/// The destination of a reference definition line, `[label]: target`.
fn reference_definition(line: &str) -> Option<String> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = line[indent..].strip_prefix('[')?;
    if rest.starts_with('^') || rest.starts_with('[') {
        return None;
    }
    let end = rest.find("]:")?;
    if end == 0 {
        return None;
    }
    let target = rest[end + 2..].trim_start();
    let target = match target.strip_prefix('<') {
        Some(inner) => &inner[..inner.find('>')?],
        None => target.split([' ', '\t']).next().unwrap_or(""),
    };
    (!target.is_empty()).then(|| target.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets(text: &str) -> Vec<String> {
        links(text).into_iter().map(|l| l.target).collect()
    }

    #[test]
    fn finds_inline_links_images_and_reference_definitions() {
        let text = "See [a](a.md) and ![chart](img/chart.png \"Chart\").\n\
                    Also [b]( <my file.md> ) and [c](c.md#part).\n\
                    [ref]: /refs/x.md \"Title\"\n\
                    [angled]: <y z.md>\n";
        assert_eq!(
            targets(text),
            [
                "a.md",
                "img/chart.png",
                "my file.md",
                "c.md#part",
                "/refs/x.md",
                "y z.md"
            ]
        );
        assert_eq!(links(text)[2].line, 2);
    }

    #[test]
    fn balanced_parentheses_stay_in_the_target() {
        assert_eq!(
            targets("[w](https://en.wikipedia.org/wiki/Rust_(language))"),
            ["https://en.wikipedia.org/wiki/Rust_(language)"]
        );
    }

    #[test]
    fn skips_code_footnotes_wikilinks_and_empty_targets() {
        let text = "`[not](a.md)` and ``[nor](b.md) with ` inside``\n\
                    ```rust\n\
                    let x = [y](z.md);\n\
                    ```\n\
                    ~~~~\n\
                    [no](c.md)\n\
                    ```\n\
                    still code [no](d.md)\n\
                    ~~~~\n\
                    [^note]: A footnote, not a link.\n\
                    See [[wiki page]] and [empty]().\n\
                    After the code: [yes](e.md)\n";
        assert_eq!(targets(text), ["e.md"]);
    }

    #[test]
    fn an_unclosed_backtick_is_literal() {
        assert_eq!(targets("a ` b [c](c.md)"), ["c.md"]);
    }

    #[test]
    fn reads_atx_headings_outside_code() {
        let text = "# Bundle history\n\n## 2026-10-28 ##\n\n```\n## not a heading\n```\n   ### Indented #\n####### too deep\n#nospace\n#\n";
        let found: Vec<(usize, String, usize)> = headings(text)
            .into_iter()
            .map(|h| (h.level, h.text, h.line))
            .collect();
        assert_eq!(
            found,
            [
                (1, "Bundle history".to_string(), 1),
                (2, "2026-10-28".to_string(), 3),
                (3, "Indented".to_string(), 8),
                (1, String::new(), 11),
            ]
        );
    }

    #[test]
    fn finds_the_fenced_block_of_a_section() {
        let inline = "# Computation\n\n```sql\nSELECT 1\n```\n\n# Notes\n";
        assert_eq!(section_has_fenced_block(inline, "Computation"), Some(true));
        let nested = "## Computation\n\n### Query\n\n~~~\nSELECT 1\n~~~\n";
        assert_eq!(section_has_fenced_block(nested, "Computation"), Some(true));
        let after = "# Computation\n\nSee the file.\n\n# Notes\n\n```\nx\n```\n";
        assert_eq!(section_has_fenced_block(after, "Computation"), Some(false));
        assert_eq!(section_has_fenced_block("# Other\n", "Computation"), None);
    }
}
