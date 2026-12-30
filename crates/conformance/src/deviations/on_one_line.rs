//! Findings on a text over several lines. The oracle finds them where the text is on one line.

use super::dialects::port_parameters;
use super::lines::Lines;
use super::oracle_on_a_twin;
use super::times;
use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::Dialect;

/// The port's findings without each SC2016 on a text of several lines that the oracle lacks, and
/// gives when the same text is on one line.
pub fn without_backticks_over_lines(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_added = |k: &CommentKey| k.code == 2016 && k.line < k.end_line && !oracle.contains(k);
    if !port.iter().any(is_added) {
        return None;
    }
    let floor = Dialect::from(port_parameters(script, filename, shell)?.shell).name();
    let is_ours = |k: &CommentKey| {
        is_added(k)
            && on_one_line(script, k).is_some_and(|(twin, finding)| {
                runner
                    .and_then(|runner| oracle_on_a_twin(runner, &twin, filename, Some(floor)))
                    .is_some_and(|keys| keys.contains(&finding))
            })
    };
    let rest: Vec<_> = port.iter().filter(|k| !is_ours(k)).cloned().collect();
    (rest.len() < port.len()).then_some(rest)
}

/// The script with a space for each line break in the single-quoted text of a finding, and the
/// finding there. `None` where that text has no backticks.
fn on_one_line(script: &str, finding: &CommentKey) -> Option<(String, CommentKey)> {
    let lines = Lines::of(script);
    let start = lines.byte_at(finding.line, finding.column)?;
    // The closing quote can be the last character of the script.
    let end = lines.byte_at(finding.end_line, finding.end_column - 1)? + 1;
    let text = script.get(start..end)?;
    if !(text.starts_with('\'') && text.ends_with('\'') && text.contains('`')) {
        return None;
    }
    let twin = format!(
        "{}{}{}",
        &script[..start],
        text.replace('\n', " "),
        &script[end..]
    );
    let moved = CommentKey {
        end_line: finding.line,
        end_column: finding.column + i64::try_from(text.chars().count()).ok()?,
        ..finding.clone()
    };
    Some((twin, moved))
}

/// The port's findings without each SC2154 that the oracle lacks for an expansion where a `-` or
/// a `?` starts a line. Upstream's pattern for a default matches at the start of each line of
/// what follows the name. The evidence is the oracle's answer with `_` for that character: it
/// must be its answer for the script and the finding, as often as the port has it.
pub fn without_guards_after_a_line_feed(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    let is_added = |k: &CommentKey| k.code == 2154 && k.line < k.end_line && !oracle.contains(k);
    if !port.iter().any(is_added) {
        return None;
    }
    let floor = Dialect::from(port_parameters(script, filename, shell)?.shell).name();
    let ask = |text: &str| oracle_on_a_twin(runner?, text, filename, Some(floor));
    let given = ask(script)?;
    let is_ours = |k: &CommentKey| {
        is_added(k)
            && without_guards(script, k)
                .and_then(|twin| ask(&twin))
                .is_some_and(|answer| {
                    let (found, rest): (Vec<_>, Vec<_>) =
                        answer.into_iter().partition(|given| given == k);
                    found.len() == times(port, k) && rest == given
                })
    };
    let rest: Vec<_> = port.iter().filter(|k| !is_ours(k)).cloned().collect();
    (rest.len() < port.len()).then_some(rest)
}

/// The script with `_` for each `-` or `?` that `^(\[.*\])?:?[-?]` finds at the start of a later
/// line in the expansion of a finding. `None` where it finds none.
fn without_guards(script: &str, finding: &CommentKey) -> Option<String> {
    let lines = Lines::of(script);
    let start = lines.byte_at(finding.line, finding.column)?;
    let end = lines.byte_at(finding.end_line, finding.end_column - 1)? + 1;
    let text = script.get(start..end)?;
    if !(text.starts_with("${") && text.ends_with('}')) {
        return None;
    }
    let mut guards = Vec::new();
    for (feed, _) in text.match_indices('\n') {
        let line_start = start + feed + 1;
        let line = script[line_start..end].lines().next().unwrap_or_default();
        // After no index, or after each `]` that can close one.
        let after_an_index = line
            .match_indices(']')
            .filter(|_| line.starts_with('['))
            .map(|(bracket, _)| bracket + 1);
        for at in std::iter::once(0).chain(after_an_index) {
            let rest = &line[at..];
            let guard = at + usize::from(rest.starts_with(':'));
            if line[guard..].starts_with(['-', '?']) {
                guards.push(line_start + guard);
            }
        }
    }
    if guards.is_empty() {
        return None;
    }
    let mut twin = script.to_string();
    for guard in guards {
        twin.replace_range(guard..=guard, "_");
    }
    Some(twin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::both;
    use crate::deviations::testing::changed;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;
    use crate::deviations::testing::sanctions_with_answers;

    /// The oracle's SC2016 for the text on one line is the evidence. A run that failed gives none.
    #[cfg(unix)]
    #[test]
    fn a_failed_run_of_the_oracle_confirms_no_backticks_over_lines() {
        let script = "echo '`a\nb`'";
        let port = crate::port_keys(script, "a.bash", None).expect("port");
        let added: Vec<_> = port.iter().filter(|k| k.code == 2016).cloned().collect();
        let [finding] = added.as_slice() else {
            panic!("{port:?}");
        };
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 2016).cloned().collect();
        let (_, on_one_line) = on_one_line(script, finding).expect("a twin");
        let sanctions = |fails| {
            let answers: [(&str, &[CommentKey], bool); 1] =
                [("", std::slice::from_ref(&on_one_line), fails)];
            let script = (script, "a.bash", None);
            sanctions_with_answers("probe-backticks", script, &port, &oracle, &answers)
        };
        assert_eq!(sanctions(false), ["backticks-over-lines"]);
        assert_eq!(sanctions(true), [""; 0]);
    }

    #[test]
    fn a_command_in_backticks_over_lines_needs_the_oracles_answer_for_one_line() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, filename, classes) in [
            (
                "#!/bin/sh\necho '`printf é\n`' '`b\nc`'\necho \"$1\"",
                "-",
                vec!["backticks-over-lines"],
            ),
            ("echo '`a\nb`'", "a.bash", vec!["backticks-over-lines"]),
            (
                "echo '`\n  printf hello\n`'",
                "a.bash",
                vec!["backticks-over-lines"],
            ),
            (
                "echo '`  printf hello\n`'",
                "a.bash",
                vec!["backticks-over-lines"],
            ),
            (
                "#!/bin/zsh\necho '`a\nb`'",
                "-",
                vec!["backticks-over-lines", "added-dialect"],
            ),
        ] {
            let port = crate::port_keys(script, filename, None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let mut oracle = crate::oracle_keys(&comments);
            if filename != "-" {
                oracle.retain(|k| k.code != 2148);
            }
            let sanctions = |port: &[CommentKey], runner| {
                ids(&sanctioned(script, filename, None, port, &oracle, runner))
            };
            assert_eq!(sanctions(&port, Some(&runner)), classes, "{script}");
            assert_eq!(sanctions(&port, None), [""; 0]);
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert_eq!(sanctions(&unrelated, Some(&runner)), [""; 0]);
            let mut shifted = port;
            for k in shifted.iter_mut().filter(|k| k.code == 2016) {
                k.column += 1;
            }
            assert_eq!(sanctions(&shifted, Some(&runner)), [""; 0]);
        }
    }

    #[test]
    fn a_dash_after_a_line_feed_in_an_expansion_needs_the_oracles_answer_for_a_name() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/bash\necho \"${a/b\n-}\"\n",
            "#!/bin/bash\necho \"${a%x\n:-}\" \"${b}\"\n",
            "#!/bin/sh\necho \"${a#b\n[1]?}\"\n",
            "#!/bin/bash\necho \"${a/b\n-}\" \"${c#x\ny\n:?}\"\n",
        ] {
            let (port, oracle) = both(script, None, &runner);
            assert_ne!(port, oracle, "{script}");
            let sanctions = |port: &[CommentKey], runner| {
                ids(&sanctioned(script, "-", None, port, &oracle, runner))
            };
            assert_eq!(
                sanctions(&port, Some(&runner)),
                ["guard-after-line-feed"],
                "{script}"
            );
            assert_eq!(sanctions(&port, None), [""; 0]);
            for port in changed(&port, &[2154]) {
                assert_eq!(sanctions(&port, Some(&runner)), [""; 0], "{script}");
            }
        }
        // A `-` in the first line is a default for both, and one in a later line of a text is
        // no guard at all.
        assert_eq!(
            without_guards(
                "echo \"${a/b\n-}\"",
                &CommentKey {
                    column: 7,
                    end_line: 2,
                    end_column: 3,
                    ..key(2154)
                }
            ),
            Some("echo \"${a/b\n_}\"".to_string())
        );
        assert_eq!(
            without_guards(
                "echo \"${a/b\nc-}\"",
                &CommentKey {
                    column: 7,
                    end_line: 2,
                    end_column: 4,
                    ..key(2154)
                }
            ),
            None
        );
    }
}
