//! SC9003: a script that bash refuses. The error of bash at the place of the finding is the evidence.

use super::dialects::shell_hint;
use super::lines::Lines;
use crate::CommentKey;
use crate::oracle::Oracle;

/// The port's findings without each SC9003 that the oracle lacks, that the port's own check finds
/// at that place, and that bash confirms there. `None` where none qualifies.
pub fn without_refusals(
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    _runner: Option<&Oracle>,
) -> Option<Vec<CommentKey>> {
    if !port.iter().any(|k| k.code == 9003 && !oracle.contains(k)) {
        return None;
    }
    let reported = crate::port_keys(script, filename, shell).ok()?;
    let is_added = |k: &&CommentKey| k.code == 9003 && !oracle.contains(k) && reported.contains(k);
    let added: Vec<_> = port.iter().filter(is_added).collect();
    // bash stops at a carriage return after `))`. Both tools report it, so the evidence for the
    // rest is the script without the one at the end of each line.
    let script = &script.replace("\r\n", "\n");
    let ours = where_bash_stops(script, &places_of(script, filename, shell), &added);
    let rest: Vec<_> = port.iter().filter(|k| !ours.contains(k)).cloned().collect();
    (rest.len() < port.len()).then_some(rest)
}

/// The first error of bash for a text, with its line.
fn first_error(text: &str) -> Option<(i64, String)> {
    let message = crate::syntax_errors::bash_refusal(text).ok().flatten()?;
    let (line, _) = message.strip_prefix("bash: line ")?.split_once(':')?;
    Some((line.parse().ok()?, message))
}

/// Whether bash gives `error` first for the text up to the end of `part`, and not for the text
/// up to its start: bash reads from the start, so the error is in that part.
fn arises_in(text: &str, error: &(i64, String), part: &std::ops::Range<usize>) -> bool {
    first_error(&text[..part.start]).as_ref() != Some(error)
        && first_error(&text[..part.end]).as_ref() == Some(error)
}

/// The findings that bash confirms: those of [`first_errors_in`] for the script, and for each
/// assignment that is a word of a command. Bash reads `declare a=([k]=(1))` without an error and
/// refuses the assignment when the command runs, so the evidence for a finding in such a word is
/// the script with spaces for all but that word.
fn where_bash_stops<'key>(
    script: &str,
    places: &Places,
    findings: &[&'key CommentKey],
) -> Vec<&'key CommentKey> {
    let lines = Lines::of(script);
    let place = |k: &CommentKey| {
        Some(lines.byte_at(k.line, k.column)?..lines.byte_at(k.end_line, k.end_column)?)
    };
    let located: Vec<_> = findings
        .iter()
        .filter_map(|k| Some((place(k)?, *k)))
        .collect();
    let mut confirmed = first_errors_in(script, places, located.clone());
    for word in &places.assigned_words {
        let is_open = |(at, k): &(std::ops::Range<usize>, &CommentKey)| {
            word.start <= at.start && at.end <= word.end && !confirmed.contains(k)
        };
        let inside: Vec<_> = located.iter().filter(|f| is_open(f)).cloned().collect();
        if inside.is_empty() {
            continue;
        }
        let alone = with_spaces_for(script, &(word.end..script.len()));
        let alone = with_spaces_for(&alone, &(0..word.start));
        confirmed.extend(first_errors_in(&alone, places, inside));
    }
    confirmed
}

/// The findings in whose text bash gives its first error. Bash stops there and names a line and
/// no column, so the evidence is the script cut off at the end of the finding, which gives the
/// same error, and cut off at its start, which does not. Where bash needs the word after the
/// finding, as after `time`, the cuts are at the end and the start of that word, and the error
/// must change when the finding is taken out. The line that bash names is one of the finding, or
/// the one of the next word, where only line continuations stand between the two.
///
/// To reach the next finding, bash reads the script again with `:` in place of what it refused.
/// An error that is no finding's goes the same way, with the smallest command around it.
fn first_errors_in<'key>(
    script: &str,
    places: &Places,
    mut pending: Vec<(std::ops::Range<usize>, &'key CommentKey)>,
) -> Vec<&'key CommentKey> {
    let commands = &places.commands;
    pending.sort_by_key(|(at, _)| (at.start, at.end));
    let around = |at: &std::ops::Range<usize>| {
        let mut around: Vec<_> = commands
            .iter()
            .filter(|c| c.start <= at.start && at.end <= c.end)
            .collect();
        around.sort_by_key(|c| c.len());
        around
    };
    let mut text = script.to_string();
    let mut confirmed = Vec::new();
    // Each round confirms a finding or takes a command out.
    for _ in 0..=pending.len() + commands.len() {
        if pending.is_empty() {
            break;
        }
        let Some(error) = first_error(&text) else {
            break;
        };
        // Bash read the lines before the error. It names the line of the word where it stops, and
        // after `time \` that word is on the next line.
        let last_line = |at: &std::ops::Range<usize>, k: &CommentKey| {
            k.end_line + next_word(&text, at.end).map_or(0, |(_, lines)| lines)
        };
        pending.retain(|(at, k)| last_line(at, k) >= error.0);
        let is_on_the_line = |k: &CommentKey| (k.line..=k.end_line).contains(&error.0);
        let is_up_to_the_next_word = |at: &std::ops::Range<usize>, k: &CommentKey| {
            (k.line..=last_line(at, k)).contains(&error.0)
        };
        // The error can be that of the next word alone, and then it stays when the finding is
        // out. At a later word it is no error of the finding, though it changes: without its `if`,
        // bash stops at the `then`.
        let needs_the_next_word = |at: &std::ops::Range<usize>| {
            let Some((word, _)) = next_word(&text, at.end) else {
                return false;
            };
            let without = [with_a_colon_for(&text, at), with_spaces_for(&text, at)];
            around(at).iter().any(|command| word.start < command.end)
                && arises_in(&text, &error, &word)
                && without
                    .iter()
                    .any(|text| first_error(text).as_ref() != Some(&error))
        };
        let found = pending
            .iter()
            .position(|(at, k)| is_on_the_line(k) && arises_in(&text, &error, at))
            .or_else(|| {
                pending
                    .iter()
                    .position(|(at, k)| is_up_to_the_next_word(at, k) && needs_the_next_word(at))
            });
        let out = if let Some(found) = found {
            let (at, finding) = pending.remove(found);
            confirmed.push(finding);
            let command = around(&at).into_iter().next();
            let end = command.map_or(text.len(), |c| c.end);
            // The finding is at the `(` of an array inside another. Bash refuses all of it.
            let whole = |array: &&std::ops::Range<usize>| array.start == at.start;
            let array = places.arrays.iter().find(whole);
            let refused = array
                .filter(|array| array.end <= end)
                .unwrap_or(&at)
                .clone();
            // What bash says next must not come from what is left of the refused text.
            let repaired = with_a_colon_for(&text, &refused);
            let next = pending.iter().map(|(next, _)| next.start);
            let up_to = next
                .filter(|start| (refused.end..end).contains(start))
                .min();
            let is_left = first_error(&repaired)
                .is_some_and(|after| first_error(&repaired[..up_to.unwrap_or(end)]) == Some(after));
            match (is_left, command) {
                (false, _) => refused,
                (true, Some(command)) => command.clone(),
                (true, None) => break,
            }
        } else {
            // The error is no finding's. Bash read the findings before it.
            pending.retain(|(at, k)| {
                !is_up_to_the_next_word(at, k)
                    || first_error(&text[..at.start]).as_ref() == Some(&error)
            });
            if pending.is_empty() {
                break;
            }
            let Some(command) = command_of_the_error(&text, &error, commands) else {
                break;
            };
            command.clone()
        };
        if out.is_empty() {
            break;
        }
        text = with_a_colon_for(&text, &out);
        pending.retain(|(at, _)| at.end <= out.start || out.end <= at.start);
    }
    confirmed
}

/// The word or the operator that bash reads next from `start` on, and how many lines the line
/// continuations before it join to the one of `start`. `None` where the line ends first.
fn next_word(text: &str, start: usize) -> Option<(std::ops::Range<usize>, i64)> {
    let mut start = start;
    let mut lines = 0;
    let rest = loop {
        let rest = text.get(start..)?;
        if rest.starts_with([' ', '\t']) {
            start += 1;
        } else if rest.starts_with("\\\n") {
            start += 2;
            lines += 1;
        } else {
            break rest;
        }
    };
    let is_in_an_operator = |c: char| "|&;()<>".contains(c);
    let is_an_operator = rest.starts_with(is_in_an_operator);
    let is_past_it = |(at, c): (usize, char)| {
        c.is_ascii_whitespace()
            || is_in_an_operator(c) != is_an_operator
            || rest[at..].starts_with("\\\n")
    };
    let length = rest
        .char_indices()
        .find(|next| is_past_it(*next))
        .map_or(rest.len(), |(at, _)| at);
    (length > 0).then_some((start..start + length, lines))
}

/// The smallest command in whose text bash gives `error`. The ends of the commands are in the
/// order of the script, so half of them go with each question to bash.
fn command_of_the_error<'command>(
    text: &str,
    error: &(i64, String),
    commands: &'command [std::ops::Range<usize>],
) -> Option<&'command std::ops::Range<usize>> {
    let mut ends: Vec<usize> = commands.iter().map(|c| c.end).collect();
    ends.sort_unstable();
    ends.dedup();
    let before = ends.partition_point(|end| first_error(&text[..*end]).as_ref() != Some(error));
    let end = *ends.get(before)?;
    let mut around: Vec<_> = commands
        .iter()
        .filter(|c| c.start < end && end <= c.end)
        .collect();
    around.sort_by_key(|c| c.len());
    around
        .into_iter()
        .find(|c| first_error(&text[..c.start]).as_ref() != Some(error))
}

/// The text with spaces in place of a part of it. Each character keeps its bytes and each line
/// its number. A line continuation stays one: what follows it is not at the start of a line.
fn with_spaces_for(text: &str, part: &std::ops::Range<usize>) -> String {
    let mut blanked = String::with_capacity(part.len());
    let mut characters = text[part.clone()].chars();
    while let Some(c) = characters.next() {
        // A `\` escapes the character after it, which can be another `\`.
        let escaped = (c == '\\').then(|| characters.next()).flatten();
        match (c, escaped) {
            (_, Some('\n')) => blanked.push_str("\\\n"),
            ('\n', _) => blanked.push('\n'),
            _ => {
                let bytes = c.len_utf8() + escaped.map_or(0, char::len_utf8);
                blanked.push_str(&" ".repeat(bytes));
            }
        }
    }
    let mut text = text.to_string();
    text.replace_range(part.clone(), &blanked);
    text
}

/// As [`with_spaces_for`], with `:` for the first character: a command that does nothing.
fn with_a_colon_for(text: &str, part: &std::ops::Range<usize>) -> String {
    let mut text = with_spaces_for(text, part);
    if !text[part.clone()].starts_with('\n') && !part.is_empty() {
        text.replace_range(part.start..=part.start, ":");
    }
    text
}

/// Where the port reads commands in a script, and assignments among their words.
#[derive(Default)]
struct Places {
    /// Each command of a list: a pipeline with what negates it, joins it to others with `&&` and
    /// `||`, or puts it in the background.
    commands: Vec<std::ops::Range<usize>>,
    /// Each assignment that is a word of a command, as after `declare`.
    assigned_words: Vec<std::ops::Range<usize>>,
    /// Each array, from its `(` to its `)`, as the port read it: with what is quoted, substituted
    /// or commented inside it.
    arrays: Vec<std::ops::Range<usize>>,
}

fn places_of(script: &str, filename: &str, shell: Option<&str>) -> Places {
    use rshellcheck_core::script::tree::InnerToken;
    let parsed = rshellcheck_core::script::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let lines = Lines::of(script);
    let place = |token: &rshellcheck_core::script::tree::Token| {
        let (from, to) = parsed.positions.get(&token.id())?;
        Some(lines.byte_of(from)?..lines.byte_of(to)?)
    };
    let mut places = Places::default();
    let Some(root) = &parsed.root else {
        return places;
    };
    // The text of each open token with what is inside it: the position of `a && b` is that of
    // its `&&`. A token closes after all inside it, so one walk does.
    let open = std::cell::RefCell::new(Vec::<Option<std::ops::Range<usize>>>::new());
    let words = std::cell::RefCell::new(std::collections::HashSet::new());
    root.visit_stack(
        &mut |token| {
            open.borrow_mut().push(place(token));
            if let InnerToken::T_SimpleCommand { words: of_it, .. } = &*token.inner {
                let is_assigned = |w: &&rshellcheck_core::script::tree::Token| {
                    matches!(&*w.inner, InnerToken::T_Assignment { .. })
                };
                let assigned = of_it.iter().filter(is_assigned);
                words
                    .borrow_mut()
                    .extend(assigned.map(rshellcheck_core::script::tree::Token::id));
            }
        },
        &mut |token| {
            let mut open = open.borrow_mut();
            let Some(span) = open.pop().flatten() else {
                return;
            };
            if let Some(outer) = open.last_mut() {
                let so_far = outer.get_or_insert(span.clone());
                *so_far = so_far.start.min(span.start)..so_far.end.max(span.end);
            }
            if matches!(&*token.inner, InnerToken::T_Array(_)) && !span.is_empty() {
                places.arrays.push(span.clone());
            }
            let is_a_command = matches!(
                &*token.inner,
                InnerToken::T_Pipeline { .. }
                    | InnerToken::T_Banged(_)
                    | InnerToken::T_AndIf { .. }
                    | InnerToken::T_OrIf { .. }
                    | InnerToken::T_Backgrounded(_)
            );
            let of_its_kind = if is_a_command {
                &mut places.commands
            } else if words.borrow().contains(&token.id()) {
                &mut places.assigned_words
            } else {
                return;
            };
            of_its_kind.extend((!span.is_empty()).then_some(span));
        },
    );
    places
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::codes;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;

    #[test]
    fn a_script_that_bash_refuses_is_sanctioned() {
        let script = "a | then b\nc=(1 (2))\n";
        let shell = Some("bash");
        let port = crate::port_keys(script, "-", shell).expect("port");
        assert_eq!(port.iter().filter(|k| k.code == 9003).count(), 2);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
            ["refused-by-bash"]
        );
        for change in [
            |keys: &mut Vec<CommentKey>| keys.push(key(9999)),
            |keys: &mut Vec<CommentKey>| keys.push(key(9003)),
            |keys: &mut Vec<CommentKey>| {
                keys.iter_mut()
                    .filter(|k| k.code == 9003)
                    .for_each(|k| k.column += 1);
            },
        ] {
            let mut changed = port.clone();
            change(&mut changed);
            assert!(sanctioned(script, "-", shell, &changed, &oracle, None).is_empty());
        }
        assert!(sanctioned(script, "-", Some("ksh"), &port, &oracle, None).is_empty());
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), oracle);
    }

    #[test]
    fn a_carriage_return_does_not_hide_what_bash_refuses() {
        // Bash refuses the first line only for its carriage return, which both tools report.
        let script = "((x))\r\na | then b\r\n";
        let shell = Some("bash");
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 1: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        assert_eq!(codes(&port).iter().filter(|c| **c == 9003).count(), 1);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        let classes =
            |port: &[CommentKey]| ids(&sanctioned(script, "-", shell, port, &oracle, None));
        assert_eq!(classes(&port), ["refused-by-bash"]);
        let mut unrelated = port.clone();
        unrelated.push(key(9999));
        assert_eq!(classes(&unrelated), [] as [&str; 0]);
        let mut shifted = port;
        for finding in shifted.iter_mut().filter(|k| k.code == 9003) {
            finding.column += 1;
        }
        assert_eq!(classes(&shifted), [] as [&str; 0]);
    }

    #[test]
    fn an_sc9003_needs_an_error_of_bash_at_its_place() {
        let shell = Some("bash");
        // Bash reads the first line and refuses the second.
        let script = "a | b\nx=( (1 2) )\ny | then\n";
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 2: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        let refusals: Vec<_> = port.iter().filter(|k| k.code == 9003).collect();
        assert_eq!(refusals.iter().map(|k| k.line).collect::<Vec<_>>(), [2, 3]);
        let places = places_of(script, "-", shell);
        assert_eq!(where_bash_stops(script, &places, &refusals), refusals);
        // The same finding on the line that bash reads.
        let elsewhere = CommentKey {
            line: 1,
            end_line: 1,
            ..refusals[0].clone()
        };
        let none = [&elsewhere; 0];
        assert_eq!(where_bash_stops(script, &places, &[&elsewhere]), none);
        let all = [&elsewhere, refusals[0], refusals[1]];
        assert_eq!(where_bash_stops(script, &places, &all), refusals);
        // Bash gives no error for the first line alone.
        let message = crate::syntax_errors::bash_refusal("a | b\n").expect("bash runs");
        assert_eq!(message, None);
        let places = places_of("a | b\n", "-", shell);
        assert_eq!(where_bash_stops("a | b\n", &places, &[&elsewhere]), none);
    }

    #[test]
    fn each_sc9003_of_a_function_has_the_error_of_its_own_command() {
        let script = "f() {\n  a | then b\n  c | done\n}\n";
        let shell = Some("bash");
        // Bash stops at the first of the two.
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 2: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        let lines: Vec<_> = port
            .iter()
            .filter(|k| k.code == 9003)
            .map(|k| k.line)
            .collect();
        assert_eq!(lines, [2, 3]);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
            ["refused-by-bash"]
        );
    }

    #[test]
    fn several_sc9003_in_one_command_each_have_an_error_of_bash() {
        let script = "a=(\n  (1 2)\n  x\n  (3 4)\n)\nb=( (5) (6) ) c=$(d | done)\n";
        let shell = Some("bash");
        // Bash stops at the first of the five.
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 2: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        let refusals: Vec<_> = port.iter().filter(|k| k.code == 9003).collect();
        let places_of_them: Vec<_> = refusals.iter().map(|k| (k.line, k.column)).collect();
        assert_eq!(places_of_them, [(2, 3), (4, 3), (6, 5), (6, 9), (6, 23)]);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
            ["refused-by-bash"]
        );
        // The same finding at the `x`, which bash reads between two that it refuses.
        let between = CommentKey {
            line: 3,
            end_line: 3,
            ..refusals[0].clone()
        };
        let places = places_of(script, "-", shell);
        let mut all = refusals.clone();
        all.push(&between);
        assert_eq!(where_bash_stops(script, &places, &all), refusals);
    }

    #[test]
    fn a_quoted_parenthesis_does_not_end_a_nested_array() {
        let shell = Some("bash");
        let quoted = ["(')')", "('(')", r#"(")")"#, r"(\))", r"(\()", r"($'\')')"];
        // A substitution inside a quote, and a comment that ends at the line.
        let read_by_the_parser = [r#"( "$(echo ")")" )"#, "(1 # )\n)", "(`echo ')'`)"];
        for first in quoted.into_iter().chain(read_by_the_parser) {
            let script = format!("a=( {first} (2) )\n");
            let port = crate::port_keys(&script, "-", shell).expect("port");
            let refusals = port.iter().filter(|k| k.code == 9003).count();
            assert_eq!(refusals, 2, "{script}");
            let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
            assert_eq!(
                ids(&sanctioned(&script, "-", shell, &port, &oracle, None)),
                ["refused-by-bash"],
                "{script}"
            );
        }
    }

    #[test]
    fn an_array_ends_where_the_port_read_its_end() {
        let script = "a=( (')') (\"$(echo \")\")\" 2) (3 # )\n) )\n";
        let arrays = places_of(script, "-", Some("bash")).arrays;
        let texts: Vec<_> = arrays.iter().map(|array| &script[array.clone()]).collect();
        assert_eq!(
            texts,
            [
                "(')')",
                "(\"$(echo \")\")\" 2)",
                "(3 # )\n)",
                &script[2..script.len() - 1]
            ]
        );
    }

    #[test]
    fn an_error_of_bash_that_is_no_finding_does_not_hide_the_next_sc9003() {
        // Both tools give SC1036 for the first line, where bash stops.
        let script = "x=(a=(1))\nb=(1 (2 3))\n";
        let shell = Some("bash");
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 1: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        let lines: Vec<_> = port.iter().map(|k| (k.code, k.line)).collect();
        assert_eq!(lines, [(2034, 1), (1036, 1), (2034, 2), (9003, 2)]);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
            ["refused-by-bash"]
        );
        // The class gets one pass: what it leaves is a divergence.
        let mut twice = port;
        twice.push(key(9003));
        assert!(sanctioned(script, "-", shell, &twice, &oracle, None).is_empty());
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), oracle);
    }

    /// Bash names a line. An error on the line of a finding is not yet an error of that finding.
    #[test]
    fn an_error_of_bash_beside_an_sc9003_does_not_confirm_it() {
        let shell = Some("bash");
        let at = |line: i64, column: i64, end_line: i64, end_column: i64| CommentKey {
            line,
            column,
            end_line,
            end_column,
            ..key(9003)
        };
        let confirmed = |script: &str, findings: &[&CommentKey]| -> Vec<CommentKey> {
            let places = places_of(script, "-", shell);
            let confirmed = where_bash_stops(script, &places, findings);
            confirmed.into_iter().cloned().collect()
        };
        // Bash accepts the `if` and refuses the array after it, on the line where `then` ends.
        let script = "i\\\nf true; th\\\nen echo ok; fi; x=( (1 2) )\n";
        let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 3: ")));
        assert_eq!(confirmed(script, &[&at(2, 9, 3, 3)]), []);
        // A word before the refused text and one after it, in other commands and in its own.
        let array = at(1, 12, 1, 13);
        for script in [
            "a | b; x=( (1 2) ); c | d\n",
            "x=( a   b  (1 2)    c   d )\n",
        ] {
            let (before, after) = (at(1, 5, 1, 6), at(1, 25, 1, 26));
            assert_eq!(
                confirmed(script, &[&before, &array, &after]),
                std::slice::from_ref(&array),
                "{script}"
            );
            assert_eq!(confirmed(script, &[&before, &after]), [], "{script}");
        }
        // Two commands on one line each have their own error.
        let both = [at(1, 5, 1, 6), at(1, 16, 1, 17)];
        let script = "x=( (1) ); y=( (2) )\n";
        assert_eq!(confirmed(script, &[&both[0], &both[1]]), both);
        assert_eq!(confirmed(script, &[&both[1]]), [both[1].clone()]);
    }

    /// Bash names the line of the word where it stops. After `time \` that word is on the next
    /// line, and the finding is on the one before.
    #[test]
    fn an_sc9003_before_a_line_continuation_has_the_error_of_the_next_line() {
        let shell = Some("bash");
        for (script, line, refused) in [
            ("time \\\n|| a\n", 2, 1),
            ("time \t\\\n   \\\n  | a\n", 3, 1),
            ("{ time \\\n|| a; }\n", 2, 1),
            ("( time \\\n)\n", 2, 1),
            // The array is on the line that bash names, and has the next error.
            ("time \\\n|| x=( (1) )\n", 2, 2),
            // Without a blank before it, the continuation is in the text of the finding.
            ("time\\\n|| a\n", 2, 1),
            ("{ time\\\n\\\n| a; }\n", 3, 1),
            ("ti\\\nme \\\n&& a\n", 3, 1),
            ("time\\\n|| x=( (1) )\n", 2, 2),
        ] {
            let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
            let on_the_line = format!("bash: line {line}: ");
            assert!(
                message.is_some_and(|message| message.starts_with(&on_the_line)),
                "{script}"
            );
            let port = crate::port_keys(script, "-", shell).expect("port");
            let refusals: Vec<_> = port.iter().filter(|k| k.code == 9003).collect();
            assert_eq!(refusals.len(), refused, "{script}");
            assert_eq!(refusals[0].line, 1, "{script}");
            let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
            assert_eq!(
                ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
                ["refused-by-bash"],
                "{script}"
            );
            let mut shifted = port.clone();
            let moved = shifted.iter_mut().filter(|k| k.code == 9003);
            moved.for_each(|k| k.column += 1);
            assert!(
                sanctioned(script, "-", shell, &shifted, &oracle, None).is_empty(),
                "{script}"
            );
            let mut unrelated = port.clone();
            unrelated.push(key(9999));
            assert!(
                sanctioned(script, "-", shell, &unrelated, &oracle, None).is_empty(),
                "{script}"
            );
        }
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let (comments, _) = runner
            .check_one("time \\\n|| a\n", shell)
            .expect("oracle runs");
        assert_eq!(crate::oracle_keys(&comments), []);
    }

    /// A line continuation joins the finding to the next word only. An error of bash on a line
    /// that the finding's command reaches is not yet an error of that finding.
    #[test]
    fn an_sc9003_on_an_earlier_line_of_a_command_has_no_error_of_a_later_line() {
        let shell = Some("bash");
        let at = |line: i64, column: i64, end_column: i64| CommentKey {
            line,
            column,
            end_line: line,
            end_column,
            ..key(9003)
        };
        let confirmed = |script: &str, findings: &[&CommentKey]| -> Vec<CommentKey> {
            let places = places_of(script, "-", shell);
            assert!(!places.commands.is_empty(), "{script}");
            let confirmed = where_bash_stops(script, &places, findings);
            confirmed.into_iter().cloned().collect()
        };
        let first_error_of = |script: &str| {
            let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
            message.expect("bash refuses")
        };
        // The error of the `then` stays when `time` is out. The finding at `time` is not its cause.
        let script = "time \\\na | then b\n";
        assert!(first_error_of(script).starts_with("bash: line 2: "));
        let (time, then) = (at(1, 1, 5), at(2, 5, 9));
        assert_eq!(confirmed(script, &[&time]), []);
        assert_eq!(confirmed(script, &[&time, &then]), [then]);
        // The `if` goes on to the line of the error, and without the `if` bash stops at `then`.
        // Bash read the first line all the same.
        for script in [
            "if true; then\n  x=( (1 2) )\nfi\n",
            // The continuation is not at the finding.
            "if true; then \\\n  x=( (1 2) )\nfi\n",
            "if \\\n true; then\n  x=( (1 2) )\nfi\n",
        ] {
            let line = if script.starts_with("if \\") { 3 } else { 2 };
            let on_the_line = format!("bash: line {line}: syntax error near unexpected token `('");
            assert_eq!(first_error_of(script), on_the_line, "{script}");
            let without_the_if = first_error_of(&script.replacen("if", ": ", 1));
            assert!(without_the_if.ends_with("`then'"), "{script}");
            let (keyword, array) = (at(1, 1, 3), at(line, 7, 8));
            assert_eq!(confirmed(script, &[&keyword]), [], "{script}");
            assert_eq!(confirmed(script, &[&keyword, &array]), [array], "{script}");
        }
        // The command of the finding ends on its line.
        let script = "time a\nb | then c\n";
        assert!(first_error_of(script).starts_with("bash: line 2: "));
        assert_eq!(confirmed(script, &[&at(1, 1, 5)]), []);
    }

    /// With the finding taken out, bash often stops at another word. So the error counts only at
    /// the next word: one of a later word is not an error of the finding, on whatever line.
    #[test]
    fn an_sc9003_before_other_words_has_no_error_of_a_later_word() {
        let shell = Some("bash");
        for (script, (column, end_line, end_column), stop) in [
            ("if \\\ntrue; then x=( (1 2) ); fi\n", (1, 1, 3), (2, "(")),
            ("while \\\ntrue; do x=( (1) ); done\n", (1, 1, 6), (2, "(")),
            ("case \\\nx in a) x=( (1) );; esac\n", (1, 1, 5), (2, "(")),
            ("for \\\ni in 1; do x=( (1) ); done\n", (1, 1, 4), (2, "(")),
            ("a \\\n|| in b\n", (1, 1, 2), (2, "in")),
            ("a \\\n||in b\n", (1, 1, 2), (2, "in")),
            ("( a \\\n; b; in c )\n", (3, 1, 4), (2, "in")),
            ("{ a \\\n; in b; }\n", (3, 1, 4), (2, "in")),
            // The continuation is in the text of the finding.
            ("if\\\n true; then x=( (1 2) ); fi\n", (1, 2, 1), (2, "(")),
            // All on one line.
            ("if true; then x=( (1 2) ); fi\n", (1, 1, 3), (1, "(")),
            ("a || in b\n", (1, 1, 2), (1, "in")),
        ] {
            let (line, word) = stop;
            let message = crate::syntax_errors::bash_refusal(script).expect("bash runs");
            let expected =
                format!("bash: line {line}: syntax error near unexpected token `{word}'");
            assert_eq!(message, Some(expected), "{script}");
            let finding = CommentKey {
                column,
                end_line,
                end_column,
                ..key(9003)
            };
            let places = places_of(script, "-", shell);
            assert!(!places.commands.is_empty(), "{script}");
            let none = [&finding; 0];
            assert_eq!(
                where_bash_stops(script, &places, &[&finding]),
                none,
                "{script}"
            );
        }
    }

    #[test]
    fn a_part_that_is_out_keeps_its_line_continuations() {
        for (text, spaces) in [
            ("time\\\n|| a", "    \\\n|| a"),
            ("a\\\n\\\nb|| a", " \\\n\\\n || a"),
            // The first backslash escapes the second, and the line ends.
            ("a\\\\\n|| a", "   \n|| a"),
            ("\u{e9}\\\u{e9}\n|| a", "     \n|| a"),
        ] {
            let part = 0..text.find('|').expect("an operator");
            assert_eq!(with_spaces_for(text, &part), spaces);
            let with_a_colon = format!(":{}", &spaces[1..]);
            assert_eq!(with_a_colon_for(text, &part), with_a_colon);
        }
    }

    #[test]
    fn the_next_word_ends_at_a_blank_an_operator_or_a_line_continuation() {
        for (text, expected) in [
            (" || a", Some((1..3, 0))),
            ("||in b", Some((0..2, 0))),
            (" \\\n\t\\\nab|c", Some((6..8, 2))),
            ("a\\\nb", Some((0..1, 0))),
            (")\n", Some((0..1, 0))),
            (" \nb", None),
            (" \\\n", None),
        ] {
            assert_eq!(next_word(text, 0), expected, "{text}");
        }
    }

    /// Bash reads an assignment after `declare` when the command runs.
    #[test]
    fn a_nested_array_after_declare_has_the_error_of_the_assignment_alone() {
        let script = "echo\ndeclare -A a=( [j]=x [k]=(1 2) )\n";
        let shell = Some("bash");
        assert_eq!(crate::syntax_errors::bash_refusal(script), Ok(None));
        let alone = "    \n           a=( [j]=x [k]=(1 2) )\n";
        let message = crate::syntax_errors::bash_refusal(alone).expect("bash runs");
        assert!(message.is_some_and(|message| message.starts_with("bash: line 2: ")));
        let port = crate::port_keys(script, "-", shell).expect("port");
        let refusals: Vec<_> = port.iter().filter(|k| k.code == 9003).collect();
        let places_of_them: Vec<_> = refusals.iter().map(|k| (k.line, k.column)).collect();
        assert_eq!(places_of_them, [(2, 26)]);
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_eq!(
            ids(&sanctioned(script, "-", shell, &port, &oracle, None)),
            ["refused-by-bash"]
        );
        // The same finding at the `x`, which bash takes in the assignment alone too.
        let accepted = CommentKey {
            column: 20,
            end_column: 21,
            ..refusals[0].clone()
        };
        let places = places_of(script, "-", shell);
        let all = [&accepted, refusals[0]];
        assert_eq!(where_bash_stops(script, &places, &all), refusals);
        let none = [&accepted; 0];
        assert_eq!(where_bash_stops(script, &places, &[&accepted]), none);
        let mut shifted = port.clone();
        let moved = shifted.iter_mut().filter(|k| k.code == 9003);
        moved.for_each(|k| k.column += 1);
        assert!(sanctioned(script, "-", shell, &shifted, &oracle, None).is_empty());
    }

    #[test]
    fn a_shell_directive_selects_bash_for_a_refusal() {
        let script = "#!/bin/sh\n# shellcheck shell=bash\na | then b\n";
        let port = crate::port_keys(script, "-", None).expect("port");
        let oracle: Vec<_> = port.iter().filter(|k| k.code != 9003).cloned().collect();
        assert_ne!(port, oracle);
        assert_eq!(
            ids(&sanctioned(script, "-", None, &port, &oracle, None)),
            ["refused-by-bash"]
        );
    }

    #[test]
    fn an_sc9003_on_a_script_that_bash_accepts_is_a_divergence() {
        let script = "a | b\n";
        let oracle = crate::port_keys(script, "-", Some("bash")).expect("port");
        let mut port = oracle.clone();
        port.push(key(9003));
        assert!(sanctioned(script, "-", Some("bash"), &port, &oracle, None).is_empty());
    }
}
