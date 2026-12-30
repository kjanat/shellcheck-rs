//! `# shellcheck` directives with no command behind them, where the oracle stops and the shell reads
//! a comment.

use std::ops::Range;

use rshellcheck_core::Dialect;
use rshellcheck_core::Shell;
use rshellcheck_core::script::parser::ParseSpec;
use rshellcheck_core::script::parser::parse_script_ignoring_disables;
use rshellcheck_core::script::tree::InnerToken;

use super::CARRIAGE_RETURN;
use super::agree_or_explain;
use super::answer_for_a_twin;
use super::answer_in_the_dialect;
use super::carriage_returns::blanks_for;
use super::carriage_returns::carriage_return_at;
use super::carriage_returns::carriage_returns_behind_backslashes;
use super::carriage_returns::carriage_returns_in_directives;
use super::carriage_returns::directive_in;
use super::carriage_returns::with_blanks_from;
use super::carriage_returns::with_text_at;
use super::classes::Deviation;
use super::dialects::is_disabled;
use super::dialects::parsed_root;
use super::dialects::port_dialect;
use super::dialects::shell_accepts;
use super::dialects::shell_hint;
use super::lines::Lines;
use super::oracle_on_a_twin;
use crate::CommentKey;
use crate::oracle::Oracle;

const BEFORE_HALF_A_COMMAND: i64 = 1123;
const BEFORE_A_CASE_BRANCH: i64 = 1124;
const BEHIND_THE_COMMANDS: i64 = 1126;
/// What both tools say of a directive in the wrong place.
const WRONG_PLACE: [(i64, &str); 3] = [
    (
        BEFORE_HALF_A_COMMAND,
        "ShellCheck directives are only valid in front of complete compound commands, like 'if', not e.g. individual 'elif' branches.",
    ),
    (
        BEFORE_A_CASE_BRANCH,
        "ShellCheck directives are only valid in front of complete commands like 'case' statements, not individual case branches.",
    ),
    (
        BEHIND_THE_COMMANDS,
        "Place shellcheck directives before commands, not after.",
    ),
];

/// The codes that end each parse that stops.
const STOPPED_PARSE: [i64; 4] = [1070, 1072, 1088, 1089];

/// A directive in each kind of place where the oracle stops. Both shells must accept this.
const EACH_PLACE: &str = "\
f() # shellcheck disable=2086
{ echo a
# shellcheck disable=2086
}
for x in a # shellcheck disable=2086
# shellcheck disable=2086
do echo $x # shellcheck disable=2086
done # shellcheck disable=2086
case x
# shellcheck disable=2086
in
# shellcheck disable=2086
x) echo a ;; # shellcheck disable=2086
esac
echo a >&2 && # shellcheck disable=2086
echo a |
# shellcheck disable=2086
cat
echo `ls # shellcheck disable=2086`
# shellcheck disable=2086
";

/// A directive that stands where no command can follow it.
struct Misplaced {
    line: i64,
    /// The columns of its text. The line feed or the backtick that ends it is not in there.
    columns: Range<i64>,
    bytes: Range<usize>,
}

impl Misplaced {
    fn holds(&self, k: &CommentKey) -> bool {
        k.line == self.line && self.columns.contains(&k.column)
    }
}

/// The bytes between the backticks or the quotes of each text in them. A comment ends there.
fn quoted_texts(script: &str, filename: &str, shell: Option<&str>) -> Vec<Range<usize>> {
    let lines = Lines::of(script);
    let hint = shell_hint(filename, shell);
    let parsed = rshellcheck_core::script::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        hint,
    );
    let mut found = Vec::new();
    let Some(root) = &parsed.root else {
        return found;
    };
    root.visit_preorder(&mut |token| {
        let is_quoted = matches!(
            &*token.inner,
            InnerToken::T_Backticked(_)
                | InnerToken::T_SingleQuoted(_)
                | InnerToken::T_DoubleQuoted(_)
        );
        if is_quoted
            && let Some((start, end)) = parsed.positions.get(&token.id())
            && let Some((first, from)) = lines.reported_place(start)
            && let Some((last, to)) = lines.reported_place(end)
            && let Some(start) = lines.byte_at(first, from + 1)
            && let Some(end) = lines.byte_at(last, to - 1)
        {
            found.push(start..end);
        }
    });
    found
}

/// Where the directive starts that both tools report at that byte. They give a place too far to the left
/// in backticks, where they do not count line continuations and the backslashes of nested ones, and
/// in the argument of `trap`.
fn directive_from(script: &str, reported: usize) -> Option<usize> {
    if script[reported..].starts_with('#') {
        return Some(reported);
    }
    let mut at = reported;
    for line in script[reported..].split_inclusive('\n') {
        if let Some(hash) = directive_in(line) {
            return Some(at + hash);
        }
        if !line.ends_with("\\\n") {
            return None;
        }
        at += line.len();
    }
    None
}

/// The directives that the port reads as comments. It says so of each, also where a `disable=`
/// hides that.
fn misplaced(script: &str, filename: &str, shell: Option<&str>) -> Option<Vec<Misplaced>> {
    let lines = Lines::of(script);
    let spec = ParseSpec {
        filename: filename.to_string(),
        script: script.to_string(),
        shell_flag_specified: shell.is_some(),
        shell_hint: shell_hint(filename, shell),
        ..ParseSpec::default()
    };
    let dialect = shell.and_then(rshellcheck_core::Dialect::from_name);
    let notes = parse_script_ignoring_disables(&spec, dialect).output.notes;
    let says_so = |code: i64| WRONG_PLACE.iter().any(|(wrong, _)| *wrong == code);
    let mut places: Vec<_> = notes
        .iter()
        .filter(|note| says_so(note.code))
        .map(|note| lines.reported_place(&note.start))
        .collect::<Option<_>>()?;
    places.sort_unstable();
    places.dedup();
    if places.is_empty() {
        return Some(Vec::new());
    }
    let quoted = quoted_texts(script, filename, shell);
    let directive = |(line, column): (i64, i64)| {
        let reported = lines.byte_at(line, column)?;
        let start = directive_from(script, reported)?;
        let line_end = script[start..].find('\n').map(|at| start + at);
        let end_of_line = line_end.unwrap_or(script.len());
        let around = quoted.iter().filter(|range| range.contains(&start));
        let end = around.map(|range| range.end).chain([end_of_line]).min()?;
        // The backtick that closes a nested command has a backslash.
        let end = if script[start..end].ends_with('\\') && script[end..].starts_with('`') {
            end - 1
        } else {
            end
        };
        // A carriage return at the end of the line belongs to the line feed. Behind another one it
        // belongs to the comment.
        let first = script[start..end].find('\r').map(|at| start + at);
        let is_at_the_line_feed = first == Some(end - 1) && script[end..].starts_with('\n');
        let end = if is_at_the_line_feed { end - 1 } else { end };
        let text = &script[start..end];
        let length = i64::try_from(text.chars().count()).ok()?;
        Some(Misplaced {
            line,
            columns: column..column + length,
            bytes: start..end,
        })
    };
    let found: Vec<_> = places.into_iter().map(directive).collect::<Option<_>>()?;
    let are_apart = found
        .windows(2)
        .all(|pair| pair[0].bytes.end <= pair[1].bytes.start);
    are_apart.then_some(found)
}

/// The script with a plain comment in place of each of those directives, with the same length. A
/// carriage return in it would end the parse in both tools.
fn with_comments<'a>(
    script: &str,
    directives: impl DoubleEndedIterator<Item = &'a Misplaced>,
) -> String {
    let mut twin = script.to_string();
    for directive in directives.rev() {
        let comment = script[directive.bytes.clone()].replacen("shellcheck", "shellchec_", 1);
        twin.replace_range(directive.bytes.clone(), &comment.replace('\r', "_"));
    }
    twin
}

/// Whether the shell takes each of those directives for a comment, as far as `-n` tells: it refuses
/// some scripts with all of them. Operators right behind the `#` then
/// change nothing, and neither does a line feed in front of it. In a word, these operators are a
/// syntax error. Behind a `}` and a line continuation, the `#` is one. bash counts the parentheses in
/// `((` before it reads comments, so the operators have none. For a `#` in an expression, see
/// [`are_between_commands`].
fn are_comments_for(shell: &str, script: &str, directives: &[&Misplaced]) -> bool {
    let mut with_operators = script.to_string();
    let mut with_line_feeds = script.to_string();
    for directive in directives.iter().rev() {
        let behind_the_hash = directive.bytes.start + 1;
        let Some(first) = script[behind_the_hash..].chars().next() else {
            return false;
        };
        with_operators.replace_range(behind_the_hash..behind_the_hash + first.len_utf8(), "&&&");
        with_line_feeds.insert(directive.bytes.start, '\n');
    }
    let verdict = shell_accepts(script, shell);
    verdict.is_some()
        && [with_operators, with_line_feeds]
            .iter()
            .all(|probe| shell_accepts(probe, shell) == verdict)
}

/// Whether a `((` or `$((` comes before that place, and its `))` does not. This knows no quotes and no
/// comments, so it can take a place behind the arithmetic for one in it. `<((` starts a process
/// substitution.
fn can_be_in_arithmetic(before: &str) -> bool {
    let text = before.replace("\\\n", "");
    let mut opens = text.bytes().enumerate().filter(|(at, byte)| {
        *byte == b'(' && text[at + 1..].starts_with('(') && !text[..*at].ends_with(['<', '>'])
    });
    opens.any(|(start, _)| {
        let mut depth = 2;
        let mut rest = text[start + 2..].bytes().zip(text[start + 1..].bytes());
        !rest.any(|(byte, last)| {
            match byte {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            depth <= 0 && (byte, last) == (b')', b')')
        })
    })
}

/// The bytes of the innermost `$(..)` around that place, as the port reads the script.
fn substitution_around(
    at: usize,
    (script, filename, shell): (&str, &str, Option<&str>),
) -> Option<Range<usize>> {
    let lines = Lines::of(script);
    let hint = shell_hint(filename, shell);
    let parsed = rshellcheck_core::script::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        hint,
    );
    let mut found: Option<Range<usize>> = None;
    parsed.root.as_ref()?.visit_preorder(&mut |token| {
        if matches!(&*token.inner, InnerToken::T_DollarExpansion(_))
            && let Some((start, end)) = parsed.positions.get(&token.id())
            && let Some((first, from)) = lines.reported_place(start)
            && let Some((last, to)) = lines.reported_place(end)
            && let Some(start) = lines.byte_at(first, from)
            && let Some(end) = lines.byte_at(last, to)
            && (start..end).contains(&at)
            && script[start..end].starts_with("$(")
            && found.as_ref().is_none_or(|around| around.start < start)
        {
            found = Some(start..end);
        }
    });
    found
}

/// Whether the shell reads commands around each directive that can be in arithmetic. `-n` accepts any
/// text in an expression, so [`are_comments_for`] says nothing there. With `&&&` before the directive,
/// commands are a syntax error, and an expression is not. The shell must accept the text without
/// it: where it refuses both, this proves nothing.
///
/// bash looks into `$((..) )` only when it runs, so the text of a `$(..)` counts as a command of its
/// own. There bash tells `((` from two subshells in the same way. dash has only the expression in
/// `$((`, and only the subshells in `((`.
fn are_between_commands(
    shell: &str,
    of: (&str, &str, Option<&str>),
    directives: &[&Misplaced],
) -> bool {
    directives.iter().all(|directive| {
        let at = directive.bytes.start;
        if !can_be_in_arithmetic(&of.0[..at]) {
            return true;
        }
        let around = substitution_around(at, of);
        let start = around.as_ref().map_or(0, |range| range.start + 1);
        let text = &of.0[start..around.as_ref().map_or(of.0.len(), |range| range.end)];
        let is_expression = around.is_some() && text.replace("\\\n", "").starts_with("((");
        let mut with_an_operator = text.to_string();
        with_an_operator.insert_str(at - start, "&&& ");
        !(is_expression && shell == "dash")
            && shell_accepts(text, shell) == Some(true)
            && shell_accepts(&with_an_operator, shell) == Some(false)
    })
}

/// What a tool says of a directive.
#[derive(Default)]
struct Findings {
    /// That it is in the wrong place.
    place: Vec<CommentKey>,
    /// That it has a carriage return in it.
    carriage_return: Vec<CommentKey>,
    /// The rest, such as SC1107 for an unknown key.
    keys: Vec<CommentKey>,
}

impl Findings {
    pub fn of(directive: &Misplaced, keys: &[CommentKey]) -> Self {
        let mut found = Self::default();
        for k in keys.iter().filter(|k| directive.holds(k)) {
            let list = match k.code {
                code if WRONG_PLACE.iter().any(|(wrong, _)| *wrong == code) => &mut found.place,
                CARRIAGE_RETURN => &mut found.carriage_return,
                _ => &mut found.keys,
            };
            list.push(k.clone());
        }
        found
    }
}

/// The oracle's findings on a directive in front of a command. It forgets most of them when it
/// refuses a script. The directive stands on the second line here, in its own column.
fn oracle_on_the_keys(
    script: &str,
    directive: &Misplaced,
    shell: Option<&str>,
    runner: &Oracle,
) -> Option<Vec<CommentKey>> {
    let line_start = script[..directive.bytes.start].rfind('\n');
    let before = &script[line_start.map_or(0, |at| at + 1)..directive.bytes.start];
    let blanks = blanks_for(before);
    let text = &script[directive.bytes.clone()];
    let text = &text[..text.find('\r').unwrap_or(text.len())];
    let floor = shell
        .and_then(rshellcheck_core::Dialect::from_name)
        .map(|d| Dialect::from(d.floor()).name());
    let probe = format!(":\n{blanks}{text}\n:\n");
    let mut answer = oracle_on_a_twin(runner, &probe, "-", floor.or(Some("bash")))?;
    answer.retain(|k| k.line == 2);
    for k in &mut answer {
        (k.line, k.end_line) = (directive.line, directive.line);
    }
    Some(answer)
}

/// Whether the port says the right thing of that directive. `answer` is the oracle's where no other
/// directive stops it.
fn is_right_about(
    directive: &Misplaced,
    port: &Findings,
    answer: &[CommentKey],
    (script, shell): (&str, Option<&str>),
    runner: &Oracle,
) -> Option<bool> {
    let is_well_formed = |k: &CommentKey| {
        WRONG_PLACE.iter().any(|(code, message)| {
            *k == CommentKey {
                line: directive.line,
                column: directive.columns.start,
                end_line: directive.line,
                end_column: directive.columns.start,
                level: "error".to_string(),
                code: *code,
                message: (*message).to_string(),
                fix: None,
            }
        })
    };
    // The oracle has no code for each such place. A `disable=` can hide the port's.
    let expected = Findings::of(directive, answer).place;
    let is_in_the_wrong_place = match (port.place.as_slice(), expected.as_slice()) {
        ([], []) => true,
        ([one], []) => is_well_formed(one) && one.code != BEFORE_A_CASE_BRANCH,
        (found, expected) => found == expected,
    };
    // SC1125 covers the rest of the line.
    let text = &script[directive.bytes.clone()];
    let covers_the_rest = port.keys.iter().any(|k| k.code == 1125);
    let columns = directive.columns.clone().zip(text.chars());
    let carriage_returns: Vec<_> = columns
        .filter(|(_, character)| *character == '\r' && !covers_the_rest)
        .map(|(column, _)| carriage_return_at((directive.line, column)))
        .collect();
    let is_carriage_return_right = port.carriage_return == carriage_returns
        || port.carriage_return.is_empty()
            && is_disabled(CARRIAGE_RETURN, &parsed_root(script, "-")?);
    // Neither tool reads the keys behind or inside a command.
    let are_keys_right = port.keys.is_empty()
        || port.keys
            == Findings::of(
                directive,
                &oracle_on_the_keys(script, directive, shell, runner)?,
            )
            .keys;
    Some(is_in_the_wrong_place && is_carriage_return_right && are_keys_right)
}

/// The classes of what else differs, where the oracle refuses a script for a directive with no
/// command behind it. The shell reads it as a comment. The evidence is the oracle's own answer on
/// the twin of the script, which has a plain comment for each such directive, and its answer on the
/// script with one of them at a time.
pub(super) fn without_a_command(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    // Most scripts have no directive.
    if !script.contains("shellcheck") {
        return None;
    }
    let misplaced = misplaced(script, filename, shell)?;
    if misplaced.is_empty() {
        return None;
    }
    let runner = runner?;
    if answer_in_the_dialect(classes, script, filename, shell, runner)? != oracle {
        return None;
    }
    // The oracle stops at a carriage return too.
    let text = with_text_at(script, &carriage_returns_behind_backslashes(script))?;
    let carriage_returns = carriage_returns_in_directives(script);
    let mut directives = Vec::new();
    let mut answers = Vec::new();
    for directive in &misplaced {
        let others = misplaced.iter().filter(|d| d.bytes != directive.bytes);
        let alone = with_comments(&text, others);
        let mut elsewhere = carriage_returns.clone();
        elsewhere.retain(|(line, _)| *line != directive.line);
        let alone = with_blanks_from(&alone, &elsewhere)?;
        let answer = answer_for_a_twin(&alone, filename, shell, runner)?;
        // The oracle reads on behind some of them, such as the one in `x=1 # shellcheck disable=2`.
        let reads_on = !answer.iter().any(|k| STOPPED_PARSE.contains(&k.code));
        if !reads_on || answer != crate::port_keys(&alone, filename, shell).ok()? {
            directives.push(directive);
            answers.push(answer);
        }
    }
    if directives.is_empty() {
        return None;
    }
    let twin = with_comments(script, directives.iter().copied());
    let split = |keys: &[CommentKey]| -> (Vec<CommentKey>, Vec<CommentKey>) {
        let is_in_one = |k: &CommentKey| directives.iter().any(|directive| directive.holds(k));
        keys.iter().cloned().partition(is_in_one)
    };
    let (in_directives, rest) = split(port);
    // Another class can have taken some of the other findings out of `port`.
    let (reported, elsewhere) = split(&crate::port_keys(script, filename, shell).ok()?);
    if in_directives != reported || elsewhere != crate::port_keys(&twin, filename, shell).ok()? {
        return None;
    }
    for (directive, answer) in directives.iter().zip(&answers) {
        let found = Findings::of(directive, &in_directives);
        if !is_right_about(directive, &found, answer, (script, shell), runner)? {
            return None;
        }
    }
    let reads_on = |shell| {
        shell_accepts(EACH_PLACE, shell) == Some(true)
            && are_comments_for(shell, script, &directives)
    };
    // Only bash has arithmetic in `((..))`, so there the shell of the script decides.
    let shell_of_the_script = match port_dialect(script, filename, shell).floor() {
        Shell::Bash | Shell::Ksh => "bash",
        Shell::Sh | Shell::Dash | Shell::BusyboxSh => "dash",
    };
    if !["bash", "dash"].into_iter().all(reads_on)
        || !are_between_commands(shell_of_the_script, (script, filename, shell), &directives)
    {
        return None;
    }
    let answer = answer_in_the_dialect(classes, &twin, filename, shell, runner)?;
    agree_or_explain(
        classes,
        &twin,
        filename,
        shell,
        &rest,
        &answer,
        Some(runner),
    )
}

#[cfg(test)]
mod tests {
    use super::super::sanctioned;
    use super::super::testing::assert_a_false_parse_error;
    use super::super::testing::ids;
    use super::*;

    #[test]
    fn both_shells_read_a_comment_in_each_place() {
        for shell in ["bash", "dash"] {
            assert_ne!(shell_accepts(EACH_PLACE, shell), Some(false), "{shell}");
        }
    }

    /// The port reads each directive there as a comment, and finds the same as in the twin.
    #[test]
    fn a_directive_without_a_command_is_a_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "if a; then b\n# shellcheck disable=2086\nfi\necho $z\n",
            "f() {\n\techo a\n\t# shellcheck disable=2\n}\necho $y\n",
            "x=$(ls\n# shellcheck disable=2086\n)\necho $y\n",
            "x=$(# shellcheck disable=2086\n)\necho $y\n",
            "x=`ls\n# shellcheck disable=2086\n`\necho $y\n",
            "x=\"`ls # shellcheck disable=2086`\"; y=`ls # shellcheck disable=2086`\necho $y\n",
            "while a\n# shellcheck disable=2\ndo b\n# shellcheck disable=2\ndone\necho $y\n",
            "echo $y\n# shellcheck disable=2086",
            "echo $y; # shellcheck disable=2086\n",
            "case x\n# shellcheck disable=2\nin\n# shellcheck disable=2\na) b\n# shellcheck disable=2\n;;\n\
             # shellcheck disable=2\nc) # shellcheck disable=2\n;; # shellcheck disable=2\nesac\necho $y\n",
            "for x in $y # shellcheck disable=2\n# shellcheck disable=2\ndo echo $x; done\n",
            "for x\n# shellcheck disable=2\nin a b; # shellcheck disable=2\ndo echo $x; done\n",
            "#!/bin/bash\nselect x in a\n# shellcheck disable=2\ndo echo $x; done\n",
            "#!/bin/bash\nfor ((;;)) # shellcheck disable=2\ndo a; done\n",
            "f() # shellcheck disable=2\n\n# shellcheck disable=2\n{ echo $y; }\nf\n",
            "#!/bin/bash\nfunction f\n# shellcheck disable=2\n{ echo $y; }\n",
            // Below or beside a command.
            "echo $y # shellcheck disable=2086\necho $y\n",
            "echo $y >$z # shellcheck disable=2086\nexport x=$y # shellcheck disable=2086\n",
            "a $y && # shellcheck disable=2086\nb $y |\n# shellcheck disable=2086\nc\n",
            "#!/bin/bash\ntime # shellcheck disable=2086\necho $y\n",
            "#!/bin/bash\nlet x=1 # shellcheck disable=2086\n",
            "#!/bin/bash\n((a # shellcheck disable=2\nb # shellcheck disable=2\n) )\necho $y\n",
            "#!/bin/bash\nx=$((a # shellcheck disable=2\n) )\necho $y\n",
            "x=`a \\\n# shellcheck foo=bar\n\n`\nb \n",
            "trap 'a[$(b # shellcheck disable=2\n)]=2' EXIT\necho $y\n",
            "trap 'a # shellcheck disable=2' EXIT; trap 'b # shellcheck disable=2' INT; cd x\n",
            "trap 'a\n# shellcheck foo=bar' EXIT\n",
            "((echo a # shellcheck disable=2 :)\n))\necho $y\n",
            "x=1 # shellcheck disable=2\rb\nfor x in # shellcheck disable=2\rb\ndo echo $x; done\n",
            "{ a\n# shellcheck disable=2\rb\rc\n}\necho $y # shellcheck disable=2\r\rb\r\n",
            "# shellcheck disable=2086\rb\rc\necho $y\n# shellcheck disable=2 # d\r\r\necho $z\n",
            // No expression, for all that it starts with two parentheses.
            "((a # shellcheck disable=2\n) )\necho $y # shellcheck disable=2\n",
            "#!/bin/bash\nx=\"$(\\\n(echo a # shellcheck disable=2\n) )\"\necho $y\n",
            "(\\\n(echo a # shellcheck disable=2\n) )\necho $y\n",
            "#!/bin/bash\ncat <(\\\n(echo a # shellcheck disable=2\n))\necho $y\n",
            "#!/bin/bash\n((x = (1) + 2))\ntrap 'a # shellcheck disable=2' EXIT\n",
            "#!/bin/dash\n((echo a # shellcheck disable=2\n))\necho $y\n",
            "#!/bin/sh\n(\\\n(echo a # shellcheck disable=2\n)\\\n)\necho $y\n",
            "if [ -n \"$z\" # shellcheck disable=2\n]; then b; fi\n",
            "f() { b; } # shellcheck disable=2\nexit 0\n",
            "#!/bin/bash\ncoproc N ( a ) # shellcheck disable=2\necho $y\n",
            "#!/bin/bash\nselect x # shellcheck disable=2\ndo echo $x; done\n",
            "x= # shellcheck disable=2\necho $x # shellcheck disable=2\n",
            "if a\n# shellcheck disable=2\nthen # shellcheck disable=2\nb $y\nfi # shellcheck disable=2\n",
            "echo `a \\`b # shellcheck disable=2\\` c`\necho `a \\`b\\` # shellcheck disable=2`\n",
            "trap 'a # shellcheck disable=2' EXIT\n",
            "x=`a\n# shellcheck foo=bar\n`\n",
            "a #shellcheck disable=2\na #\u{a0}shellcheck disable=2\na # shellcheck\n",
            "a # shellcheckx disable=2\n",
            "if a; then b; fi # shellcheck disable=2\n{ a; } >$y # shellcheck disable=2\n",
            "#!/bin/bash\n[[ a ]] # shellcheck disable=2\n[[ $y &&\n# shellcheck disable=2\n$z ]]\n",
            // The oracle reads on here, and the port with it.
            "x=$y # shellcheck disable=2034\necho $z # shellcheck disable=2086\n",
            // No warning about the place, and others about what is in the directive.
            "# shellcheck disable=1123,1126\n{ a\n# shellcheck foo=bar\n}\necho $y # shellcheck x\n",
            "#!/bin/sh\n# shellcheck disable=1126\n{ echo $y # shellcheck x\n}\n{ a\n# shellcheck x=y\n}\n",
            "{ a\n# shellcheck foo=bar # shellcheck x\n# é\n\t# shellcheck disable=2 enable=\n}\n",
            "a\n# shellcheck external-sources=true ?",
            // Beside other places where the oracle stops.
            "#!/bin/bash\n!\necho $y # shellcheck disable=2086\n! # shellcheck disable=2086\n",
            "echo ${x#\\\r} # shellcheck disable=2\n# shellcheck disable=2086\rz\necho $y\n",
            "{ a; # shellcheck disable=2\rz\n}\n# shellcheck disable=2\ry\necho $y # shellcheck x\r\n",
            "cat <<E; # shellcheck disable=2086\nhi (ok)\nE\n",
            "cat <<E # shellcheck disable=2086\n$y\nE\necho $y\n",
        ] {
            assert_a_false_parse_error(&runner, script, "");
        }
        // The text of a here document stands where only the shell looks for it.
        for script in [
            "cat <<E $((1+\n1))\nhi\nE\n{ a\n# shellcheck disable=2\rx\n# shellcheck disable=2\ry\n}\n",
            "{ a\n# shellcheck disable=2\rx\n# shellcheck disable=2\ry\n}\ncat <<E $((1+\n1))\nhi\nE\n",
        ] {
            assert_a_false_parse_error(&runner, script, "here-document-text");
        }
        let zsh = "#!/bin/zsh\necho $y # shellcheck disable=2086\n";
        assert_a_false_parse_error(&runner, zsh, "added-dialect");
    }

    /// Where the shell refuses the script, or takes the `#` for a part of a word, nothing is false.
    #[test]
    fn a_hash_that_starts_no_comment_is_no_directive() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "{ a; }\\\n# shellcheck disable=2086\necho $y\n",
            // The shell reads an expression.
            "(( i += 1 # shellcheck disable=2\n))\n",
            "echo $(( 1 + x # shellcheck disable=2\n))\n",
            "((echo a # shellcheck disable=2 ))\n) )\necho $y\n",
            "x=$((1 + 2 # shellcheck disable=2\n)\\\n)\necho $y\n",
            "((1 + 2\n# shellcheck disable=2\rx\n))\necho $y\n",
        ] {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            let (comments, _) = runner.check_one(script, Some("bash")).expect("oracle runs");
            assert_eq!(port, crate::oracle_keys(&comments), "{script:?}");
        }
        // The oracle finds the same as the port here, once the directive is a plain comment.
        for script in [
            "cat <<E; # shellcheck disable=2\n$y\nE\n)\n",
            "if a\n# shellcheck disable=2\nthen # shellcheck disable=2\nb $y\nfi\n)\n",
            "x=`a\n# shellcheck foo=bar\n`\n)\n",
            "# shellcheck disable=1089\n\necho $y # shellcheck disable=2\n)\n",
        ] {
            assert_a_false_parse_error(&runner, script, "");
        }
        assert_a_false_parse_error(&runner, "[a =b\n#shellcheck", "read-on-after-a-test");
        // The two refuse these with other words, and that counts as a difference.
        for script in [
            "(\\\n(1 + 2 # shellcheck disable=2\n))\necho $y\n",
            "f() ((1 + 2 # shellcheck disable=2\n))\necho $y\n",
        ] {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            let (comments, _) = runner.check_one(script, Some("bash")).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let found = sanctioned(script, "-", Some("bash"), &port, &oracle, Some(&runner));
            assert_eq!(ids(&found), [""; 0], "{script:?}");
        }
        for (script, is_a_comment) in [
            ("a # shellcheck disable=2\n", true),
            ("{ a; } \\\n# shellcheck disable=2\n", true),
            ("{ a; }\\\n# shellcheck disable=2\n", false),
            ("echo a\\\n# shellcheck disable=2\n", false),
        ] {
            let start = script.find('#').expect("a directive");
            let directive = Misplaced {
                line: 1,
                columns: 1..2,
                bytes: start..script.len() - 1,
            };
            for shell in ["bash", "dash"] {
                if shell_accepts(":", shell).is_some() {
                    let found = are_comments_for(shell, script, &[&directive]);
                    assert_eq!(found, is_a_comment, "{shell}: {script:?}");
                }
            }
        }
    }

    /// `-n` accepts any text in an expression, so it can't tell a comment there. The `#` is an error
    /// when the script runs.
    #[test]
    fn a_hash_in_an_expression_has_no_proof() {
        let is_proven = |shell: &str, script: &str| {
            let start = script.find('#').expect("a directive");
            let directive = Misplaced {
                line: 1,
                columns: 1..2,
                bytes: start..start + script[start..].find('\n').expect("a line feed"),
            };
            are_comments_for(shell, script, &[&directive])
                && are_between_commands(shell, (script, "-", Some("bash")), &[&directive])
        };
        let only_in_bash = [
            "((1 + 2 # shellcheck disable=2\n))\n",
            "(\\\n(1 + 2 # shellcheck disable=2\n))\n",
            "f() ((1 + 2 # shellcheck disable=2\n))\n",
            "(( a[\")\"] + b[\")\"] # shellcheck disable=2\n))\n",
        ];
        // bash 5.3 runs these as a subshell in a subshell, where the `#` starts a comment. Older
        // versions refuse them, with and without a directive.
        for script in [
            "((1 + 2 # shellcheck disable=2\n)\\\n)\n",
            "((echo a # shellcheck disable=2\n)\\\n)\n",
        ] {
            let accepted = shell_accepts(script, "bash");
            if accepted.is_some() {
                assert_eq!(
                    is_proven("bash", script),
                    accepted == Some(true),
                    "{script:?}"
                );
            }
        }
        let in_both = [
            "echo $((1 + 2 # shellcheck disable=2\n))\n",
            "echo $(\\\n(1 + 2 # shellcheck disable=2\n))\n",
            "echo $((1 + 2 # shellcheck disable=2\n)\\\n)\n",
            "echo \"$((1 + (2) # shellcheck disable=2\n)\\\n)\"\n",
            "cat <<E\n$((1 + 2 # shellcheck disable=2\n))\nE\n",
            // This looks at no quotes, and `-n` does not at the text in them.
            "echo '(('; trap 'a # shellcheck disable=2\n' EXIT\n",
        ];
        // dash refuses this one.
        let refused_by_dash = ["x=$((echo a # shellcheck disable=2\n) )\n"];
        let in_none = [
            "( (echo a # shellcheck disable=2\n))\n",
            "((echo a # shellcheck disable=2\n) )\n",
            "echo $((1 + $(echo 2 # shellcheck disable=2\n)))\n",
            "echo $((1 + (2)))\n{ a\n# shellcheck disable=2\n}\n",
            "echo '(('; { a\n# shellcheck disable=2\n}\n",
            "cat <<E\n$((1 + $(echo 2 # shellcheck disable=2\n)))\nE\n",
        ];
        for (scripts, shells) in [
            (only_in_bash.as_slice(), ["bash"].as_slice()),
            (&refused_by_dash, &["dash"]),
            (&in_both, &["bash", "dash"]),
            (&in_none, &[]),
        ] {
            for script in scripts {
                for shell in ["bash", "dash"] {
                    if shell_accepts(":", shell).is_some() {
                        let expected = !shells.contains(&shell);
                        assert_eq!(is_proven(shell, script), expected, "{shell}: {script:?}");
                    }
                }
            }
        }
    }

    /// The twin has a comment for these directives, so it says nothing of what is wrong in them.
    #[test]
    fn a_wrong_finding_in_a_directive_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, places) in [
            ("a\n# shellcheck disable=2\n#\n# shellcheck disable=2\n", 2),
            ("{ a\n# shellcheck foo=bar\n# shellcheck foo=bar\rz\n}\n", 5),
            ("{ a\n# shellcheck disable=2\rx\r\ry\n}\n", 4),
            (
                "a # shellcheck disable=2\nif a; then b\n# shellcheck foo=bar\nfi\n",
                3,
            ),
        ] {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            let (comments, _) = runner.check_one(script, Some("bash")).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let classes = |port: &[CommentKey]| {
                let runner = Some(&runner);
                ids(&sanctioned(
                    script,
                    "-",
                    Some("bash"),
                    port,
                    &oracle,
                    runner,
                ))
            };
            assert_eq!(classes(&port), ["upstream-false-parse-error"], "{script:?}");
            assert_eq!(port.len(), places, "{script:?}");
            for finding in 0..port.len() {
                let mut lost = port.clone();
                lost.remove(finding);
                let mut doubled = port.clone();
                doubled.insert(finding, port[finding].clone());
                let changed = |change: fn(&mut CommentKey)| {
                    let mut changed = port.clone();
                    change(&mut changed[finding]);
                    changed
                };
                for wrong in [
                    lost,
                    doubled,
                    changed(|k| k.column += 1),
                    changed(|k| k.end_column += 1),
                    changed(|k| k.code = 1124),
                    changed(|k| k.message.push('.')),
                    changed(|k| k.level = "info".to_string()),
                ] {
                    assert_eq!(classes(&wrong), [""; 0], "{script:?}: {wrong:?}");
                }
            }
        }
    }
}
