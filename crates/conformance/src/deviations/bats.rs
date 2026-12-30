//! A `@test` of Bats without a name.

use super::agree_or_explain;
use super::classes::Deviation;
use super::codes;
use super::lines::Lines;
use super::oracle_on_a_twin;
use super::times;
use crate::CommentKey;
use crate::ReplacementKey;
use crate::oracle::Oracle;

/// A bats `@test` without a name, where the port rejects a script.
struct NamelessTest {
    /// Where `@test` starts, and the `{` after it.
    start: usize,
    brace: usize,
    /// The port's SC1073 at the `@test`, and its SC1072 at the `{`.
    refusal: CommentKey,
    stop: CommentKey,
}

/// An error in one place, as both tools give SC1072 and SC1073.
fn error_at(code: i64, line: i64, column: i64, message: &str) -> CommentKey {
    CommentKey {
        line,
        column,
        end_line: line,
        end_column: column,
        level: "error".to_string(),
        code,
        message: message.to_string(),
        fix: None,
    }
}

impl NamelessTest {
    /// The test at which the port rejects the script. Bats reads a test only where a name stands
    /// before the `{`: `@test[[:blank:]]+(.*[^[:blank:]])[[:blank:]]+\{(.*)$`.
    pub fn of(script: &str, port: &[CommentKey]) -> Option<Self> {
        let lines = Lines::of(script);
        let message = "Couldn't parse this bats @test. Fix to allow more checks.";
        let refusal = port
            .iter()
            .find(|k| k.code == 1073 && k.message == message)?;
        let start = lines.byte_at(refusal.line, refusal.column)?;
        let line = script[start..].lines().next()?;
        let after = line.strip_prefix("@test")?;
        let body = after.trim_start_matches([' ', '\t']);
        if body.len() == after.len()
            || !body.starts_with('{')
            || body.contains(" {")
            || body.contains("\t{")
        {
            return None;
        }
        let before = line.len() - body.len();
        Some(Self {
            start,
            brace: start + before,
            refusal: error_at(1073, refusal.line, refusal.column, message),
            stop: error_at(
                1072,
                refusal.line,
                refusal.column + i64::try_from(before).ok()?,
                " Fix any mentioned problems and try again.",
            ),
        })
    }

    /// The classes of what else differs between the port's findings, which reject the script at
    /// the test, and those of the oracle where it rejects the script at the same place. The twin
    /// has an `if` without a command for the `@test`. SC1009 names what is around the statement
    /// that fails, so the oracle gives for the twin the one that the port must give.
    fn explain_as_an_if(
        &self,
        classes: &[&'static Deviation],
        script: &str,
        filename: &str,
        shell: Option<&str>,
        port: &[CommentKey],
        runner: &Oracle,
    ) -> Option<Vec<&'static Deviation>> {
        let mut twin = script.to_string();
        twin.replace_range(self.start..self.start + "@test".len(), "if;  ");
        let (line, column) = (self.refusal.line, self.refusal.column);
        let for_the_if = |k: &CommentKey| {
            if *k == self.refusal {
                let message = "Couldn't parse this if expression. Fix to allow more checks.";
                error_at(1073, line, column, message)
            } else if *k == self.stop {
                let message = "Expected a command. Fix any mentioned problems and try again.";
                error_at(1072, line, column + 2, message)
            } else {
                k.clone()
            }
        };
        let port: Vec<_> = port.iter().map(for_the_if).collect();
        let answer = oracle_on_a_twin(runner, &twin, filename, shell)?;
        agree_or_explain(
            classes,
            &twin,
            filename,
            shell,
            &port,
            &answer,
            Some(runner),
        )
    }

    /// Whether bash refuses the test, alone, and says so. An error elsewhere in the script says
    /// nothing about it, and `bash -n` reads no text in backticks. The test ends at the first `}`
    /// where the oracle reads the text from the `{` on as a whole.
    fn is_refused_by_bash(
        &self,
        script: &str,
        filename: &str,
        shell: Option<&str>,
        runner: &Oracle,
    ) -> bool {
        script[self.brace..]
            .match_indices('}')
            .map(|(at, _)| self.brace + at + 1)
            .find(|end| {
                oracle_on_a_twin(runner, &script[self.brace..*end], filename, shell)
                    .is_some_and(|answer| !codes(&answer).contains(&1072))
            })
            .is_some_and(|end| {
                let refusal = crate::syntax_errors::bash_refusal(&script[self.start..end]);
                matches!(refusal, Ok(Some(_)))
            })
    }
}

/// The classes of what else differs, where the port alone rejects the file at a bats `@test`
/// without a name, and bash refuses the text of that test. Two twins of the script give the
/// evidence. With another statement that fails there, the oracle must find what the port finds.
/// With the name `a`, both tools can read the file. The oracle must find the same as without the
/// name, and what it finds is compared with the port.
pub fn bats_test_without_name(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    let runner = runner?;
    let test = NamelessTest::of(script, port)?;
    // Only a file that fails has an SC1009, and the oracle reads this one.
    let is_of_the_failure =
        |k: &CommentKey| *k == test.refusal || *k == test.stop || k.code == 1009;
    let only_the_port_rejects = port.contains(&test.stop)
        && !codes(oracle).contains(&1072)
        && port
            .iter()
            .all(|k| is_of_the_failure(k) || times(port, k) == times(oracle, k));
    if !only_the_port_rejects || !test.is_refused_by_bash(script, filename, shell, runner) {
        return None;
    }
    let mut explained = test.explain_as_an_if(classes, script, filename, shell, port, runner)?;
    let twin = format!("{}a {}", &script[..test.brace], &script[test.brace..]);
    let answer = oracle_on_a_twin(runner, &twin, filename, shell)?;
    // The name and its space take two columns.
    let column = test.stop.column;
    let place = |at_line: i64, at: i64| {
        if at_line == test.stop.line && at >= column {
            (at - 2).max(column)
        } else {
            at
        }
    };
    let without_the_name = answer.iter().map(|k| CommentKey {
        column: place(k.line, k.column),
        end_column: place(k.end_line, k.end_column),
        fix: k.fix.as_ref().map(|replacements| {
            replacements
                .iter()
                .map(|r| ReplacementKey {
                    column: place(r.line, r.column),
                    end_column: place(r.end_line, r.end_column),
                    ..r.clone()
                })
                .collect()
        }),
        ..k.clone()
    });
    if !without_the_name.eq(oracle.iter().cloned()) {
        return None;
    }
    let keys = crate::port_keys(&twin, filename, shell).ok()?;
    let rest = agree_or_explain(
        classes,
        &twin,
        filename,
        shell,
        &keys,
        &answer,
        Some(runner),
    )?;
    explained.extend(rest);
    Some(explained)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::dialects::shell_accepts;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::both;
    use crate::deviations::testing::changed;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;
    use crate::deviations::testing::sanctioned_all_the_same;

    #[test]
    fn a_bats_test_without_a_name_needs_the_oracles_answer_for_one_with_a_name() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, shell) in [
            ("#!/bin/sh\n@test { echo; }\n", None),
            ("@test {\n  [ -e t ] || e\n}\n", Some("bash")),
            (
                "#!/usr/bin/env bats\nload x\n@test  \t{ run a; }\necho $1\n",
                None,
            ),
            (
                "#!/bin/bash\necho $1; @test { x=$1; cd a; }; echo $x\n@test {\n  cd b\n}\n",
                None,
            ),
        ] {
            let (port, oracle) = both(script, shell, &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], oracle: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", shell, port, oracle, runner))
            };
            let tests = script.matches("@test").count();
            assert_eq!(
                sanctions(&port, &oracle, Some(&runner)),
                vec!["bats-test-without-name"; tests],
                "{script}"
            );
            assert_eq!(sanctions(&port, &oracle, None), [""; 0]);
            let mut changes = Vec::from(changed(&port, &[1073]).map(|port| (port, oracle.clone())));
            changes.extend(changed(&port, &[1072]).map(|port| (port, oracle.clone())));
            // The port has no tree to say what the oracle must find in the rest.
            let any = codes(&oracle);
            changes.extend(changed(&oracle, &any).map(|oracle| (port.clone(), oracle)));
            if !oracle.is_empty() {
                changes.push((port, oracle[1..].to_vec()));
            }
            for (port, oracle) in changes {
                assert_eq!(
                    sanctions(&port, &oracle, Some(&runner)),
                    [""; 0],
                    "{script}\n{port:?}\n{oracle:?}"
                );
            }
        }
        // What the port finds in a test with a name is compared as well: here a warning that
        // only the port gives.
        let script = "#!/bin/bash\n@test { trap 'rm a' INT; }\n";
        let (port, oracle) = both(script, None, &runner);
        assert_eq!(
            ids(&sanctioned(
                script,
                "-",
                None,
                &port,
                &oracle,
                Some(&runner)
            )),
            ["bats-test-without-name", "signal-only-cleanup-trap"]
        );
        // Both tools read a test with a name, and bats does too.
        let (port, oracle) = both(
            "#!/usr/bin/env bats\n@test \"a\" { true; }\n",
            None,
            &runner,
        );
        assert_eq!(port, oracle);
    }

    #[test]
    fn a_nameless_test_needs_the_oracles_sc1009_for_the_construct_around_it() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let mut accepted = Vec::new();
        for (script, around) in [
            ("#!/bin/bash\n@test { echo; }\n", None),
            ("#!/bin/bash\na && @test { echo; }\n", None),
            (
                "#!/bin/bash\nf() {\n  @test { echo; }\n}\n",
                Some((2, 5, "brace group")),
            ),
            (
                "#!/bin/bash\nif true; then @test { echo; }; fi\n",
                Some((2, 10, "then clause")),
            ),
            (
                "#!/bin/bash\n(@test { echo; })\n",
                Some((2, 1, "explicit subshell")),
            ),
            (
                "#!/bin/bash\necho \"$(@test { echo; })\"\n",
                Some((2, 7, "command expansion")),
            ),
            (
                "#!/bin/bash\nwhile a; do echo; @test  \t{ echo; }; done\n",
                Some((2, 1, "while loop")),
            ),
            (
                "#!/bin/sh\ntime @test { echo; }\n",
                Some((2, 1, "simple command")),
            ),
            // The note on the first line is the port's too.
            (
                "#!/bin/bash\necho $10\n{ @test { echo; }; }\n",
                Some((3, 1, "brace group")),
            ),
        ] {
            let (port, oracle) = both(script, None, &runner);
            let given: Vec<_> = port
                .iter()
                .filter(|k| k.code == 1009)
                .map(|k| (k.line, k.column, k.message.clone()))
                .collect();
            let expected: Vec<_> = around
                .map(|(line, column, name)| {
                    let message = format!("The mentioned syntax error was in this {name}.");
                    (line, column, message)
                })
                .into_iter()
                .collect();
            assert_eq!(given, expected, "{script}");
            let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&classes)[0], "bats-test-without-name", "{script}");
            let mut wrong = sanctioned_all_the_same(script, None, &port, &oracle, &runner);
            // The oracle drops the note on a complete statement when the file fails, so a port
            // that does so too agrees with it. Everything else must stay as it is.
            wrong.retain(|what| what != "port: no SC1037");
            // The oracle has no SC1009, so its own findings do not miss it.
            let without: Vec<_> = port.iter().filter(|k| k.code != 1009).cloned().collect();
            if around.is_some()
                && !sanctioned(script, "-", None, &without, &oracle, Some(&runner)).is_empty()
            {
                wrong.push("port: no SC1009".to_string());
            }
            accepted.extend(wrong.into_iter().map(|what| format!("{script:?}: {what}")));
        }
        assert!(accepted.is_empty(), "{}", accepted.join("\n"));
    }

    #[test]
    fn a_nameless_test_needs_the_error_of_bash_in_its_own_text() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            // `bash -n` reads no text in backticks, and accepts this script.
            "#!/bin/bash\necho \"`@test { echo ${x}; }`\"\n",
            // Bash refuses the test and its body.
            "#!/bin/bash\n@test { echo | then b; }\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            let test = NamelessTest::of(script, &port).expect("a test");
            assert!(
                test.is_refused_by_bash(script, "-", None, &runner),
                "{script}"
            );
            let classes = sanctioned(script, "-", None, &port, &oracle, Some(&runner));
            assert_eq!(ids(&classes)[0], "bats-test-without-name", "{script}");
        }
        assert_eq!(
            shell_accepts("echo \"`@test { echo ${x}; }`\"\n", "bash"),
            Some(true)
        );
        // Bash reads a group without `@test` before it. An error after the group is not its own.
        let script = "#!/bin/bash\n      { echo; }\na | then b\n";
        let test = NamelessTest {
            start: 12,
            brace: 18,
            refusal: key(1073),
            stop: key(1072),
        };
        assert_eq!(shell_accepts(script, "bash"), Some(false));
        assert!(!test.is_refused_by_bash(script, "-", None, &runner));
    }
}
