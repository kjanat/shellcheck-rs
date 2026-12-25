//! Port of `ShellCheck.Formatter.TTY`: the default human-readable output.
//!
//! Reproduces the "In <file> line N:" context blocks, the caret/underline
//! arrows, the "Did you mean:" fix excerpts, and the trailing "For more
//! information:" wiki list. Coloring is gated on the resolved color mode
//! (see `super::ColorFunc`).

use std::fmt::Write;

use rshellcheck_core::interface::PositionedComment;
use rshellcheck_core::interface::Severity;

use super::ColorFunc;
use super::fixer::apply_fix;
use super::fixer::fix_mconcat;
use super::fixer::lines as hs_lines;
use super::fixer::map_positions;
use super::fixer::unlines;

pub(crate) const WIKI_LINK: &str = "https://www.shellcheck.net/wiki/";
const DOCS_LINK: &str = "https://github.com/kjanat/shellcheck-rs/blob/master/docs/diagnostics.md";
const PORT_CODES: std::ops::RangeInclusive<i64> = 9000..=9999;

/// Codes considered "uninteresting" (generic parser errors), downranked in the
/// wiki summary.
const UNINTERESTING: &[i64] = &[1009, 1019, 1036, 1047, 1062, 1070, 1072, 1073, 1088, 1089];

/// A wiki-summary entry: (ranking, code, message). Ranking is
/// (`rank_char`, severity, code) to match the Haskell `Ranking`.
#[derive(Clone)]
pub struct WikiEntry {
    ranking: (char, Severity, i64),
    code: i64,
    message: String,
}

const fn severity_text(sev: Severity) -> &'static str {
    match sev {
        Severity::ErrorC => "error",
        Severity::WarningC => "warning",
        Severity::InfoC => "info",
        Severity::StyleC => "style",
    }
}

fn rank_error(c: &PositionedComment) -> (char, Severity, i64) {
    let rank = if UNINTERESTING.contains(&c.comment.code) {
        'Z'
    } else {
        'A'
    };
    (rank, c.comment.severity, c.comment.code)
}

/// `makeArrow` + `cuteIndent`.
fn cute_indent(c: &PositionedComment) -> String {
    let col = c.start.column;
    let same_line = c.start.line == c.end.line;
    let delta = c.end.column - c.start.column;
    let arrow = if same_line && delta > 2 && delta < 32 {
        let mut a = String::from("^");
        for _ in 0..(delta - 2) {
            a.push('-');
        }
        a.push('^');
        a
    } else {
        "^--".to_string()
    };
    let indent = " ".repeat(usize::try_from(col - 1).unwrap_or(0));
    format!(
        "{indent}{arrow} SC{} ({}): {}",
        c.comment.code,
        severity_text(c.comment.severity),
        c.comment.message
    )
}

/// The text of 1-based `line`, or empty when the file has no such line.
fn source_line(file_lines: &[String], line: i64) -> String {
    usize::try_from(line - 1)
        .ok()
        .and_then(|i| file_lines.get(i))
        .cloned()
        .unwrap_or_default()
}

/// `sliceFile`: rebase a fix (and the excerpt lines) to the lines it spans.
fn slice_file(
    fix: &rshellcheck_core::interface::Fix,
    file_lines: &[String],
) -> (rshellcheck_core::interface::Fix, Vec<String>) {
    let mut min_line = i64::MAX;
    let mut max_line = i64::MIN;
    for r in &fix.replacements {
        for p in [&r.start, &r.end] {
            min_line = min_line.min(p.line);
            max_line = max_line.max(p.line);
        }
    }
    if fix.replacements.is_empty() {
        return (fix.clone(), Vec::new());
    }
    let excerpt: Vec<String> = (min_line.max(1)..=max_line.max(1))
        .map(|line| source_line(file_lines, line))
        .collect();
    let adjusted = map_positions(fix, |p| rshellcheck_core::interface::Position {
        line: p.line - min_line + 1,
        ..p.clone()
    });
    (adjusted, excerpt)
}

/// Append the "Did you mean:" excerpt for the fixes on this line, if any.
fn show_fixed_string(
    color: &ColorFunc,
    comments: &[&PositionedComment],
    file_lines: &[String],
    out: &mut String,
) {
    let fixes: Vec<rshellcheck_core::interface::Fix> =
        comments.iter().filter_map(|c| c.fix.clone()).collect();
    if fixes.is_empty() {
        return;
    }
    let merged = fix_mconcat(&fixes);
    let (excerpt_fix, excerpt) = slice_file(&merged, file_lines);
    out.push_str(&color("message", "Did you mean:"));
    out.push('\n');
    // `putStrLn $ unlines $ applyFix ...`: unlines adds a trailing '\n', and
    // putStrLn adds one more.
    out.push_str(&unlines(&apply_fix(&excerpt_fix, &excerpt)));
    out.push('\n');
}

/// Render one file's comments (already sorted), accumulating wiki entries.
pub fn render_file(
    color: &ColorFunc,
    filename: &str,
    contents: &str,
    comments: &[PositionedComment],
    wiki: &mut Vec<WikiEntry>,
    out: &mut String,
) {
    for c in comments {
        wiki.push(WikiEntry {
            ranking: rank_error(c),
            code: c.comment.code,
            message: c.comment.message.clone(),
        });
    }

    let file_lines = hs_lines(contents);

    // Group consecutive comments by start line (they are already sorted).
    let mut i = 0;
    while i < comments.len() {
        let line_num = comments[i].start.line;
        let mut j = i;
        while j < comments.len() && comments[j].start.line == line_num {
            j += 1;
        }
        let group: Vec<&PositionedComment> = comments[i..j].iter().collect();

        let line = source_line(&file_lines, line_num);

        out.push('\n');
        out.push_str(&color(
            "message",
            &format!("In {filename} line {line_num}:"),
        ));
        out.push('\n');
        out.push_str(&color("source", &line));
        out.push('\n');
        for c in &group {
            out.push_str(&color(severity_text(c.comment.severity), &cute_indent(c)));
            out.push('\n');
        }
        out.push('\n');
        show_fixed_string(color, &group, &file_lines, out);

        i = j;
    }
}

/// `outputWiki`: the trailing "For more information:" list. Consumes the
/// accumulated entries.
pub fn render_wiki(entries: &[WikiEntry], wiki_link_count: usize, out: &mut String) {
    // Sort the whole entry, nub by ranking (keep first), then take N: of a code
    // with several messages, the smallest message stays.
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| (a.ranking, a.code, &a.message).cmp(&(b.ranking, b.code, &b.message)));
    let mut seen: Vec<(char, Severity, i64)> = Vec::new();
    let mut deduped: Vec<&WikiEntry> = Vec::new();
    for e in &sorted {
        if !seen.contains(&e.ranking) {
            seen.push(e.ranking);
            deduped.push(e);
        }
    }
    let issues: Vec<&WikiEntry> = deduped.into_iter().take(wiki_link_count).collect();
    if issues.is_empty() {
        return;
    }
    out.push_str("For more information:\n");
    for e in issues {
        let link = if PORT_CODES.contains(&e.code) {
            format!("{DOCS_LINK}#sc{}", e.code)
        } else {
            format!("{WIKI_LINK}SC{}", e.code)
        };
        let _ = writeln!(out, "  {link} -- {}", shorten(&e.message));
    }
}

fn shorten(msg: &str) -> String {
    const LIMIT: usize = 36;
    let len = msg.chars().count();
    if len < LIMIT {
        msg.to_string()
    } else {
        let head: String = msg.chars().take(LIMIT - 3).collect();
        format!("{head}...")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wiki_list_shows_the_smallest_message_of_a_code() {
        let entry = |code, message: &str| WikiEntry {
            ranking: ('A', Severity::WarningC, code),
            code,
            message: message.to_string(),
        };
        let entries = [
            entry(2154, "b is referenced but not assigned."),
            entry(2034, "x appears unused."),
            entry(2154, "a is referenced but not assigned."),
            entry(2034, "Y appears unused."),
        ];
        let mut out = String::new();
        render_wiki(&entries, 3, &mut out);
        assert_eq!(
            out,
            "For more information:\n  \
             https://www.shellcheck.net/wiki/SC2034 -- Y appears unused.\n  \
             https://www.shellcheck.net/wiki/SC2154 -- a is referenced but not assigned.\n"
        );
    }
}
