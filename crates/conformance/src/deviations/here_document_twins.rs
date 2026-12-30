//! Here documents that only the oracle leaves open, ends or drops. It answers for a twin with
//! another end token.

use super::END_TOKEN_IN_ANOTHER_CASE;
use super::FATAL_PARSE_CODES;
use super::UNTERMINATED_HERE_DOCUMENT;
use super::answer_in_the_dialect;
use super::carriage_returns::with_blanks_at;
use super::classes::Deviation;
use super::codes;
use super::dialects::is_a_silenced_carriage_return;
use super::dialects::is_disabled;
use super::dialects::parsed_root;
use super::dialects::port_parameters;
use super::dialects::shell_hint;
use super::index_at_column;
use super::lines::Lines;
use super::spellings::explain_on_a_twin;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::facts::variables::StackData;
use rshellcheck_core::interface::Position;
use rshellcheck_core::script::parser::ParseSpec;
use rshellcheck_core::script::parser::parse_script_detailed;
use rshellcheck_core::script::syntax_error::ErrorKind;
use rshellcheck_core::script::syntax_error::SyntaxError;
use rshellcheck_core::script::tree::Token;
use std::collections::HashSet;

/// What the port finds without the body of each here document that upstream drops. It gets that from
/// the script with blanks in place of these bodies. The evidence is that what it finds besides, or no
/// more, in the script itself comes from them: a finding inside one or on a variable that one uses.
pub fn without_late_here_documents(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    _: &[CommentKey],
    _: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let lines = Lines::of(script);
    let params = port_parameters(script, filename, shell)?;
    let mut bodies = Vec::new();
    let mut tokens = HashSet::new();
    for part in late_here_document_bodies(&params.root) {
        let (start, end) = params.token_positions.get(&part.id())?;
        bodies.push((lines.reported_place(start)?, lines.reported_place(end)?));
        part.visit_preorder(&mut |token| {
            tokens.insert(token.id());
        });
    }
    if bodies.is_empty() {
        return None;
    }
    let used: HashSet<&str> = params
        .variable_flow
        .iter()
        .filter_map(|data| match data {
            StackData::Reference(_, token, name) if tokens.contains(&token.id()) => {
                Some(name.as_str())
            }
            _ => None,
        })
        .collect();
    let own = crate::port_keys(script, filename, shell).ok()?;
    let without_bodies = with_blanks_at(script, &bodies)?;
    let rest = crate::port_keys(&without_bodies, filename, shell).ok()?;
    let is_in_a_body = |key: &CommentKey| {
        let (start, end) = ((key.line, key.column), (key.end_line, key.end_column));
        bodies.iter().any(|body| body.0 <= start && end <= body.1)
    };
    // Upstream drops a body that it has parsed, so what its parser finds in there stays.
    let mut upstream = Vec::new();
    let mut rest = rest.into_iter().peekable();
    for key in own
        .iter()
        .filter(|key| key.code < 2000 && is_in_a_body(key))
    {
        let place = |key: &CommentKey| (key.line, key.column, key.code);
        while let Some(before) = rest.next_if(|other| place(other) < place(key)) {
            upstream.push(before);
        }
        upstream.push(key.clone());
    }
    upstream.extend(rest);
    // SC2030 stands at a change in a subshell, and SC2031 at the use that gets another value.
    let is_lost_for_a_body = |key: &CommentKey| {
        let rest = key.message.strip_prefix("Modification of ");
        let name = rest.and_then(|rest| Some(rest.split_once(" is local")?.0));
        key.code == 2030
            && own.iter().any(|at| {
                let is_of_it = |name| at.message.starts_with(&format!("{name} was modified"));
                at.code == 2031 && name.is_some_and(is_of_it) && is_in_a_body(at)
            })
    };
    // A variable that a body uses is not unused, and only the first use of one without a value
    // gets SC2154.
    let ends_with_a_use = |key: &CommentKey| {
        let name = key.message.split(' ').next();
        [2034, 2154].contains(&key.code) && name.is_some_and(|name| used.contains(name))
    };
    let explains =
        |more: &[CommentKey], fewer: &[CommentKey], is_ours: &dyn Fn(&CommentKey) -> bool| {
            more.iter()
                .all(|key| times(more, key) <= times(fewer, key) || is_ours(key))
        };
    if own == upstream
        || !explains(&own, &upstream, &|key| {
            is_in_a_body(key) || is_lost_for_a_body(key)
        })
        || !explains(&upstream, &own, &ends_with_a_use)
        || !port.iter().all(|key| own.contains(key))
    {
        return None;
    }
    // Another class can have taken some of the port's findings out.
    upstream.retain(|key| port.contains(key) || !own.contains(key));
    let kept = own.iter().filter(|key| port.contains(key));
    kept.eq(port).then_some(upstream)
}

/// The parts of the body of each here document that upstream leaves without one: those in an index
/// that the parser reads again, and those in the body of another here document.
fn late_here_document_bodies(root: &Token) -> Vec<Token> {
    use rshellcheck_core::script::tree::InnerToken;
    let mut bodies = Vec::new();
    root.visit_preorder(&mut |token| {
        let read_late = match &*token.inner {
            InnerToken::T_HereDoc { body, .. } => body,
            InnerToken::T_Assignment { indices, .. }
            | InnerToken::T_IndexedElement { indices, .. }
            | InnerToken::TA_Variable { indices, .. } => indices,
            _ => return,
        };
        for text in read_late {
            text.visit_preorder(&mut |token| {
                if let InnerToken::T_HereDoc { body, .. } = &*token.inner {
                    bodies.extend(body.iter().cloned());
                }
            });
        }
    });
    bodies
}

/// The twin of a script where the oracle misses the end of a here document only for the spelling of
/// its word: quotes around a part of it or before a carriage return, an escaped backslash, or a
/// line continuation in it or right after it. Also the places where a line of the script goes on,
/// as [`in_the_script`] takes them. `None` where the oracle finds something else that the port
/// lacks, or finds more often.
fn here_document_end(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
) -> Option<(String, Vec<(i64, i64)>)> {
    let root = parsed_root(script, filename)?;
    let found = codes(oracle);
    let is_given = |code| found.contains(&code) || is_disabled(code, &root);
    if !is_given(1072) || !(is_given(1044) || is_given(1041)) {
        return None;
    }
    let is_the_refusal = |key: &CommentKey| {
        UNTERMINATED_HERE_DOCUMENT.contains(&key.code)
            || FATAL_PARSE_CODES.contains(&key.code)
            || is_a_silenced_carriage_return(script, &root, key)
    };
    if !oracle
        .iter()
        .all(|key| is_the_refusal(key) || times(oracle, key) <= times(port, key))
    {
        return None;
    }
    let (joined, joins) = without_continued_words(script, filename, shell)?;
    let twin = here_document_twin(&joined, filename, shell)
        .or_else(|| (!joins.is_empty()).then_some(joined))?;
    Some((twin, joins))
}

/// A here-document word that upstream reads differently than the shell: where it stands, the end
/// token of the shell, whether the shell leaves the body as it is, and the text of that body.
struct MisreadWord {
    lines: std::ops::RangeInclusive<usize>,
    start: usize,
    stop: usize,
    end: String,
    is_quoted: bool,
    is_dashed: bool,
    body: Option<(Position, Position)>,
}

/// The here-document words of a script that upstream reads differently than the shell. The port
/// has upstream's end token where no line ends the document for the shell or for upstream, and such
/// a word is none of them.
fn misread_words(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    lines: &[Vec<char>],
) -> Option<Vec<MisreadWord>> {
    use rshellcheck_core::script::tree::Dashed;
    use rshellcheck_core::script::tree::InnerToken;
    use rshellcheck_core::script::tree::Quoted;
    let parsed = rshellcheck_core::script::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let mut documents = Vec::new();
    parsed.root?.visit_preorder(&mut |token| {
        if let InnerToken::T_HereDoc { .. } = &*token.inner {
            documents.push(token.clone());
        }
    });
    let mut words = Vec::new();
    for document in documents {
        let InnerToken::T_HereDoc {
            dashed,
            quoted,
            delim,
            body,
        } = &*document.inner
        else {
            continue;
        };
        let (from, to) = parsed.positions.get(&document.id())?;
        let first = usize::try_from(from.line).ok()?.checked_sub(1)?;
        let last = usize::try_from(to.line).ok()?.checked_sub(1)?;
        let start = index_at_column(lines.get(first)?, from.column);
        let stop = index_at_column(lines.get(last)?, to.column);
        let spelled: String = if first == last {
            lines[first].get(start..stop)?.iter().collect()
        } else {
            let mut pieces = vec![lines[first].get(start..)?];
            pieces.extend(lines[first + 1..last].iter().map(Vec::as_slice));
            pieces.push(lines[last].get(..stop)?);
            pieces.join(&'\n').into_iter().collect()
        };
        let is_quoted = *quoted == Quoted::Quoted;
        if delim.contains('\n') || upstream_end_token(&spelled) == (delim.clone(), is_quoted) {
            continue;
        }
        words.push(MisreadWord {
            lines: first..=last,
            start,
            stop,
            end: delim.clone(),
            is_quoted,
            is_dashed: *dashed == Dashed::Dashed,
            body: body
                .first()
                .and_then(|text| parsed.positions.get(&text.id()).cloned()),
        });
    }
    Some(words)
}

/// The script without the line continuations in and right after the here-document words that
/// upstream misreads, and the place of each backslash that went, as a report gives it. `None`
/// where a line of such a word ends in something else than a backslash.
fn without_continued_words(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<(String, Vec<(i64, i64)>)> {
    let lines: Vec<Vec<char>> = script
        .split('\n')
        .map(|line| line.chars().collect())
        .collect();
    let mut continued = Vec::new();
    for word in misread_words(script, filename, shell, &lines)? {
        continued.extend(*word.lines.start()..*word.lines.end());
    }
    let mut joined = String::new();
    let mut joins = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let text: String = line.iter().collect();
        if continued.contains(&index) {
            joined.push_str(text.strip_suffix('\\')?);
            joins.push((
                i64::try_from(index).ok()? + 1,
                i64::try_from(line.len()).ok()?,
            ));
        } else {
            joined.push_str(&text);
            if index + 1 < lines.len() {
                joined.push('\n');
            }
        }
    }
    Some((joined, joins))
}

/// A finding on a script without the line continuations at `joins`, at its place in the script
/// with them. What followed a backslash stands on the next line, and so does what is at or after
/// any other column in `joins`.
pub fn in_the_script(key: CommentKey, joins: &[(i64, i64)]) -> CommentKey {
    with_each_place(key, |line, column| {
        for (joined, backslash) in joins {
            if *line == *joined && *column >= *backslash {
                *column -= backslash - 1;
                *line += 1;
            } else if *line > *joined {
                *line += 1;
            }
        }
    })
}

/// A finding with each line and column of it and of its fix changed.
fn with_each_place(mut key: CommentKey, place: impl Fn(&mut i64, &mut i64)) -> CommentKey {
    place(&mut key.line, &mut key.column);
    place(&mut key.end_line, &mut key.end_column);
    for replacement in key.fix.iter_mut().flatten() {
        place(&mut replacement.line, &mut replacement.column);
        place(&mut replacement.end_line, &mut replacement.end_column);
    }
    key
}

/// The script with each here-document word that upstream misreads spelled as upstream reads it
/// right: in one pair of quotes, padded with spaces to the length of the word. A word before a
/// carriage return gets backslashes in place of the quotes. Where an escaped
/// backslash leaves no room for the quotes, the twin has the end token without its backslashes,
/// in the word and on the line that ends the document. `None` where no word changes, or where one
/// can't keep its length. A tab in a word moves the columns after it.
fn here_document_twin(script: &str, filename: &str, shell: Option<&str>) -> Option<String> {
    let mut lines: Vec<Vec<char>> = script
        .split('\n')
        .map(|line| line.chars().collect())
        .collect();
    let mut is_changed = false;
    for word in misread_words(script, filename, shell, &lines)? {
        let (line, range) = (*word.lines.start(), word.start..word.stop);
        // The shell expands the body after a word without quotes, and only a line continuation
        // makes upstream misread such a word.
        let is_on_one_line =
            line == *word.lines.end() && !lines[line][range.clone()].contains(&'\t');
        if !is_on_one_line || !word.is_quoted {
            return None;
        }
        if lines[line][range.clone()].ends_with(&['\r']) {
            let twin = word_before_a_carriage_return(&word.end, range.len())?;
            is_changed = true;
            lines[line].splice(range, twin.chars());
            continue;
        }
        let mut end = word.end.clone();
        if end.chars().count() + 2 > range.len() {
            end = end.replace('\\', "");
            end_with(&mut lines, &word.body?, word.is_dashed, &word.end, &end)?;
        }
        let twin = in_one_pair_of_quotes(&end, range.len())?;
        is_changed |= lines[line][range.clone()] != twin[..];
        lines[line].splice(range, twin);
    }
    let lines: Vec<String> = lines.iter().map(|line| line.iter().collect()).collect();
    is_changed.then(|| lines.join("\n"))
}

/// A word for the end token `end` that both tools read the same, with spaces up to `length`. `None`
/// where it has no room.
fn in_one_pair_of_quotes(end: &str, length: usize) -> Option<Vec<char>> {
    let mut word: Vec<char> = format!("'{end}'").chars().collect();
    let is_possible = !end.contains(['\'', '\r', '\n']) && word.len() <= length;
    word.resize(length, ' ');
    is_possible.then_some(word)
}

fn syntax_error_of(script: &str, filename: &str, shell: Option<&str>) -> Option<SyntaxError> {
    parse_script_detailed(&ParseSpec {
        filename: filename.to_string(),
        script: script.to_string(),
        shell_flag_specified: shell.is_some(),
        shell_hint: shell_hint(filename, shell),
        ..ParseSpec::default()
    })
    .syntax_error
}

/// As [`here_document_twin`], for a script that the port refuses. Where it finds no end of a here
/// document, it says so at the word. That word can end at another column in the twin, so both ends
/// come with it, as a report gives them. `None` for a word over several lines or with a tab.
fn twin_of_a_refused_script(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<(String, [(i64, i64); 2])> {
    let error = syntax_error_of(script, filename, shell)?;
    let ErrorKind::UnterminatedHereDocument { end_token, .. } = error.kind else {
        // Another construct has no end. The commands before it can hold such a word.
        let open = error.open_constructs.first().map(|open| open.start);
        let stop = open.unwrap_or(error.byte_range.start);
        let read = script.get(..stop)?.rfind('\n')? + 1;
        let twin = here_document_twin(&script[..read], filename, shell)?;
        return Some((twin + &script[read..], [(0, 0); 2]));
    };
    let word = open_here_document_word(script, filename, shell, &error.byte_range, &end_token)?;
    let written = &script[word.clone()];
    if written.contains(['\n', '\t']) || upstream_end_token(written).0 == end_token {
        return None;
    }
    let length = written.chars().count();
    let needed = end_token.chars().count() + 2;
    let quoted = in_one_pair_of_quotes(&end_token, length.max(needed))?;
    let quoted: String = quoted.into_iter().collect();
    let mut twin = script.to_string();
    twin.replace_range(word.clone(), &quoted);
    let lines = Lines::of(script);
    let (line, column) = lines.place_at(word.start)?;
    let end_in_the_twin = (line, column + i64::try_from(needed).ok()?);
    Some((twin, [end_in_the_twin, lines.place_at(word.end)?]))
}

/// The word of the here document without an end at `blamed`, as bytes of the script: where the port
/// reports it, or behind the `<<` of an index in `((..))`, where a report names no word.
fn open_here_document_word(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    blamed: &std::ops::Range<usize>,
    end_token: &str,
) -> Option<std::ops::Range<usize>> {
    let lines = Lines::of(script);
    let keys = crate::port_keys(script, filename, shell).ok()?;
    let missing = keys.iter().find(|key| {
        UNTERMINATED_HERE_DOCUMENT.contains(&key.code) || key.code == END_TOKEN_IN_ANOTHER_CASE
    });
    if let Some(key) = missing {
        let start = lines.byte_at(key.line, key.column)?;
        return Some(start..lines.byte_at(key.end_line, key.end_column)?);
    }
    let text = script.get(blamed.start..)?.strip_prefix("<<")?;
    let text = text.strip_prefix('-').unwrap_or(text);
    let text = text.trim_start_matches([' ', '\t']);
    let word = text.split([' ', '\t', '\n', ';', '|', '&', '<', '>', ')']);
    let word = word.into_iter().next()?;
    let start = script.len() - text.len();
    (word.replace(['\'', '"'], "") == end_token).then_some(start..start + word.len())
}

/// Gives the here document with the text at `body` the end token `renamed` in place of `end`, on
/// the line that ends it. `None` where that line is not the end token alone, where the new token is
/// empty, or where a line of the body is the new token and would end the document before.
fn end_with(
    lines: &mut [Vec<char>],
    body: &(Position, Position),
    is_dashed: bool,
    end: &str,
    renamed: &str,
) -> Option<()> {
    let (from, to) = body;
    let first = usize::try_from(from.line).ok()?.checked_sub(1)?;
    // The text reaches past the line feed of its last line, or to the end of the script.
    let after = usize::try_from(to.line).ok()?.checked_sub(1)?;
    let last = if to.column == 1 {
        after.checked_sub(1)?
    } else {
        after
    };
    let token = |line: &[char]| -> usize {
        let tabs = line.iter().take_while(|character| **character == '\t');
        if is_dashed { tabs.count() } else { 0 }
    };
    let is = |line: &[char], text: &str| line[token(line)..].iter().copied().eq(text.chars());
    let is_free = lines
        .get(first..last)?
        .iter()
        .all(|line| !is(line, renamed));
    if renamed.is_empty() || !is_free || !is(lines.get(last)?, end) {
        return None;
    }
    let line = &mut lines[last];
    line.splice(token(line).., renamed.chars());
    Some(())
}

/// The end token that upstream's `unquote` makes of the word after `<<`, and whether it reads the
/// word as quoted: without its quotes where it starts and ends with the same one, else without its
/// backslashes.
fn upstream_end_token(word: &str) -> (String, bool) {
    let characters: Vec<char> = word.chars().collect();
    match characters[..] {
        [first, ref inner @ .., last] if first == last && "\"'".contains(first) => {
            (inner.iter().collect(), true)
        }
        _ if word.contains('\\') => (word.replace('\\', ""), true),
        _ => (word.to_string(), false),
    }
}

/// The word that both tools read as `end` in quotes, where `end` has the carriage return after the
/// word. The oracle looks for the quotes with that carriage return at the end, so it keeps them,
/// but it takes the backslashes out. So the word has one before each character that needs it, and
/// before others up to `length`. Spaces before a short word make up for the rest.
/// `None` where `length` is too short, and for an empty word and one with a backslash or another
/// carriage return.
fn word_before_a_carriage_return(end: &str, length: usize) -> Option<String> {
    let plain = end.strip_suffix('\r')?;
    if plain.is_empty() || plain.contains(['\\', '\r']) {
        return None;
    }
    let is_special = |c: char| c.is_whitespace() || "|&;<>()$`\"'#{}[]".contains(c);
    let special = plain.chars().filter(|c| is_special(*c)).count();
    let mut spare = length.checked_sub(end.chars().count() + special)?;
    let mut word = String::new();
    for character in plain.chars() {
        if is_special(character) {
            word.push('\\');
        } else if spare > 0 {
            spare -= 1;
            word.push('\\');
        }
        word.push(character);
    }
    word.push('\r');
    Some(" ".repeat(spare) + &word)
}

/// The classes of what else differs, where the oracle misses the end of a here document. The
/// evidence is the oracle's own answer on the twin of the script, where the port finds the same as
/// in the script.
pub fn quoted_here_document(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let (twin, joins) = here_document_end(script, filename, shell, port, oracle)?;
    let in_the_script = |key: &CommentKey| in_the_script(key.clone(), &joins);
    let script = (script, filename, shell);
    explain_on_a_twin(classes, script, &twin, &in_the_script, port, runner)
}

/// The classes of what else differs, where the oracle ends a here document at a line that is part
/// of the body for the shell, and reads the text below as commands. The evidence is the oracle's own
/// answer on the twin of the script, which only spells the word behind `<<` in another way. The port
/// finds the same there as in the script.
pub fn here_document_ended_early(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let (twin, [in_the_twin, end]) = here_document_twin(script, filename, shell)
        .map(|twin| (twin, [(0, 0); 2]))
        .or_else(|| twin_of_a_refused_script(script, filename, shell))?;
    // Where the oracle refuses the dialect, it says the same of both, and the word is not the reason.
    let answer = |script| answer_in_the_dialect(classes, script, filename, shell, runner?);
    if answer(script)? != oracle || answer(&twin)? == oracle {
        return None;
    }
    let in_the_script = |key: &CommentKey| {
        let mut key = key.clone();
        if (key.end_line, key.end_column) == in_the_twin {
            (key.end_line, key.end_column) = end;
        }
        key
    };
    let script = (script, filename, shell);
    explain_on_a_twin(classes, script, &twin, &in_the_script, port, runner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::both;
    use crate::deviations::testing::doctored;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;
    use crate::deviations::testing::sanctions_with_answers;

    /// The oracle's answer on the twin of a here document is the evidence. A run that failed
    /// gives none.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_closes_no_here_document() {
        let script = "\tcat <<'a'b >f\n$x\nab\necho $undefined\n";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        let oracle = [key(1009), key(1073), key(1044), key(1072)];
        let sanctions = |fails| {
            let answers: [(&str, &[CommentKey], bool); 1] = [("", &port, fails)];
            let script = (script, "-", shell);
            sanctions_with_answers("probe-here-document", script, &port, &oracle, &answers)
        };
        assert_eq!(sanctions(false), ["upstream-false-parse-error"]);
        assert_eq!(sanctions(true), [""; 0]);
    }

    /// Whether the port finds the same in a script with a misread here-document word and in its twin.
    /// The port agrees with upstream on the twin, so it stands in for the oracle here.
    fn has_its_findings_on_the_twin(
        script: &str,
        shell: Option<&str>,
        port: &[CommentKey],
        oracle: &[CommentKey],
    ) -> bool {
        here_document_end(script, "-", shell, port, oracle).is_some_and(|(twin, joins)| {
            let keys = crate::port_keys(&twin, "-", shell).expect("port");
            let moved = keys.into_iter().map(|key| in_the_script(key, &joins));
            moved.eq(port.iter().cloned())
        })
    }

    #[test]
    fn a_here_document_that_only_the_oracle_leaves_open_is_sanctioned() {
        let script = "\tcat <<'a'b >f\n$x\nab\necho $undefined\n";
        let oracle = [key(1009), key(1073), key(1044), key(1072)];
        let shell = Some("bash");
        assert_eq!(
            here_document_twin(script, "-", shell).as_deref(),
            Some("\tcat <<'ab' >f\n$x\nab\necho $undefined\n")
        );
        let accepts_both = |port: &[CommentKey], oracle: &[CommentKey]| {
            has_its_findings_on_the_twin(script, shell, port, oracle)
        };
        let accepts = |port: &[CommentKey]| accepts_both(port, &oracle);
        let port = crate::port_keys(script, "-", shell).expect("port");
        assert!(accepts(&port));
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert!(!accepts(&unrelated));
        let mut shifted = port.clone();
        shifted[0].line += 1;
        assert!(!accepts(&shifted));
        // Without an oracle to ask there is no evidence.
        assert!(sanctioned(script, "-", shell, &port, &oracle, None).is_empty());
        assert!(!accepts_both(&port, &oracle[..2]));
        // What the oracle finds besides the refusal is the port's to find as well.
        let with = |more: CommentKey| [&oracle[..], &[more]].concat();
        let accepts_oracle = |oracle: &[CommentKey]| accepts_both(&port, oracle);
        assert!(accepts_oracle(&with(port[0].clone())));
        assert!(!accepts_oracle(&with(key(9999))));
        let mut shifted = port[0].clone();
        shifted.line += 1;
        assert!(!accepts_oracle(&with(shifted)));
        // Two equal findings of the oracle are not the one of the port.
        let twice = [&oracle[..], &[port[0].clone(), port[0].clone()]].concat();
        assert!(!accepts_oracle(&twice));
    }

    #[test]
    fn a_here_document_word_that_only_the_oracle_misreads_is_sanctioned() {
        let shell = Some("bash");
        let refusal = |notes: &[i64]| -> Vec<CommentKey> {
            let codes = [&[1009, 1073], notes, &[1072]].concat();
            codes.into_iter().map(key).collect()
        };
        for (script, oracle) in [
            // An escaped backslash, a line continuation in the word, and one after it.
            (
                "cat <<\\\\EOF\nhi\n\\EOF\necho $1\n",
                refusal(&[1041, 1042]),
            ),
            ("cat << EO\\\nF\nhi\nEOF\necho $1\n", refusal(&[1044])),
            ("cat << EOF\\\n | wc\nhi\nEOF\necho $1\n", refusal(&[1041])),
        ] {
            let accepts = |port: &[CommentKey], oracle: &[CommentKey]| {
                has_its_findings_on_the_twin(script, shell, port, oracle)
            };
            let port = crate::port_keys(script, "-", shell).expect("port");
            assert_eq!(codes(&port), [2086], "{script:?}");
            assert!(accepts(&port, &oracle), "{script:?}");
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert!(!accepts(&unrelated, &oracle), "{script:?}");
            let mut shifted = port.clone();
            shifted[0].column += 1;
            assert!(!accepts(&shifted, &oracle), "{script:?}");
            // A refusal without a note on the here document has another cause.
            assert!(!accepts(&port, &refusal(&[])), "{script:?}");
            assert!(!accepts(&port, &refusal(&[1044, 9999])), "{script:?}");
            // Without an oracle to ask there is no evidence.
            assert!(sanctioned(script, "-", shell, &port, &oracle, None).is_empty());
        }
    }

    /// bash and dash read on past the line `'a'b`, for the line `ab`.
    #[test]
    fn a_here_document_that_only_the_oracle_ends_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "cat <<'a'b\n'a'b\necho $x\nab\necho $1\n",
            "cat <<'a'b <<-'c'd\n'a'b\nab\n\t'c'd\necho $x\n\tcd\necho $1\n",
            "cat <<'a'b\n'a'b\necho $x\nab \necho $1\n",
            // No line is `ab`.
            "cat <<'a'b\n'a'b\necho 'x\n",
            "cat <<'a'b\n'a'b\necho $x\n",
            "cat <<'a'b | wc\n'a'b \necho $x\n",
            "cat <<-\"a\"'b'\n\t\"a\"'b'\necho 'x\n",
            "x=$(cat <<'a'b\n'a'b\n)\necho $x\n",
            // The word has no room for the quotes.
            "cat <<\\\\EOF\nEOF\necho $x\n",
            "cat <<\\\\EOF | wc\nEOF\necho 'x\n",
            // Neither tool gives SC1044 in this index.
            "((a[$(cat <<'a'b\n'a'b\n)] = 1))\necho $x\n",
            // The script stops below the document.
            "cat <<'a'b\n'a'b\necho 'x\nab\nif\n",
        ] {
            let (port, oracle) = both(script, Some("bash"), &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", Some("bash"), port, oracle, runner))
            };
            assert_eq!(
                sanctions(&port, &oracle, Some(&runner)),
                ["upstream-false-parse-error"],
                "{script}"
            );
            assert_eq!(sanctions(&port, &oracle, None), [""; 0], "{script}");
            for (change, port) in doctored(&port, &oracle) {
                let ids = sanctions(&port, &oracle, Some(&runner));
                assert_eq!(ids, [""; 0], "{script}: {change}");
            }
            for (change, oracle) in doctored(&oracle, &port) {
                let ids = sanctions(&port, &oracle, Some(&runner));
                assert_eq!(ids, [""; 0], "{script}: {change}");
            }
        }
    }

    /// bash expands the body, and ShellCheck has none for these here documents.
    #[test]
    fn a_here_document_that_only_the_oracle_drops_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, others) in [
            (
                "key=7\na[$(cat <<E\n$key\nE\n)]=1\necho \"${a[7]}\" $x\n",
                &[][..],
            ),
            ("a[$(cat <<E\n$key\nE\n)]=1\necho \"${a[7]}\" $x\n", &[]),
            (
                "\ta[$(cat <<E\n\t$key `echo $x`\nE\n)]=1\necho \"${a[7]}\"\n",
                &[],
            ),
            (
                "key=7 o=1\na=([$(cat <<E\n$((key))\nE\n)]=1)\necho \"${a[7]}\"\n",
                &[],
            ),
            (
                "key=7\ndeclare -A a\na[\"$(cat <<E\n$key\nE\n)\"]=1\necho \"${a[7]}\"\n",
                &[],
            ),
            (
                "key=7\n((a[$(cat <<E\n$key\nE\n)] = 1))\necho \"${a[7]}\" $x\n",
                &[],
            ),
            (
                "key=7\ncat <<E\n$(cat <<F\n$key $x\nF\n)\nE\necho $x\n",
                &[],
            ),
            // The body has the first use of `key`, in a default, and the oracle names the second one.
            (
                "cat <<E\n$(cat <<F\n$x ${y:-$key}\nF\n)\nE\necho \"$key\"\n",
                &[],
            ),
            // The body uses a value that is lost with a subshell.
            ("(key=2; echo)\ncat <<E\n$(cat <<F\n$key\nF\n)\nE\n", &[]),
            ("cat <<E\n$(a[$(cat <<F\n$x\nF\n)]=1)\nE\n", &[]),
            // The parser of the oracle has notes on a body too, and they stay.
            ("cat <<E\n$(cat <<F\n$x[0]\n\tF\nF\n)\nE\necho $y\n", &[]),
            (
                "a[$(cat <<E\n$x $(echo “a”)\n E\nE\n)]=1\necho $y “a”\n",
                &[],
            ),
            (
                "f() {\n  (cd /x; echo)\n}\nf\ncat <<E\n$(cat <<F\n$x\nF\n)\nE\n",
                &["upstream-function-tail-cd"],
            ),
        ] {
            let (port, oracle) = both(script, Some("bash"), &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
                let runner = Some(&runner);
                ids(&sanctioned(script, "-", Some("bash"), port, oracle, runner))
            };
            let expected = [&["late-here-document"], others].concat();
            assert_eq!(sanctions(&port, &oracle), expected, "{script}");
            for (change, port) in doctored(&port, &oracle) {
                assert_eq!(sanctions(&port, &oracle), [""; 0], "{script}: {change}");
            }
            for (change, oracle) in doctored(&oracle, &port) {
                assert_eq!(sanctions(&port, &oracle), [""; 0], "{script}: {change}");
            }
        }
        // The body of a document outside of an index and of another one is no late one.
        let script = "a[$(echo 1)]=1\ncat <<E\n$key\nE\necho \"${a[1]}\"\n";
        let (port, oracle) = both(script, Some("bash"), &runner);
        assert_eq!(port, oracle);
        let late = without_late_here_documents(script, "-", Some("bash"), &port, &[], None);
        assert!(late.is_none());
        // The fuzzer found this one. Only a note of the parser stands in the late body.
        let script = "!/zsh\nc<<EOF\n`<<END\n\tEOF\nEND`\nEOF\n";
        let (port, oracle) = both(script, None, &runner);
        let found = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
        assert_eq!(ids(&found), ["added-dialect"]);
    }

    #[test]
    fn a_here_document_twin_keeps_the_columns_or_does_not_exist() {
        let twin = |script: &str| here_document_twin(script, "-", Some("bash"));
        assert_eq!(
            twin("cat <<\"a\"'b' | wc\nab\n").as_deref(),
            Some("cat <<'ab'   | wc\nab\n")
        );
        assert_eq!(twin("cat <<EOF\nEOF\n"), None);
        assert_eq!(twin("cat <<'EOF'\nEOF\n"), None);
        assert_eq!(twin("cat <<\"a'\"b\na'b\n"), None);
        assert_eq!(twin("cat <<'a'\"b\tc\"d; echo $z\nab\tcd\n"), None);
        // An escaped backslash leaves no room for the quotes, so the end token loses it.
        assert_eq!(
            twin("cat <<\\\\EOF | wc\n$x\n\\EOF\n").as_deref(),
            Some("cat <<'EOF' | wc\n$x\nEOF\n")
        );
        assert_eq!(
            twin("cat <<-E\\\\OF\n\t$x\n\t\tE\\OF").as_deref(),
            Some("cat <<-'EOF'\n\t$x\n\t\tEOF")
        );
        assert_eq!(twin("cat <<\\\\EOF\nEOF\n\\EOF\n"), None);
        assert_eq!(twin("cat <<-\\\\EOF\n\tEOF\n\\EOF\n"), None);
        assert_eq!(twin("cat <<\\\\\n$x\n\\\n"), None);
        assert_eq!(
            twin("cat <<\\\\\\\\E | wc\n$x\n\\\\E\n").as_deref(),
            Some("cat <<'\\\\E' | wc\n$x\n\\\\E\n")
        );
        // A word that upstream reads as the shell does stays, whatever its length.
        assert_eq!(
            twin("cat <<\\A; cat <<'b'c\nA\nbc\n").as_deref(),
            Some("cat <<\\A; cat <<'bc'\nA\nbc\n")
        );
        // No line ends this for the shell, so the script has no tree.
        assert_eq!(twin("cat <<\\\\EOF\n$x\nEOF\n"), None);
    }

    #[test]
    fn a_continued_here_document_word_is_joined() {
        let joined = |script: &str| without_continued_words(script, "-", Some("bash"));
        let is = |script: &str, joins: &[(i64, i64)]| Some((script.to_string(), joins.to_vec()));
        assert_eq!(
            joined("cat << EO\\\nF | wc\n$x\nEOF\n"),
            is("cat << EOF | wc\n$x\nEOF\n", &[(1, 10)])
        );
        assert_eq!(
            joined("cat <<E\\\nO\\\nF\n$x\nEOF\n"),
            is("cat <<EOF\n$x\nEOF\n", &[(1, 8), (2, 2)])
        );
        assert_eq!(
            joined("cat <<EOF\\\n | wc\n$x\nEOF\n"),
            is("cat <<EOF | wc\n$x\nEOF\n", &[(1, 10)])
        );
        // The quotes of this word are for the twin to change.
        assert_eq!(
            joined("cat <<\"E\"O\\\nF\n$x\nEOF\n"),
            is("cat <<\"E\"OF\n$x\nEOF\n", &[(1, 11)])
        );
        // Other line continuations stay. A script that does not parse has no words to join.
        let script = "cat \\\n<<EOF\n$x\nEOF\n";
        assert_eq!(joined(script), is(script, &[]));
        assert_eq!(joined("cat <<EO\\\nF\n$x\n"), None);
    }

    #[test]
    fn a_finding_on_a_joined_script_has_its_place_in_the_script() {
        let at = |line, column, end_line, end_column| CommentKey {
            line,
            column,
            end_line,
            end_column,
            ..key(2086)
        };
        // `cat <<E\`, `O\` and `F | wc`, joined to `cat <<EOF | wc`.
        let joins = [(1, 8), (2, 2)];
        let places = [
            (at(1, 1, 1, 4), at(1, 1, 1, 4)),
            (at(1, 7, 1, 10), at(1, 7, 3, 2)),
            (at(1, 8, 1, 9), at(2, 1, 3, 1)),
            (at(1, 11, 1, 15), at(3, 3, 3, 7)),
            (at(2, 1, 3, 4), at(4, 1, 5, 4)),
        ];
        for (joined, script) in places {
            let replacement = |key: &CommentKey| crate::ReplacementKey {
                line: key.line,
                column: key.column,
                end_line: key.end_line,
                end_column: key.end_column,
                insertion_point: String::new(),
                precedence: 1,
                replacement: String::new(),
            };
            let with_a_fix = |key: &CommentKey| CommentKey {
                fix: Some(vec![replacement(key)]),
                ..key.clone()
            };
            assert_eq!(in_the_script(joined.clone(), &joins), script);
            assert_eq!(
                in_the_script(with_a_fix(&joined), &joins),
                with_a_fix(&script)
            );
            assert_eq!(in_the_script(joined.clone(), &[]), joined);
        }
    }

    #[test]
    fn a_here_document_twin_has_backslashes_before_a_carriage_return() {
        let twin = |script: &str| here_document_twin(script, "-", Some("bash"));
        assert_eq!(
            twin("cat <<'EOF'\r\n$x\r\nEOF\r\n").as_deref(),
            Some("cat <<\\E\\OF\r\n$x\r\nEOF\r\n")
        );
        assert_eq!(
            twin("cat <<\"E $\"'F'\r\nE $F\r\n").as_deref(),
            Some("cat <<\\E\\ \\$\\F\r\nE $F\r\n")
        );
        assert_eq!(
            twin("cat <<'E'\r\n$x\r\nE\r\n").as_deref(),
            Some("cat << \\E\r\n$x\r\nE\r\n")
        );
        // The oracle reads these words as the shell does.
        assert_eq!(twin("cat <<EOF\r\nEOF\r\n"), None);
        assert_eq!(twin("cat <<\\E\\OF\r\nEOF\r\n"), None);
        // No room for the backslashes, a backslash in the word, and no word.
        assert_eq!(twin("cat <<''\r\n$x\r\n\r\n"), None);
        assert_eq!(twin("cat <<'$ $'\r\n$ $\r\n"), None);
        assert_eq!(twin("cat <<'a\\b'\r\na\\b\r\n"), None);
    }

    #[test]
    fn a_quoted_here_document_word_before_a_carriage_return_is_sanctioned() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\r\ncat <<'EOF'\r\n$x\r\nEOF\r\necho $undefined\r\n",
            // The oracle names the other line that holds the word: SC1041 in place of SC1044.
            "#!/bin/sh\r\nwc <<\"EOF\"\r\n$x\r\nEOF\r\ncat <<\"EOF\"\r\nx\r\nEOF\r\n",
            // Words that hold no letter.
            "#!/bin/sh\r\ncat <<'==='\r\n$x\r\n===\r\ncat <<'}'\r\n$x\r\n}\r\necho $x\r\n",
            // SC2259 has the span of the word.
            "#!/bin/sh\nx | cat <<'EOF'\r\n$x\r\nEOF\r\n",
            // ShellCheck gives the SC1017 of both lines although the script disables it.
            "#!/bin/sh\r\n# shellcheck disable=SC1017\r\ncat <<'EOF'\r\n$x\r\nEOF\r\necho $x\r\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            assert!(!codes(&port).contains(&1072), "{script:?}");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert!(codes(&oracle).contains(&1072), "{script:?}");
            let classes = |port: &[CommentKey], oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
            };
            assert_eq!(classes(&port, &oracle), ["upstream-false-parse-error"]);
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(classes(&unrelated, &oracle), [] as [&str; 0]);
            let mut shifted = port;
            shifted[0].column += 1;
            assert_eq!(classes(&shifted, &oracle), [] as [&str; 0]);
        }
    }

    #[test]
    fn a_difference_beside_a_quoted_here_document_word_needs_its_own_class() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let document = "cat <<'EOF'\r\n$x\r\nEOF\r\n";
        for (script, class) in [
            (
                format!("#!/bin/zsh\r\n{document}echo $x\r\n"),
                "added-dialect",
            ),
            (
                format!("#!/bin/zsh\r\n# shellcheck disable=SC1017\r\n{document}echo $x\r\n"),
                "added-dialect",
            ),
            (
                format!("#!/bin/bash\r\n{document}echo 'a `b\r\nc` d'\r\n"),
                "backticks-over-lines",
            ),
            (
                format!("#!/bin/bash\n{document}f() {{\n  (cd /x; echo)\n}}\nf\n"),
                "upstream-function-tail-cd",
            ),
        ] {
            let port = crate::port_keys(&script, "-", None).expect("port");
            let (comments, _) = runner.check_one(&script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let classes = |port: &[CommentKey], oracle: &[CommentKey]| {
                let mut ids = ids(&sanctioned(&script, "-", None, port, oracle, Some(&runner)));
                ids.sort_unstable();
                ids
            };
            let mut expected = [class, "upstream-false-parse-error"];
            expected.sort_unstable();
            assert_eq!(classes(&port, &oracle), expected, "{script:?}");
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(classes(&unrelated, &oracle), [] as [&str; 0], "{script:?}");
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert_eq!(classes(&port, &unrelated), [] as [&str; 0], "{script:?}");
            let mut shifted = port;
            shifted.last_mut().expect("a finding").column += 1;
            assert_eq!(classes(&shifted, &oracle), [] as [&str; 0], "{script:?}");
        }
    }

    /// The oracle gives only the carriage return above the directive that hides its parse error.
    #[test]
    fn a_disabled_refusal_of_a_here_document_is_a_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#shellcheck disable=all\r\n<<'EOF'\r\nEOF\r";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        assert_eq!(codes(&port), [] as [i64; 0]);
        let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1017]);
        let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(script, "-", shell, port, oracle, Some(&runner)))
        };
        assert_eq!(sanctions(&port, &oracle), ["upstream-false-parse-error"]);
        assert_eq!(sanctions(&[key(9999)], &oracle), [""; 0]);
        let mut shifted = oracle.clone();
        shifted[0].column -= 1;
        assert_eq!(sanctions(&port, &shifted), [""; 0]);
        let mut unrelated = oracle;
        unrelated.push(key(9999));
        assert_eq!(sanctions(&port, &unrelated), [""; 0]);
    }
}
