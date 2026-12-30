//! Other spellings of what the oracle misreads. The script means the same to the shell with either.

use super::FATAL_PARSE_CODES;
use super::agree_or_explain;
use super::answer_for_a_twin;
use super::answer_in_the_dialect;
use super::arithmetic_spellings::arithmetic_for_upstream;
use super::classes::Deviation;
use super::codes;
use super::command_spellings::allexport_that_goes_off;
use super::command_spellings::assignment_at_a_redirection;
use super::command_spellings::coprocess_in_parentheses;
use super::command_spellings::empty_group;
use super::command_spellings::function_without_braces;
use super::command_spellings::group_without_spaces;
use super::command_spellings::keywords_without_a_command;
use super::command_spellings::name_like_a_compound_command;
use super::command_spellings::option_behind_an_operand;
use super::command_spellings::select_loop;
use super::command_spellings::semicolon_before_a_body;
use super::dialects::arguments_to_parse;
use super::dialects::names_an_unknown_shell;
use super::dialects::port_dialect;
use super::dialects::reader_of;
use super::dialects::runs_in;
use super::dialects::shell_accepts;
use super::dialects::shell_hint;
use super::empty_negations::moved_to;
use super::extglob::may_expand_aliases;
use super::extglob::may_undo_extglob;
use super::extglob::sets_extglob;
use super::lines::Lines;
use super::test_spellings::backticks_in_a_regex;
use super::test_spellings::bracket_at_the_end;
use super::test_spellings::lone_exclamation_mark;
use super::test_spellings::quoted_end_of_a_test;
use super::test_spellings::redirection_in_a_test;
use super::test_spellings::test_as_a_command;
use super::test_spellings::text_with_a_dash;
use super::test_spellings::words_like_an_operator;
use super::test_spellings::words_with_a_bracket;
use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::Dialect;
use rshellcheck_core::script::parser::ParseSpec;
use rshellcheck_core::script::tree::Token;
use std::borrow::Cow;

/// A text of the script that upstream can't read, and what stands in its place in the twin.
pub struct Spelling {
    /// A script that uses the same form and ends with 0 in a shell that has it.
    pub probe: String,
    pub edits: Vec<Edit>,
    /// What upstream says about the form beside the error that stops it.
    pub advice: &'static [i64],
    /// Where the form starts and ends.
    pub place: Span,
    /// The code and the place of each finding that the twin does not have.
    pub loses: Vec<(i64, Place)>,
    /// The codes of findings that move with the form, where others start in front of the edit.
    pub follow: &'static [i64],
}

/// A line and a column of a report.
pub type Place = (i64, i64);

/// Where a token starts and ends.
pub type Span = (Place, Place);

/// One replacement on one line.
pub struct Edit {
    /// The line and column where the replaced text starts.
    at: Place,
    replaced: Cow<'static, str>,
    by: Cow<'static, str>,
    /// Where the text of `by` stood, behind the blank that it starts with.
    pub carries: Option<Place>,
    /// The column from which on a position moves.
    pub moves_from: i64,
    /// Where the form starts, for its last edit. A range that starts before the form and ends with
    /// it holds the new text too.
    closes: Option<Place>,
    /// How much deeper in the tree the form stands in the twin. The precedence of a fix is the
    /// depth of its token.
    deeper: i64,
}

impl Edit {
    pub fn new(
        at: Place,
        replaced: impl Into<Cow<'static, str>>,
        by: impl Into<Cow<'static, str>>,
    ) -> Self {
        let replaced = replaced.into();
        Self {
            at,
            moves_from: at.1 + width(&replaced),
            replaced,
            by: by.into(),
            carries: None,
            closes: None,
            deeper: 0,
        }
    }

    /// `by` before the word that starts there. The word moves as a whole.
    pub fn before(at: Place, by: &'static str) -> Self {
        Self {
            moves_from: at.1 + 1,
            ..Self::new(at, "", by)
        }
    }

    pub fn closing(self, start: Place, deeper: i64) -> Self {
        Self {
            closes: Some(start),
            deeper,
            ..self
        }
    }
}

/// The classes of what else differs, where the oracle can't read one of the [`spellings`] that the
/// shell takes. The evidence is the oracle's own answer on the twin of the script, which has another
/// spelling of the same thing in each of those places. What the port finds there, it must find in
/// the script too. The shell must accept the script, or answer the same on the twin, and run each form: `-n` does not read
/// arithmetic, and dash takes `[[` for a command.
pub fn spelled_for_upstream(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let is_fatal = |k: &CommentKey| FATAL_PARSE_CODES.contains(&k.code);
    let is_refused = port.iter().any(is_fatal);
    let spellings = if is_refused {
        // A stop of the port itself says nothing of a word that only upstream refuses.
        let is_theirs = |k: &CommentKey| k.code == 1072 && !port.contains(k);
        let stops_elsewhere = oracle.iter().any(is_theirs);
        let word = word_before_the_stop(script, oracle).filter(|_| stops_elsewhere);
        let is_zsh = port_dialect(script, filename, shell) == Dialect::Zsh;
        word.map_or_else(
            || braces_before_the_stop(port, oracle, is_zsh),
            |word| vec![word],
        )
    } else {
        spellings(script, filename, shell)?
    };
    if spellings.is_empty() {
        return None;
    }
    let edits: Vec<&Edit> = spellings.iter().flat_map(|s| &s.edits).collect();
    let is_advice = |k: &CommentKey| {
        let holds = |(start, end)| (start..=end).contains(&(k.line, k.column));
        let gives = |form: &Spelling| form.advice.contains(&k.code) && holds(form.place);
        spellings.iter().any(gives)
    };
    let is_the_refusal = |k: &CommentKey| is_fatal(k) || is_advice(k);
    let is_lost = |k: &CommentKey| {
        spellings
            .iter()
            .any(|s| s.loses.contains(&(k.code, (k.line, k.column))))
    };
    let twin = with_edits(script, &edits)?;
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    let moved = |k: &CommentKey| {
        let columns = |start, end| columns_after_edits(&edits, start, end);
        let mut key = moved_to(k, columns, |start, end| {
            depth_after_edits(&edits, start, end)
        });
        let follows = |s: &&Spelling| {
            s.follow.contains(&k.code) && s.edits.iter().any(|e| e.at == (k.line, k.column))
        };
        if let Some(edit) = spellings.iter().find(follows).and_then(|s| s.edits.first()) {
            key.column += width(&edit.by);
        }
        key
    };
    let answer = answer_in_the_dialect(classes, &twin, filename, shell, runner?)?;
    // Where the oracle refuses the script, the port must have the rest of its findings, or the oracle
    // gives them for the twin too. Where it reads something else there, they must be the ones that
    // it gives for this script.
    let times = |keys: &[CommentKey], k: &CommentKey| keys.iter().filter(|o| *o == k).count();
    let is_explained = if codes(oracle).contains(&1072) {
        oracle.iter().all(|k| {
            is_the_refusal(k) || times(oracle, k) <= times(port, k) || answer.contains(&moved(k))
        })
    } else {
        answer_in_the_dialect(classes, script, filename, shell, runner?)? == oracle
    };
    // Another class can have explained some of the findings already.
    let own = crate::port_keys(script, filename, shell).ok()?;
    if port.iter().any(|k| times(port, k) > times(&own, k)) {
        return None;
    }
    // The class of SC9006 has the evidence for it.
    if port.iter().any(|k| k.code == 9006 && is_lost(k)) {
        return None;
    }
    let mut expected: Vec<_> = own.iter().filter(|k| !is_lost(k)).map(&moved).collect();
    // Two findings at one place in the script can stand apart in the twin.
    expected.sort_by(super::equal_scripts::order);
    if !is_explained
        || expected != keys
        || !is_refused && !self::spellings(&twin, filename, shell)?.is_empty()
    {
        return None;
    }
    let has_only_separators = edits.iter().all(|e| e.replaced.is_empty() && e.by == ";");
    let interpreter = if is_refused {
        // Only the comments above the first command have a tree, and they name the shell.
        let header = script
            .split_inclusive('\n')
            .take_while(|line| line.starts_with(['#', '!']));
        reader_of(&header.collect::<String>(), filename, shell)?
    } else {
        // Each shell with a `select` takes one without a separator.
        let is_unknown = || has_only_separators && names_an_unknown_shell(script, filename, shell);
        reader_of(script, filename, shell).or_else(|| is_unknown().then_some("bash"))?
    };
    let runs = |s: &Spelling| runs_in(interpreter, &s.probe) == Some(true);
    let is_accepted = accepts_where_it_runs(script, filename, shell, interpreter)
        || is_refused_for_something_else(
            [script, &twin],
            port,
            oracle,
            has_only_separators,
            interpreter,
        );
    if !is_accepted || !spellings.iter().all(runs) {
        return None;
    }
    let is_open = |k: &&CommentKey| times(port, k) == times(&own, k) && !is_lost(k);
    let mut keys: Vec<_> = own.iter().filter(is_open).map(&moved).collect();
    keys.sort_by(super::equal_scripts::order);
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// Whether the shell refuses a script and its twin for something that the two have in common, and that
/// the port names, as dash does for a `select`. The end of a form is where the port sees it. A `;` more
/// says nothing of that, so with only those the shell's own answer is enough.
fn is_refused_for_something_else(
    texts: [&str; 2],
    port: &[CommentKey],
    oracle: &[CommentKey],
    has_only_separators: bool,
    interpreter: &str,
) -> bool {
    let names_a_reason = |k: &CommentKey| {
        FATAL_PARSE_CODES.contains(&k.code)
            || (3000..4000).contains(&k.code)
            || matches!(k.code, 1065 | 1069 | 1095 | 1118)
    };
    let is_read_by_upstream = !codes(oracle).contains(&1072);
    if (has_only_separators || is_read_by_upstream || port.iter().any(names_a_reason))
        && crate::shells::answers_alike(interpreter, arguments_to_parse(interpreter), texts)
            == Some(true)
    {
        return true;
    }
    // For the shell `{select` is a command, so it stops at another word of the twin.
    let refuses = |text: &&str| shell_accepts(text, interpreter) == Some(false);
    has_only_separators && port.iter().any(|k| k.code == 1054) && texts.iter().all(refuses)
}

/// Whether the shell accepts a script. `-n` runs no `shopt -s extglob`, so bash gets that option with
/// a script that sets it for certain. It runs no `alias` either, and an alias can change each line
/// below it.
fn accepts_where_it_runs(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    interpreter: &str,
) -> bool {
    let options = ["bash", "-O", "extglob", "-n"];
    !may_expand_aliases(script)
        && (shell_accepts(script, interpreter) == Some(true)
            || interpreter == "bash"
                && sets_extglob(script)
                && !may_undo_extglob(script, filename, shell)
                && crate::shells::shell_parses(options[0], &options[1..], script) == Some(true))
}

/// A text without quotes, backslashes and joined lines, in lower case: bash can read a text twice.
pub fn without_quotes(text: &str) -> String {
    let text = text.replace("\\\n", "").to_lowercase();
    text.replace(['\\', '\'', '"'], "")
}

/// The script with each edit. `None` where the text that an edit replaces is not there.
pub fn with_edits(script: &str, edits: &[&Edit]) -> Option<String> {
    let lines = Lines::of(script);
    let mut places = Vec::new();
    for edit in edits {
        let start = lines.byte_at(edit.at.0, edit.at.1)?;
        script[start..].starts_with(&*edit.replaced).then_some(())?;
        places.push((start, *edit));
    }
    // The last edit of a form follows those inside the form.
    places.sort_by_key(|(start, _)| *start);
    let mut twin = script.to_string();
    for (start, edit) in places.into_iter().rev() {
        twin.replace_range(start..start + edit.replaced.len(), &edit.by);
    }
    Some(twin)
}

/// The columns that the text of an edit takes.
pub fn width(text: &str) -> i64 {
    text.chars().map(|_| 1).sum()
}

/// The start and end column of a range in the twin.
pub fn columns_after_edits(edits: &[&Edit], start: Place, end: Place) -> (i64, i64) {
    let holds = |edit: &&&Edit| {
        edit.carries
            .is_some_and(|from| from <= start && end <= (from.0, from.1 + width(&edit.by) - 1))
    };
    if let Some(index) = edits.iter().position(|edit| holds(&edit)) {
        // The text now stands behind the bracket, and behind what was put there before it.
        let edit = edits[index];
        let before = edits.iter().enumerate().filter(|(other, earlier)| {
            earlier.at.0 == edit.at.0
                && (earlier.at < edit.at || earlier.at == edit.at && *other < index)
        });
        let added: i64 = before
            .map(|(_, earlier)| width(&earlier.by) - width(&earlier.replaced))
            .sum();
        let from = edit.carries.map_or(0, |from| from.1);
        let distance = edit.at.1 + 1 + added - from;
        return (start.1 + distance, end.1 + distance);
    }
    let mut moved = (start.1, end.1);
    for edit in edits {
        let from = (edit.at.0, edit.moves_from);
        let added = width(&edit.by) - width(&edit.replaced);
        if start.0 == from.0 && start >= from {
            moved.0 += added;
        }
        let holds_the_edit = start >= from || edit.closes.is_some_and(|opening| start < opening);
        if end.0 == from.0 && (end > from || end == from && holds_the_edit) {
            moved.1 += added;
        }
    }
    moved
}

/// How much deeper in the tree a range stands in the twin.
pub fn depth_after_edits(edits: &[&Edit], start: Place, end: Place) -> i64 {
    let holds = |edit: &&&Edit| {
        let after = (edit.at.0, edit.moves_from);
        edit.closes
            .is_some_and(|opening| opening <= start && end <= after)
    };
    edits.iter().filter(holds).map(|edit| edit.deeper).sum()
}

/// The word like an operator before the place where the oracle stops, for a script that the port
/// refuses as well, further on. Such a script has no tree. That the port reads the word as a text
/// shows in its findings on the twin: they are the same.
fn word_before_the_stop(script: &str, oracle: &[CommentKey]) -> Option<Spelling> {
    let lines = Lines::of(script);
    let stop = oracle.iter().find(|k| k.code == 1072)?;
    let end = lines.byte_at(stop.line, stop.column)?;
    let line = script[..end].rfind('\n').map_or(0, |at| at + 1);
    // Behind the word stands an operator.
    let is_a_word = |start: &usize| {
        let mut words = script[*start + 1..end].split_ascii_whitespace();
        let (word, next) = (words.next(), words.next());
        script[..*start].ends_with([' ', '\t', '&', '|', '[', '('])
            && word.is_some_and(|word| word.chars().all(char::is_alphabetic))
            && next.is_some_and(|next| next.starts_with(['-', '=', '!', '<', '>', '\\']))
    };
    let mut dashes = script[line..end].rmatch_indices('-');
    let start = dashes.find_map(|(at, _)| Some(line + at).filter(is_a_word))?;
    let column = i64::try_from(script[line..start].chars().count()).ok()? + 1;
    let place = (stop.line, column);
    Some(text_with_a_dash((place, (stop.line, stop.column))))
}

/// [`name_like_a_compound_command`] for a script without a tree. Only upstream says that a `{` for a
/// group lacks a space. Zsh does take it for a group.
fn braces_before_the_stop(
    port: &[CommentKey],
    oracle: &[CommentKey],
    is_zsh: bool,
) -> Vec<Spelling> {
    let is_theirs = |k: &&CommentKey| k.code == 1054 && !port.iter().any(|ours| ours.code == 1054);
    let mut braces = oracle
        .iter()
        .filter(is_theirs)
        .map(|k| (k.line, k.column - 1));
    if is_zsh {
        let group = |(line, column)| Spelling {
            probe: "{: }\n".to_string(),
            edits: vec![Edit::new((line, column + 1), "", " ")],
            advice: &[1054],
            place: ((line, column), (line, column + 1)),
            loses: Vec::new(),
            follow: &[],
        };
        return braces.map(group).collect();
    }
    let word = braces
        .next()
        .map(|start| word_behind("{a}", start, "\"\"", AS_A_GROUP));
    word.into_iter().collect()
}

/// What upstream says about a word with braces that it takes for a group.
pub const AS_A_GROUP: &[i64] = &[1054, 1055, 1056, 1083];

/// The word that starts at `start` with `front` in front of it.
pub fn word_behind(
    probe: &str,
    start: Place,
    front: &'static str,
    advice: &'static [i64],
) -> Spelling {
    Spelling {
        // No shell has this command. Reading it is enough.
        probe: format!("{probe} b\n:\n"),
        edits: vec![Edit::before(start, front)],
        advice,
        place: (start, (i64::MAX, 0)),
        loses: Vec::new(),
        follow: &[3002, 3009],
    }
}

/// The forms in a script that the port reads and upstream does not, each with a spelling that
/// upstream reads as the port reads the form. `None` where the port can't parse the script.
pub fn spellings(script: &str, filename: &str, shell: Option<&str>) -> Option<Vec<Spelling>> {
    let lines = Lines::of(script);
    let parsed = rshellcheck_core::script::parser::parse_script_detailed(&ParseSpec {
        filename: filename.to_string(),
        script: script.to_string(),
        shell_flag_specified: shell.is_some(),
        shell_hint: shell_hint(filename, shell),
        ..ParseSpec::default()
    });
    let (keywords, parsed) = (parsed.keywords, parsed.output);
    let span = |token: &Token| {
        let (start, end) = parsed.positions.get(&token.id())?;
        Some((lines.reported_place(start)?, lines.reported_place(end)?))
    };
    let group_from = |byte: usize| {
        let place = lines.place_at(byte)?;
        let places = parsed.positions.values().filter_map(|(start, end)| {
            Some((lines.reported_place(start)?, lines.reported_place(end)?))
        });
        places.filter(|(start, _)| *start == place).max()
    };
    let is_zsh = port_dialect(script, filename, shell) == Dialect::Zsh;
    let without_a_command = keywords_without_a_command(script, &keywords, is_zsh);
    let mut known = without_a_command;
    let mut found = Vec::new();
    parsed.root?.visit_preorder(&mut |token| {
        found.extend(function_without_braces(&lines, token, &span));
        found.extend(backticks_in_a_regex(&lines, token, &span));
        known.extend(select_loop(&lines, token, &group_from, &span));
        found.extend(coprocess_in_parentheses(token, &span));
        found.extend(test_as_a_command(token, &span));
        found.extend(redirection_in_a_test(&lines, token, &span));
        found.extend(quoted_end_of_a_test(&lines, token, &span));
        found.extend(lone_exclamation_mark(&lines, token, &span));
        found.extend(arithmetic_for_upstream(token, &span));
        found.extend(words_with_a_bracket(&lines, token, &span));
        known.extend(bracket_at_the_end(&lines, token, &span));
        found.extend(words_like_an_operator(&lines, token, &span));
        known.extend(name_like_a_compound_command(token, &span));
        known.extend(option_behind_an_operand(token, &span));
        known.extend(allexport_that_goes_off(&lines, token, &span));
        known.extend(assignment_at_a_redirection(&lines, token, &span));
        known.extend(semicolon_before_a_body(&lines, token, &span));
        if is_zsh {
            known.extend(empty_group(&lines, token, &span));
            known.extend(group_without_spaces(&lines, token, &span));
        }
    });
    known.into_iter().map(Some).chain(found).collect()
}

/// The classes of what else differs between the port on a script and the oracle on its twin. The
/// port must find the same in both, where `in_the_script` gives a finding on the twin its place in
/// the script.
pub fn explain_on_a_twin(
    classes: &[&'static Deviation],
    (script, filename, shell): (&str, &str, Option<&str>),
    twin: &str,
    in_the_script: &dyn Fn(&CommentKey) -> CommentKey,
    port: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let keys = crate::port_keys(twin, filename, shell).ok()?;
    let reported = crate::port_keys(script, filename, shell).ok()?;
    if !keys.iter().map(in_the_script).eq(reported.iter().cloned()) {
        return None;
    }
    // Another class can have taken some of the port's findings out.
    let rest: Vec<_> = keys
        .into_iter()
        .filter(|key| port.contains(&in_the_script(key)))
        .collect();
    if !rest.iter().map(in_the_script).eq(port.iter().cloned()) {
        return None;
    }
    let answer = answer_for_a_twin(twin, filename, shell, runner?)?;
    agree_or_explain(classes, twin, filename, shell, &rest, &answer, runner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::testing::key;
    use crate::deviations::testing::sanctions_with_answers;

    /// A failed run of the oracle on the twin is no answer.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_explains_no_other_spelling() {
        let script = "f() if true; then echo $x; fi\n";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        let twin = "f()  { if true; then echo $x; fi; } ";
        let on_the_twin = crate::port_keys(&format!("{twin}\n"), "-", shell).expect("port");
        let no_body = CommentKey {
            column: 5,
            ..key(1064)
        };
        let oracle = [key(1073), no_body, key(1072)];
        let sanctions = |oracle: &[CommentKey], fails| {
            let answers: [(&str, &[CommentKey], bool); 1] = [(twin, &on_the_twin, fails)];
            let script = (script, "-", shell);
            sanctions_with_answers("probe-spelling", script, &port, oracle, &answers)
        };
        assert_eq!(sanctions(&oracle, false), ["upstream-false-parse-error"]);
        assert_eq!(sanctions(&oracle, true), [""; 0]);
        // SC1064 somewhere else is not about this function.
        let elsewhere = [key(1073), key(1064), key(1072)];
        assert_eq!(sanctions(&elsewhere, false), [""; 0]);
    }

    #[test]
    fn the_twin_spells_each_form_for_upstream() {
        let twin = |script: &str| {
            let found = spellings(script, "-", Some("bash")).expect("parses");
            let edits: Vec<&Edit> = found.iter().flat_map(|s| &s.edits).collect();
            with_edits(script, &edits).expect("a twin")
        };
        for (script, expected) in [
            (
                "f() case a in\n\ta) [ 1 $o 1 ] ;;\nesac >x\n",
                "f()  { case a in\n\ta) command [ 1 $o 1 ] ;;\nesac ; } >x\n",
            ),
            (
                "function f (( a ? a${n}[1] = 2 : ${n}b[ i ] )); f\n",
                "function f  { (( a ? (\"\"a${n}$((1)) = 2 ): ${n}b$(( i )) )); } ; f\n",
            ),
            (
                "f() { [ a = b ]; }; f() (echo); echo $((a ? b : c)) $((1$x))\n",
                "f() { [ a = b ]; }; f() (echo); echo $((a ? b : c)) $((1$x))\n",
            ),
            (
                "[[ -y == ]]x || ! ]a || -n ]]$b || a =~ ]b || -1 == \\]c ]]\n",
                "[[ \"\"-y == \\]]x || ! \\]a || -n \\]]$b || a =~ ]b || -1 == \\]c ]]\n",
            ),
        ] {
            assert_eq!(twin(script), expected);
        }
        assert!(spellings("if\n", "-", Some("bash")).is_none());
    }

    /// A shell that runs none of the forms gives no evidence.
    #[test]
    fn each_probe_ends_with_0_in_the_shells_that_have_its_form() {
        for (shell, script) in [
            (
                "bash",
                "function f if a; then b; fi; f() while a; do b; done; f() until a; do b; done",
            ),
            (
                "bash",
                "f() for a in b; do c; done; f() case a in b) ;; esac; f() [[ a ]]; f() ((a))",
            ),
            (
                "bash",
                "f() for ((;;)); do a; done; f() select a in b; do c; done; [ $a $b ]",
            ),
            ("bash", "((a?b=1:2, a?b=1,c:2, ${n}a[1], a${n}))"),
            ("bash", "[[ -y == ]]x ]]"),
            ("dash", "[ $a = ] ]"),
            (
                "dash",
                "f() if a; then b; fi; f() while a; do b; done; f() until a; do b; done",
            ),
            (
                "dash",
                "f() for a in b; do c; done; f() case a in b) ;; esac; [ $a $b ]",
            ),
            ("dash", "echo $((a?b=1:2))"),
        ] {
            for spelling in spellings(script, "-", Some(shell)).expect("parses") {
                assert_eq!(
                    crate::shells::shell_parses(shell, &[], &spelling.probe),
                    Some(true),
                    "{shell}: {}",
                    spelling.probe
                );
            }
        }
        // dash finds no command `f`, and ends with 127 as for a command that it can't find.
        assert_ne!(
            crate::shells::shell_parses("dash", &[], "function f [[ a ]]\nf\n"),
            Some(true)
        );
    }
}
