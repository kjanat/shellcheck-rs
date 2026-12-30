//! What the oracle misreads in arithmetic: another spelling of it is the evidence.

use super::spellings::Edit;
use super::spellings::Place;
use super::spellings::Span;
use super::spellings::Spelling;
use rshellcheck_core::script::tree::Token;

/// `a ? (b = 1) : c` for `a ? b = 1 : c`, `""a${n}` for `a${n}`, and `${n}b$((i))` for `${n}b[i]`.
pub fn arithmetic_for_upstream(
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::script::tree::InnerToken;
    let spelling = |token: &Token, probe: &str, edits: fn(Place, Place) -> Vec<Edit>| {
        span(token).map(|(start, end)| Spelling {
            probe: probe.to_string(),
            edits: edits(start, end),
            advice: &[],
            place: (start, end),
            loses: Vec::new(),
            follow: &[],
        })
    };
    match &*token.inner {
        InnerToken::TA_Trinary { then, .. } => {
            let InnerToken::TA_Sequence(list) = &*then.inner else {
                return Vec::new();
            };
            let Some(probe) = probe_of_the_middle(list) else {
                return vec![None];
            };
            let in_parentheses = |start, end| {
                vec![
                    Edit::new(start, "", "("),
                    Edit::new(end, "", ")").closing(start, 1),
                ]
            };
            vec![spelling(then, &probe, in_parentheses)]
        }
        InnerToken::TA_Expansion(pieces) => {
            let is_name = |piece: &&Token| {
                matches!(&*piece.inner, InnerToken::T_Literal(text)
                    if text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'))
            };
            let name = pieces.first().filter(|_| pieces.len() > 1).filter(is_name);
            let probe = "n=b; ((a${n} = 2)); [ $ab = 2 ]\n";
            let name = name
                .map(|name| spelling(name, probe, |start, _| vec![Edit::before(start, "\"\"")]));
            let is_index = |piece: &&Token| matches!(&*piece.inner, InnerToken::TA_Sequence(_));
            let probe = "n=a; ((${n}b[1] = 2)); [ ${ab[1]} = 2 ]\n";
            let expanded = |start, end: Place| {
                vec![
                    Edit::new(start, "[", "$(("),
                    Edit::new((end.0, end.1 - 1), "]", "))").closing(start, 1),
                ]
            };
            let before = std::iter::once(None).chain(pieces.iter().map(Some));
            let indices = before.zip(pieces).filter(|(_, piece)| is_index(piece));
            let index = |(before, index): (Option<&Token>, &Token)| {
                let mut spelling = spelling(index, probe, expanded)?;
                // Both tools give SC1087 for `$n[i]`, and none for `$n$((i))`.
                let start_of = |token: &Token| span(token).map(|(start, _)| start);
                let written = before.and_then(start_of).map(|start| (1087, start));
                spelling.loses.extend(written);
                // An index in an index is alone in `$((i))`.
                index.visit_preorder(&mut |inner| {
                    if matches!(&*inner.inner, InnerToken::TA_Variable { indices, .. } if !indices.is_empty())
                    {
                        spelling.loses.extend(start_of(inner).map(|start| (9006, start)));
                    }
                });
                Some(spelling)
            };
            name.into_iter().chain(indices.map(index)).collect()
        }
        _ => Vec::new(),
    }
}

/// A script that assigns to each operand that `1 ? a = b = 2, c = 3 : 4` assigns to, each in the
/// middle of a `?:` of its own. The shell takes only a variable there. `None` for an operand that
/// the port should not read there.
fn probe_of_the_middle(list: &[Token]) -> Option<String> {
    use rshellcheck_core::script::tree::InnerToken;
    let comma = if list.len() == 1 { "" } else { "3, " };
    let mut tests = vec![format!("[ \"$((1 ? {comma}2 : 4))\" = 2 ]")];
    for mut item in list {
        while let InnerToken::TA_Assignment { lhs, rhs, .. } = &*item.inner {
            if is_a_number(lhs) {
                // The shell takes no assignment to that anywhere, and SC9004 says so.
                item = rhs;
                continue;
            }
            let operand = operand_for_a_probe(lhs)?;
            tests.push(format!(
                "n=a && [ \"$((1 ? {comma}{operand} = 2 : 4))\" = 2 ]"
            ));
            item = rhs;
        }
    }
    // An error ends the shell, or the line and with it the script.
    Some(tests.join(" && ") + "\n")
}

/// Whether the left side of an assignment has nothing but digits.
fn is_a_number(operand: &Token) -> bool {
    let rshellcheck_core::script::tree::InnerToken::TA_Expansion(pieces) = &*operand.inner else {
        return false;
    };
    let is_of_digits = |piece: &Token| {
        rshellcheck_core::script::literals::get_literal_string(piece)
            .is_some_and(|text| text.chars().all(|c| c.is_ascii_digit()))
    };
    pieces.iter().all(is_of_digits)
}

/// The left side of an assignment, with `${n}` for each expansion in it and 1 for each index.
fn operand_for_a_probe(operand: &Token) -> Option<String> {
    use rshellcheck_core::script::tree::InnerToken;
    match &*operand.inner {
        InnerToken::TA_Variable { name, indices } => {
            Some(name_for_a_probe(name).to_string() + &"[1]".repeat(indices.len()))
        }
        InnerToken::TA_Expansion(pieces) => text_for_a_probe(pieces),
        _ => None,
    }
}

/// The variables that bash makes readonly.
pub const READONLY_IN_BASH: [&str; 6] = [
    "BASHOPTS",
    "BASH_VERSINFO",
    "EUID",
    "PPID",
    "SHELLOPTS",
    "UID",
];

/// Another name for a variable that is readonly, because a probe assigns to each one.
fn name_for_a_probe(name: &str) -> &str {
    if READONLY_IN_BASH.contains(&name) {
        "a"
    } else {
        name
    }
}

fn text_for_a_probe(pieces: &[Token]) -> Option<String> {
    use rshellcheck_core::script::tree::InnerToken;
    let texts = pieces.iter().map(|piece| match &*piece.inner {
        InnerToken::T_Literal(text) => Some(name_for_a_probe(text).to_string()),
        InnerToken::TA_Sequence(_) => Some("[1]".to_string()),
        InnerToken::T_DollarBraced { op, .. } => {
            let parameter = rshellcheck_core::script::literals::only_literal_string(op);
            // `${#a}` and `${#?}` are lengths, and `${#:+a}` is `$#` with an operator.
            let is_a_length = |of: &str| {
                of.chars().count() == 1
                    || of.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            };
            match parameter.as_str() {
                "?" | "$" | "#" => None,
                // Empty here, as in a script that started no background command.
                "!" => Some("${!}".to_string()),
                text if text.strip_prefix('#').is_some_and(is_a_length) => None,
                _ => Some("${n}".to_string()),
            }
        }
        InnerToken::T_DollarExpansion(_)
        | InnerToken::T_DollarBraceCommandExpansion { .. }
        | InnerToken::T_Backticked(_) => Some("${n}".to_string()),
        InnerToken::T_DoubleQuoted(text) | InnerToken::T_DollarDoubleQuoted(text) => {
            Some(format!("\"{}\"", text_for_a_probe(text)?))
        }
        _ => None,
    });
    texts.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::sanctioned;
    use crate::deviations::spellings::spellings;
    use crate::deviations::testing::assert_only_the_exact_findings_are_sanctioned;
    use crate::deviations::testing::both;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;

    /// The shell runs an assignment to the operand of the script. A fixed one says nothing of
    /// `1 ? 5 = 4 : 6`.
    #[test]
    fn the_probe_of_an_assignment_has_the_operand_of_the_script() {
        let probes = |shell: &str, operand: &str| {
            let script = format!(": \"$((1 ? {operand} = 4 : 5))\"\n");
            let found = spellings(&script, "-", Some(shell)).expect("the port reads it");
            found.into_iter().map(|s| s.probe).collect::<Vec<_>>()
        };
        let runs = |shell: &str, probe: &str| crate::shells::shell_parses(shell, &[], probe);
        for (shells, operand, tried) in [
            (["bash", "dash"].as_slice(), "a", &["a"][..]),
            (&["bash", "dash"], "${x}b", &["${n}b"]),
            (&["bash", "dash"], "a = b", &["a", "b"]),
            (&["bash", "dash"], "${x:-$y}", &["${n}"]),
            (&["bash", "dash"], "${?:+a}", &["${n}"]),
            (&["bash", "dash"], "${#:+a}", &["${n}"]),
            (&["bash", "dash"], "$!a", &["${!}a"]),
            (&["bash"], "\" a\"", &["\" a\""]),
            (&["bash", "dash"], "UID", &["a"]),
            (&["bash"], "\"PPID\"", &["\"a\""]),
            (&["bash"], "BASH_VERSINFO[0]", &["a[1]"]),
            (&["bash"], "a[x]", &["a[1]"]),
            (&["bash"], "${x}b[x]", &["${n}b[1]"]),
            (&["bash"], "\"a$x\"", &["\"a${n}\""]),
            (&["bash"], "3, a", &["a"]),
        ] {
            for shell in shells {
                let found = probes(shell, operand);
                let [probe, ..] = found.as_slice() else {
                    panic!("{shell}: {operand}");
                };
                for tried in tried {
                    assert!(probe.contains(&format!("{tried} = 2 : 4")), "{probe}");
                }
                assert_ne!(runs(shell, probe), Some(false), "{shell}: {probe}");
            }
        }
        // The port gives SC9004 for `5 = 4`, which the shell refuses. The probe says nothing of it.
        assert_eq!(probes("bash", "5"), ["[ \"$((1 ? 2 : 4))\" = 2 ]\n"]);
        for shell in ["bash", "dash"] {
            let refused = ": \"$((1 ? 5 = 2 : 4))\"\n";
            assert_ne!(runs(shell, refused), Some(true), "{shell}");
        }
        // The port has an error for these in a `?:`. Outside of one it reads them as ShellCheck does.
        for (operand, is_tried) in [
            ("(2 + 3)", false),
            ("a + b", false),
            ("$#", false),
            ("${#a}", false),
            ("${#?}", false),
            ("$!", true),
        ] {
            let script = format!(": \"$(({operand} = 4))\"\n");
            let parsed =
                rshellcheck_core::script::parser::parse_script_with("-", &script, true, None);
            let mut probe = None;
            parsed.root.expect("a tree").visit_preorder(&mut |token| {
                use rshellcheck_core::script::tree::InnerToken;
                if matches!(&*token.inner, InnerToken::TA_Assignment { .. }) {
                    probe = probe_of_the_middle(std::slice::from_ref(token));
                }
            });
            assert_eq!(probe.is_some(), is_tried, "{operand}");
            for (shell, probe) in ["bash", "dash"].into_iter().zip(probe.iter().cycle()) {
                assert_ne!(runs(shell, probe), Some(true), "{shell}: {probe}");
            }
        }
    }

    /// The parser reads `1 ? operand = 4 : 5` where the shell runs it, and stops where the shell
    /// does. The shells give the answers here, so the list of operands holds none.
    #[test]
    fn an_assignment_in_the_middle_is_read_where_the_shell_runs_it() {
        for operand in [
            "a",
            "\" a\"",
            "\" \"a",
            "\" \"$n",
            "\" $n\"",
            "\"  \"\" a\"",
            "\"\ta\"",
            "\"\na\"",
            "\"\\ta\"",
            "\" \"",
            "\" 1\"",
            "\" \"1",
            "$\" a\"",
            "\" ${n}\"",
            "\"\"a",
            "$!a",
            "$!\" a\"",
            "$(echo \" a\")",
            "${?:+a}",
            "${$:+a}",
            "${#:+a}",
            "${#:+ a}",
            "${#+a}",
            "${##}",
            "${#?}",
            "${#1}",
            "${#@}",
            "${#a}",
            "$#a",
            "(a)",
            "2",
            "${!:-a}",
            "\"${?:+a}\"",
            "\" ${?:+a}\"",
            "${?}",
            "${?#0}a",
            "${*:-a}",
            "\\ a",
            "\" \"$#",
            "\" \"`echo a`",
        ] {
            for shell in ["bash", "dash"] {
                let script = format!("n=a; [ \"$((1 ? {operand} = 4 : 5))\" = 4 ]\n");
                let keys = crate::port_keys(&script, "-", Some(shell)).expect("port");
                // SC9004 is for what the shell reads and refuses when it runs.
                let is_read = !keys
                    .iter()
                    .any(|key| [1072, 1102, 9004].contains(&key.code));
                if let Some(runs) = crate::shells::shell_parses(shell, &[], &script) {
                    assert_eq!(is_read, runs, "{shell}: {operand:?}");
                }
            }
        }
    }

    /// The oracle refuses some of these and reads the others as subshells. It answers for
    /// `${n}_list$((i))`, `""a${n}` and `a ? (b = 1) : c`.
    #[test]
    fn arithmetic_that_the_oracle_misreads_needs_its_answer_for_another_spelling() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "n=$1; ((${n}_list[x]=(i>=2?i:3)+1)); echo $x\n",
            "n=$1; ((${n}_list[$(echo $x) + 1]=$(echo $x))); echo $x\n",
            "n=$1; (( a${n} = x )); echo $x\n",
            "n=$1; echo $((a${n}[x] + x)) $x\n",
            "a=$1; echo $((a ? 3, b = x : x)) $b $x\n",
        ] {
            assert_only_the_exact_findings_are_sanctioned(&runner, "bash", script);
        }
        for script in [
            "a=$1; echo $((a ? b = $(echo $x) : $(echo $x))) $b $x\n",
            "a=$1; echo $((a ? a ? b = x : x : (1))) $b $x\n",
        ] {
            for shell in ["bash", "dash", "sh"] {
                assert_only_the_exact_findings_are_sanctioned(&runner, shell, script);
            }
        }
        // Bash refuses the index in an index when it runs this, and the spelling for the oracle has none.
        let script = "a_b=(1 2) c=(0) d=a; echo \"$((${d}_b[c[0]]))\"\n";
        let (port, oracle) = both(script, Some("bash"), &runner);
        let found = sanctioned(script, "-", Some("bash"), &port, &oracle, Some(&runner));
        let mut found = ids(&found);
        found.sort_unstable();
        let expected = ["refused-when-it-runs", "upstream-false-parse-error"];
        assert_eq!(found, expected);
        let unrelated = [&port[..], &[key(9999)]].concat();
        let found = sanctioned(
            script,
            "-",
            Some("bash"),
            &unrelated,
            &oracle,
            Some(&runner),
        );
        assert_eq!(ids(&found), [""; 0]);
    }
}
