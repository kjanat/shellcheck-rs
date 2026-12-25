//! Classes that ask the oracle about the script with other characters where it misreads some.
//!
//! A class changes only the characters that the oracle misreads: a line feed inside a text to a
//! space, a short escape to a full one, a Unicode dash to a minus. What the port finds must not
//! depend on them, so it must find the same in both scripts, each finding at its place. The
//! oracle's answer for the changed script is the evidence: it must equal the port's, or differ
//! only by what another class explains.

use std::collections::BTreeMap;
use std::ops::Range;

use rshellcheck_core::ast::Id;
use rshellcheck_core::ast::InnerToken;
use rshellcheck_core::ast::Token;
use rshellcheck_core::ast_lib::get_literal_string;
use rshellcheck_core::parser::ParseOutput;

use super::Deviation;
use super::Lines;
use super::agree_or_explain;
use super::oracle_on_a_twin;
use super::past;
use super::shell_hint;
use crate::CommentKey;
use crate::oracle::Oracle;

/// The codes whose patterns ShellCheck matches with each line of a text over several lines, and
/// the port with the whole text.
const WHOLE_TEXT_CODES: [i64; 11] = [
    2001, 2154, 2164, 2174, 2180, 2183, 3036, 3037, 3040, 3041, 3042,
];

/// The codes that depend on what `$'..'` stands for: a backslash, a line feed or a letter in it.
const ESCAPE_CODES: [i64; 6] = [1001, 1012, 2020, 2028, 2141, 2289];

/// The port's error for a Unicode dash where a minus belongs.
const UNICODE_DASH: i64 = 1100;

/// A script and what both tools say of it.
struct Difference<'a> {
    script: &'a str,
    filename: &'a str,
    shell: Option<&'a str>,
    port: &'a [CommentKey],
    oracle: &'a [CommentKey],
    runner: Option<&'a Oracle>,
}

impl Difference<'_> {
    /// The findings of `codes` that only one tool gives.
    fn findings(&self, codes: &[i64]) -> Vec<&CommentKey> {
        let differs = |key: &&CommentKey| {
            let times = |keys: &[CommentKey]| keys.iter().filter(|k| k == key).count();
            codes.contains(&key.code) && times(self.port) != times(self.oracle)
        };
        let of_both = self.port.iter().chain(self.oracle);
        of_both.filter(differs).collect()
    }

    fn parsed(&self) -> ParseOutput {
        rshellcheck_core::parser::parse_script_with(
            self.filename,
            self.script,
            self.shell.is_some(),
            shell_hint(self.filename, self.shell),
        )
    }

    /// The classes of what else differs on the script with `edits`. `expected` is what the port
    /// must find there, at the places of this script, and `may_change` says which findings the
    /// oracle may give for one of the two scripts alone. `None` where the other classes explain
    /// this script without the edits.
    fn on_the_edited_script(
        &self,
        others: &[&'static Deviation],
        edits: &Edits,
        expected: &[CommentKey],
        may_change: impl Fn(&CommentKey) -> bool,
    ) -> Option<Vec<&'static Deviation>> {
        let twin = edits.applied_to(self.script)?;
        let keys = crate::port_keys(&twin, self.filename, self.shell).ok()?;
        let moved = |keys: &[CommentKey]| edits.moved(self.script, &twin, keys);
        if moved(expected)? != with_one_line_messages(&keys) {
            return None;
        }
        let explain = |script, port, oracle| {
            let (filename, shell, runner) = (self.filename, self.shell, self.runner);
            agree_or_explain(others, script, filename, shell, port, oracle, runner)
        };
        if explain(self.script, self.port, self.oracle).is_some() {
            return None;
        }
        let answer = oracle_on_a_twin(self.runner?, &twin, self.filename, self.shell)?;
        let kept = |keys: Vec<CommentKey>| -> Vec<CommentKey> {
            keys.into_iter().filter(|key| !may_change(key)).collect()
        };
        if kept(moved(self.oracle)?) != kept(with_one_line_messages(&answer)) {
            return None;
        }
        explain(&twin, &keys, &answer)
    }
}

/// The findings with a space for each line feed in a message. SC3041 quotes a flag of `set`, and
/// that flag can be a line feed in the script and a space in the edited one.
fn with_one_line_messages(keys: &[CommentKey]) -> Vec<CommentKey> {
    let on_one_line = |key: &CommentKey| CommentKey {
        message: key.message.replace('\n', " "),
        ..key.clone()
    };
    keys.iter().map(on_one_line).collect()
}

/// Bytes of a script, by start and end, with the text that takes their place.
#[derive(Default)]
struct Edits(BTreeMap<(usize, usize), &'static str>);

impl Edits {
    /// The edited script. `None` where nothing changes, and where two edits overlap.
    fn applied_to(&self, script: &str) -> Option<String> {
        let mut edited = String::with_capacity(script.len());
        let mut copied = 0;
        for (&(start, end), text) in &self.0 {
            edited.push_str(script.get(copied..start)?);
            edited.push_str(text);
            copied = end;
        }
        edited.push_str(script.get(copied..)?);
        (!self.0.is_empty()).then_some(edited)
    }

    /// The byte of the edited script for a byte of the script. What starts where a text goes in
    /// starts after that text, and what ends there ends before it.
    fn byte(&self, at: usize, is_an_end: bool) -> usize {
        let is_before = |&(&(start, end), _): &(&(usize, usize), &&str)| {
            end <= at && !(is_an_end && start == end && end == at)
        };
        self.0
            .iter()
            .take_while(is_before)
            .fold(at, |byte, (&(start, end), text)| {
                byte + text.len() - (end - start)
            })
    }

    /// The findings with their fixes at their places in the edited script. `None` where one is at
    /// no place of the script, or inside a text that changes.
    fn moved(&self, script: &str, twin: &str, keys: &[CommentKey]) -> Option<Vec<CommentKey>> {
        let lines = Lines::of(script);
        let place = |place: (i64, i64), is_an_end| {
            let byte = lines.byte_at(place.0, place.1)?;
            // A column past the end of its line has the byte of that end.
            let line = lines.line(place.0)?.0;
            let is_there = past((place.0, 1), &script[line..byte]) == place;
            let is_inside = |&(start, end): &(usize, usize)| start < byte && byte < end;
            if !is_there || self.0.keys().any(is_inside) {
                return None;
            }
            Some(past((1, 1), twin.get(..self.byte(byte, is_an_end))?))
        };
        let moved = |key: CommentKey| {
            let (line, column) = place((key.line, key.column), false)?;
            let is_empty = (key.line, key.column) == (key.end_line, key.end_column);
            let (end_line, end_column) = place((key.end_line, key.end_column), !is_empty)?;
            let replacement = |old: &crate::ReplacementKey| {
                let (line, column) = place((old.line, old.column), false)?;
                let is_empty = (old.line, old.column) == (old.end_line, old.end_column);
                let (end_line, end_column) = place((old.end_line, old.end_column), !is_empty)?;
                Some(crate::ReplacementKey {
                    line,
                    column,
                    end_line,
                    end_column,
                    ..old.clone()
                })
            };
            let fix = match &key.fix {
                Some(old) => Some(old.iter().map(replacement).collect::<Option<_>>()?),
                None => None,
            };
            Some(CommentKey {
                line,
                column,
                end_line,
                end_column,
                fix,
                ..key
            })
        };
        with_one_line_messages(keys)
            .into_iter()
            .map(moved)
            .collect()
    }
}

/// The classes of what else differs, where the oracle takes a line of a text for the whole text.
/// `^` and `$` match at each line in its patterns, and `.` matches no line feed. The evidence is
/// the oracle's answer on the script with a space for each line feed in that text, or for the
/// script of a `sed` with an option for each of its lines.
pub(super) fn text_over_lines(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let difference = Difference {
        script,
        filename,
        shell,
        port,
        oracle,
        runner,
    };
    let findings = difference.findings(&WHOLE_TEXT_CODES);
    if findings.is_empty() {
        return None;
    }
    let edits = on_one_line(script, &difference.parsed(), &findings);
    let others = super::except(classes, &super::TEXT_OVER_LINES);
    let is_of_a_text = |key: &CommentKey| WHOLE_TEXT_CODES.contains(&key.code);
    difference.on_the_edited_script(&others, &edits, port, is_of_a_text)
}

/// The edits that put the texts of these findings on one line.
fn on_one_line(script: &str, parsed: &ParseOutput, findings: &[&CommentKey]) -> Edits {
    let mut edits = Edits::default();
    let Some(root) = &parsed.root else {
        return edits;
    };
    let lines = Lines::of(script);
    let place = |id: Id| {
        let (from, to) = parsed.positions.get(&id)?;
        Some(lines.byte_of(from)?..lines.byte_of(to)?)
    };
    let mut line_feeds = Vec::new();
    let mut commands = Vec::new();
    // The body of a here document is no argument.
    let documents = std::cell::Cell::new(0);
    let is_a_document = |token: &Token| matches!(&*token.inner, InnerToken::T_HereDoc { .. });
    root.visit_stack(
        &mut |token| {
            documents.set(documents.get() + usize::from(is_a_document(token)));
            let Some(range) = place(token.id()).filter(|_| documents.get() == 0) else {
                return;
            };
            match &*token.inner {
                InnerToken::T_SimpleCommand { words, .. } => commands.push((range, words)),
                InnerToken::T_SingleQuoted(_) => {
                    line_feeds.extend(line_feeds_in(script, range, Escapes::None));
                }
                InnerToken::T_DollarSingleQuoted(_) => {
                    line_feeds.extend(line_feeds_in(script, range, Escapes::Decoded));
                }
                InnerToken::T_Literal(_) => {
                    line_feeds.extend(line_feeds_in(script, range, Escapes::Kept));
                }
                _ => {}
            }
        },
        &mut |token| documents.set(documents.get() - usize::from(is_a_document(token))),
    );
    let holds = |outer: &Range<usize>, start, end| outer.start <= start && end <= outer.end;
    for finding in findings {
        let (Some(start), Some(end)) = (
            lines.byte_at(finding.line, finding.column),
            lines.byte_at(finding.end_line, finding.end_column),
        ) else {
            continue;
        };
        if finding.code == 2001 {
            let of_sed = commands.iter().filter(|(range, _)| {
                // The pipeline or the command with its redirections.
                holds(&(start..end), range.start, range.end)
            });
            for (_, words) in of_sed {
                edits.0.extend(
                    with_an_option_for_each_line(script, words, &place).unwrap_or_default(),
                );
            }
            continue;
        }
        let mut texts = start..end;
        let has_a_line_feed = |texts: &Range<usize>| {
            line_feeds
                .iter()
                .any(|((from, to), _)| holds(texts, *from, *to))
        };
        if !has_a_line_feed(&texts) {
            // SC2174 is on the option, and SC3040 on the word after it.
            let around = commands
                .iter()
                .map(|(range, _)| range)
                .filter(|range| holds(range, start, end))
                .min_by_key(|range| range.len());
            texts = around.cloned().unwrap_or(texts);
        }
        for ((from, to), text) in &line_feeds {
            if holds(&texts, *from, *to) {
                edits.0.entry((*from, *to)).or_insert(text);
            }
        }
    }
    edits
}

/// What a backslash does in a text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Escapes {
    /// It is a character like any other, as in `'..'`.
    None,
    /// It takes the next character, and a line feed after it is no part of the text.
    Kept,
    /// It starts an escape, as in `$'..'`, where `\n` is a line feed.
    Decoded,
}

/// The line feeds of a text, each with as many spaces as it has characters.
fn line_feeds_in(
    script: &str,
    range: Range<usize>,
    escapes: Escapes,
) -> Vec<((usize, usize), &'static str)> {
    let mut found = Vec::new();
    let mut characters = script
        .get(range.clone())
        .unwrap_or_default()
        .char_indices()
        .map(|(at, character)| (range.start + at, character));
    while let Some((at, character)) = characters.next() {
        match character {
            '\n' => found.push(((at, at + 1), " ")),
            '\\' if escapes != Escapes::None => {
                let next = characters.next();
                if escapes == Escapes::Decoded && next.is_some_and(|(_, c)| c == 'n') {
                    found.push(((at, at + 2), "  "));
                }
            }
            _ => {}
        }
    }
    found
}

/// The edits that give `sed` its script as one `-e` for each line: `'a<line feed>b'` becomes
/// `-e 'a' -e 'b'`. `sed` puts a line feed between the texts of two `-e`, so it runs the same
/// script. A line feed with only blank lines before it or after it becomes a space: the oracle is
/// right about a script with one command. `None` where the words are no `sed` with one quoted
/// script over several lines.
fn with_an_option_for_each_line(
    script: &str,
    words: &[Token],
    place: &impl Fn(Id) -> Option<Range<usize>>,
) -> Option<Vec<((usize, usize), &'static str)>> {
    let is = |word: &Token, text: &str| get_literal_string(word).is_some_and(|s| s == text);
    let (argument, has_the_option) = match words {
        [sed, argument] if is(sed, "sed") => (argument, false),
        [sed, option, argument] if is(sed, "sed") && is(option, "-e") => (argument, true),
        _ => return None,
    };
    let InnerToken::T_NormalWord(parts) = &*argument.inner else {
        return None;
    };
    let [quoted] = parts.as_slice() else {
        return None;
    };
    let whole = place(quoted.id())?;
    let (line_feeds, between) = match &*quoted.inner {
        InnerToken::T_SingleQuoted(_) => {
            let line_feeds = line_feeds_in(script, whole.clone(), Escapes::None);
            (line_feeds, "' -e '")
        }
        InnerToken::T_DoubleQuoted(parts) => {
            let texts = parts
                .iter()
                .filter(|part| matches!(&*part.inner, InnerToken::T_Literal(_)))
                .filter_map(|part| place(part.id()));
            let in_a_text = |range| line_feeds_in(script, range, Escapes::Kept);
            (texts.flat_map(in_a_text).collect(), "\" -e \"")
        }
        _ => return None,
    };
    let is_blank = |text: Range<usize>| script.get(text).is_none_or(|t| t.trim().is_empty());
    let mut edits = Vec::new();
    for ((start, end), space) in line_feeds {
        let is_an_end = is_blank(whole.start + 1..start) || is_blank(end..whole.end - 1);
        edits.push(((start, end), if is_an_end { space } else { between }));
    }
    if !edits.iter().any(|(_, text)| *text == between) {
        return None;
    }
    if !has_the_option {
        let start = place(argument.id())?.start;
        edits.push(((start, start), "-e "));
    }
    Some(edits)
}

/// The classes of what else differs, where the oracle reads a short escape in `$'..'` over the
/// backslash of the next one. The evidence is the oracle's answer on the script with zeros in
/// front of the digits of each such escape, which is the same text to the shell.
pub(super) fn short_escapes(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let difference = Difference {
        script,
        filename,
        shell,
        port,
        oracle,
        runner,
    };
    if difference.findings(&ESCAPE_CODES).is_empty() {
        return None;
    }
    let edits = with_full_escapes(script, &difference.parsed());
    let others = super::except(classes, &super::SHORT_ESCAPE);
    let is_of_an_escape = |key: &CommentKey| ESCAPE_CODES.contains(&key.code);
    difference.on_the_edited_script(&others, &edits, port, is_of_an_escape)
}

/// The edits that give each escape in `$'..'` all its digits, where the oracle takes a backslash
/// for one of them: `\x1\n` becomes `\x01\n`. It takes 3 characters for an octal escape, 2 after
/// `\x`, 4 after `\u` and 8 after `\U`.
fn with_full_escapes(script: &str, parsed: &ParseOutput) -> Edits {
    let mut edits = Edits::default();
    let Some(root) = &parsed.root else {
        return edits;
    };
    let lines = Lines::of(script);
    root.visit_preorder(&mut |token| {
        if !matches!(&*token.inner, InnerToken::T_DollarSingleQuoted(_)) {
            return;
        }
        let range = parsed
            .positions
            .get(&token.id())
            .and_then(|(from, to)| Some(lines.byte_of(from)?..lines.byte_of(to)?));
        let Some((range, text)) = range.and_then(|range| Some((range.clone(), script.get(range)?)))
        else {
            return;
        };
        let mut rest = text;
        while let Some(at) = rest.find('\\') {
            rest = &rest[at + 1..];
            let (digits, radix, width) = match rest.chars().next() {
                Some('x') => (&rest[1..], 16, 2),
                Some('u') => (&rest[1..], 16, 4),
                Some('U') => (&rest[1..], 16, 8),
                _ => (rest, 8, 3),
            };
            let taken = digits.chars().take(width);
            let count = taken.clone().take_while(|c| c.is_digit(radix)).count();
            if count > 0 && taken.skip(count).any(|c| c == '\\') {
                let start = range.end - digits.len();
                edits.0.insert((start, start), &"0000000"[..width - count]);
            }
            // An escaped backslash starts no escape.
            let next = rest.chars().next().map_or(0, char::len_utf8);
            rest = &rest[next..];
        }
    });
    edits
}

/// The classes of what else differs, where the port reads a Unicode dash in arithmetic as a minus
/// with SC1100, and the oracle reads no arithmetic. The evidence is the oracle's answer on the
/// script with an ASCII minus for each such dash: the port must find there what it finds in the
/// script, but for the SC1100.
pub(super) fn unicode_minus(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let is_added = |key: &CommentKey| key.code == UNICODE_DASH && !oracle.contains(key);
    if !port.iter().any(is_added) {
        return None;
    }
    let difference = Difference {
        script,
        filename,
        shell,
        port,
        oracle,
        runner,
    };
    let dashes = unicode_operators(script, &difference.parsed());
    let lines = Lines::of(script);
    let mut edits = Edits::default();
    let mut rest = Vec::new();
    for key in port {
        let place = || {
            let start = lines.byte_at(key.line, key.column)?;
            Some((start, lines.byte_at(key.end_line, key.end_column)?))
        };
        let dash = place().filter(|place| is_added(key) && dashes.contains(place));
        // The port gives it once for each dash.
        if dash.is_none_or(|dash| edits.0.insert(dash, "-").is_some()) {
            rest.push(key.clone());
        }
    }
    let others = super::except(classes, &super::UNICODE_MINUS);
    // The oracle reads a command where the arithmetic is, or stops there.
    difference.on_the_edited_script(&others, &edits, &rest, |_| true)
}

/// The place of each `-` in arithmetic that is another character in the script. A dash that is a
/// word of a command, as in `$((echo – a) )`, is none.
fn unicode_operators(script: &str, parsed: &ParseOutput) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let Some(root) = &parsed.root else {
        return found;
    };
    let lines = Lines::of(script);
    root.visit_preorder(&mut |token| {
        let (InnerToken::TA_Binary { op, .. } | InnerToken::TA_Unary { op, .. }) = &*token.inner
        else {
            return;
        };
        if op != "-" {
            return;
        }
        let place = parsed
            .positions
            .get(&token.id())
            .and_then(|(from, to)| Some((lines.byte_of(from)?, lines.byte_of(to)?)));
        found.extend(place.filter(|&(start, end)| {
            let mut written = script.get(start..end).unwrap_or_default().chars();
            written.next().is_some_and(|c| !c.is_ascii()) && written.next().is_none()
        }));
    });
    found
}

#[cfg(test)]
mod tests {
    use super::super::sanctioned;
    use super::super::tests::ids;
    use super::super::tests::key;
    use super::*;

    /// Both tools' findings on a script.
    fn answers(
        runner: &Oracle,
        script: &str,
        filename: &str,
    ) -> (Vec<CommentKey>, Vec<CommentKey>) {
        let port = crate::port_keys(script, filename, None).expect("port");
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        (port, crate::oracle_keys(&comments))
    }

    /// The classes of a script that differs, after both negative tests of each: every shifted
    /// finding of the port and an unrelated one break the sanction.
    fn classes_of(runner: &Oracle, script: &str) -> Vec<&'static str> {
        let (port, oracle) = answers(runner, script, "-");
        assert_ne!(port, oracle, "{script}");
        let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
            ids(&sanctioned(script, "-", None, port, oracle, runner))
        };
        let classes = sanctions(&port, &oracle, Some(runner));
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        let found = sanctions(&unrelated, &oracle, Some(runner));
        assert_eq!(found, [""; 0], "{script}");
        for index in 0..port.len() {
            let mut shifted = port.clone();
            shifted[index].column += 1;
            let found = sanctions(&shifted, &oracle, Some(runner));
            assert_eq!(found, [""; 0], "{script}: {shifted:?}");
        }
        classes
    }

    #[test]
    fn a_text_over_lines_is_not_explained_without_an_oracle() {
        let script = "#!/bin/bash\ncd '/a\n'\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert_eq!(super::super::codes(&port), [2164]);
        assert!(sanctioned(script, "-", None, &port, &[], None).is_empty());
    }

    #[test]
    fn a_text_over_lines_needs_the_oracles_answer_for_one_line() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            // Only the port gives these.
            "#!/bin/bash\ncd '/a\n'; echo $1\n",
            "#!/bin/bash\ncd \"$1\n\"\n",
            "#!/bin/bash\n\tmkdir -p -m 0755 'x/y\n../b'; echo $1\n",
            "#!/bin/bash\nmkdir -p -m 0755 $'x/y\\n../b'\n",
            "#!/bin/bash\na=(1 2); echo \"${a[1\n][2]}\"\n",
            "#!/bin/sh\nset '-a\nb'\n",
            // Only ShellCheck gives these.
            "#!/bin/bash\nprintf '%y\n*d' 1; echo $1\n",
            "#!/bin/sh\necho '\n-e' \"é\nb\"; echo $1\n",
            "#!/bin/busybox sh\necho '\n-s' x; echo $1\n",
            "#!/bin/sh\nset 'a\n-o' x; echo $1\n",
            "#!/bin/sh\nset 'a\n--foo'\n",
            "#!/bin/bash\necho \"${1:-x\n[1][2]}\" $1\n",
            "#!/bin/bash\ndeclare -a a; echo \"${a[\n1]:-x}${b[\n1]:-x}\"\n",
            // Both give SC2183, with another number of variables.
            "#!/bin/bash\nprintf '%s%y\n*d' 1\n",
        ] {
            assert_eq!(classes_of(&runner, script), ["text-over-lines"], "{script}");
        }
    }

    /// ShellCheck gives SC2001 for a script of `sed` with one line that `${a//b/c}` can replace.
    #[test]
    fn a_sed_script_over_lines_needs_the_oracles_answer_for_an_option_each() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\necho \"$1\" | sed 's/a/b/\np'; echo $1\n",
            "#!/bin/bash\necho \"$1\" | sed -e '\n  s/a/b/\ns/c/d/\n'; echo $1\n",
            "#!/bin/bash\nx=1; echo \"$x\" | sed \"s/a/$x/\np\"; echo $1\n",
            "#!/bin/bash\nsed 's/a/b/\np' <<< \"$1\"; echo $1\n",
        ] {
            assert_eq!(classes_of(&runner, script), ["text-over-lines"], "{script}");
        }
        // One command, which `${a//b/c}` can replace: ShellCheck is right.
        for script in [
            "#!/bin/bash\necho \"$1\" | sed 's/a/b/\n'\n",
            "#!/bin/bash\necho \"$1\" | sed '\ns/a/b/'\n",
        ] {
            assert_eq!(classes_of(&runner, script), [""; 0], "{script}");
        }
    }

    /// A second difference needs a class of its own.
    #[test]
    fn a_text_over_lines_hides_no_other_difference() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, classes) in [
            (
                "#!/bin/bash\nf() {\n  cd '/a\n'; (cd \"$1\"; echo)\n}\nf\n",
                vec!["text-over-lines", "upstream-function-tail-cd"],
            ),
            (
                "#!/bin/zsh\ncd '/a\n'\n",
                vec!["text-over-lines", "added-dialect"],
            ),
            (
                "#!/bin/bash\nif true; then ! # c\nfi\ncd '/a\n'\n",
                vec!["upstream-false-parse-error", "text-over-lines"],
            ),
            // The line feed changes nothing here.
            (
                "#!/bin/bash\nf() {\n  (cd '/a\nb'; echo)\n}\nf\n",
                vec!["upstream-function-tail-cd"],
            ),
            ("#!/bin/zsh\ncd '/a\nb'\n", vec!["added-dialect"]),
        ] {
            assert_eq!(classes_of(&runner, script), classes, "{script}");
        }
        // The oracle gives an unrelated finding for the script alone.
        let script = "#!/bin/bash\ncd '/a\n'\n";
        let (port, mut oracle) = answers(&runner, script, "-");
        oracle.push(key(9999));
        let found = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
        assert_eq!(ids(&found), [""; 0]);
    }

    /// The port must find on the script what it finds with the text on one line.
    #[test]
    fn a_finding_that_the_port_misses_in_a_text_over_lines_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, code) in [
            ("#!/bin/bash\ncd '/a\nb'\n", 2164),
            ("#!/bin/bash\nprintf '%s\n%s' 1\n", 2183),
            ("#!/bin/bash\nmkdir -p -m 0755 'a\n/b'\n", 2174),
        ] {
            let (port, oracle) = answers(&runner, script, "-");
            assert_eq!(port, oracle, "{script}");
            let is_another = |k: &&CommentKey| k.code != code;
            let fewer: Vec<_> = port.iter().filter(is_another).cloned().collect();
            assert_ne!(port, fewer, "{script}");
            let found = sanctioned(script, "-", None, &fewer, &oracle, Some(&runner));
            assert_eq!(ids(&found), [""; 0], "{script}");
        }
    }

    /// The oracle's answer on the edited script is the evidence. A run that failed gives none.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_explains_no_text_over_lines() {
        let script = "#!/bin/bash\ncd '/a\n'\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let edited = crate::port_keys("#!/bin/bash\ncd '/a '\n", "-", None).expect("port");
        let sanctions = |fails| {
            let answers: [(&str, &[CommentKey], bool); 1] = [("cd", &edited, fails)];
            let script = (script, "-", None);
            super::super::tests::sanctions_with_answers("probe-lines", script, &port, &[], &answers)
        };
        assert_eq!(sanctions(false), ["text-over-lines"]);
        assert_eq!(sanctions(true), [""; 0]);
    }

    #[test]
    fn a_short_escape_needs_the_oracles_answer_for_all_its_digits() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\nIFS=$'\\x1\\n' read -r a <<< \"$1\"; echo $a\n",
            "#!/bin/bash\nIFS=$'\\1\\n'; echo $1\n",
            "#!/bin/bash\nIFS=$'\\u1\\t\\U1f\\n'; echo $1\n",
            "#!/bin/bash\necho $'\\x1\\n' $1\n",
            "#!/bin/bash\ntrap $'\\x1\\n' EXIT; echo $1\n",
            "#!/bin/bash\ntrap $'\\1a\\1' EXIT; echo $1\n",
            "#!/bin/bash\ntr $'n\\x1\\n' a; echo $1\n",
            // Only the port gives SC2289.
            "#!/bin/bash\n$'\\x1\\n'; echo $1\n",
        ] {
            assert_eq!(classes_of(&runner, script), ["short-escape"], "{script}");
        }
        let both = "#!/bin/bash\nIFS=$'\\x1\\n'; cd '/a\n'\n";
        let classes = ["text-over-lines", "short-escape"];
        assert_eq!(classes_of(&runner, both), classes);
        // Both tools read these the same way.
        for script in [
            "#!/bin/bash\nIFS=$'\\x01\\n'\n",
            "#!/bin/bash\nIFS=$'\\x1 \\\\'\n",
        ] {
            let (port, oracle) = answers(&runner, script, "-");
            assert_eq!(port, oracle, "{script}");
            let extra = CommentKey {
                line: 2,
                end_line: 2,
                ..key(2141)
            };
            let with_extra = |keys: &[CommentKey]| [keys, std::slice::from_ref(&extra)].concat();
            for (port, oracle) in [(&port, &with_extra(&oracle)), (&with_extra(&port), &oracle)] {
                let found = sanctioned(script, "-", None, port, oracle, Some(&runner));
                assert_eq!(ids(&found), [""; 0], "{script}");
            }
        }
    }

    #[test]
    fn only_an_escape_that_the_oracle_reads_over_a_backslash_gets_zeros() {
        for (text, full) in [
            (r"\x1\n", Some(r"\x01\n")),
            (r"\1\n\12\n\123\n", Some(r"\001\n\012\n\123\n")),
            (r"\u1\n\U1f\n", Some(r"\u0001\n\U0000001f\n")),
            (r"\\\x1\n", Some(r"\\\x01\n")),
            (r"\x1n\n", None),
            (r"\\x1\n", None),
            (r"\x\n\x1", None),
        ] {
            let script = format!("a=$'{text}'\n");
            let parsed = rshellcheck_core::parser::parse_script_with("-", &script, true, None);
            let edited = with_full_escapes(&script, &parsed).applied_to(&script);
            assert_eq!(edited, full.map(|full| format!("a=$'{full}'\n")), "{text}");
        }
    }

    #[test]
    fn a_unicode_minus_needs_the_oracles_answer_for_an_ascii_one() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\necho $((1 – 2)); echo $1\n",
            "#!/bin/sh\necho $((1–2)) $((−2 — $1)); echo $1\n",
            "#!/bin/bash\nif ((1 — 2)); then echo $1; fi\n",
            "#!/bin/bash\necho $[1 – 2]; echo $1\n",
            "#!/bin/bash\nfor ((i = 1; i – 3; i++)); do echo $1; done\n",
            "#!/bin/bash\nx=$((1 – 2)); echo $x $1\n",
            "#!/bin/bash\na[1 – 1]=3; echo ${a[0]}\n",
        ] {
            assert_eq!(classes_of(&runner, script), ["unicode-minus"], "{script}");
        }
        let both = "#!/bin/zsh\necho $((1 – 2))\n";
        let classes = ["unicode-minus", "added-dialect"];
        assert_eq!(classes_of(&runner, both), classes);
    }

    /// bash prints `– a` here: the dash is a word of `echo`, and the SC1100 is a false alarm.
    #[test]
    fn a_dash_in_a_command_is_no_unicode_minus() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\necho \"$((echo – a) )\"\n",
            "#!/bin/bash\n((echo – a); echo)\n",
            "#!/bin/bash\necho – $((1 - 2))\n",
        ] {
            let (mut port, oracle) = answers(&runner, script, "-");
            let column = script.lines().nth(1).expect("a line").find('–');
            let column = i64::try_from(column.expect("a dash")).expect("a column") + 1;
            port.retain(|k| k.code != UNICODE_DASH);
            assert_eq!(port, oracle, "{script}");
            port.push(CommentKey {
                line: 2,
                column,
                end_line: 2,
                end_column: column + 1,
                ..key(UNICODE_DASH)
            });
            let found = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&found), [""; 0], "{script}");
        }
    }

    #[test]
    fn a_unicode_minus_that_the_port_reports_twice_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\necho $((1 – 2))\n";
        let (mut port, oracle) = answers(&runner, script, "-");
        assert_eq!(super::super::codes(&port), [UNICODE_DASH]);
        port.push(port[0].clone());
        let found = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
        assert_eq!(ids(&found), [""; 0]);
    }

    #[test]
    fn a_line_feed_of_a_line_continuation_stays() {
        let found = |text: &str, escapes| {
            let spaces = line_feeds_in(text, 0..text.len(), escapes);
            spaces.iter().map(|((at, _), _)| *at).collect::<Vec<_>>()
        };
        assert_eq!(found("a\\\nb\nc", Escapes::None), [2, 4]);
        assert_eq!(found("a\\\nb\nc", Escapes::Kept), [4]);
        assert_eq!(found("a\\\\\nb\\nc", Escapes::Kept), [3]);
        assert_eq!(found("a\\\\n\\nb\nc", Escapes::Decoded), [4, 7]);
    }

    #[test]
    fn a_place_in_the_edited_script_is_after_what_goes_in_before_it() {
        let script = "ab\n\tcd ef\ng\n";
        let mut edits = Edits::default();
        edits
            .0
            .extend([((2, 3), " "), ((7, 7), "-e "), ((9, 10), "' -e '")]);
        let twin = edits.applied_to(script).expect("no edits overlap");
        assert_eq!(twin, "ab \tcd -e ef' -e 'g\n");
        let place = |from: (i64, i64), to: (i64, i64)| {
            let key = CommentKey {
                line: from.0,
                column: from.1,
                end_line: to.0,
                end_column: to.1,
                ..key(1000)
            };
            let moved = edits.moved(script, &twin, &[key])?;
            let k = &moved[0];
            Some(((k.line, k.column), (k.end_line, k.end_column)))
        };
        assert_eq!(place((1, 1), (1, 3)), Some(((1, 1), (1, 3))));
        assert_eq!(place((2, 2), (2, 5)), Some(((1, 5), (1, 8))));
        assert_eq!(place((2, 5), (2, 7)), Some(((1, 11), (1, 13))));
        assert_eq!(place((3, 1), (3, 2)), Some(((1, 19), (1, 20))));
        // There is no such column.
        assert_eq!(place((2, 2), (2, 9)), None);
        assert_eq!(place((9, 1), (9, 1)), None);
    }
}
