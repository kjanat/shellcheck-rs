//! Notes of the port on what the oracle never reached, because it stopped at a syntax error.

use super::FATAL_PARSE_CODES;
use super::classes::ADDED_DIALECT;
use super::classes::LETTERS_OUTSIDE_ASCII;
use super::dialects::parsed_root;
use super::dialects::shell_hint;
use super::explain;
use super::lines::Lines;
use super::oracle_on_a_twin;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::Dialect;
use std::io::Write;
use std::process::Command;
use std::process::Stdio;

/// The findings that only the port has, and the script up to where the last of their statements is
/// complete. `None` unless all of them are parse notes, and nothing else differs before the parse
/// error of both tools.
fn completed_statements<'a, 'b>(
    script: &'a str,
    filename: &str,
    shell: Option<&str>,
    port: &'b [CommentKey],
    oracle: &[CommentKey],
) -> Option<(Vec<&'b CommentKey>, &'a str)> {
    if !oracle.iter().any(|k| k.code == 1072) {
        return None;
    }
    let extra: Vec<_> = port.iter().filter(|k| !oracle.contains(k)).collect();
    if extra.is_empty()
        || extra
            .iter()
            .any(|k| !(1000..2000).contains(&k.code) || FATAL_PARSE_CODES.contains(&k.code))
        || !port.iter().filter(|k| !extra.contains(k)).eq(oracle.iter())
    {
        return None;
    }
    let prefix = completed_prefix(script, filename, shell, &extra)?;
    Some((extra, prefix))
}

/// Whether every finding that only the port has is a parse note on a complete statement before the
/// parse error of both tools. The evidence is the oracle's own answer on the script up to there: it
/// parses that text, and gives each of the notes as often as the port does.
pub fn completed_statement_notes(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> bool {
    // Demand a prefix that the oracle parses, and on which it reproduces every
    // extra finding exactly. Never waive an arbitrary added SC1xxx diagnostic.
    let Some((extra, prefix)) = completed_statements(script, filename, shell, port, oracle) else {
        return false;
    };
    // The oracle refuses a dialect that it lacks. `added_dialect` compares with its answer for the
    // floor of that dialect, so this asks for the floor too. A parse note needs no data flow
    // analysis, which takes most of ShellCheck's time on a long script.
    let floor = parsed_root(prefix, filename)
        .and_then(|root| rshellcheck_core::script::which_shell::named_dialect(&root))
        .filter(|dialect| dialect.is_added())
        .map(|dialect| Dialect::from(dialect.floor()).name());
    runner
        .and_then(|runner| {
            runner.without_extended_analysis(|| {
                oracle_on_a_twin(runner, prefix, filename, shell.or(floor))
            })
        })
        .is_some_and(|answer| {
            !answer.iter().any(|k| FATAL_PARSE_CODES.contains(&k.code))
                && extra.iter().all(|k| times(&answer, k) == times(port, k))
        })
}

/// Whether the notes of [`completed_statement_notes`] are those of the port alone for a letter
/// outside ASCII. The oracle gives SC1090 for `source "$é"`, whose `$é` it reads as an expansion,
/// and the port gives SC1091 for the file. The evidence is that the script up to where the
/// statements are complete differs in such letters and in nothing else, and that the port gives
/// each of the notes there as often as in the script.
pub fn completed_statement_letters(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> bool {
    if !script.contains(rshellcheck_core::script::parser::is_cased_letter_outside_ascii) {
        return false;
    }
    let explained = || {
        let (extra, prefix) = completed_statements(script, filename, shell, port, oracle)?;
        let keys = crate::port_keys(prefix, filename, shell).ok()?;
        let answer = oracle_on_a_twin(runner?, prefix, filename, shell)?;
        let is_fatal = |k: &CommentKey| FATAL_PARSE_CODES.contains(&k.code);
        if keys.iter().chain(&answer).any(is_fatal)
            || !extra.iter().all(|k| times(&keys, k) == times(port, k))
        {
            return None;
        }
        // The oracle refuses a dialect that it lacks for the prefix too.
        let classes = [&LETTERS_OUTSIDE_ASCII, &ADDED_DIALECT];
        explain(&classes, prefix, filename, shell, &keys, &answer, runner)
    };
    explained().is_some_and(|classes| classes.iter().any(|c| c.id == LETTERS_OUTSIDE_ASCII.id))
}

/// The script up to where the last statement with one of `notes` is complete. `None` where the
/// port does not give all of them there.
///
/// Each prefix is parsed with an `if` after it that has no command, so the parser stops there or
/// before and gives only the notes of complete top-level statements. It keeps such a note whatever
/// follows. So the prefixes that give all of `notes` come after those that do not, and a binary
/// search finds the first one. A parse of each prefix in turn takes time that grows with the square
/// of the length. Without the `if` the order fails at an array index that is no expression: the
/// parser reads those last, in a script that it has read to the end, and then gives no notes.
/// A cut inside `&&` breaks the order too: `echo $10 &` is complete and `echo $10 &&` is not. The
/// search ends at a prefix that gives all of `notes` there too.
fn completed_prefix<'a>(
    script: &'a str,
    filename: &str,
    shell: Option<&str>,
    notes: &[&CommentKey],
) -> Option<&'a str> {
    let lines = Lines::of(script);
    let hint = shell_hint(filename, shell);
    let gives_each_note = |end: &usize| {
        let stopped = format!("{}\nif\n", &script[..*end]);
        let parsed = rshellcheck_core::script::parser::parse_script_with(
            filename,
            &stopped,
            shell.is_some(),
            hint,
        );
        notes.iter().all(|k| {
            parsed.notes.iter().any(|note| {
                note.code == k.code
                    && note.start.line == k.line
                    && lines.reported_place(&note.start) == Some((k.line, k.column))
            })
        })
    };
    let ends: Vec<usize> = script
        .match_indices([';', '\n', '&'])
        .map(|(start, separator)| start + separator.len())
        .collect();
    let end = *ends.get(ends.partition_point(|end| !gives_each_note(end)))?;
    Some(&script[..end])
}

pub fn unclosed_test_quote(script: &str, port: &[CommentKey], oracle: &[CommentKey]) -> bool {
    let is_the_stop = |k: &&CommentKey| k.code == 1072;
    let removed: Vec<_> = oracle
        .iter()
        .filter(is_the_stop)
        .filter(|k| !port.contains(k))
        .collect();
    let added: Vec<_> = port
        .iter()
        .filter(is_the_stop)
        .filter(|k| !oracle.contains(k))
        .collect();
    if removed.len() != 1 || added.len() != 1 {
        return false;
    }
    let old = removed[0];
    let new = added[0];
    if old.code != 1072
        || new.code != 1072
        || old.level != new.level
        || old.fix != new.fix
        || !matches!(
            old.message.as_str(),
            "Expected comparison operator (don't wrap commands in []/[[]]). Fix any mentioned problems and try again."
                | "Expected a test operator. Fix any mentioned problems and try again."
                | "Unexpected operator. Fix any mentioned problems and try again."
                | " Fix any mentioned problems and try again."
        )
        || !matches!(
            new.message.as_str(),
            "Expected end of single quoted string. Fix any mentioned problems and try again."
                | "Expected end of double quoted string. Fix any mentioned problems and try again."
        )
        || !oracle
            .iter()
            .any(|k| k.code == 1073 && k.message.contains("test expression"))
    {
        return false;
    }
    // A report counts a tab as one column.
    let eof = script.chars().fold((1, 1), |(line, col), c| match c {
        '\n' => (line + 1, 1),
        _ => (line, col + 1),
    });
    if (new.line, new.column) != eof || (new.end_line, new.end_column) != eof {
        return false;
    }
    // Independent syntax-only shell evidence, never execute the input.
    let Ok(mut child) = Command::new("bash")
        .args(["--noprofile", "--norc", "-n"])
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return false;
    };
    let Some(mut input) = child.stdin.take() else {
        return false;
    };
    if input.write_all(script.as_bytes()).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    }
    drop(input);
    child.wait_with_output().is_ok_and(|out| {
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr)
                .contains("unexpected EOF while looking for matching")
    })
}

/// The oracle's findings with the port's SC1072 in place of its own, for what else differs.
pub fn with_the_stop_of(port: &[CommentKey], oracle: &[CommentKey]) -> Vec<CommentKey> {
    let stop = port.iter().find(|k| k.code == 1072 && !oracle.contains(k));
    let replaced = |k: &CommentKey| match stop {
        Some(stop) if k.code == 1072 && !port.contains(k) => stop.clone(),
        _ => k.clone(),
    };
    oracle.iter().map(replaced).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::classes::CLASSES;
    use crate::deviations::classes::COMPLETED_PARSE_NOTES;
    use crate::deviations::classes::UNCLOSED_TEST_QUOTE;
    use crate::deviations::except;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::answering;
    use crate::deviations::testing::both;
    use crate::deviations::testing::changed;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;
    use crate::deviations::testing::on_itself;
    use crate::deviations::testing::without;
    use rshellcheck_core::Shell;

    /// The oracle has to give the note on the complete statement, at its place, as often as the
    /// port does, and without a parse error. A run that failed gives none.
    #[cfg(unix)]
    #[test]
    fn a_completed_note_needs_the_oracles_answer_for_its_statement() {
        let shell = Some("bash");
        for (script, statement) in [
            ("echo $10\nif\n", "echo $10\n"),
            // The oracle lacks this dialect, and checks the script as bash.
            ("#!/bin/zsh\necho $10\nif\n", "#!/bin/zsh\necho $10\n"),
        ] {
            let shell = shell.filter(|_| !script.starts_with('#'));
            let port = crate::port_keys(script, "-", shell).expect("port");
            let oracle: Vec<_> = port.iter().filter(|k| k.code != 1037).cloned().collect();
            assert_ne!(oracle, port);
            let on_the_statement = crate::port_keys(statement, "-", shell).expect("port");
            let others: Vec<_> = on_the_statement
                .iter()
                .filter(|k| k.code != 1037)
                .cloned()
                .collect();
            let mut shifted = on_the_statement.clone();
            shifted.iter_mut().find(|k| k.code == 1037).unwrap().column += 1;
            let twice = [&on_the_statement[..], &on_the_statement].concat();
            let fatal = [&on_the_statement[..], &[key(1072)]].concat();
            let is_sanctioned = |port: &[CommentKey], answer: &[CommentKey], fails| {
                let scratch = crate::oracle::testing::Scratch::new("probe-completed-note");
                // The answer for the whole script is no evidence.
                let answers = [("if", &[][..], false), ("echo $10", answer, fails)];
                let itself = on_itself(&scratch, (script, shell), &oracle);
                let runner = answering(&scratch, &itself, &answers);
                completed_statement_notes(script, "-", shell, port, &oracle, Some(&runner))
            };
            assert!(is_sanctioned(&port, &on_the_statement, false), "{script}");
            for answer in [&[], &others[..], &shifted, &twice, &fatal] {
                assert!(!is_sanctioned(&port, answer, false), "{script}: {answer:?}");
            }
            assert!(!is_sanctioned(&port, &on_the_statement, true), "{script}");
            assert!(
                !completed_statement_notes(script, "-", shell, &port, &oracle, None),
                "{script}"
            );
            let mut shifted = port.clone();
            shifted.iter_mut().find(|k| k.code == 1037).unwrap().column += 1;
            assert!(!is_sanctioned(&shifted, &on_the_statement, false));
            let mut unrelated = port;
            unrelated.push(key(1100));
            assert!(!is_sanctioned(&unrelated, &on_the_statement, false));
        }
    }

    #[test]
    fn the_oracle_gives_a_completed_note_on_its_statement_alone() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, shell, classes) in [
            (
                "echo $10\nif\n",
                Some("bash"),
                &["completed-statement-notes"][..],
            ),
            (
                "f() {\n\techo $10\n}\n. ./gone; if\n",
                None,
                &["completed-statement-notes"],
            ),
            (
                "echo $10\nopts[-]=1\ntrue\nif\n",
                None,
                &["completed-statement-notes"],
            ),
            (
                "#!/bin/zsh\necho $10\nif\n",
                None,
                &["added-dialect", "completed-statement-notes"],
            ),
        ] {
            let port = crate::port_keys(script, "-", shell).expect("port");
            let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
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
            assert_eq!(sanctions(&port), classes, "{script}");
            let mut shifted = port.clone();
            shifted.iter_mut().find(|k| k.code == 1037).unwrap().column += 1;
            assert_eq!(sanctions(&shifted), [""; 0], "{script}");
            let mut unrelated = port;
            unrelated.push(key(1100));
            assert_eq!(sanctions(&unrelated), [""; 0], "{script}");
        }
    }

    /// The oracle reads the `$é` in `source "$é"` as an expansion and gives SC1090 for the complete
    /// statement, where the port gives SC1091 for the file `$é`.
    #[test]
    fn a_completed_note_can_be_about_a_letter_outside_ascii() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let classes = ["completed-statement-notes", "letters-outside-ascii"];
        for (script, is_added) in [
            ("#!/bin/bash\nsource \"$é\"\nif\n", false),
            ("#!/bin/dash\necho $10; . $ß&. \"${}\"\ntime {", false),
            ("#!/bin/bash\nsource \"$é\"\n. \"$x\"\nif\n", false),
            ("#!/bin/mksh\n. \"$é\"\nif\n", true),
        ] {
            let (port, oracle) = both(script, None, &runner);
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, oracle, runner))
            };
            let mut expected = vec!["added-dialect"];
            expected.retain(|_| is_added);
            expected.extend(classes);
            assert_eq!(
                sanctions(&port, &oracle, Some(&runner)),
                expected,
                "{script}"
            );
            assert_eq!(sanctions(&port, &oracle, None), [""; 0], "{script}");
            for port in changed(&port, &[1091]) {
                assert_eq!(
                    sanctions(&port, &oracle, Some(&runner)),
                    [""; 0],
                    "{script}"
                );
            }
            // The port must give each note as often as it does for the complete statements, and
            // miss none of them.
            for at in (0..port.len()).filter(|at| !oracle.contains(&port[*at])) {
                let mut twice = port.clone();
                twice.insert(at, port[at].clone());
                assert_eq!(
                    sanctions(&twice, &oracle, Some(&runner)),
                    [""; 0],
                    "{script}"
                );
            }
        }
        // Without the class for the letters, the note is the port's alone.
        let script = "#!/bin/bash\nsource \"$é\"\nif\n";
        let (port, oracle) = both(script, None, &runner);
        for class in [&COMPLETED_PARSE_NOTES, &LETTERS_OUTSIDE_ASCII] {
            let others = except(CLASSES, class);
            let explained = explain(&others, script, "-", None, &port, &oracle, Some(&runner));
            assert!(explained.is_none(), "{}", class.id);
        }
    }

    /// The port's SC1037 on a script, and the prefix for it.
    fn prefix_for_sc1037(script: &str) -> Option<&str> {
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        let notes: Vec<_> = port.iter().filter(|k| k.code == 1037).collect();
        assert_eq!(notes.len(), 1, "{script}: {port:?}");
        completed_prefix(script, "-", shell, &notes)
    }

    #[test]
    fn the_prefix_for_a_note_ends_with_its_statement() {
        for (complete, rest) in [
            ("echo $10\n", "if\n"),
            ("echo $10;", " if"),
            ("echo $10 &", " if"),
            ("true\necho \"$(a; b)\" $10;", " true; if\n"),
            ("f() {\n\techo $10 # a; b\n\ttrue\n}\n", "true\nif\n"),
            ("cat <<E; echo $10\na; b\nE\n", "true\nif\n"),
            // The parser reads an array index after the whole script, and fails on these.
            ("echo $10\n", "a[1 +]=x\ntrue\nif\n"),
            ("echo $10\n", "true\nopts[-]=1\nif\n"),
        ] {
            let script = format!("{complete}{rest}");
            assert_eq!(prefix_for_sc1037(&script), Some(complete), "{script}");
        }
        // No separator ends this statement.
        assert_eq!(prefix_for_sc1037("true; echo $10"), None);
    }

    /// A parse of every prefix takes as long as hundreds of parses of the script, and the search as
    /// long as a dozen.
    #[test]
    fn a_long_script_does_not_need_a_parse_of_every_prefix() {
        let lines = "true\n".repeat(1000);
        let function = format!("f() {{\necho $10\n{lines}}}\n");
        let last = format!("{lines}echo $10\n");
        for complete in [function, last] {
            let script = format!("{complete}if\n");
            let port = crate::port_keys(&script, "-", Some("bash")).expect("port");
            let notes: Vec<_> = port.iter().filter(|k| k.code == 1037).collect();
            let start = std::time::Instant::now();
            let parsed = rshellcheck_core::script::parser::parse_script_with(
                "-",
                &script,
                true,
                Some(Shell::Bash),
            );
            let limit = start.elapsed() * 100;
            assert!(parsed.root.is_none());
            let start = std::time::Instant::now();
            let prefix = completed_prefix(&script, "-", Some("bash"), &notes);
            assert!(start.elapsed() < limit, "{:?}", start.elapsed());
            assert_eq!(prefix, Some(complete.as_str()));
        }
    }

    /// ShellCheck reads a quote in the place of a test operator as a quoted operator, and has four
    /// messages where the quote never closes. Each is this class, and only with the rest of the
    /// findings equal.
    #[test]
    fn each_message_for_an_unclosed_test_quote_needs_the_exact_rest() {
        const END: &str = " Fix any mentioned problems and try again.";
        const NO_COMPARISON: &str =
            "Expected comparison operator (don't wrap commands in []/[[]]).";
        const NO_OPERATOR: &str = "Expected a test operator.";
        const WRONG_OPERATOR: &str = "Unexpected operator.";
        fn stop(keys: &mut [CommentKey]) -> &mut CommentKey {
            keys.iter_mut().find(|k| k.code == 1072).unwrap()
        }
        if Command::new("bash").arg("--version").output().is_err() {
            return;
        }
        let shell = Some("bash");
        let runner = crate::oracle::test_oracle();
        for (script, message) in [
            ("[* '", NO_COMPARISON),
            ("[ o '-eq", ""),
            ("[o '- ", NO_OPERATOR),
            ("[o '-", NO_OPERATOR),
            ("[ o \"- ", NO_OPERATOR),
            ("[[ o '-\t", NO_OPERATOR),
            ("[ o\t'-eq", ""),
            ("\t[* '\t", NO_COMPARISON),
            ("[o '-\t", NO_OPERATOR),
            ("[o '-o ", WRONG_OPERATOR),
            ("[ o \"-a x", WRONG_OPERATOR),
            ("[[ o '-o b ]]", WRONG_OPERATOR),
        ] {
            let port = crate::port_keys(script, "-", shell).expect("port");
            let mut oracle = port.clone();
            stop(&mut oracle).message = format!("{message}{END}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", shell, port, oracle, None))
            };
            assert_eq!(
                sanctions(&port, &oracle),
                ["unclosed-test-quote"],
                "{script}"
            );
            let mut shifted = port.clone();
            stop(&mut shifted).column += 1;
            assert_eq!(sanctions(&shifted, &oracle), [""; 0], "{script}");
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated, &oracle), [""; 0], "{script}");
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&port, &unrelated), [""; 0], "{script}");
            let mut other = oracle;
            stop(&mut other).message = format!("Expected test to end here.{END}");
            assert_eq!(sanctions(&port, &other), [""; 0], "{script}");
            // The message is the one that ShellCheck gives for this script.
            if let Some(runner) = &runner {
                let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
                let mut oracle = crate::oracle_keys(&comments);
                assert_eq!(stop(&mut oracle).message, format!("{message}{END}"));
                assert_eq!(
                    sanctions(&port, &oracle),
                    ["unclosed-test-quote"],
                    "{script}"
                );
            }
        }
    }

    #[test]
    fn quote_explanation_requires_an_unterminated_quote_and_exact_span() {
        let script = "[* '";
        let port = crate::port_keys(script, "-", Some("bash")).expect("port");
        let mut oracle = port.clone();
        oracle.iter_mut().find(|k| k.code == 1072).unwrap().message =
            "Expected comparison operator (don't wrap commands in []/[[]]). Fix any mentioned problems and try again.".into();
        if Command::new("bash").arg("--version").output().is_err() {
            return;
        }
        assert!(unclosed_test_quote(script, &port, &oracle));
        assert!(!unclosed_test_quote("echo ok", &port, &oracle));
        let mut shifted = port.clone();
        shifted.iter_mut().find(|k| k.code == 1072).unwrap().column += 1;
        assert!(!unclosed_test_quote(script, &shifted, &oracle));
        let sanctions =
            |port: &[CommentKey]| ids(&sanctioned(script, "-", Some("bash"), port, &oracle, None));
        assert_eq!(sanctions(&port), ["unclosed-test-quote"]);
        assert_eq!(sanctions(&shifted), [""; 0]);
        let mut unrelated = port;
        unrelated.push(key(9999));
        assert_eq!(sanctions(&unrelated), [""; 0]);
    }

    #[cfg(unix)]
    #[test]
    fn an_unclosed_test_quote_after_a_completed_note_needs_both_classes() {
        if Command::new("bash").arg("--version").output().is_err() {
            return;
        }
        let script = "echo $10\n[* '";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        let mut oracle: Vec<_> = port.iter().filter(|k| k.code != 1037).cloned().collect();
        assert_ne!(oracle, port);
        oracle.iter_mut().find(|k| k.code == 1072).unwrap().message =
            "Expected comparison operator (don't wrap commands in []/[[]]). Fix any mentioned problems and try again.".into();
        let note: Vec<_> = port.iter().filter(|k| k.code == 1037).cloned().collect();
        let scratch = crate::oracle::testing::Scratch::new("quote-after-a-note");
        let itself = on_itself(&scratch, (script, shell), &oracle);
        let runner = answering(&scratch, &itself, &[("echo $10", &note, false)]);
        let runner = Some(&runner);
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, runner)),
            ["unclosed-test-quote", "completed-statement-notes"]
        );
        for excluded in [&UNCLOSED_TEST_QUOTE, &COMPLETED_PARSE_NOTES] {
            let classes = without(&[excluded]);
            assert!(
                explain(&classes, script, "-", shell, &port, &oracle, runner).is_none(),
                "{}",
                excluded.id
            );
        }
        let mut unrelated = port;
        unrelated.push(key(9999));
        assert!(sanctioned(script, "-", shell, &unrelated, &oracle, runner).is_empty());
    }
}
