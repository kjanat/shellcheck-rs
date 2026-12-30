//! Expansions and arithmetic that the shell reads and then refuses when the command runs, as in
//! `${a;b}` and `$((2 = a))`. Upstream has no code for them. The port has SC9004, SC9005 and SC9006.

use rshellcheck_core::facts::expansions::after_an_index;
use rshellcheck_core::facts::expansions::get_braced_modifier;
use rshellcheck_core::facts::expansions::get_braced_reference;
use rshellcheck_core::script::keywords::ARITHMETIC_BINARY_TEST_OPS;
use rshellcheck_core::script::tree::ConditionType;
use rshellcheck_core::script::tree::InnerToken;
use rshellcheck_core::script::tree::Token;
use rshellcheck_core::shells::dialect::Dialect;

use super::dialects::interpreter;
use super::dialects::port_parameters;
use super::dialects::runs_in;
use super::lines::Lines;
use super::spellings::Span;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;

const CODES: [i64; 3] = [9004, 9005, 9006];

/// The port's findings without those of [`CODES`] that the shell confirms: it runs a small script
/// without the text that the finding is about, and stops at the same one with it. That script holds
/// nothing of the script but names, numbers and operators, so it runs none of its commands. `None`
/// where none qualifies.
pub(super) fn without_errors(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    _runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_added = |k: &CommentKey| CODES.contains(&k.code) && !oracle.contains(k);
    if !port.iter().any(is_added) {
        return None;
    }
    let interpreter = interpreter(script, filename, shell)?;
    let refusals = refusals(script, filename, shell)?;
    let indices = indices_in_an_index(script, filename, shell)?;
    let stops_at = |fine: &str, wrong: &str| {
        runs_in(interpreter, fine) == Some(true) && runs_in(interpreter, wrong) == Some(false)
    };
    let is_confirmed = |key: &CommentKey| {
        match key.code {
            9004 | 9005 => refusals.iter().any(|refusal| {
                let [fine, wrong] = &refusal.commands;
                refusal.code == key.code
                    && is_finding(key, refusal.place, "error", &refusal.message)
                    && stops_at(fine, wrong)
            }),
            // The finding names the versions that stop there, so another one must run it.
            _ => {
                let Some(place) = indices.iter().find(|index| index.is_about(key)) else {
                    return false;
                };
                let arrays = "a=(1) b=(0) c=1;";
                let commands = if place.is_in_a_test {
                    ["[[ a[b] -gt 0 ]]\n", "[[ a[b[0]] -gt 0 ]]\n"]
                } else {
                    [": $((a[b[0]] + 1))\n", ": $((a[b[0]] + $c))\n"]
                };
                let [fine, wrong] = commands.map(|command| format!("{arrays} {command}"));
                let stops = "case $BASH_VERSION in 5.2.*|5.3.[0-2]\\(*) ;; *) exit 1 ;; esac\n";
                let runs = runs_in(interpreter, stops).map(|stops| !stops);
                interpreter == "bash"
                    && runs_in(interpreter, &fine) == Some(true)
                    && runs.is_some()
                    && runs_in(interpreter, &wrong) == runs
            }
        }
    };
    let rest: Vec<_> = port
        .iter()
        .filter(|key| !(is_added(key) && times(port, key) == 1 && is_confirmed(key)))
        .cloned()
        .collect();
    (rest.len() < port.len()).then_some(rest)
}

/// Whether the finding is this one, as a whole.
fn is_finding(key: &CommentKey, (start, end): Span, level: &str, message: &str) -> bool {
    (key.line, key.column) == start
        && (key.end_line, key.end_column) == end
        && key.level == level
        && key.message == message
        && key.fix.is_none()
}

/// What the shell can refuse, with the finding that it then gets.
struct Refusal {
    code: i64,
    place: Span,
    message: String,
    /// A script that runs, and the same one with the start of the refused text.
    commands: [String; 2],
}

/// Each assignment in arithmetic and each `${..}` with a text behind its name. An operand that could
/// run something is left out.
fn refusals(script: &str, filename: &str, shell: Option<&str>) -> Option<Vec<Refusal>> {
    let lines = Lines::of(script);
    let params = port_parameters(script, filename, shell)?;
    let place = |token: &Token| {
        let (start, end) = params.token_positions.get(&token.id())?;
        Some((lines.reported_place(start)?, lines.reported_place(end)?))
    };
    let text_of = |token: &Token| {
        let (start, end) = params.token_positions.get(&token.id())?;
        script.get(lines.byte_of(start)?..lines.byte_of(end)?)
    };
    let refusal = |token: &Token| match &*token.inner {
        InnerToken::TA_Assignment { lhs, .. } => {
            let runs_something =
                |text: &str| text.contains("$(") || text.contains(['`', '{', '\\', '<', '>']);
            let operand = text_of(lhs).filter(|text| !runs_something(text))?;
            Some(Refusal {
                code: 9004,
                place: place(token)?,
                message:
                    "Only a variable can be assigned to. Use == to compare, or ( ) around the \
                          assignment."
                        .to_string(),
                commands: [
                    ": $((a = 2))\n".to_string(),
                    format!("n=a; : $(({operand} = 2))\n"),
                ],
            })
        }
        InnerToken::T_DollarBraced { braced: true, .. } => {
            let content = text_of(token)?.strip_prefix("${")?;
            let name = get_braced_reference(params.dialect, content);
            Some(Refusal {
                code: 9005,
                place: place(token)?,
                message: format!(
                    "Shells can't expand this. Remove what is after `{name}`, or use an operator \
                     such as `:-`."
                ),
                commands: [
                    "a=1; : ${a}\n".to_string(),
                    with_the_same_start(params.dialect, content, &name)?,
                ],
            })
        }
        _ => None,
    };
    let mut found = Vec::new();
    params
        .root
        .visit_preorder(&mut |token| found.extend(refusal(token)));
    Some(found)
}

/// An index in an index that bash 5.2 to 5.3.2 can't read.
struct IndexInAnIndex {
    start: (i64, i64),
    end: (i64, i64),
    is_in_a_test: bool,
}

impl IndexInAnIndex {
    fn is_about(&self, key: &CommentKey) -> bool {
        const MESSAGE: &str = "Bash 5.2 to 5.3.2 can't read an index in an index here. \
             Use $((..)) around the inner array.";
        is_finding(key, (self.start, self.end), "warning", MESSAGE)
    }
}

/// The `b[0]` of each `$((a[b[0]] + $c))`, and the `a[b[0]]` of each `[[ a[b[0]] -gt 1 ]]`. None where
/// the script gives the outer array words for keys.
fn indices_in_an_index(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<Vec<IndexInAnIndex>> {
    let lines = Lines::of(script);
    let params = port_parameters(script, filename, shell)?;
    let has_keys = |name: &str| params.associative_arrays().contains(name);
    let place = |token: &Token, is_in_a_test: bool| {
        let (start, end) = params.token_positions.get(&token.id())?;
        Some(IndexInAnIndex {
            start: lines.reported_place(start)?,
            end: lines.reported_place(end)?,
            is_in_a_test,
        })
    };
    let mut found = Vec::new();
    params
        .root
        .visit_preorder(&mut |token| match &*token.inner {
            InnerToken::TA_Variable { .. } | InnerToken::TA_Expansion(_) if has_an_index(token) => {
                let around = std::iter::successors(params.parent(token), |t| params.parent(t));
                let mut is_in_an_index = false;
                for t in around {
                    match &*t.inner {
                        InnerToken::TA_Variable { name, .. } => is_in_an_index |= !has_keys(name),
                        InnerToken::TA_Expansion(_) => is_in_an_index |= has_an_index(t),
                        InnerToken::T_DollarArithmetic(_)
                        | InnerToken::T_Arithmetic(_)
                        | InnerToken::T_DollarBracket(_)
                        | InnerToken::T_ForArithmetic { .. } => {
                            if is_in_an_index && expands_something(t) {
                                found.extend(place(token, false));
                            }
                            return;
                        }
                        _ => {}
                    }
                }
            }
            // Bash compares the text with the other operators, and in `[ .. ]`.
            InnerToken::TC_Binary {
                typ: ConditionType::DoubleBracket,
                op,
                lhs,
                rhs,
            } if ARITHMETIC_BINARY_TEST_OPS.contains(&op.as_str()) => {
                for operand in [lhs, rhs] {
                    let text = place(operand, true);
                    let text = text.and_then(|place| lines.text_of((place.start, place.end)));
                    let text = text.as_deref().map(|text| text.trim_start_matches('"'));
                    let index = text.and_then(|text| text.split_once('['));
                    if index.is_some_and(|(name, index)| index.contains('[') && !has_keys(name)) {
                        found.extend(place(operand, true));
                    }
                }
            }
            _ => {}
        });
    Some(found)
}

/// Whether it is the `a[0]` or the `${n}[0]` of an expression.
fn has_an_index(token: &Token) -> bool {
    match &*token.inner {
        InnerToken::TA_Variable { indices, .. } => !indices.is_empty(),
        InnerToken::TA_Expansion(pieces) => {
            let is_index = |piece: &Token| matches!(&*piece.inner, InnerToken::TA_Sequence(_));
            pieces.iter().any(is_index)
        }
        _ => false,
    }
}

/// Whether the shell expands something in an expression.
fn expands_something(expression: &Token) -> bool {
    let mut found = false;
    expression.visit_preorder(&mut |t| {
        found |= t.id() != expression.id()
            && matches!(
                &*t.inner,
                InnerToken::T_DollarBraced { .. }
                    | InnerToken::T_DollarExpansion(_)
                    | InnerToken::T_DollarBraceCommandExpansion { .. }
                    | InnerToken::T_Backticked(_)
                    | InnerToken::T_DollarArithmetic(_)
                    | InnerToken::T_DollarBracket(_)
            );
    });
    found
}

/// `: ${a;b}` for an expansion such as `${name;$(command)}`, from its text behind the `${`: the first
/// character behind the name and its index decides, and whether `#` asks for the length or `!` for
/// another name.
fn with_the_same_start(dialect: Dialect, content: &str, name: &str) -> Option<String> {
    let modifier = get_braced_modifier(dialect, content);
    let sign = content.strip_suffix(&modifier)?.strip_suffix(name)?;
    let is_a_word = name.starts_with(|c: char| c == '_' || c.is_alphanumeric());
    let name = if is_a_word { "a" } else { name };
    let first = after_an_index(&modifier).chars().next();
    let text = match first.filter(|c| *c != '}')? {
        quote @ ('"' | '\'' | '`') => format!("{quote}{quote}"),
        '$' => "$b".to_string(),
        '\\' => "\\b".to_string(),
        other => format!("{other}b"),
    };
    Some(format!("a=1; : ${{{sign}{name}{text}}}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::both;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;

    /// Whether these classes explain what the port adds or leaves out in the script, and nothing
    /// beside it.
    fn check_explained(runner: &Oracle, shell: Option<&str>, script: &str, classes: &[&str]) {
        let when_it_runs = ["refused-when-it-runs"].as_slice();
        let port = crate::port_keys(script, "-", shell).expect("port");
        let (comments, _) = runner.check_one(script, shell).expect("oracle");
        let oracle = crate::oracle_keys(&comments);
        let explained = |port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(script, "-", shell, port, oracle, Some(runner)))
        };
        assert_eq!(explained(&port, &oracle), classes, "{script}");
        // A finding that stands elsewhere.
        let change = |keys: &[CommentKey], others: &[CommentKey], to: fn(&mut CommentKey)| {
            let mut changed = keys.to_vec();
            let own = changed.iter_mut().find(|key| !others.contains(key));
            own.map(to).map(|()| changed)
        };
        let shift = |keys: &[CommentKey], others: &[CommentKey]| {
            change(keys, others, |key| key.column += 1)
        };
        // Another end, text or level, a fix, and a second one of the same.
        if classes == when_it_runs {
            let to: [fn(&mut CommentKey); 4] = [
                |key| key.end_column += 1,
                |key| key.message.push('.'),
                |key| key.level = "info".to_string(),
                |key| key.fix = Some(Vec::new()),
            ];
            for to in to {
                let changed = change(&port, &oracle, to).expect("a finding");
                assert_eq!(explained(&changed, &oracle), [""; 0], "{script}");
            }
            let own = port.iter().find(|key| !oracle.contains(key));
            let twice = [&port[..], own.map(std::slice::from_ref).expect("a finding")];
            assert_eq!(explained(&twice.concat(), &oracle), [""; 0], "{script}");
        }
        if let Some(shifted) = shift(&port, &oracle) {
            assert_eq!(explained(&shifted, &oracle), [""; 0], "{script}");
        }
        if let Some(shifted) = shift(&oracle, &port).filter(|_| shell.is_some()) {
            assert_eq!(explained(&port, &shifted), [""; 0], "{script}");
        }
        let unrelated = [&port[..], &[key(9999)]].concat();
        assert_eq!(explained(&unrelated, &oracle), [""; 0], "{script}");
        let missing = [&oracle[..], &[key(2154)]].concat();
        if shell.is_some() {
            assert_eq!(explained(&port, &missing), [""; 0], "{script}");
        }
    }

    /// Each class explains its own findings alone.
    #[test]
    fn a_finding_about_the_shell_itself_needs_evidence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let by_shell = ["by-shell"].as_slice();
        let of_mksh = ["added-dialect", "by-shell"].as_slice();
        let when_it_runs = ["refused-when-it-runs"].as_slice();
        let by_name = ["variables-by-name"].as_slice();
        let twice_by_name = ["variables-by-name"; 2].as_slice();
        for (shell, script, classes) in [
            (Some("busybox"), "[ -o errexit ]\n", by_shell),
            (Some("busybox"), "echo \"${a^^}\"\n", by_shell),
            (Some("ksh"), "echo \"${a^^}\"\n", by_shell),
            (None, "#!/bin/mksh\nmapfile -t a <b\n", of_mksh),
            (Some("bash"), "echo \"${#a$x}\"\n", when_it_runs),
            (Some("bash"), "echo \"$((2 = 3))\"\n", when_it_runs),
            (
                Some("bash"),
                "a=(1) b=(0); echo \"$((a[b[0]] + $#))\"\n",
                when_it_runs,
            ),
            // Only a declaration gives an array words for keys.
            (
                Some("bash"),
                "a=(1) b=(0); printf '%s\\n' -A a; echo \"$((a[b[0]] + $#))\"\n",
                when_it_runs,
            ),
            (Some("bash"), "echo \"${a[b[0]];x}\"\n", when_it_runs),
            (Some("bash"), "echo \"${!a;x}\"\n", when_it_runs),
            (Some("bash"), "echo \"${?;x}\"\n", when_it_runs),
            (
                Some("bash"),
                "a=(1) b=(0); [[ \"a[b[0]]\" -gt 1 ]]; echo \"${a[0]}${b[0]}\"\n",
                when_it_runs,
            ),
            (Some("bash"), "a=1; n=a; echo \"${!n}\"\n", by_name),
            (
                Some("bash"),
                "n=a; read -r \"$n\" <b; echo \"$a\"\n",
                by_name,
            ),
            (
                Some("bash"),
                "f() { local -n r=$1; r=1; }; f x; echo \"$x\"\n",
                by_name,
            ),
            // The oracle warns inside the subshell, and the port behind it.
            (
                Some("bash"),
                "n=a; (printf -v \"$n\" b; echo \"$a\"); echo \"$a\"\n",
                twice_by_name,
            ),
        ] {
            check_explained(&runner, shell, script, classes);
        }
    }

    /// The variables that a command sets or uses, where the oracle doesn't see it.
    #[test]
    fn a_variable_in_the_words_of_a_command_is_explained() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let of_commands = ["variables-of-commands"].as_slice();
        let read_until = ["by-shell", "variables-of-commands"].as_slice();
        for (shell, script, classes) in [
            (Some("busybox"), "read -d x a; echo \"$a\"\n", read_until),
            (Some("bash"), "export 'x'\n", of_commands),
            (Some("bash"), "readonly$(a) 'x'\n", of_commands),
            (Some("bash"), "command -p $(a)\n", of_commands),
            (
                Some("bash"),
                "export \"x=$HOME\"; echo \"$x\"\n",
                of_commands,
            ),
            (
                Some("bash"),
                "command read -r x; echo \"$x\"\n",
                of_commands,
            ),
            (
                Some("bash"),
                "x=5; command read -r x; echo $x\n",
                of_commands,
            ),
            (Some("bash"), "read -r -d x y; echo \"$x$y\"\n", of_commands),
            (Some("bash"), "read -r \"x[1]\"\n", of_commands),
            (Some("bash"), "x=1; test -v x\n", of_commands),
            (
                Some("bash"),
                "x=1; typeset x+=1; echo \"$x\"\n",
                of_commands,
            ),
            (
                Some("bash"),
                "builtin local -A x; echo \"$x\"\n",
                of_commands,
            ),
        ] {
            check_explained(&runner, shell, script, classes);
        }
    }

    /// zsh and ksh93 end at this `exit`. bash, mksh and yash go on.
    #[test]
    fn a_command_behind_an_exit_at_the_end_of_a_pipeline_is_explained() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/zsh\na | exit\nb\n";
        check_explained(&runner, None, script, &["added-dialect", "by-shell"]);
    }

    /// zsh 5.9 and ksh 93u+ have these variables, and bash lacks them.
    #[test]
    fn a_variable_that_a_shell_has_of_its_own_is_explained() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let calls = "#!/bin/zsh\necho \"${funcsourcetrace[1]}\"\n";
        check_explained(&runner, None, calls, &["added-dialect", "by-shell"]);
        let jobs = "JOBMAX=3\n";
        check_explained(&runner, Some("ksh"), jobs, &["by-shell"]);
        for (shell, script) in [("bash", jobs), ("ksh", "JOBMA=3\n")] {
            let (port, oracle) = both(script, Some(shell), &runner);
            assert_eq!(port, oracle, "{shell}: {script}");
            let sanctions = sanctioned(script, "-", Some(shell), &[], &oracle, Some(&runner));
            assert_eq!(ids(&sanctions), [""; 0], "{shell}: {script}");
        }
    }

    /// SC9006 needs an index in an index at its own place, in an expression that expands something.
    #[test]
    fn a_wrong_finding_about_an_index_is_not_explained() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let at = |script: &str, text: &str| {
            let start = i64::try_from(script.find(text).expect("the text")).expect("a column") + 1;
            CommentKey {
                line: 1,
                column: start,
                end_line: 1,
                end_column: start + i64::try_from(text.len()).expect("a length"),
                level: "warning".into(),
                code: 9006,
                message: "Bash 5.2 to 5.3.2 can't read an index in an index here. \
                          Use $((..)) around the inner array."
                    .into(),
                fix: None,
            }
        };
        let right = "a=(1) b=(0); echo \"$((a[b[0]] + $#))\"\n";
        let keyed = "declare -A a=([x]=1); b=(0); echo \"$((a[b[0]] + $#))\"\n";
        let tested =
            "declare -A a=([x]=1); b=(0); [[ \"a[b[0]]\" -gt 1 ]]; echo \"${a[x]}${b[0]}\"\n";
        let as_text = "a=(1) b=(0); [[ \"a[b[0]]\" = 1 ]]; echo \"${a[0]}${b[0]}\"\n";
        let as_a_number = "a=(1) b=(0); [[ \"a[b[0]]\" -eq 1 ]]; echo \"${a[0]}${b[0]}\"\n";
        for (script, finding, is_explained) in [
            (right, at(right, "b[0]"), true),
            (right, at(right, "a[b[0]]"), false),
            (right, at(right, "echo"), false),
            (
                right,
                CommentKey {
                    message: "Something else.".into(),
                    ..at(right, "b[0]")
                },
                false,
            ),
            // Nothing is expanded, there is no second index, or the outer one is a key.
            (
                "a=(1) b=(0); echo \"$((a[b[0]] + 1))\"\n",
                at("a=(1) b=(0); echo \"$((a[b[0]] + 1))\"\n", "b[0]"),
                false,
            ),
            (
                "a=(1) b=(0); echo \"$((a[b] + b[0] + $#))\"\n",
                at("a=(1) b=(0); echo \"$((a[b] + b[0] + $#))\"\n", "b[0]"),
                false,
            ),
            (keyed, at(keyed, "b[0]"), false),
            (tested, at(tested, "\"a[b[0]]\""), false),
            // Bash compares the text.
            (as_text, at(as_text, "\"a[b[0]]\""), false),
            (as_a_number, at(as_a_number, "\"a[b[0]]\""), true),
        ] {
            let (port, oracle) = both(script, Some("bash"), &runner);
            let mut port = port;
            port.retain(|key| key.code != 9006);
            port.push(finding);
            port.sort_by(crate::deviations::equal_scripts::order);
            let found = sanctioned(script, "-", Some("bash"), &port, &oracle, Some(&runner));
            let expected = if is_explained {
                vec!["refused-when-it-runs"]
            } else {
                vec![]
            };
            assert_eq!(ids(&found), expected, "{script}");
        }
    }

    /// That bash refuses `then;` says nothing about a finding elsewhere, with other words or given twice.
    #[test]
    fn a_wrong_finding_about_the_shell_is_not_explained() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let at = |code: i64, column: i64, end_column: i64, level: &str, message: &str| CommentKey {
            line: 1,
            column,
            end_line: 1,
            end_column,
            level: level.into(),
            code,
            message: message.into(),
            fix: None,
        };
        let then = "Semicolons directly after 'then' are not allowed. Just remove it.";
        let greater = "Escape \\> to prevent it redirecting (or switch to [[ .. ]]).";
        let no_quotes = "In dash, $'..' is not supported.";
        let refused = "if true; then; true; fi\n";
        let quoted = "echo \"$HOME\" $'a'\n";
        for (shell, script, findings) in [
            ("bash", "echo hi\n", vec![at(1051, 1, 1, "error", then)]),
            (
                "bash",
                "echo then hi\n",
                vec![at(1051, 10, 10, "error", then)],
            ),
            ("bash", refused, vec![at(1051, 14, 14, "error", then); 2]),
            (
                "bash",
                refused,
                vec![at(1051, 14, 14, "error", "Something else.")],
            ),
            ("bash", refused, vec![at(1051, 14, 14, "info", then)]),
            ("bash", refused, vec![at(1051, 15, 15, "error", then)]),
            ("bash", "echo hi\n", vec![at(2073, 1, 5, "error", greater)]),
            ("dash", quoted, vec![at(3003, 6, 13, "error", no_quotes)]),
            (
                "dash",
                quoted,
                vec![at(3003, 14, 18, "error", no_quotes); 2],
            ),
        ] {
            let (mut port, mut oracle) = both(script, Some(shell), &runner);
            let code = findings[0].code;
            port.retain(|key| key.code != code);
            oracle.retain(|key| key.code != code);
            port.extend(findings.iter().cloned());
            port.sort_by(crate::deviations::equal_scripts::order);
            let found = sanctioned(script, "-", Some(shell), &port, &oracle, Some(&runner));
            assert_eq!(ids(&found), [""; 0], "{script}: {findings:?}");
        }
        // The right one is.
        let (mut port, mut oracle) = both(quoted, Some("dash"), &runner);
        port.retain(|key| key.code != 3003);
        oracle.retain(|key| key.code != 3003);
        port.push(at(3003, 14, 18, "error", no_quotes));
        port.sort_by(crate::deviations::equal_scripts::order);
        let found = sanctioned(quoted, "-", Some("dash"), &port, &oracle, Some(&runner));
        assert_eq!(ids(&found), ["by-shell"]);
    }
}
