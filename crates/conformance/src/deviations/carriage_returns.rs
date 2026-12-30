//! Carriage returns that the oracle refuses and the shell reads.

use super::CARRIAGE_RETURN;
use super::CARRIAGE_RETURN_MESSAGE;
use super::agree_or_explain;
use super::answer_for_a_twin;
use super::answer_in_the_dialect;
use super::classes::Deviation;
use super::dialects::is_disabled;
use super::dialects::parsed_root;
use super::dialects::shell_accepts;
use super::lines::Lines;
use super::spellings::Place;
use crate::CommentKey;
use crate::oracle::Oracle;

/// Where the first `# shellcheck` directive of a line starts.
pub fn directive_in(line: &str) -> Option<usize> {
    let is_a_directive = |text: &str| {
        let key = text[1..].trim_start_matches([' ', '\t']);
        key.strip_prefix("shellcheck")
            .is_some_and(|rest| rest.starts_with([' ', '\t']))
    };
    let mut hashes = line.match_indices('#').map(|(hash, _)| hash);
    hashes.find(|hash| is_a_directive(&line[*hash..]))
}

/// The place of each carriage return behind a `# shellcheck` directive that no line feed follows,
/// the first one of its line.
pub fn carriage_returns_in_directives(script: &str) -> Vec<(i64, i64)> {
    let place = |text: &str| {
        let hash = directive_in(text)?;
        let at = hash + text[hash..].find('\r')?;
        let is_at_the_line_feed = text[at..] == *"\r\n";
        (!is_at_the_line_feed).then(|| text[..at].chars().count())
    };
    (1..)
        .zip(script.split_inclusive('\n'))
        .filter_map(|(line, text)| Some((line, i64::try_from(place(text)?).ok()? + 1)))
        .collect()
}

/// The place of the carriage return at `first` and of each one behind it on its line.
fn carriage_returns_from(script: &str, first: (i64, i64)) -> Vec<(i64, i64)> {
    let line = usize::try_from(first.0 - 1).ok();
    let text = line.and_then(|line| script.split('\n').nth(line));
    (1..)
        .zip(text.unwrap_or_default().chars())
        .filter(|(column, character)| *character == '\r' && *column >= first.1)
        .map(|(column, _)| (first.0, column))
        .collect()
}

/// The place of each carriage return behind a backslash that no line feed follows.
pub fn carriage_returns_behind_backslashes(script: &str) -> Vec<(i64, i64)> {
    let places = |(line, text): (i64, &str)| -> Vec<(i64, i64)> {
        text.match_indices("\\\r")
            .filter(|(at, _)| !text[at + 2..].starts_with('\n'))
            .filter_map(|(at, _)| i64::try_from(text[..at].chars().count()).ok())
            .map(|before| (line, before + 2))
            .collect()
    };
    (1..)
        .zip(script.split_inclusive('\n'))
        .flat_map(places)
        .collect()
}

/// What stands for a carriage return in `${..}` in the twin: a vertical tab. The oracle keeps it and
/// the backslash, as the shell keeps the carriage return and the backslash. Neither character is
/// part of a name or, unlike a dot, one that SC2004 takes for an operator.
const TEXT_FOR_A_CARRIAGE_RETURN: &str = "\u{b}";

/// The script with that text in each of those places.
pub fn with_text_at(script: &str, places: &[(i64, i64)]) -> Option<String> {
    let lines = Lines::of(script);
    let mut twin = script.to_string();
    for (line, column) in places {
        let at = lines.byte_at(*line, *column)?;
        twin.replace_range(at..=at, TEXT_FOR_A_CARRIAGE_RETURN);
    }
    Some(twin)
}

/// Blanks in place of a text. A tab stays one, so the columns stay the same.
pub fn blanks_for(text: &str) -> String {
    let blank = |character| if character == '\t' { '\t' } else { ' ' };
    text.chars().map(blank).collect()
}

/// The script with blanks from each of those places to the end of its line.
pub fn with_blanks_from(script: &str, places: &[(i64, i64)]) -> Option<String> {
    let lines = Lines::of(script);
    let mut twin = script.to_string();
    for (line, column) in places.iter().rev() {
        let start = lines.byte_at(*line, *column)?;
        let end = script[start..]
            .find('\n')
            .map_or(script.len(), |at| start + at);
        twin.replace_range(start..end, &blanks_for(&script[start..end]));
    }
    Some(twin)
}

/// The classes of what else differs, where the oracle stops at a carriage return and the shell
/// reads on: in a `# shellcheck` directive, where the whole line is a comment, and behind a
/// backslash in `${..}`, where it is text. The evidence is the oracle's own answer on the twin of
/// the script, which has blanks from there to the end of the line of the directive, and a vertical
/// tab for the carriage return in `${..}`. The port must find the same in the twin as in the
/// script, but for one SC1017 for each place, and none where the script disables it.
pub fn refused_carriage_returns(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    // Most scripts have no such place.
    if !script.contains('\r') {
        return None;
    }
    if answer_in_the_dialect(classes, script, filename, shell, runner?)? != oracle {
        return None;
    }
    let reported = crate::port_keys(script, filename, shell).ok()?;
    let (twin, rest) =
        twin_without_carriage_returns((script, filename, shell), &reported, port, oracle, runner?)?;
    // Neither shell takes the first parenthesis outside of a comment.
    let constructs = "# shellcheck disable=2086\r)\necho \"${x#\\\r}\" ${x#\\\r}\n";
    let reads_on = |shell| shell_accepts(constructs, shell) == Some(true);
    if !["bash", "dash"].into_iter().all(reads_on) {
        return None;
    }
    let answer = answer_in_the_dialect(classes, &twin, filename, shell, runner?)?;
    // Where the oracle refuses the dialect, it says the same of both.
    if answer == oracle {
        return None;
    }
    agree_or_explain(classes, &twin, filename, shell, &rest, &answer, runner)
}

/// The script with a space for each character between the places in `ranges`, but for line feeds.
pub fn with_blanks_at(script: &str, ranges: &[(Place, Place)]) -> Option<String> {
    let lines = Lines::of(script);
    let mut blanks = Vec::new();
    for (start, end) in ranges {
        blanks.push(lines.byte_at(start.0, start.1)?..lines.byte_at(end.0, end.1)?);
    }
    let is_blank = |at: usize| blanks.iter().any(|range| range.contains(&at));
    let text = script.char_indices();
    let text = text.map(|(at, c)| if c != '\n' && is_blank(at) { ' ' } else { c });
    Some(text.collect())
}

/// The SC1017 of a carriage return.
pub fn carriage_return_at((line, column): (i64, i64)) -> CommentKey {
    CommentKey {
        line,
        column,
        end_line: line,
        end_column: column,
        level: "error".to_string(),
        code: CARRIAGE_RETURN,
        message: CARRIAGE_RETURN_MESSAGE.to_string(),
        fix: None,
    }
}

/// Whether the oracle reports each of these carriage returns in the script with that one alone, or
/// stops right behind it where no directive can hide the report: it forgets the one in an index in
/// `$((..))`. It says nothing of those behind the one where it stops. The others give way to blanks and to
/// [`TEXT_FOR_A_CARRIAGE_RETURN`]. `blanks` has the first one of each directive.
fn reports_each_alone(
    places: &[(i64, i64)],
    (script, filename, shell): (&str, &str, Option<&str>),
    behind_backslashes: &[(i64, i64)],
    blanks: &[(i64, i64)],
    runner: &Oracle,
) -> Option<bool> {
    let is_all_shown = !script.contains("disable=");
    for place in places {
        let mut others = behind_backslashes.to_vec();
        others.retain(|other| other != place);
        let is_in_its_directive = |(line, _): &(i64, i64)| *line == place.0;
        let is_in_a_directive = !behind_backslashes.contains(place);
        let mut elsewhere = blanks.to_vec();
        elsewhere.retain(|first| !(is_in_a_directive && is_in_its_directive(first)));
        let mut alone = with_blanks_from(&with_text_at(script, &others)?, &elsewhere)?;
        if is_in_a_directive && let Some(first) = blanks.iter().copied().find(is_in_its_directive) {
            let lines = Lines::of(&alone);
            let start = lines.byte_at(first.0, first.1)?;
            let end = lines.byte_at(place.0, place.1)?;
            let before = blanks_for(&alone[start..end]);
            alone.replace_range(start..end, &before);
        }
        let answer = answer_for_a_twin(&alone, filename, shell, runner)?;
        let is_the_stop = |k: &CommentKey| k.code == 1072 && (k.line, k.column - 1) == *place;
        let stops_there = is_all_shown && answer.iter().any(is_the_stop);
        if !stops_there && !answer.contains(&carriage_return_at(*place)) {
            return Some(false);
        }
    }
    Some(true)
}

/// The twin of [`refused_carriage_returns`], and what the port finds in it. `reported` is all that
/// the port finds in the script. Another class can have taken some of that out of `port`.
fn twin_without_carriage_returns(
    (script, filename, shell): (&str, &str, Option<&str>),
    reported: &[CommentKey],
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: &Oracle,
) -> Option<(String, Vec<CommentKey>)> {
    let mut in_directives = carriage_returns_in_directives(script);
    let mut behind_backslashes = carriage_returns_behind_backslashes(script);
    if in_directives.is_empty() && behind_backslashes.is_empty() {
        return None;
    }
    // Both tools can refuse the rest of the script. No directive for all of it counts then.
    let root = parsed_root(script, filename);
    let is_off = |code| root.as_ref().is_some_and(|root| is_disabled(code, root));
    let is_at = |place: (i64, i64), k: &CommentKey| {
        k.code == CARRIAGE_RETURN && (k.line, k.column) == place
    };
    let is_the_stop_at =
        |place: (i64, i64), k: &CommentKey| k.code == 1072 && (k.line, k.column - 1) == place;
    // SC1125 covers the rest of its line, and a text in quotes is no directive.
    let is_read =
        |place: &(i64, i64)| is_off(CARRIAGE_RETURN) || reported.iter().any(|k| is_at(*place, k));
    in_directives.retain(is_read);
    let all_in = |first: &(i64, i64)| carriage_returns_from(script, *first);
    let all_in_directives: Vec<_> = in_directives.iter().flat_map(all_in).collect();
    // Both tools stop at the one in `"a\<CR>b"`. One in a directive has nothing to do with the
    // backslash.
    behind_backslashes.retain(|place| {
        is_read(place)
            && !all_in_directives.contains(place)
            && !reported.iter().any(|k| is_the_stop_at(*place, k))
    });
    let mut places = [all_in_directives.as_slice(), &behind_backslashes].concat();
    places.sort_unstable();
    places.dedup();
    // Without a place the twin is the script itself.
    if places.is_empty() {
        return None;
    }
    let expected = places.iter().copied().map(carriage_return_at);
    let expected: Vec<_> = expected.filter(|_| !is_off(CARRIAGE_RETURN)).collect();
    let is_one = |k: &CommentKey| places.iter().any(|place| is_at(*place, k));
    if !port.iter().filter(|k| is_one(k)).eq(&expected) {
        return None;
    }
    let text = with_text_at(script, &behind_backslashes)?;
    let blanks = in_directives;
    let twin = with_blanks_from(&text, &blanks)?;
    let elsewhere = expected.iter().filter(|k| !oracle.contains(k));
    let elsewhere: Vec<_> = elsewhere.map(|k| (k.line, k.column)).collect();
    let of = (script, filename, shell);
    if !reports_each_alone(&elsewhere, of, &behind_backslashes, &blanks, runner)? {
        return None;
    }
    let without = |keys: &[CommentKey]| -> Vec<CommentKey> {
        let is_left = |k: &&CommentKey| !is_one(k);
        keys.iter().filter(is_left).cloned().collect()
    };
    if without(reported) != crate::port_keys(&twin, filename, shell).ok()? {
        return None;
    }
    Some((twin, without(port)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::codes;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::assert_a_false_parse_error;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;

    /// The findings without those of the second list. Each of these takes one away.
    fn without_each(keys: &[CommentKey], taken: &[CommentKey]) -> Vec<CommentKey> {
        let mut left = keys.to_vec();
        for key in taken {
            if let Some(at) = left.iter().position(|other| other == key) {
                left.remove(at);
            }
        }
        left
    }

    #[test]
    fn a_carriage_return_that_the_shell_reads_on_from_is_a_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, others) in [
            (
                "#!/bin/sh\n# shellcheck disable=SC1090\r (note)\necho $y\n",
                "",
            ),
            // The second one, the line with SC1125 and the text in quotes are no reason to stop.
            (
                "x=1\n# shellcheck disable=2086\rx\necho $y\n#shellcheck disable=2034 # a\rb\r\n\
                 # shellcheck disable=2034 ?\rb\necho '# shellcheck disable=2\rx' $x\n",
                "",
            ),
            ("# shellcheck disable=2086,1017\r)\necho $y\n", ""),
            ("echo $y\n# shellcheck disable=2086\r", ""),
            // The directive hides the oracle's own parse error.
            (
                "#shellcheck disable=1072,1073,1017\r\necho\n# shellcheck disable=2086\r)\n$y",
                "",
            ),
            ("# shellcheck disable=2086\rx\n#!/bin/sh\necho $y\n", ""),
            (
                "#!/bin/zsh\n# shellcheck disable=2086\rx\necho $y\n",
                "added-dialect",
            ),
            // The rest of the script is refused by both.
            ("#!/bin/sh\n# shellcheck disable=2086\rx\necho )\n", ""),
            ("(#shellcheck disable=SC2\r0\n)", ""),
            // Behind a backslash in `${..}`.
            ("#!/bin/bash\necho \"${x#\\\r}\"\necho $y\n", ""),
            // dash reads the second one, and refuses it when it runs.
            (
                "#!/bin/sh\necho ${x#a\\\rb\\\r} ${x\\\r\"a\"}\n",
                "refused-when-it-runs",
            ),
            ("cat <<E\n${x%\\\r}\nE\necho `echo ${x%\\\r}`\n", ""),
            ("#!/bin/zsh\necho ${x#\\\r}\n", "added-dialect"),
            ("i=0\necho ${x:\\\ri} ${x[\\\ri]}\necho $y\n", ""),
            // SC2004 looks for an operator in the expansion.
            (
                "echo $(( ${v\\\r} + 1 ))\n(( ${v[\\\ri]} ))\n(( ${v~\\\r} ))\n",
                "refused-when-it-runs",
            ),
            // The oracle gives SC1019 for the argument of `-n`.
            ("[ -n \"${x#\\\r}\" ]\necho $y\n", ""),
            ("# shellcheck disable=1017\necho ${x#\\\r}\necho $y\n", ""),
            // In an array index, where the oracle can forget its SC1017.
            ("#!/bin/bash\na[(${x#\\\r}+1)]=1\necho $y\n", ""),
            ("#!/bin/bash\na[y&&${x#\\\r}]=1\n", ""),
            ("#!/bin/bash\na[`echo ${x#\\\r}`]=1\n", ""),
            ("#!/bin/bash\necho $((a[${x#\\\r}])) $[a[${x#\\\r}]]\n", ""),
            ("#!/bin/bash\n(( a[${x#\\\r}] = 1 ))\necho $y\n", ""),
            // The port refuses the rest for another reason.
            ("#!/bin/bash\necho ${x#\\\r}\n!\nif\n", "later-parse-stop"),
            // Together with a directive, in both orders.
            (
                "echo ${x#\\\r}\n# shellcheck disable=2086\r)\necho $y ${y#\\\r}\n",
                "",
            ),
            // Both tools refuse the one in double quotes.
            ("echo ${x#\\\r}\necho \"a\\\rb\"\necho $y\n", ""),
        ] {
            assert_a_false_parse_error(&runner, script, others);
        }
    }

    #[test]
    fn a_directive_with_a_carriage_return_and_no_command_is_a_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "if a; then b\n# shellcheck disable=2086\ry\nfi\necho $z\n",
            "f() {\n\techo a\n\t# shellcheck disable=2\rz\n}\necho $y\n",
            "x=$(ls\n# shellcheck disable=2086\rz\n)\necho $y\n",
            "x=$(# shellcheck disable=2086\rz\n)\necho $y\n",
            "x=`ls\n# shellcheck disable=2086\rz\n`\necho $y\n",
            "case x in\na) b\n# shellcheck disable=2\rz\n;; c)\n\n# shellcheck disable=2\rz\n;;\n\
                 d) # shellcheck disable=2\rz\nesac\necho $y\n",
            "while a\n# shellcheck disable=2\rz\ndo b\n# shellcheck disable=2\rz\ndone\necho $y\n",
            // The other directives there, and a comment, do not count either.
            "{ a\n# shellcheck disable=2\n# b\n# shellcheck disable=2\rz\n\n\
                 # shellcheck disable=2\n}\necho $y\n",
            // The backtick starts a command here.
            "a\n# shellcheck disable=2006\rz\n`b`\necho $y\n",
            // The port finds something in the directive itself, or in the one next to it.
            "if a; then b\n# shellcheck disable=2086 foo=bar\rz\nfi\necho $y\n",
            "a\n# shellcheck external-sources=true\rz",
            "case x in\na) b\n\t# shellcheck foo=bar\n# é\n\t# shellcheck disable=2\rz\r\n\
                 # shellcheck enable=\r\n;; esac\nx=`# shellcheck foo=bar\rz\n`\n",
            "#!/bin/bash\n# shellcheck disable=1107\n{ a\n# shellcheck foo=bar\rz\n}\necho $y\n",
            "#!/bin/sh\n# shellcheck shell=bash\n# shellcheck disable=2\rz\n",
            // The command below the first directive moves the second one, and its SC1107.
            "case x in\na) b\n# shellcheck disable=2\rz\n;; c) # shellcheck foo=bar\rz\n;; esac\n",
            "if a; then b\n# shellcheck disable=2\rz\nfi # shellcheck foo=bar\rz\n",
        ] {
            assert_a_false_parse_error(&runner, script, "");
        }
    }

    #[test]
    fn a_disabled_carriage_return_may_not_be_reported() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, line, column) in [
            (
                "# shellcheck disable=1017\necho ${x#\\\r}\necho $y\n",
                2,
                11,
            ),
            (
                "# shellcheck disable=1017\na\n# shellcheck disable=2\rz\necho $y\n",
                3,
                23,
            ),
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            assert!(!codes(&port).contains(&CARRIAGE_RETURN), "{script:?}");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let classes = |port: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, port, &oracle, Some(&runner)))
            };
            assert_eq!(classes(&port), ["upstream-false-parse-error"], "{script:?}");
            let reported = CommentKey {
                line,
                end_line: line,
                column,
                end_column: column,
                message: CARRIAGE_RETURN_MESSAGE.to_string(),
                ..key(CARRIAGE_RETURN)
            };
            let mut spoken = port;
            spoken.push(reported);
            spoken.sort_by_key(|k| (k.line, k.column));
            assert_eq!(classes(&spoken), [] as [&str; 0], "{script:?}");
        }
    }

    #[test]
    fn a_twin_has_text_for_a_carriage_return_behind_a_backslash() {
        let script = "é\t${x#\\\r}\\\r\n${x#\\\r\\\r}\ra\\\r";
        let places = carriage_returns_behind_backslashes(script);
        assert_eq!(places, [(1, 8), (2, 6), (2, 8), (2, 13)]);
        assert_eq!(
            with_text_at(script, &places).as_deref(),
            Some("é\t${x#\\\u{b}}\\\r\n${x#\\\u{b}\\\u{b}}\ra\\\u{b}")
        );
        // The oracle stops at the one in double quotes, and so does the port.
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "echo \"a\\\rb\"\necho $y\n";
        let mut port = crate::port_keys(script, "-", None).expect("port");
        let oracle = port.clone();
        port.push(key(9999));
        assert!(sanctioned(script, "-", None, &port, &oracle, Some(&runner)).is_empty());
    }

    #[test]
    fn only_what_the_oracle_gives_where_it_stops_may_be_missing() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, stops) in [
            (
                "echo $z\n[ -n \"${x#\\\r}\" ]\necho $y\n",
                &[1019, 1009, 1073, 1072][..],
            ),
            (
                "echo; if [[ ! -z\ta\"b${x#\\\r}\" ]]; then echo $y; fi\n",
                &[1019, 1009, 1073, 1072],
            ),
            (
                "echo; [ -n \"$( [ -d ${x#\\\r} ] )\" ]\n",
                &[1019, 1009, 1019, 1073, 1072],
            ),
            (
                "echo; [ -n \"$a\" -a -z \"${x#\\\r}\" ]\n)\n",
                &[1019, 1009, 1073, 1072],
            ),
            ("cat <<E\n${x%\\\r}\nE\necho $y\n", &[1009, 1073, 1072]),
            (
                "x=`echo ${y#\\\r}`; z=`echo ${y#\\\r}`\n",
                &[1009, 1073, 1072, 1009, 1073, 1072],
            ),
            (
                "x=`ls\n# shellcheck disable=2086\rz\n`\necho $y\n",
                &[1009, 1073, 1072],
            ),
            (
                "#!/bin/sh\n# shellcheck disable=2086\r)\necho $y\n",
                &[1073, 1072],
            ),
            (
                "# shellcheck disable=1072\n[ -n \"${x#\\\r}\" ]\n",
                &[1019, 1009, 1073],
            ),
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let ids = |oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, &port, oracle, Some(&runner)))
            };
            assert_eq!(ids(&oracle), ["upstream-false-parse-error"], "{script:?}");
            let is_of_a_stop = |k: &&CommentKey| [1009, 1019, 1072, 1073].contains(&k.code);
            let found: Vec<_> = oracle.iter().filter(is_of_a_stop).cloned().collect();
            assert_eq!(codes(&found), stops, "{script:?}");
            for k in found {
                let mut changed = Vec::new();
                for (line, column) in [
                    (k.line, k.column - 1),
                    (k.line, k.column + 1),
                    (k.line, 1),
                    (1, 1),
                    (k.line + 1, 1),
                ] {
                    changed.push(CommentKey {
                        line,
                        column,
                        ..k.clone()
                    });
                    changed.push(CommentKey {
                        line,
                        column,
                        end_line: line,
                        end_column: column,
                        ..k.clone()
                    });
                }
                changed.extend([
                    CommentKey {
                        end_column: k.end_column + 1,
                        ..k.clone()
                    },
                    CommentKey {
                        message: format!("{}.", k.message),
                        ..k.clone()
                    },
                    CommentKey {
                        level: "style".to_string(),
                        ..k.clone()
                    },
                    CommentKey {
                        code: 1036,
                        ..k.clone()
                    },
                ]);
                let others = without_each(&oracle, std::slice::from_ref(&k));
                for changed in changed.iter().filter(|changed| **changed != k) {
                    for mut found in [others.clone(), oracle.clone()] {
                        found.push(changed.clone());
                        assert!(ids(&found).is_empty(), "{script:?} {changed:?}");
                    }
                }
                assert!(ids(&others).is_empty(), "{script:?} without {k:?}");
                let twice: Vec<_> = oracle.iter().chain([&k]).cloned().collect();
                assert!(ids(&twice).is_empty(), "{script:?} {k:?} twice");
            }
        }
    }

    #[test]
    fn a_reported_carriage_return_needs_the_oracles_answer() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let answers = |script: &str| {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            (port, crate::oracle_keys(&comments))
        };
        let classes = |script: &str, port: &[CommentKey], oracle: &[CommentKey]| {
            let mut ids = ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)));
            // The script can have several places of this class.
            ids.dedup();
            ids
        };
        // The port must not report the one at this place.
        for (script, place) in [
            (
                "ls\n# shellcheck disable=1017\necho ${v#\\\r}\necho $u\n",
                (3, 11),
            ),
            ("echo '\\\r' $z\necho ${v#\\\r}\n", (1, 8)),
            ("echo ${v#\\\r}\necho '\\\r'\n", (2, 8)),
            ("cat <<'E'\n${v#\\\r}\nE\necho ${w#\\\r}\n", (2, 6)),
        ] {
            let (mut port, oracle) = answers(script);
            let false_one = carriage_return_at(place);
            assert!(!port.contains(&false_one), "{script:?}");
            port.push(false_one);
            port.sort_by_key(|k| (k.line, k.column));
            assert!(classes(script, &port, &oracle).is_empty(), "{script:?}");
        }
        // The port reports this one although the directive disables it.
        let script = "#!/bin/bash\n:\n# shellcheck disable=1017\na[${v#\\\r}]=1\n";
        let (port, oracle) = answers(script);
        assert!(port.contains(&carriage_return_at((4, 8))));
        assert_eq!(classes(script, &port, &oracle), [""; 0]);
        for script in [
            "echo ${v#\\\r}\necho $u\n",
            "cat <<E\n${x%\\\r}\n${y%\\\r}\nE\n",
            "{ ls\n# shellcheck disable=2086\rz\n}\necho ${v#\\\r} # shellcheck disable=2086\rz\n",
            "echo ${v#\\\r}\n# shellcheck disable=2086 # x\\\ry\necho $u\n",
        ] {
            let (port, oracle) = answers(script);
            assert_eq!(
                classes(script, &port, &oracle),
                ["upstream-false-parse-error"],
                "{script:?}"
            );
            let found = oracle.iter().position(|k| k.code == CARRIAGE_RETURN);
            let mut without = oracle;
            without.remove(found.expect("SC1017"));
            assert!(classes(script, &port, &without).is_empty(), "{script:?}");
        }
    }

    #[test]
    fn the_oracle_ends_at_the_first_carriage_return_outside_of_backticks() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let answer = |script: &str| {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            crate::oracle_keys(&comments)
        };
        let classes = |script: &str, oracle: &[CommentKey]| {
            let port = crate::port_keys(script, "-", None).expect("port");
            ids(&sanctioned(script, "-", None, &port, oracle, Some(&runner)))
        };
        let hidden = "#!/bin/bash\n# shellcheck disable=1072\n";
        for script in [
            "x=`echo ${v#\\\r}`; y=`echo ${w#\\\r}`\n",
            "echo \"`echo ${v#\\\r}`\" \"`echo ${w#\\\r}`\"\n",
            "x=`ls\n# shellcheck disable=2086\rz\n`\ny=`ls\n# shellcheck disable=2086\rz\n`\n",
            "x=`echo ${v#\\\r}`\necho ${w#\\\r}\n",
            "x=`echo ${v#\\\r}`\nif\n",
            // Something is still open around the backticks.
            "ls \"`ls ${v#\\\r}`\"\n",
            "if ls `ls ${v#\\\r}`; then ls; fi\n",
            "case x in\n`ls ${v#\\\r}`) ls ;;\nesac\n",
            "ls \"$((ls); ls `ls ${v#\\\r}`)\"\n",
            "ls \"`ls \\`\nls ${v#\\\r}\\``\"\n",
            "cat <<E\n`ls ${v#\\\r}`\nE\n",
        ] {
            for script in [
                format!("#!/bin/bash\n{script}"),
                format!("{hidden}{script}"),
            ] {
                let found = classes(&script, &answer(&script));
                assert_eq!(found, ["upstream-false-parse-error"], "{script:?}");
            }
        }
        // What it gives with the first place gone is no answer for the script, alone or beside it.
        let script = "echo ${v#\\\r} ${w#\\\r}\necho $u\n";
        let later = answer(&script.replacen('\r', "x", 1));
        assert!(later.iter().any(|k| k.code == 1072));
        assert_eq!(classes(script, &later), [""; 0]);
        let both = [answer(script), later].concat();
        assert_eq!(classes(script, &both), [""; 0]);
        // The port and the oracle can both have one SC1009 there.
        let script = "x=`(`\necho ${v#\\\r}\n";
        let mut oracle = answer(script);
        assert_eq!(classes(script, &oracle), ["upstream-false-parse-error"]);
        let twice = oracle
            .iter()
            .find(|k| k.code == 1009 && k.line == 1)
            .cloned();
        oracle.extend(twice);
        assert_eq!(classes(script, &oracle), [""; 0]);
    }

    /// SC1125 covers the carriage return, so it explains nothing.
    #[test]
    fn a_carriage_return_that_nobody_reports_is_no_false_parse_error() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let script = "# shellcheck disable=1072\necho $y\n# shellcheck disable=2034 ?\rb\n:\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 2154).cloned().collect();
        assert_eq!(codes(&port), [2148, 2154, 2086, 1125]);
        assert_eq!(oracle.len(), 3);
        assert!(sanctioned(script, "-", None, &port, &oracle, Some(&runner)).is_empty());
    }

    /// A class leaves out the findings of a refusal, and the SC1017 that a directive disables. They
    /// must still be what the oracle gives for the script, as many times.
    #[test]
    fn a_changed_report_of_a_refusal_is_a_divergence() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for (script, class) in [
            (
                "#shellcheck disable=all\r\n<<'EOF'\r\nEOF\r",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/bash\n# shellcheck disable=1017\r\ncat <<'E'\r\nE\r\necho $u\r\n",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/bash\ncat <<'a'b\n$x\nab\necho $u\n",
                "upstream-false-parse-error",
            ),
            (
                "#!/bin/zsh\r\n# shellcheck disable=SC1017\r\necho $x\r\n",
                "added-dialect",
            ),
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert!(!oracle.is_empty(), "{script:?}");
            let classes = |oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, &port, oracle, Some(&runner)))
            };
            assert_eq!(classes(&oracle), [class], "{script:?}");
            for (index, found) in oracle.iter().enumerate() {
                let with = |changed: &[CommentKey]| {
                    let mut oracle = oracle.clone();
                    oracle.splice(index..=index, changed.iter().cloned());
                    oracle
                };
                let changes = [
                    with(&[]),
                    with(&[found.clone(), found.clone()]),
                    with(&[CommentKey {
                        end_column: found.end_column + 1,
                        ..found.clone()
                    }]),
                    with(&[CommentKey {
                        level: "info".into(),
                        ..found.clone()
                    }]),
                    with(&[CommentKey {
                        message: "Another.".into(),
                        ..found.clone()
                    }]),
                ];
                for changed in changes.iter().filter(|c| **c != oracle && **c != port) {
                    assert_eq!(classes(changed), [""; 0], "{script:?}: {changed:?}");
                }
            }
        }
    }

    #[test]
    fn the_refused_body_of_an_added_dialect_can_follow_carriage_returns() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "#!/bin/zsh\r\n\r\necho $x\r\n",
            // ShellCheck reports the first one although the directive takes it out of the floor.
            "#!/bin/zsh\r\n# shellcheck disable=SC1017\r\necho $x\r\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert!(codes(&oracle).contains(&1017), "{script:?}");
            let classes = |oracle: &[CommentKey]| {
                ids(&sanctioned(script, "-", None, &port, oracle, Some(&runner)))
            };
            assert_eq!(classes(&oracle), ["added-dialect"], "{script:?}");
            let mut unrelated = oracle.clone();
            unrelated.push(key(9999));
            assert_eq!(classes(&unrelated), [] as [&str; 0], "{script:?}");
            let mut shifted = oracle;
            for finding in shifted.iter_mut().filter(|k| k.code == 1017) {
                finding.column -= 1;
            }
            assert_eq!(classes(&shifted), [] as [&str; 0], "{script:?}");
        }
    }
}
