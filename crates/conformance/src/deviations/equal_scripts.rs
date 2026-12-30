//! Classes that ask the oracle about the script with other characters where it misreads some.
//!
//! A class changes only the characters that the oracle misreads: a line feed inside a text to a
//! space or another character, a short escape to a full one, a Unicode dash to a minus. What the
//! port finds must not depend on them, so it must find the same in both scripts, each finding at
//! its place. The oracle's answer for the changed script is the evidence: it must equal the
//! port's, or differ only by what another class explains.
//!
//! The oracle's findings on the two scripts may differ in what these characters can change, as
//! [`Changes`] says. That needs the oracle's true answer on the script, see
//! [`super::is_confirmed`].

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ops::Range;

use rshellcheck_core::Severity;
use rshellcheck_core::script::literals::get_literal_string;
use rshellcheck_core::script::parser::ParseOutput;
use rshellcheck_core::script::tree::Id;
use rshellcheck_core::script::tree::InnerToken;
use rshellcheck_core::script::tree::Token;

use super::FATAL_PARSE_CODES;
use super::agree_or_explain;
use super::classes::Deviation;
use super::dialects::shell_hint;
use super::lines::Lines;
use super::oracle_on_a_twin;
use crate::CommentKey;
use crate::oracle::Oracle;

/// The codes whose patterns ShellCheck matches with each line of a text over several lines, and
/// the port with the whole text.
const WHOLE_TEXT_CODES: [i64; 11] = [
    2001, 2154, 2164, 2174, 2180, 2183, 3036, 3037, 3040, 3041, 3042,
];

/// The codes that depend on what `$'..'` stands for: a backslash, a line feed or a letter in it.
const ESCAPE_CODES: [i64; 6] = [1001, 1012, 2020, 2028, 2141, 2289];

/// ShellCheck's warnings that quote an option or a flag of `set`, which can have a line feed.
const QUOTES_AN_OPTION: [i64; 3] = [3040, 3041, 3042];

/// ShellCheck's warning on a word that names one letter of it, so that a word can have several.
const NAMES_A_LETTER: i64 = 3041;

/// What a line feed becomes, for one character of it and for the two of `\n`: the first of these
/// that its word lacks. A letter that the word has too would make one finding of two.
const FILLERS: [&str; 6] = ["  ", "%%", ",,", "..", "//", "::"];

/// The port's error for a Unicode dash where a minus belongs.
const UNICODE_DASH: i64 = 1100;

/// The characters that ShellCheck gives SC1100 for in the place of an option's dash, and U+2212,
/// the minus sign.
const UNICODE_DASHES: &str = "\u{58a}\u{5be}\u{2010}\u{2011}\u{2012}\u{2013}\u{2014}\u{2015}\
                              \u{fe63}\u{ff0d}\u{2212}";

/// ShellCheck's errors for arithmetic that it reads as a command.
const READ_AS_A_COMMAND: [i64; 2] = [1102, 1105];

/// The codes that follow what happens to a variable, so that arithmetic which ShellCheck reads as
/// a command changes them at another place of the script.
const VARIABLE_CODES: [i64; 5] = [2031, 2034, 2086, 2153, 2154];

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
        rshellcheck_core::script::parser::parse_script_with(
            self.filename,
            self.script,
            self.shell.is_some(),
            shell_hint(self.filename, self.shell),
        )
    }

    /// The classes of what else differs where the oracle misreads some commands and gives other
    /// findings of `codes` for them. `edits` gives the edits for one that it reads right, and
    /// those commands.
    fn where_misread(
        &self,
        others: &[&'static Deviation],
        codes: &'static [i64],
        edits: impl Fn(&Self, &[&CommentKey]) -> (Edits, Vec<Range<usize>>),
    ) -> Option<Vec<&'static Deviation>> {
        let findings = self.findings(codes);
        if findings.is_empty() {
            return None;
        }
        let (edits, misread) = edits(self, &findings);
        let changes = Changes {
            misread,
            codes: Some(codes),
            ..Changes::default()
        };
        self.on_the_edited_script(others, &edits, self.port, &changes)
    }

    /// The classes of what else differs on the script with `edits`. `expected` is what the port
    /// must find there, at the places of this script, and `changes` says which findings the
    /// oracle may give for one of the two scripts alone. `None` where the other classes explain
    /// this script without the edits.
    fn on_the_edited_script(
        &self,
        others: &[&'static Deviation],
        edits: &Edits,
        expected: &[CommentKey],
        changes: &Changes,
    ) -> Option<Vec<&'static Deviation>> {
        if !is_a_report(self.port) || !is_a_report(self.oracle) {
            return None;
        }
        let edits = edits.with_the_same_tabs(self.script, &self.parsed());
        let twin = edits.applied_to(self.script)?;
        let places = Places::of(self.script, &twin, &edits);
        let keys = crate::port_keys(&twin, self.filename, self.shell).ok()?;
        if places.moved(expected)? != keys {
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
        let stays = |key: &&CommentKey| !changes.allow_without(key, &places);
        let kept: Vec<_> = self.oracle.iter().filter(stays).cloned().collect();
        let stays = |key: &&CommentKey| !changes.allow_with(key, &places);
        let answered: Vec<_> = answer.iter().filter(stays).cloned().collect();
        if places.moved(&kept)? != answered {
            return None;
        }
        explain(&twin, &keys, &answer)
    }
}

/// The findings that the oracle may give for the script alone, or for the edited one alone.
///
/// The level, the message and the fix of such a finding stay unread, and so does its place on the
/// misread text: it comes from the misreading, and the oracle gives it nowhere else. No finding of
/// the port gets past the comparison this way. The port must find in both scripts the same, and in
/// the edited one what the oracle finds there.
#[derive(Default)]
struct Changes {
    /// The commands and the texts that it misreads, as bytes of the script.
    misread: Vec<Range<usize>>,
    /// The codes that can change there, or `None` for all of them.
    codes: Option<&'static [i64]>,
    /// The codes that can change at any place.
    anywhere: &'static [i64],
    /// The byte of a character that changes where it stops in the script, and so says nothing of
    /// the rest.
    stops: Option<usize>,
}

impl Changes {
    /// Whether the oracle may give this finding for the script and not for the edited one.
    fn allow_without(&self, key: &CommentKey, places: &Places) -> bool {
        // The findings on what it was reading are before the place where it stops.
        let is_of_the_stop = |stop| {
            let found = bytes_of(&places.script, key);
            FATAL_PARSE_CODES.contains(&key.code) && found.is_some_and(|found| found.start <= stop)
        };
        self.stops.is_some_and(is_of_the_stop) || self.allow(key, &places.script, Clone::clone)
    }

    /// Whether the oracle may give this finding for the edited script and not for the script.
    fn allow_with(&self, key: &CommentKey, places: &Places) -> bool {
        let edited =
            |range: &Range<usize>| places.byte(range.start, false)..places.byte(range.end, true);
        self.stops.is_some() || self.allow(key, &places.edited, edited)
    }

    /// Whether the finding is on a part of a misread text or on something with all of it.
    fn allow(
        &self,
        key: &CommentKey,
        lines: &Lines,
        place: impl Fn(&Range<usize>) -> Range<usize>,
    ) -> bool {
        let Some(found) = bytes_of(lines, key) else {
            return false;
        };
        if self.anywhere.contains(&key.code) {
            return true;
        }
        if self.codes.is_some_and(|codes| !codes.contains(&key.code)) {
            return false;
        }
        let is_there = |text: &Range<usize>| holds(text, &found) || holds(&found, text);
        self.misread.iter().map(place).any(|text| is_there(&text))
    }
}

/// The byte at the line and the column of a report. `None` for a column past the end of its line,
/// which [`Lines::byte_at`] takes for that end.
fn exact_byte(lines: &Lines, place: (i64, i64)) -> Option<usize> {
    let byte = lines.byte_at(place.0, place.1)?;
    (lines.place_at(byte)? == place).then_some(byte)
}

/// The bytes of a finding.
fn bytes_of(lines: &Lines, key: &CommentKey) -> Option<Range<usize>> {
    let start = exact_byte(lines, (key.line, key.column))?;
    Some(start..exact_byte(lines, (key.end_line, key.end_column))?)
}

/// ShellCheck's order of findings: by place, level, code and message.
pub(super) fn order(a: &CommentKey, b: &CommentKey) -> Ordering {
    let level = |key: &CommentKey| Severity::from_name(&key.level);
    let by_place = (a.line, a.column).cmp(&(b.line, b.column));
    let by_kind = || (level(a), a.code, &a.message).cmp(&(level(b), b.code, &b.message));
    by_place.then_with(by_kind)
}

/// Whether the findings are in ShellCheck's order, each of them once.
fn is_a_report(keys: &[CommentKey]) -> bool {
    keys.is_sorted_by(|a, b| order(a, b).is_le())
        && keys.chunk_by(|a, b| order(a, b).is_eq()).all(|equal| {
            let is_new = |(index, key)| !equal[..index].contains(key);
            equal.iter().enumerate().all(is_new)
        })
}

const fn holds(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

/// The smallest of these commands that holds a text.
fn command_around(commands: &[Range<usize>], text: &Range<usize>) -> Option<Range<usize>> {
    let around = commands.iter().filter(|command| holds(command, text));
    around.min_by_key(|command| command.len()).cloned()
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

    /// These edits, and spaces for each tab between words that would get another width: a tab
    /// reaches to the next multiple of 8. SC2291 counts the columns between the arguments of
    /// `echo`, and must be the same for both scripts.
    fn with_the_same_tabs(&self, script: &str, parsed: &ParseOutput) -> Self {
        let lines = Lines::of(script);
        let mut texts = Vec::new();
        if let Some(root) = &parsed.root {
            root.visit_preorder(&mut |token| {
                if let InnerToken::T_Literal(_)
                | InnerToken::T_SingleQuoted(_)
                | InnerToken::T_DollarSingleQuoted(_) = &*token.inner
                    && let Some((from, to)) = parsed.positions.get(&token.id())
                    && let Some((from, to)) = lines.byte_of(from).zip(lines.byte_of(to))
                {
                    texts.push(from..to);
                }
            });
        }
        let mut edits = self.0.clone();
        let mut rest = self.0.iter().peekable();
        // The columns in the script and in the edited one, and the end of the text that changes.
        let (mut old, mut new, mut end) = (0, 0, 0);
        for (at, character) in script.char_indices() {
            while let Some((&(_, to), text)) = rest.next_if(|((start, _), _)| *start == at) {
                new += text.len();
                end = to;
            }
            let after = |column: usize| match character {
                '\n' => 0,
                '\t' => column + 8 - column % 8,
                _ => column + 1,
            };
            let width = after(old).saturating_sub(old);
            old = after(old);
            if at < end {
                continue;
            }
            let is_kept = after(new) == new + width || texts.iter().any(|text| text.contains(&at));
            if character == '\t' && !is_kept {
                edits.insert((at, at + 1), &"        "[..width]);
                new += width;
            } else {
                new = after(new);
            }
        }
        Self(edits)
    }
}

/// A script, the edited one, and which place of one is which of the other.
struct Places<'a> {
    script: Lines<'a>,
    edited: Lines<'a>,
    /// The bytes of the script that change, in their order, each with the end of the text that takes
    /// their place in the edited script.
    changed: Vec<(Range<usize>, usize)>,
}

impl<'a> Places<'a> {
    pub fn of(script: &'a str, edited: &'a str, edits: &Edits) -> Self {
        let (mut from, mut to) = (0, 0);
        let mut changed = Vec::new();
        for (&(start, end), text) in &edits.0 {
            to += start - from + text.len();
            from = end;
            changed.push((start..end, to));
        }
        Self {
            script: Lines::of(script),
            edited: Lines::of(edited),
            changed,
        }
    }

    /// The byte of the edited script for a byte of the script. What starts where a text goes in
    /// starts after that text, and what ends there ends before it.
    fn byte(&self, at: usize, is_an_end: bool) -> usize {
        let is_before = |(old, _): &(Range<usize>, usize)| {
            old.end <= at && !(is_an_end && old.is_empty() && old.end == at)
        };
        let before = self.changed.partition_point(is_before);
        match before.checked_sub(1).map(|last| &self.changed[last]) {
            Some((old, end)) => end + (at - old.end),
            None => at,
        }
    }

    /// Whether a byte of the script is inside a text that changes.
    fn is_inside(&self, at: usize) -> bool {
        let before = self.changed.partition_point(|(old, _)| old.start < at);
        before > 0 && at < self.changed[before - 1].0.end
    }

    /// The message of a finding in the edited script, where an option that it quotes has another
    /// character for each line feed. `None` where it quotes a space or a line feed that is not in
    /// the script.
    fn message(&self, key: &CommentKey) -> Option<String> {
        let found = bytes_of(&self.script, key)?;
        let line_feeds = self.changed.iter().filter(|(old, _)| holds(&found, old));
        // As in `In POSIX sh, set flag -x is undefined.`
        let option = || {
            let (_, option) = key.message.split_once(", set ")?.1.split_once(' ')?;
            Some(option.rsplit_once(" is ")?.0)
        };
        let Some(&(_, end)) = line_feeds.clone().next() else {
            return Some(key.message.clone());
        };
        let is_one = QUOTES_AN_OPTION.contains(&key.code);
        let Some(option) = option().filter(|text| is_one && text.contains([' ', '\n'])) else {
            return Some(key.message.clone());
        };
        let filler = self.edited.script.get(end - 1..end)?;
        let mut text = String::new();
        let mut from = found.start;
        for (old, _) in line_feeds {
            text.push_str(self.script.script.get(from..old.start)?);
            text.push('\n');
            from = old.end;
        }
        text.push_str(self.script.script.get(from..found.end)?);
        // SC3041 is on one letter, with a dash that is not at its side in the script.
        let written = match key.code {
            NAMES_A_LETTER => option.strip_prefix('-')?,
            _ => option,
        };
        let on_one_line = || {
            key.message
                .replacen(option, &option.replace('\n', filler), 1)
        };
        text.contains(written).then(on_one_line)
    }

    /// The findings with their fixes at their places in the edited script, and in its order. `None`
    /// where one is at no place of the script, or inside a text that changes.
    fn moved(&self, keys: &[CommentKey]) -> Option<Vec<CommentKey>> {
        let place = |place: (i64, i64), is_an_end| {
            let byte = exact_byte(&self.script, place)?;
            if self.is_inside(byte) {
                return None;
            }
            self.edited.place_at(self.byte(byte, is_an_end))
        };
        let moved = |key: &CommentKey| {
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
                message: self.message(key)?,
                fix,
                ..key.clone()
            })
        };
        let mut found: Vec<_> = keys.iter().map(moved).collect::<Option<_>>()?;
        // Another character in a message can change its place among those of one word.
        found.sort_by(order);
        Some(found)
    }
}

/// The classes of what else differs, where the oracle takes a line of a text for the whole text.
/// `^` and `$` match at each line in its patterns, and `.` matches no line feed. The evidence is
/// the oracle's answer on the script with one of [`FILLERS`] for each line feed in that text, or
/// for the script of a `sed` with an option for each of its lines.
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
    let others = super::except(classes, &super::TEXT_OVER_LINES);
    difference.where_misread(&others, &WHOLE_TEXT_CODES, on_one_line)
}

/// The edits that put the texts of these findings on one line, and the commands with them.
fn on_one_line(difference: &Difference, findings: &[&CommentKey]) -> (Edits, Vec<Range<usize>>) {
    let script = difference.script;
    let parsed = difference.parsed();
    let mut edits = Edits::default();
    let mut misread = Vec::new();
    let Some(root) = &parsed.root else {
        return (edits, misread);
    };
    let lines = Lines::of(script);
    let place = |id: Id| {
        let (from, to) = parsed.positions.get(&id)?;
        Some(lines.byte_of(from)?..lines.byte_of(to)?)
    };
    let mut line_feeds = Vec::new();
    let mut commands = Vec::new();
    let mut words_of = Vec::new();
    // The text of a here document is no argument. A command or an expansion in it has its own.
    let mut of_a_document = std::collections::HashSet::new();
    root.visit_preorder(&mut |token| {
        if let InnerToken::T_HereDoc { body, .. } = &*token.inner {
            of_a_document.extend(body.iter().map(Token::id));
        }
        let Some(range) = place(token.id()) else {
            return;
        };
        match &*token.inner {
            InnerToken::T_SimpleCommand { words, .. } => {
                commands.push(range);
                words_of.push(words.clone());
            }
            InnerToken::T_SingleQuoted(_) => {
                line_feeds.extend(line_feeds_in(script, range, Escapes::None));
            }
            InnerToken::T_DollarSingleQuoted(_) => {
                line_feeds.extend(line_feeds_in(script, range, Escapes::Decoded));
            }
            InnerToken::T_Literal(_) if !of_a_document.contains(&token.id()) => {
                line_feeds.extend(line_feeds_in(script, range, Escapes::Kept));
            }
            _ => {}
        }
    });
    // The words with a letter that either tool names, and what a line feed of each becomes.
    let mut fillers = Vec::new();
    for key in difference.port.iter().chain(difference.oracle) {
        if key.code == NAMES_A_LETTER
            && let Some(found) = bytes_of(&lines, key)
        {
            let is_it = |word: &&Token| place(word.id()).as_ref() == Some(&found);
            let word = words_of.iter().flatten().find(is_it);
            let word = word.and_then(get_literal_string).unwrap_or_default();
            let is_new = |filler: &&&str| !word.contains(&filler[1..]);
            fillers.push((found, FILLERS.iter().find(is_new)));
        }
    }
    for finding in findings {
        let Some(found) = bytes_of(&lines, finding) else {
            continue;
        };
        if finding.code == 2001 {
            // The finding is on the pipeline or on the command with its redirections.
            for (command, words) in commands.iter().zip(&words_of) {
                if holds(&found, command)
                    && let Some(options) = with_an_option_for_each_line(script, words, &place)
                {
                    edits.0.extend(options);
                    misread.push(command.clone());
                }
            }
            continue;
        }
        let in_a_text = |text: &Range<usize>| {
            let is_there = |&&((start, end), _): &&((usize, usize), _)| holds(text, &(start..end));
            line_feeds.iter().filter(is_there).copied().collect()
        };
        let around = command_around(&commands, &found).unwrap_or_else(|| found.clone());
        let mut spaces: Vec<((usize, usize), &'static str)> = in_a_text(&found);
        if spaces.is_empty() {
            // SC2174 is on the option, and SC3040 on the word after it.
            spaces = in_a_text(&around);
        }
        if !spaces.is_empty() {
            misread.push(around);
        }
        for ((start, end), space) in spaces {
            let is_around = |(word, _): &&(Range<usize>, _)| holds(word, &(start..end));
            let text = match fillers.iter().find(is_around) {
                Some((_, Some(filler))) => &filler[..end - start],
                // The word has them all.
                Some((_, None)) => continue,
                None => space,
            };
            edits.0.entry((start, end)).or_insert(text);
        }
    }
    (edits, misread)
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

/// The line feeds of a text, each with as many spaces as it has characters. The character behind
/// `\c` in `$'..'` is part of that escape. There are none in a text with `\c\`: shells differ on
/// where that escape ends.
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
                match next.map(|(_, c)| c).filter(|_| escapes == Escapes::Decoded) {
                    Some('n') => found.push(((at, at + 2), "  ")),
                    Some('c') if characters.next().is_some_and(|(_, c)| c == '\\') => {
                        return Vec::new();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    found
}

/// The edits that give `sed` its script as one `-e` for each line: `'a<line feed>b'` becomes
/// `-e 'a' -e 'b'`. `sed` puts a line feed between the texts of two `-e`, so it runs the same
/// script. A line feed with only blank lines before it or after it becomes a space, and one behind
/// a backslash stays, because it is part of a command as in `s/a/\<line feed>/`. `None` where
/// the words are no `sed` with one script over several lines, and where only one of the lines has
/// a command: the oracle is right about that script.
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
    // The script may be of several parts, as in `'s/a/'"$b"'/'`.
    let mut lines = vec![String::new()];
    let mut line_feeds = Vec::new();
    let mut add = |text: Range<usize>, escapes, between: Option<&'static str>| {
        let mut from = text.start;
        for ((start, end), space) in line_feeds_in(script, text.clone(), escapes) {
            let line = lines.last_mut()?;
            line.push_str(script.get(from..start)?);
            let backslashes = line.len() - line.trim_end_matches('\\').len();
            // In `".."` two of them are one for `sed`.
            let is_of_a_command = match escapes {
                Escapes::Kept => backslashes / 2 % 2 == 1,
                Escapes::None | Escapes::Decoded => backslashes % 2 == 1,
            };
            if is_of_a_command {
                from = start;
                continue;
            }
            lines.push(String::new());
            line_feeds.push(((start, end), space, between?));
            from = end;
        }
        lines.last_mut()?.push_str(script.get(from..text.end)?);
        Some(())
    };
    for part in parts {
        let whole = place(part.id())?;
        match &*part.inner {
            InnerToken::T_SingleQuoted(_) => {
                add(
                    whole.start + 1..whole.end - 1,
                    Escapes::None,
                    Some("' -e '"),
                )?;
            }
            InnerToken::T_DoubleQuoted(parts) => {
                for part in parts {
                    let is_a_text = matches!(&*part.inner, InnerToken::T_Literal(_));
                    let between = is_a_text.then_some("\" -e \"");
                    add(place(part.id())?, Escapes::Kept, between)?;
                }
            }
            // Outside quotes a line feed ends the word.
            _ => add(whole, Escapes::Kept, None)?,
        }
    }
    let is_blank = |line: &String| line.trim().is_empty();
    // A group has its commands in other lines, and a comment has none.
    let has_a_command = |line: &&String| {
        let line = line.trim_start_matches(|c: char| c.is_whitespace() || "{};".contains(c));
        !line.is_empty() && !line.starts_with('#')
    };
    if lines.iter().filter(has_a_command).count() < 2 {
        return None;
    }
    let mut edits = Vec::new();
    for (index, (range, space, between)) in line_feeds.into_iter().enumerate() {
        let (before, after) = lines.split_at(index + 1);
        let is_an_end = before.iter().all(is_blank) || after.iter().all(is_blank);
        edits.push((range, if is_an_end { space } else { between }));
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
    let others = super::except(classes, &super::SHORT_ESCAPE);
    difference.where_misread(&others, &ESCAPE_CODES, |difference, _| {
        with_full_escapes(difference.script, &difference.parsed())
    })
}

/// The edits that give each escape in `$'..'` all its digits, where the oracle takes a backslash
/// for one of them: `\x1\n` becomes `\x01\n`. It takes 3 characters for an octal escape, 2 after
/// `\x`, 4 after `\u` and 8 after `\U`. And the commands with such an escape. Text with a control
/// escape of a backslash, as in `\c\x1\n`, stays as it is: shells differ on where that one ends.
fn with_full_escapes(script: &str, parsed: &ParseOutput) -> (Edits, Vec<Range<usize>>) {
    let mut edits = Edits::default();
    let Some(root) = &parsed.root else {
        return (edits, Vec::new());
    };
    let lines = Lines::of(script);
    let mut commands = Vec::new();
    let mut texts = Vec::new();
    root.visit_preorder(&mut |token| {
        let is_a_command = matches!(&*token.inner, InnerToken::T_SimpleCommand { .. });
        if !is_a_command && !matches!(&*token.inner, InnerToken::T_DollarSingleQuoted(_)) {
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
        if is_a_command {
            commands.push(range);
            return;
        }
        let mut zeros = Vec::new();
        let mut rest = text;
        while let Some(at) = rest.find('\\') {
            rest = &rest[at + 1..];
            if rest.starts_with(r"c\") {
                return;
            }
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
                zeros.push(((start, start), &"0000000"[..width - count]));
            }
            // An escaped backslash starts no escape.
            let next = rest.chars().next().map_or(0, char::len_utf8);
            rest = &rest[next..];
        }
        if !zeros.is_empty() {
            edits.0.extend(zeros);
            texts.push(range);
        }
    });
    let around = |text| command_around(&commands, &text).unwrap_or(text);
    (edits, texts.into_iter().map(around).collect())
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
    // What the class leaves out is this finding on a dash, and nothing that differs from it.
    let on_a_dash = |start: (i64, i64), end: (i64, i64)| CommentKey {
        line: start.0,
        column: start.1,
        end_line: end.0,
        end_column: end.1,
        level: "error".to_string(),
        code: UNICODE_DASH,
        message: "This is a unicode dash. Delete and retype as ASCII minus.".to_string(),
        fix: None,
    };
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
    let parsed = difference.parsed();
    let (dashes, arithmetic) = unicode_operators(script, &parsed);
    let lines = Lines::of(script);
    let mut edits = Edits::default();
    let mut rest = Vec::new();
    for key in port {
        let is_expected = |&&(start, end): &&(usize, usize)| {
            let places = lines.place_at(start).zip(lines.place_at(end));
            places.is_some_and(|(start, end)| *key == on_a_dash(start, end))
        };
        match dashes.iter().find(is_expected).filter(|_| is_added(key)) {
            Some(&dash) => {
                edits.0.insert(dash, "-");
            }
            None => rest.push(key.clone()),
        }
    }
    // The oracle says so where it reads a command in place of arithmetic, and stops at a dash in
    // `$[..]` and in the head of a loop.
    let is_reported = |codes: &[i64], start| {
        let is_there = |key: &CommentKey| exact_byte(&lines, (key.line, key.column)) == Some(start);
        oracle
            .iter()
            .any(|k| codes.contains(&k.code) && is_there(k))
    };
    let has_a_dash = |range: &Range<usize>| {
        let mut dashes = edits.0.keys().map(|&(start, end)| start..end);
        dashes.any(|dash| holds(range, &dash))
    };
    let is_misread =
        |range: &Range<usize>| has_a_dash(range) && is_reported(&READ_AS_A_COMMAND, range.start);
    let mut dashes = edits.0.keys().map(|dash| dash.0);
    let changes = Changes {
        misread: arithmetic.into_iter().filter(is_misread).collect(),
        codes: None,
        anywhere: &VARIABLE_CODES,
        stops: dashes.find(|&dash| is_reported(&[1072], dash)),
    };
    let others = super::except(classes, &super::UNICODE_MINUS);
    difference.on_the_edited_script(&others, &edits, &rest, &changes)
}

/// Each `-` of the arithmetic in a script that is another character there, and each `$((..))` and
/// `((..))`, as bytes of the script. A dash that is a word of a command, as in
/// `$((echo – a) )`, is no such `-`. One in an array index is none either: bash takes it for the
/// text of a key when the array is associative.
fn unicode_operators(
    script: &str,
    parsed: &ParseOutput,
) -> (Vec<(usize, usize)>, Vec<Range<usize>>) {
    let (mut dashes, mut arithmetic) = (Vec::new(), Vec::new());
    // Each index, and each expansion with arithmetic that can be in one.
    let (mut in_an_index, mut in_an_expansion) = (Vec::new(), Vec::new());
    let Some(root) = &parsed.root else {
        return (dashes, arithmetic);
    };
    let lines = Lines::of(script);
    let place_of = |token: &Token| {
        let (from, to) = parsed.positions.get(&token.id())?;
        Some(lines.byte_of(from)?..lines.byte_of(to)?)
    };
    root.visit_preorder(&mut |token| {
        let place = || place_of(token);
        if let InnerToken::T_Assignment { indices, .. }
        | InnerToken::T_IndexedElement { indices, .. }
        | InnerToken::TA_Variable { indices, .. } = &*token.inner
        {
            in_an_index.extend(indices.iter().filter_map(place_of));
        }
        match &*token.inner {
            InnerToken::T_DollarBracket(_) => in_an_expansion.extend(place()),
            InnerToken::T_DollarArithmetic(_) | InnerToken::T_Arithmetic(_) => {
                arithmetic.extend(place());
            }
            InnerToken::TA_Binary { op, .. } | InnerToken::TA_Unary { op, .. } if op == "-" => {
                dashes.extend(place().map(|p| (p.start, p.end)).filter(|&(start, end)| {
                    let mut written = script.get(start..end).unwrap_or_default().chars();
                    let is_a_dash = |c| UNICODE_DASHES.contains(c);
                    written.next().is_some_and(is_a_dash) && written.next().is_none()
                }));
            }
            _ => {}
        }
    });
    in_an_expansion.extend(arithmetic.iter().cloned());
    let around = |ranges: &[Range<usize>], dash: &Range<usize>| {
        let around = ranges.iter().filter(|range| holds(range, dash));
        around.map(ExactSizeIterator::len).min()
    };
    dashes.retain(|&(start, end)| {
        let dash = start..end;
        let index = around(&in_an_index, &dash);
        index.is_none_or(|index| around(&in_an_expansion, &dash).is_some_and(|one| one <= index))
    });
    (dashes, arithmetic)
}

#[cfg(test)]
mod tests {
    use super::super::sanctioned;
    use super::super::testing::answering;
    use super::super::testing::ids;
    use super::super::testing::key;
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

    /// The findings with one change each: another value in each field of a finding, one finding
    /// less, one twice, and two in the other order.
    fn mutations(keys: &[CommentKey]) -> Vec<Vec<CommentKey>> {
        let of_a_replacement: [fn(&mut crate::ReplacementKey); 7] = [
            |r| r.line -= 1,
            |r| r.column += 1,
            |r| r.end_line += 1,
            |r| r.end_column += 100,
            |r| r.insertion_point.push('x'),
            |r| r.precedence += 1,
            |r| r.replacement.push('x'),
        ];
        let of_a_finding: [fn(&mut CommentKey); 14] = [
            |k| k.line -= 1,
            |k| k.column += 1,
            |k| k.end_line += 1,
            |k| k.end_column += 1,
            // No line has such a column.
            |k| k.end_column += 100,
            |k| (k.end_line, k.end_column) = (k.line, k.column),
            |k| k.level = "info".to_string(),
            |k| k.level = "error".to_string(),
            |k| k.code += 1,
            |k| k.message.push('x'),
            // A message has a line feed only for one of the script.
            |k| k.message = k.message.replacen(' ', "\n", 1),
            |k| k.message = k.message.replace(' ', "\n"),
            |k| k.message = k.message.replace('\n', " "),
            |k| k.fix = k.fix.is_none().then(Vec::new),
        ];
        let mut found = Vec::new();
        for (index, key) in keys.iter().enumerate() {
            let mut with = |change: &dyn Fn(&mut CommentKey)| {
                let mut keys = keys.to_vec();
                change(&mut keys[index]);
                found.push(keys);
            };
            for change in of_a_finding {
                with(&change);
            }
            for at in 0..key.fix.as_ref().map_or(0, Vec::len) {
                for change in of_a_replacement {
                    with(&|key| change(&mut key.fix.as_mut().expect("a fix")[at]));
                }
            }
            found.push([&keys[..index], &keys[index + 1..]].concat());
            found.push([&keys[..=index], &keys[index..]].concat());
            if index > 0 {
                let mut keys = keys.to_vec();
                keys.swap(index - 1, index);
                found.push(keys);
            }
        }
        found.retain(|mutated| mutated != keys);
        found
    }

    /// The classes of a script that differs, after both negative tests of each: every shifted
    /// finding of the port and an unrelated one break the sanction. So does every other change to a
    /// finding, where a class of this file explains the script.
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
        let is_from_here =
            |id: &&str| ["text-over-lines", "short-escape", "unicode-minus"].contains(id);
        let mutated = if classes.iter().any(is_from_here) {
            mutations(&port)
        } else {
            Vec::new()
        };
        for mutated in mutated.iter().filter(|keys| **keys != oracle) {
            let mut found = sanctions(mutated, &oracle, Some(runner));
            if mutated.len() < port.len() {
                // Without the finding that a class here explains, the port can agree with the
                // oracle on it, and another class explains the rest.
                found.retain(|id| is_from_here(id));
            }
            assert_eq!(found, [""; 0], "{script}: {mutated:?}");
        }
        // Nor does a report explain anything that the oracle does not give.
        if classes.iter().any(is_from_here) {
            for index in 0..oracle.len() {
                let mut other = oracle.clone();
                other[index].message.push('x');
                let without = [&oracle[..index], &oracle[index + 1..]].concat();
                for changed in [other, without] {
                    let mut found = sanctions(&port, &changed, Some(runner));
                    found.retain(|id| is_from_here(id));
                    assert_eq!(found, [""; 0], "{script}: {changed:?}");
                }
            }
        }
        for code in [9999, 2164, 2028, 2031, 2034, 2086, 2153, 2154] {
            let unrelated = [&[key(code)], &oracle[..]].concat();
            let found = sanctions(&port, &unrelated, Some(runner));
            assert_eq!(found, [""; 0], "{script}: SC{code}");
        }
        classes
    }

    /// Whether a class explains the script where `change` applies to the oracle's findings and the
    /// index of the first one with `code`.
    fn is_sanctioned_with(
        runner: &Oracle,
        (script, code): (&str, i64),
        change: impl Fn(&mut Vec<CommentKey>, usize),
    ) -> bool {
        let (port, mut oracle) = answers(runner, script, "-");
        let index = oracle.iter().position(|key| key.code == code);
        change(&mut oracle, index.expect("the finding"));
        !sanctioned(script, "-", None, &port, &oracle, Some(runner)).is_empty()
    }

    /// What the oracle finds only for the script is left out, but it must be a report: each
    /// finding once, at a place of the script and in ShellCheck's order.
    #[test]
    fn a_finding_that_no_report_has_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for case in [
            ("#!/bin/bash\nprintf '%y\n*d' 1\necho $1\n", 2183),
            (
                "#!/bin/bash\necho \"$1\" | sed 's/a/b/\np'\necho $1\n",
                2001,
            ),
            ("#!/bin/bash\nIFS=$'\\x1\\n'\necho $1\n", 2141),
            ("#!/bin/bash\necho $((1 – 2))\necho $1\n", 2046),
            ("#!/bin/bash\necho $[1 – 2]\necho $1\n", 1073),
            ("#!/bin/bash\nx=1; echo $((x – 1))\n", 2034),
        ] {
            let is_sanctioned =
                |change: fn(&mut Vec<CommentKey>, usize)| is_sanctioned_with(&runner, case, change);
            assert!(is_sanctioned(|_, _| ()), "{case:?}");
            let past_the_line = |keys: &mut Vec<CommentKey>, at: usize| keys[at].end_column += 100;
            assert!(!is_sanctioned(past_the_line), "{case:?}");
            let twice = |keys: &mut Vec<CommentKey>, at: usize| keys.insert(at, keys[at].clone());
            assert!(!is_sanctioned(twice), "{case:?}");
            assert!(!is_sanctioned(|keys, _| keys.reverse()), "{case:?}");
        }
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
            "#!/bin/sh\necho $1; set '-a\nb' x\n",
            // A space is a letter of its own.
            "#!/bin/sh\nset '-e\n '\n",
            "#!/bin/sh\nset $'-e % ,\\n' '-e\n '; echo a\t$1\n",
            // Only ShellCheck gives these.
            "#!/bin/bash\nprintf '%y\n*d' 1; echo $1\n",
            // Both tools give SC2291 by the width of the tab.
            "#!/bin/bash\nprintf '%y\n*d' 1; echo a\t$1\n",
            "#!/bin/sh\necho '\n-e' \"é\nb\"; echo $1\n",
            "#!/bin/busybox sh\necho '\n-s' x; echo $1\n",
            "#!/bin/sh\nset 'a\n-o' x; echo $1\n",
            "#!/bin/sh\nset 'a\n--foo'\n",
            "#!/bin/sh\nset 'a\n-- foo' x\n",
            "#!/bin/bash\necho \"${1:-x\n[1][2]}\" $1\n",
            "#!/bin/bash\ndeclare -a a; echo \"${a[\n1]:-x}${b[\n1]:-x}\"\n",
            // In a here document.
            "#!/bin/bash\ncat <<E\n$(cd '/a\n')\n`cd '/b\n'`\nE\n",
            "#!/bin/bash\ncat <<E\n$(printf '%y\n*d' 1)\nE\n",
            "#!/bin/bash\ncat <<E\n${1:-x\n[1][2]}\nE\n",
            "#!/bin/bash\ncat <<E\n${b[\n1]:-x}\nE\n",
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
            "#!/bin/bash\necho \"$1\" | sed '# c\ns/a/b/\np'; echo $1\n",
            "#!/bin/bash\nx=1; echo \"$1\" | sed 's/a/'\"$x\"'/\np'; echo $1\n",
            "#!/bin/bash\nx=1; echo \"$1\" | sed 's/'\"$x\"'/'$x\"/g\ns/c/$x/\"\n",
            "#!/bin/bash\ncat <<E\n$(echo \"$1\" | sed 's/a/b/\np')\nE\n",
            // The text of a command goes on behind a backslash.
            "#!/bin/bash\necho \"$1\" | sed 's/a/b/\ns/c/\\\nd/'\n",
            "#!/bin/bash\necho \"$1\" | sed 's/a/b/\n$a\\\nfoo'\n",
            "#!/bin/bash\necho \"$1\" | sed \"s/a/b/\ns/c/\\\\\nd/\"\n",
        ] {
            assert_eq!(classes_of(&runner, script), ["text-over-lines"], "{script}");
        }
        // One command, which `${a//b/c}` can replace: ShellCheck is right.
        for script in [
            "#!/bin/bash\necho \"$1\" | sed 's/a/b/\n'\n",
            "#!/bin/bash\necho \"$1\" | sed '\ns/a/b/'\n",
            "#!/bin/bash\necho \"$1\" | sed '# c\ns/a/b/'\n",
            "#!/bin/bash\necho \"$1\" | sed 's/a/b/ # c\n# d'\n",
        ] {
            let (mut port, oracle) = answers(&runner, script, "-");
            assert_eq!(port, oracle, "{script}");
            // Nothing explains a port that misses it.
            port.retain(|k| k.code != 2001);
            assert!(port.len() < oracle.len(), "{script}");
            let found = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&found), [""; 0], "{script}");
        }
        for script in [
            "#!/bin/bash\necho \"$1\" | sed '{\ns/a/b/\n}'\n",
            "#!/bin/bash\necho \"$1\" | sed 's/a/b/\\\nw'\n",
            "#!/bin/bash\necho \"$1\" | sed \"s/\\//\\\\\n/g\"\n",
            "#!/bin/bash\necho \"$1\" | sed 's/\\//\\\n/g'\n",
            "#!/bin/bash\nsed \"s,/,\\,\\\\\n,g\" <<< \"$1\"\n",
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

    /// SC3041 is on the word, and names one letter of it. With a space for the line feed, two
    /// findings would be one, and the port could miss either of them.
    #[test]
    fn a_letter_of_set_that_the_port_misses_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/sh\nset '-e \n'\n",
            "#!/bin/sh\nset -u '- \n'\n",
            "#!/bin/sh\nset '-e \n'; cd '/a\n'\n",
            "#!/bin/sh\nset '-e \n'; echo $((1 – 2))\n",
            "#!/bin/sh\nset '-e\n '\n",
            "#!/bin/sh\nset '-e %\n'\n",
            "#!/bin/sh\nset '-e %,./:\n'; cd '/a\n'\n",
            "#!/bin/sh\nset $'-e \\n'\n",
            "#!/bin/sh\nset $'-e\\x20\\n'\n",
            "#!/bin/sh\nset $'-e\\x20\\x25\\n'\n",
        ] {
            let (port, oracle) = answers(&runner, script, "-");
            for (index, missed) in port.iter().enumerate() {
                if missed.code != NAMES_A_LETTER {
                    continue;
                }
                let fewer = [&port[..index], &port[index + 1..]].concat();
                let found = sanctioned(script, "-", None, &fewer, &oracle, Some(&runner));
                assert_eq!(ids(&found), [""; 0], "{script}: {missed:?}");
            }
        }
    }

    /// SC2291 counts columns. A tab after the edited text keeps its width, so that the port can
    /// miss no such note, also where ShellCheck stops before it.
    #[test]
    fn a_note_on_repeated_spaces_that_the_port_misses_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let mut missed = 0;
        for word in ["b", "bb", "bbb", "bbbb", "bbbbb", "bbbbbb", "bbbbbbb"] {
            for before in [
                r"IFS=$'\x1\n'",
                "cd '/a\n'",
                "echo $[1 – 2]; cd '/a\n'",
                "echo $((1 – 2)); cd '/a\n'",
                "echo $[1 – 2]; printf '%y\n*d' 1",
            ] {
                let script = format!("#!/bin/bash\n{before}; echo {word}\t$1\n");
                let (mut port, oracle) = answers(&runner, &script, "-");
                let sanctions = |port: &[CommentKey]| {
                    ids(&sanctioned(
                        &script,
                        "-",
                        None,
                        port,
                        &oracle,
                        Some(&runner),
                    ))
                };
                assert_ne!(sanctions(&port), [""; 0], "{script}");
                let all = port.len();
                port.retain(|key| key.code != 2291);
                if port.len() < all {
                    missed += 1;
                    assert_eq!(sanctions(&port), [""; 0], "{script}");
                }
            }
        }
        assert!(missed > 0);
    }

    #[test]
    fn a_tab_between_words_keeps_its_width() {
        for (script, edit, expected) in [
            ("a b\tc\td\n", ((1, 1), "0"), "a0 b     c       d\n"),
            // It has the same width.
            ("a b\tc\n", ((1, 2), "-"), "a-b\tc\n"),
            // It is a character of a text, and the next one has the same width again.
            ("a 'b\tc'\td\n", ((1, 1), "0"), "a0 'b\tc'\td\n"),
            ("a 'b\n'\tc\n\td\n", ((4, 5), " "), "a 'b '       c\n\td\n"),
        ] {
            let parsed =
                rshellcheck_core::script::parser::parse_script_with("-", script, true, None);
            let edits = Edits([edit].into());
            let edited = edits.with_the_same_tabs(script, &parsed).applied_to(script);
            assert_eq!(edited.as_deref(), Some(expected), "{script}");
        }
    }

    /// The oracle's answers on the edited script and on the script itself are the evidence. A run
    /// that failed gives none.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_explains_no_text_over_lines() {
        let script = "#!/bin/bash\ncd '/a\n'\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let edited = crate::port_keys("#!/bin/bash\ncd '/a '\n", "-", None).expect("port");
        let sanctions = |of_the_script: &[CommentKey], edited_fails, script_fails| {
            let answers: [(&str, &[CommentKey], bool); 2] = [
                ("/a ", &edited, edited_fails),
                ("", of_the_script, script_fails),
            ];
            let scratch = crate::oracle::testing::Scratch::new("probe-lines");
            let runner = Some(&answering(&scratch, "", &answers));
            ids(&sanctioned(script, "-", None, &port, &[], runner))
        };
        assert_eq!(sanctions(&[], false, false), ["text-over-lines"]);
        assert_eq!(sanctions(&[], true, false), [""; 0]);
        assert_eq!(sanctions(&[], false, true), [""; 0]);
        assert_eq!(sanctions(&port, false, false), [""; 0]);
    }

    #[test]
    fn a_short_escape_needs_the_oracles_answer_for_all_its_digits() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\nIFS=$'\\x1\\n' read -r a <<< \"$1\"; echo $a\n",
            "#!/bin/bash\nIFS=$'\\1\\n'; echo $1\n",
            "#!/bin/bash\nIFS=$'\\x1\\n'; echo a\t$1\n",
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
            (r"\cA\x1\n", Some(r"\cA\x01\n")),
            (r"\\c\x1\n", Some(r"\\c\x01\n")),
            // The backslash behind `\c` belongs to it.
            (r"\c\x1\n", None),
            (r"\x1\n\c\x1\n", None),
        ] {
            let script = format!("a=$'{text}'\n");
            let parsed =
                rshellcheck_core::script::parser::parse_script_with("-", &script, true, None);
            let edited = with_full_escapes(&script, &parsed).0.applied_to(&script);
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
            "#!/bin/bash\na[$((1 – 1))]=3; echo ${a[0]}\n",
            "#!/bin/bash\na[$[1 – 1]]=3; echo ${a[0]}\n",
            "#!/bin/bash\ncat <<E\n$((1 – 2))\nE\n",
            "#!/bin/bash\necho $((1 – 2)); echo $[1 – 2] $1\n",
            "#!/bin/bash\necho $((1 – 2))    $1\n",
            "#!/bin/bash\necho $((1 – 2)) a; echo b\t$1\n",
            // The oracle has a command for `x`, so it misses a use or a value of it.
            "#!/bin/bash\nx=1; echo $((x – 1))\n",
            "#!/bin/bash\n((x = 1 – 2)); echo \"$x\"\n",
            "#!/bin/bash\necho | ((x = 1 – 2)); echo \"$x\"\n",
            "#!/bin/bash\nfoo_bar=1; ((FOO_BAR = 1 – 2)); echo \"$FOO_BAR\" \"$foo_bar\"\n",
            "#!/bin/bash\n((foo_bar = 1 – 2)); echo $foo_baz\n",
            "#!/bin/bash\n(( x = 3 )); echo $((1 – 2)) $((x–1))\n",
            // It gives no error at a dash without spaces.
            "#!/bin/bash\nx=1; echo $((x–1))\n",
            // It sees no `x` in the index and in the substring.
            "#!/bin/bash\na[2 – x]=1; echo \"${a[0]}\" \"$x\"; echo $((1 – 2))\n",
            "#!/bin/bash\na[2–x]=1; echo \"${a[0]}\" \"$x\"; echo $((1 – 2))\n",
            "#!/bin/bash\necho \"${1:2–x}\" \"$x\"; echo $((1 – 2))\n",
            "#!/bin/bash\nx=$((1 – 2)); echo $x; for y in 1 $[2—n]; do echo $y; done\n",
            // It has the output of a command for `x`, and for what gets its value.
            "#!/bin/bash\nx=$((1 – 2)); y=$x; echo $y ${z:=$y}; echo $z\n",
            "#!/bin/bash\nfor i in $((1 – 2)); do echo $i; done\n",
        ] {
            assert_eq!(classes_of(&runner, script), ["unicode-minus"], "{script}");
        }
        for dash in UNICODE_DASHES.chars() {
            let script = format!("#!/bin/bash\necho $((1 {dash} 2))\n");
            assert_eq!(classes_of(&runner, &script), ["unicode-minus"], "{script}");
        }
        let both = "#!/bin/zsh\necho $((1 – 2))\n";
        let classes = ["unicode-minus", "added-dialect"];
        assert_eq!(classes_of(&runner, both), classes);
    }

    /// The class leaves out one finding, which it has in it with every field.
    #[test]
    fn another_sc1100_than_the_expected_one_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        // The dash ends the line, and a column past that end has the same byte.
        let script = "#!/bin/bash\necho $((1 –\n2))\n";
        let (port, oracle) = answers(&runner, script, "-");
        let expected = CommentKey {
            line: 2,
            column: 11,
            end_line: 2,
            end_column: 12,
            message: "This is a unicode dash. Delete and retype as ASCII minus.".to_string(),
            ..key(UNICODE_DASH)
        };
        assert_eq!(port, [expected]);
        let sanctions = |change: fn(&mut CommentKey)| {
            let mut port = port.clone();
            change(&mut port[0]);
            let found = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            ids(&found)
        };
        assert_eq!(sanctions(|_| ()), ["unicode-minus"]);
        assert_eq!(sanctions(|k| k.message.push('x')), [""; 0]);
        assert_eq!(sanctions(|k| k.level = "warning".to_string()), [""; 0]);
        assert_eq!(sanctions(|k| k.fix = Some(Vec::new())), [""; 0]);
        assert_eq!(sanctions(|k| k.end_column += 1), [""; 0]);
    }

    /// ShellCheck stops at the dash, so what it was reading starts before it.
    #[test]
    fn a_syntax_error_after_a_unicode_minus_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let case = ("#!/bin/bash\necho $[1 – 2]; echo $1\n", 1073);
        assert!(is_sanctioned_with(&runner, case, |_, _| ()));
        let one_later = |keys: &mut Vec<CommentKey>, at: usize| {
            keys.push(CommentKey {
                column: 17,
                end_column: 17,
                ..keys[at].clone()
            });
        };
        assert!(!is_sanctioned_with(&runner, case, one_later));
    }

    /// A finding can have a code or a place that the characters can change, and still not depend on
    /// them. The oracle never leaves it out then.
    #[test]
    fn a_report_that_the_oracle_does_not_give_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, class, code) in [
            (
                "#!/bin/bash\nx=1; echo $((x – 1)); y=x\n",
                "unicode-minus",
                2034,
            ),
            (
                "#!/bin/bash\nis=1; echo $((is – 1)); echo \"$y\"\n",
                "unicode-minus",
                2154,
            ),
            (
                "#!/bin/bash\ny=1; echo $((1 – $(y 2)))\n",
                "unicode-minus",
                2034,
            ),
            (
                "#!/bin/bash\nx=1; y=$1; echo $((x – 1)); echo ${y:-x}\n",
                "unicode-minus",
                2086,
            ),
            ("#!/bin/dash\necho '\n-e' \"$y\"\n", "text-over-lines", 2154),
            (
                "#!/bin/bash\nIFS=$'\\x1\\n' x=$'\\\\' y\\z\n",
                "short-escape",
                1001,
            ),
        ] {
            let (port, oracle) = answers(&runner, script, "-");
            let sanctions = |oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, &port, oracle, Some(&runner)))
            };
            assert_eq!(sanctions(&oracle), [class], "{script}");
            // The last one with this code is on nothing that the oracle misreads.
            let last = oracle.iter().rposition(|key| key.code == code);
            let mut without = oracle;
            without.remove(last.expect("the finding"));
            assert_eq!(sanctions(&without), [""; 0], "{script}");
        }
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

    /// bash prints 3 for the first one, whose index is the text `en–nl`.
    #[test]
    fn a_dash_in_an_array_index_is_no_unicode_minus() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\ndeclare -A m; nl=1\nput() {\n  local -n map=$1\n  map[en–nl]=$2\n  echo \"${map[*]}\"\n}\n\
             put m 3; echo \"${m[@]}\"\n",
            "#!/bin/bash\neval \"declare -A a\"; a[x – 1]=2\n",
            "#!/bin/bash\nx=-A; declare $x a; a=([x – 1]=2)\n",
            "#!/bin/bash\na[$(ls) – 1]=2\n",
        ] {
            let (mut port, oracle) = answers(&runner, script, "-");
            assert_eq!(port, oracle, "{script}");
            let (line, before) = script
                .lines()
                .enumerate()
                .find_map(|(line, text)| Some((line, text.split_once('–')?.0)))
                .expect("a dash");
            let number = |n: usize| i64::try_from(n).expect("a small number") + 1;
            let column = number(before.chars().count());
            port.push(CommentKey {
                line: number(line),
                column,
                end_line: number(line),
                end_column: column + 1,
                message: "This is a unicode dash. Delete and retype as ASCII minus.".to_string(),
                level: "error".to_string(),
                ..key(UNICODE_DASH)
            });
            port.sort_by_key(|k| (k.line, k.column));
            let found = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&found), [""; 0], "{script}");
        }
        // The port reports these, also for an associative array.
        for script in [
            "#!/bin/bash\n((a[x – 1] = 2))\n",
            "#!/bin/bash\necho $((a[x – 1])) $((1 – 2))\n",
        ] {
            let (port, _) = answers(&runner, script, "-");
            assert!(port.iter().any(|k| k.code == UNICODE_DASH), "{script}");
            assert_eq!(classes_of(&runner, script), [""; 0], "{script}");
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
        // `\c` takes a line feed too.
        assert_eq!(found("a\\c\n\nb\\cn\\n", Escapes::Decoded), [4, 9]);
        assert_eq!(found("a\n\\c\\n\n", Escapes::Decoded), [0; 0]);
        assert_eq!(found("a\\c\n\\c", Escapes::Kept), [3]);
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
            let moved = Places::of(script, &twin, &edits).moved(&[key])?;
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
