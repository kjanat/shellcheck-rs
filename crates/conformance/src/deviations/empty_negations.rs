//! A `!` without a command behind it.

use super::FATAL_PARSE_CODES;
use super::agree_or_explain;
use super::classes::Deviation;
use super::codes;
use super::dialects::interpreter;
use super::dialects::shell_accepts;
use super::dialects::shell_hint;
use super::lines::Lines;
use super::oracle_on_a_twin;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;

/// The classes of what else differs, where the oracle stops at a `!` that negates nothing and the
/// shell takes it. The evidence is the oracle's own answer on the twin of the script, which has a
/// command after each such `!`. What the port finds there, it must find in the script too.
pub fn nothing_to_negate(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let is_fatal = |k: &CommentKey| FATAL_PARSE_CODES.contains(&k.code);
    let oracle_rejected =
        codes(oracle).contains(&1072) && oracle.iter().all(|k| is_fatal(k) || port.contains(k));
    if !oracle_rejected || port.iter().any(is_fatal) {
        return None;
    }
    let (twin, keys) = twin_with_commands(script, filename, shell, port, oracle, runner)?;
    // Otherwise the shell rejects it too (so the oracle was right), or there is
    // no shell to ask (so nothing is established).
    if shell_accepts(script, interpreter(script, filename, shell)?) != Some(true) {
        return None;
    }
    let answer = oracle_on_a_twin(runner?, &twin, filename, shell)?;
    agree_or_explain(classes, &twin, filename, shell, &keys, &answer, runner)
}

/// The script with ` :` after each `!` that negates nothing, and the port's findings on it. The
/// status of `! :` is that of `!` alone. `None` where the script has no such `!`, or where the
/// port's findings on the twin are not those on the script, two columns further on behind a `!`.
/// The twin has a space after each `!`, so it lacks the SC1035 that both tools give for a missing
/// one. The oracle stops at the first `!` of the script, so its SC1035 for a later one is in its
/// answer on the script with a command after every other `!`. What else it finds there, the port
/// must find too. Without that answer the port gives the note alone, and there is no twin. Where the
/// port gives no SC1035 for a `!` without a space, the oracle must get past that `!` without one.
fn twin_with_commands(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<(String, Vec<CommentKey>)> {
    let lines = Lines::of(script);
    let bangs = empty_negations(script, filename, shell);
    if bangs.is_empty() {
        return None;
    }
    let twin = with_commands_after(script, &bangs)?;
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    // The other `!`, and the oracle's answer with a command after each of them.
    let answer_at = |at: (i64, i64)| {
        let others: Vec<_> = bangs.iter().copied().filter(|bang| *bang != at).collect();
        // With no other `!`, the oracle has answered for this text.
        let keys = if others.is_empty() {
            Some(oracle.to_vec())
        } else {
            with_commands_after(script, &others)
                .and_then(|twin| oracle_on_a_twin(runner?, &twin, filename, shell))
        };
        keys.map(|keys| (others, keys))
    };
    let oracle_gives = |k: &CommentKey| {
        answer_at((k.line, k.column - 1)).is_some_and(|(others, keys)| {
            let ours: Vec<_> = port.iter().map(|k| in_the_twin(&others, k)).collect();
            let is_ours = |k: &CommentKey| FATAL_PARSE_CODES.contains(&k.code) || ours.contains(k);
            keys.iter().all(is_ours) && times(&keys, &in_the_twin(&others, k)) == times(port, k)
        })
    };
    let is_noted_at = |keys: &[CommentKey], (line, column): (i64, i64)| {
        let is_the_note =
            |k: &CommentKey| k.code == 1035 && (k.line, k.column - 1) == (line, column);
        keys.iter().any(is_the_note)
    };
    let has_a_space = |(line, column): (i64, i64)| {
        lines
            .byte_at(line, column + 1)
            .is_some_and(|after| script[after..].starts_with([' ', '\t']))
    };
    let oracle_gives_none = |bang: (i64, i64)| {
        answer_at(bang).is_some_and(|(others, keys)| {
            let bang = (bang.0, columns_in_the_twin(&others, bang, bang).0);
            let is_past = |k: &CommentKey| k.code == 1072 && (k.line, k.column) > bang;
            keys.iter().any(is_past) && !is_noted_at(&keys, bang)
        })
    };
    let is_a_lost_note = |bang: &(i64, i64)| {
        !has_a_space(*bang) && !is_noted_at(port, *bang) && !oracle_gives_none(*bang)
    };
    if bangs.iter().any(is_a_lost_note) {
        return None;
    }
    // Both tools must give the note as often as the other.
    let is_the_oracles = |k: &CommentKey| match times(oracle, k) {
        0 => oracle_gives(k),
        given => given == times(port, k),
    };
    let is_the_missing_space = |k: &&CommentKey| {
        k.code == 1035 && bangs.contains(&(k.line, k.column - 1)) && is_the_oracles(k)
    };
    let expected = port
        .iter()
        .filter(|k| !is_the_missing_space(k))
        .map(|k| in_the_twin(&bangs, k));
    expected.eq(keys.iter().cloned()).then_some((twin, keys))
}

/// The script with ` :` after each `!` of `bangs`. `None` where one of them is not at a `!`.
fn with_commands_after(script: &str, bangs: &[(i64, i64)]) -> Option<String> {
    let lines = Lines::of(script);
    let end_of = |&(line, column): &(i64, i64)| {
        let start = lines.byte_at(line, column)?;
        script[start..].starts_with('!').then_some(start + 1)
    };
    let mut ends: Vec<usize> = bangs.iter().map(end_of).collect::<Option<_>>()?;
    ends.sort_unstable();
    let mut twin = script.to_string();
    for end in ends.into_iter().rev() {
        twin.insert_str(end, " :");
    }
    Some(twin)
}

/// A finding and its fix at their place in the twin that has ` :` after each `!` of `bangs`.
pub fn in_the_twin(bangs: &[(i64, i64)], k: &CommentKey) -> CommentKey {
    let columns = |start, end| columns_in_the_twin(bangs, start, end);
    moved_to(k, columns, |_, _| 0)
}

/// A finding and its fix, with the start and end columns that `columns` gives for a range. Each
/// replacement gets the precedence that `deeper` adds for its range.
pub fn moved_to(
    k: &CommentKey,
    columns: impl Fn((i64, i64), (i64, i64)) -> (i64, i64),
    deeper: impl Fn((i64, i64), (i64, i64)) -> i64,
) -> CommentKey {
    let (column, end_column) = columns((k.line, k.column), (k.end_line, k.end_column));
    let moved_end = end_column;
    let fix = k.fix.as_ref().map(|replacements| {
        let moved = |r: &crate::ReplacementKey| {
            let (start, end) = ((r.line, r.column), (r.end_line, r.end_column));
            // A text that goes in at the end of the finding. That of SC2251 goes behind the command,
            // and the finding is on the `!`.
            let is_at_the_end = k.code != 2251 && start == end && end == (k.end_line, k.end_column);
            let (column, end_column) = if is_at_the_end {
                (moved_end, moved_end)
            } else {
                columns(start, end)
            };
            crate::ReplacementKey {
                column,
                end_column,
                precedence: r.precedence + deeper(start, end),
                ..r.clone()
            }
        };
        replacements.iter().map(moved).collect()
    });
    CommentKey {
        column,
        end_column,
        fix,
        ..k.clone()
    }
}

/// The start and end column of a range in the twin, which has two more characters after each `!`
/// of `bangs`. A range that ends at such a `!` keeps its end.
fn columns_in_the_twin(
    bangs: &[(i64, i64)],
    (line, column): (i64, i64),
    (end_line, end_column): (i64, i64),
) -> (i64, i64) {
    let mut moved = (column, end_column);
    for &(at, bang) in bangs {
        let starts_after = line == at && column > bang;
        if starts_after {
            moved.0 += 2;
        }
        if end_line == at && (starts_after || end_column > bang + 1) {
            moved.1 += 2;
        }
    }
    moved
}

/// The line and column of each `!` that the port reads with nothing to negate.
fn empty_negations(script: &str, filename: &str, shell: Option<&str>) -> Vec<(i64, i64)> {
    use rshellcheck_core::script::tree::InnerToken;
    let lines = Lines::of(script);
    let parsed = rshellcheck_core::script::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let mut bangs = Vec::new();
    let Some(root) = &parsed.root else {
        return bangs;
    };
    root.visit_preorder(&mut |token| {
        if let InnerToken::T_Banged(negated) = &*token.inner
            && let InnerToken::T_Pipeline { commands, .. } = &*negated.inner
            && commands.is_empty()
            && let Some((start, _)) = parsed.positions.get(&token.id())
        {
            bangs.extend(lines.reported_place(start));
        }
    });
    bangs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::classes::FUNCTION_TAIL_CD;
    use crate::deviations::decided;
    use crate::deviations::explain;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;
    use crate::deviations::testing::on_itself;
    use crate::deviations::testing::without;

    /// The twin of a script with a bare `!` has the script's own file name. The oracle can leave the
    /// question about it open like any other, and then the difference is not decided.
    #[cfg(unix)]
    #[test]
    fn a_negation_of_nothing_is_not_decided_without_an_answer_on_the_twin() {
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::fake_oracle;
        let decide = |answer: &str| {
            let scratch = Scratch::new("negation-question");
            let (shell, oracle) = (Some("bash"), [key(1072)]);
            let itself = on_itself(&scratch, ("! # c", shell), &oracle);
            let runner = fake_oracle(scratch.path(), &format!("{itself}{answer}"));
            decided("! # c", "-", shell, &[], &oracle, &runner).map(|classes| ids(&classes))
        };
        assert_eq!(
            decide(r#"echo '{"comments":[]}'"#),
            Ok(vec!["upstream-false-parse-error"])
        );
        let why = decide("exit 3").expect_err("no answer");
        assert!(why.contains("exit 3: "), "{why}");
    }

    /// One question without an answer leaves the script undecided, so the classes ask no more about
    /// it: an oracle that hangs costs its allowance once, and not once for each finding. The next
    /// script gets its questions again.
    #[cfg(unix)]
    #[test]
    fn a_question_without_an_answer_is_the_last_one_about_its_script() {
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::asked_about_the_twin;
        use crate::oracle::testing::fake_oracle;
        let script = format!("#!/bin/sh\n{}", "echo 'a\n`b`'\n".repeat(4));
        let port = crate::port_keys(&script, "-", None).expect("port");
        assert_eq!(codes(&port), [2016; 4]);
        let scratch = Scratch::new("one-question");
        let then = r#"echo asked >>"$0.log"; [ -e "$0.answers" ] || exit 3; exit 1"#;
        let runner = fake_oracle(scratch.path(), &asked_about_the_twin(true, then));
        let asked = || {
            let log = std::fs::read_to_string(scratch.path().join("oracle.log"));
            log.expect("the questions").lines().count()
        };
        let decide =
            || decided(&script, "-", None, &port, &[], &runner).map(|classes| ids(&classes));
        for scripts in 1..=2 {
            let why = decide().expect_err("no answer");
            assert!(why.contains("exit 3: "), "{why}");
            assert_eq!(asked(), scripts);
        }
        std::fs::write(scratch.path().join("oracle.answers"), "").expect("let it answer");
        // It confirms the first text alone.
        assert_eq!(decide(), Ok(Vec::new()));
        assert_eq!(asked(), 2 + 4);
    }

    /// The oracle stops at the `!`, and the port's findings after it still count.
    #[test]
    fn a_negation_of_nothing_does_not_hide_other_differences() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\n! # negate nothing\necho $1\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert_eq!(codes(&port), [2086]);
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(codes(&oracle), [1072]);
        let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
        };
        assert_eq!(sanctions(&port, &oracle), ["upstream-false-parse-error"]);
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert_eq!(sanctions(&unrelated, &oracle), [""; 0]);
        let mut shifted = port.clone();
        shifted[0].column += 1;
        assert_eq!(sanctions(&shifted, &oracle), [""; 0]);
        assert_eq!(sanctions(&[], &oracle), [""; 0]);
        let mut noted = oracle;
        noted.insert(0, key(9999));
        assert_eq!(sanctions(&port, &noted), [""; 0]);
    }

    /// A report without findings and an exit status other than 0 is no answer.
    #[cfg(unix)]
    #[test]
    fn the_answer_on_a_twin_needs_the_exit_status_that_fits_it() {
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::fake_oracle;
        if shell_accepts("! # c", "bash") != Some(true) {
            return;
        }
        let oracle = [key(1072)];
        let sanctions = |test: &str, body: &str| {
            let scratch = Scratch::new(test);
            let shell = Some("bash");
            let itself = on_itself(&scratch, ("! # c", shell), &oracle);
            let runner = fake_oracle(scratch.path(), &format!("{itself}{body}"));
            ids(&sanctioned(
                "! # c",
                "-",
                shell,
                &[],
                &oracle,
                Some(&runner),
            ))
        };
        let report = r#"printf '{"comments":[]}\n'"#;
        assert_eq!(
            sanctions("twin-status-0", report),
            ["upstream-false-parse-error"]
        );
        let failed = format!("{report}; exit 3");
        assert_eq!(sanctions("twin-status-3", &failed), [""; 0]);
    }

    #[test]
    fn a_function_tail_cd_after_a_negation_of_nothing_needs_its_own_class() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\n! # negate nothing\n\
                      f() { if true; then cd /missing; echo continued; fi; }\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        assert_eq!(codes(&port), [2164]);
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["upstream-false-parse-error", "upstream-function-tail-cd"]
        );
        let classes = without(&[&FUNCTION_TAIL_CD]);
        assert!(explain(&classes, script, "-", None, &port, &oracle, Some(&runner)).is_none());
    }

    #[test]
    fn the_twin_of_a_negation_of_nothing_has_the_findings_two_columns_on() {
        let script = "set -e\n! # c\necho $x; ! ; echo \"$x\" $y\n!;true\n";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        // Both tools say that the last `!` lacks a space.
        let oracle: Vec<_> = port.iter().filter(|k| k.code == 1035).cloned().collect();
        assert_eq!(oracle.len(), 1);
        let twin =
            |port: &[CommentKey]| twin_with_commands(script, "-", shell, port, &oracle, None);
        let (text, keys) = twin(&port).expect("twin");
        assert_eq!(
            text,
            "set -e\n! : # c\necho $x; ! : ; echo \"$x\" $y\n! :;true\n"
        );
        assert_eq!(keys, crate::port_keys(&text, "-", shell).expect("port"));
        assert_eq!(codes(&keys), [2251, 2154, 2086, 2251, 2154, 2086, 2251]);
        let places = |keys: &[CommentKey]| -> Vec<_> {
            let after_the_bang = keys.iter().filter(|k| k.line == 3 && k.code == 2154);
            after_the_bang.map(|k| (k.column, k.end_column)).collect()
        };
        assert_eq!(places(&port), [(6, 8), (24, 26)]);
        assert_eq!(places(&keys), [(6, 8), (26, 28)]);
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert_eq!(twin(&unrelated), None);
        let mut shifted = port.clone();
        shifted.last_mut().unwrap().column += 1;
        assert_eq!(twin(&shifted), None);
        // The port reports the missing space alone.
        assert_eq!(
            twin_with_commands(script, "-", shell, &port, &[], None),
            None
        );
        assert_eq!(
            twin_with_commands("! true\n", "-", shell, &[], &[], None),
            None
        );
        // Only bash takes a `!` without a command.
        assert_eq!(
            twin_with_commands("! # c", "-", Some("dash"), &[], &[], None),
            None
        );
    }

    /// The oracle stops at the first `!` and never reaches a later one that lacks its space. It
    /// gives the SC1035 once every other `!` has a command.
    #[test]
    fn a_missing_space_after_a_later_negation_of_nothing_needs_the_oracles_answer_there() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let shell = Some("bash");
        for (script, places, stop) in [
            ("! # c\n!;true\n", vec![(2, 2)], (1, 6)),
            // Another `!` on the line moves the note in the twin.
            ("! # c\n! ; !;true\n", vec![(2, 6)], (1, 6)),
            // The oracle gives the first note itself, and stops there.
            ("!;true\n! # c\n!;false\n", vec![(1, 2), (3, 2)], (1, 2)),
        ] {
            assert_eq!(shell_accepts(script, "bash"), Some(true), "{script}");
            let port = crate::port_keys(script, "-", shell).expect("port");
            assert_eq!(codes(&port), vec![1035; places.len()], "{script}");
            let noted: Vec<_> = port.iter().map(|k| (k.line, k.column)).collect();
            assert_eq!(noted, places, "{script}");
            let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let stops: Vec<_> = oracle.iter().filter(|k| k.code == 1072).collect();
            assert_eq!(stops.len(), 1, "{script}");
            assert_eq!((stops[0].line, stops[0].column), stop, "{script}");
            let last = port.last().expect("a note");
            assert!(!oracle.contains(last), "{script}");
            let sanctions = |port: &[CommentKey], runner: Option<&Oracle>| {
                ids(&sanctioned(script, "-", shell, port, &oracle, runner))
            };
            assert_eq!(
                sanctions(&port, Some(&runner)),
                ["upstream-false-parse-error"],
                "{script}"
            );
            // Without the oracle's answer, nothing is established.
            assert_eq!(sanctions(&port, None), [""; 0], "{script}");
            let changes: [fn(&mut Vec<CommentKey>); 7] = [
                |keys| keys.push(key(9999)),
                // Nor may the port lose the note.
                |keys| keys.truncate(keys.len() - 1),
                // The oracle gives the note once.
                |keys| keys.extend(keys.last().cloned()),
                |keys| keys.last_mut().unwrap().column += 1,
                |keys| keys.last_mut().unwrap().end_column += 1,
                |keys| keys.last_mut().unwrap().message.push('!'),
                |keys| keys.last_mut().unwrap().level = "warning".to_string(),
            ];
            for change in changes {
                let mut other = port.clone();
                change(&mut other);
                assert_eq!(sanctions(&other, Some(&runner)), [""; 0], "{script}");
            }
        }
    }

    /// The oracle stops at the carriage return, and says nothing of the `!`.
    #[test]
    fn a_missing_space_that_the_oracle_does_not_reach_may_not_be_lost() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "#!/bin/bash\necho \"${1#\\\r}\"\n!\n";
        let mut port = crate::port_keys(script, "-", None).expect("port");
        assert_eq!(codes(&port), [1017, 1035]);
        let (comments, _) = runner.check_one(script, None).expect("oracle runs");
        let oracle = crate::oracle_keys(&comments);
        let classes =
            |port: &[CommentKey]| ids(&sanctioned(script, "-", None, port, &oracle, Some(&runner)));
        assert_eq!(classes(&port), ["upstream-false-parse-error"; 2]);
        port.pop();
        assert_eq!(classes(&port), [""; 0]);
    }

    /// The oracle gives the note at its first `!` once, so a port that gives it twice differs.
    #[test]
    fn a_missing_space_that_the_port_gives_twice_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let shell = Some("bash");
        for script in ["!;true\n", "!;true\n! # c\n"] {
            let port = crate::port_keys(script, "-", shell).expect("port");
            assert_eq!(codes(&port), [1035], "{script}");
            let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_eq!(oracle.iter().filter(|k| **k == port[0]).count(), 1);
            let sanctions = |port: &[CommentKey]| {
                ids(&sanctioned(
                    script,
                    "-",
                    shell,
                    port,
                    &oracle,
                    Some(&runner),
                ))
            };
            assert_eq!(sanctions(&port), ["upstream-false-parse-error"], "{script}");
            let twice = [port[0].clone(), port[0].clone()];
            assert_eq!(sanctions(&twice), [""; 0], "{script}");
        }
    }

    /// The answer for a later `!` is the oracle's own: the note at that place, from a run whose
    /// exit status fits its report.
    #[cfg(unix)]
    #[test]
    fn a_missing_space_that_the_oracle_does_not_give_at_its_place_is_a_divergence() {
        use crate::oracle::testing::Scratch;
        use crate::oracle::testing::fake_oracle;
        let script = "! # c\n!;true\n";
        let shell = Some("bash");
        if shell_accepts(script, "bash") != Some(true) {
            return;
        }
        let port = crate::port_keys(script, "-", shell).expect("port");
        assert_eq!(codes(&port), [1035]);
        assert_eq!((port[0].line, port[0].column), (2, 2));
        let stop = CommentKey {
            column: 6,
            end_column: 6,
            ..key(1072)
        };
        // An oracle that gives SC1035 for a file with `!;` in it, at a column, with another
        // finding after it and with an exit status of the test's choice.
        let sanctions_beside = |test: &str, column: i64, status: &str, other: &str| {
            let scratch = Scratch::new(test);
            let body = format!(
                r#"found=0
                printf '{{"comments":['
                for f; do
                  case $f in --*) continue ;; esac
                  case $(cat "$f") in
                    *'!;'*)
                      printf '{{"file":"%s","line":2,"endLine":2,"column":{column},"endColumn":{column},"level":"error","code":1035,"message":"You are missing a required space after the !.","fix":null}}' "$f"
                      printf '{other}' "$f"
                      found=1
                      ;;
                  esac
                done
                printf ']}}\n'
                exit {status}"#
            );
            let oracle = std::slice::from_ref(&stop);
            let itself = on_itself(&scratch, (script, shell), oracle);
            let runner = fake_oracle(scratch.path(), &format!("{itself}{body}"));
            ids(&sanctioned(
                script,
                "-",
                shell,
                &port,
                oracle,
                Some(&runner),
            ))
        };
        let sanctions =
            |test: &str, column: i64, status: &str| sanctions_beside(test, column, status, "");
        assert_eq!(
            sanctions("missing-space-given", 2, "$found"),
            ["upstream-false-parse-error"]
        );
        // What else the oracle finds there, the port must find too. Only its stop does not count.
        let beside = |test: &str, code: i64| {
            let other = format!(
                r#",{{"file":"%s","line":2,"endLine":2,"column":1,"endColumn":2,"level":"error","code":{code},"message":"Another.","fix":null}}"#
            );
            sanctions_beside(test, 2, "$found", &other)
        };
        assert_eq!(
            beside("missing-space-stop", 1072),
            ["upstream-false-parse-error"]
        );
        assert_eq!(beside("missing-space-beside", 2999), [""; 0]);
        // The note is at another place.
        assert_eq!(sanctions("missing-space-moved", 3, "$found"), [""; 0]);
        // A report with findings and the exit status 0 is no answer.
        assert_eq!(sanctions("missing-space-status", 2, "0"), [""; 0]);
        // The oracle gives no note for the `!`.
        let scratch = Scratch::new("missing-space-absent");
        let runner = fake_oracle(scratch.path(), r#"printf '{"comments":[]}\n'"#);
        let oracle = std::slice::from_ref(&stop);
        assert!(sanctioned(script, "-", shell, &port, oracle, Some(&runner)).is_empty());
    }
}
