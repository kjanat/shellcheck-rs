//! What the oracle misreads in a test: another spelling of it is the evidence.

use super::lines::Lines;
use super::spellings::Edit;
use super::spellings::Span;
use super::spellings::Spelling;
use super::spellings::width;
use rshellcheck_core::script::tree::Token;

/// The spelling of a word like `-f` that is a text, from its start to behind its test.
pub fn text_with_a_dash(place: Span) -> Spelling {
    let ((line, column), _) = place;
    Spelling {
        probe: "[ -é = -é ] && [ – != — ] && [ –f ] && [ -f != -n ]\n".to_string(),
        // A word of one character ends where the edit does.
        edits: vec![Edit::before(place.0, "\"\"").closing((line, column + 1), 0)],
        // Upstream wants an operand, and stops behind the `]` or the `\)`.
        advice: &[1019, 1021, 1027, 1100],
        place,
        loses: Vec::new(),
        follow: &[],
    }
}

/// `[ ""-f = $a ]` for `[ -f = $a ]`, `[ $a = \)"" ]` for `[ $a = \) ]` and `[ $a -a $b ]` for
/// `[ $a –a $b ]`, whose dash is no `-`.
pub fn words_like_an_operator(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::script::parser::is_a_dash;
    use rshellcheck_core::script::tree::InnerToken;
    let script = lines.script;
    let text = |token: &Token| lines.text_of(span(token)?);
    let place_of = |first: &Token, last: &Token| {
        let ((start, _), (_, end)) = (span(first)?, span(last)?);
        let behind = &script[lines.byte_at(end.0, end.1)?..];
        let blanks = behind.chars().take_while(|c| *c == ' ').count();
        Some((start, (end.0, end.1 + i64::try_from(blanks).ok()? + 2)))
    };
    let (word, last) = match &*token.inner {
        InnerToken::TC_Binary { lhs, rhs, .. } => (lhs, rhs),
        InnerToken::TC_Nullary { token: word, .. } => (word, word),
        InnerToken::TC_And { op, rhs, .. } | InnerToken::TC_Or { op, rhs, .. } => {
            let dash = text(token)
                .and_then(|text| Some(text.strip_suffix(op.strip_prefix('-')?)?.to_string()));
            return match (dash, span(token)) {
                (Some(dash), Some((start, _))) if dash != "-" => {
                    vec![place_of(token, rhs).map(|place| Spelling {
                        probe: "[ a -a b -o c ]\n".to_string(),
                        edits: vec![Edit::new(start, dash, "-")],
                        advice: &[],
                        place,
                        loses: vec![(1100, start)],
                        follow: &[],
                    })]
                }
                _ => Vec::new(),
            };
        }
        _ => return Vec::new(),
    };
    let is_dash_word = text(word).is_some_and(|text| {
        text.starts_with(is_a_dash) && text != "-" && text.chars().skip(1).all(char::is_alphabetic)
    });
    let mut found = Vec::new();
    if is_dash_word {
        found.push(place_of(word, last).map(text_with_a_dash));
    }
    let is_paren = |word: &Token| matches!(text(word).as_deref(), Some("\\)" | "\")\"" | "')'"));
    let operands = [Some(word), (word.id() != last.id()).then_some(last)];
    for paren in operands.into_iter().flatten().filter(|word| is_paren(word)) {
        let place = span(paren).zip(place_of(word, last));
        found.push(place.map(|((start, end), place)| {
            let behind = lines.byte_at(end.0, end.1).map_or("", |end| &script[end..]);
            let closes_a_group = [r"\)", "\")\"", "')'"]
                .iter()
                .any(|paren| behind.trim_start().starts_with(paren));
            // Bash 5.3 does not run the second one.
            let probe = if closes_a_group {
                "[ \\( a != \\) \\) ]\n"
            } else {
                "[ \\) = \\) ]\n"
            };
            Spelling {
                probe: probe.to_string(),
                edits: vec![Edit::new(end, "", "\"\"").closing(start, 0)],
                advice: &[1021],
                place,
                loses: Vec::new(),
                follow: &[],
            }
        }));
    }
    found
}

/// `[ $a = b"]" ]` for `[ $a = b] ]`, where upstream misses a space before the first `]`. It does so
/// in a word without a `[`.
pub fn bracket_at_the_end(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Option<Spelling> {
    use rshellcheck_core::script::tree::ConditionType::DoubleBracket;
    use rshellcheck_core::script::tree::InnerToken;
    let (typ, last) = match &*token.inner {
        InnerToken::TC_Binary { typ, rhs, .. } => (typ, rhs),
        InnerToken::TC_Unary { typ, op, token } if op != "!" => (typ, token),
        InnerToken::TC_Nullary { typ, token } => (typ, token),
        _ => return None,
    };
    let (start, end) = span(last)?;
    let text = lines.text_of((start, end))?;
    let InnerToken::T_NormalWord(parts) = &*last.inner else {
        return None;
    };
    let is_plain = |part: &Token| {
        matches!(&*part.inner, InnerToken::T_Literal(text)
            if text.ends_with(']') && !text.ends_with("\\]"))
    };
    let ends_with_one = parts.last().is_some_and(is_plain)
        && !text.trim_end_matches(']').is_empty()
        && !rshellcheck_core::script::literals::only_literal_string(last).contains('[');
    let probe = if *typ == DoubleBracket {
        "[[ a] = a] ]]\n"
    } else {
        "[ a] = a] ]\n"
    };
    // What ends with the word ends with the quotes.
    let mut edit = Edit::new((end.0, end.1 - 1), "]", "\"]\"").closing(end, 0);
    edit.moves_from = end.1;
    ends_with_one.then(|| Spelling {
        probe: probe.to_string(),
        edits: vec![edit],
        advice: &[1020],
        place: (start, (end.0, end.1 + 1)),
        loses: Vec::new(),
        follow: &[],
    })
}

/// `[[ $a == \]]b ]]` for `[[ $a == ]]b ]]`, and `[ $a = "]" ]` for `[ $a = ] ]`.
pub fn words_with_a_bracket(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::script::tree::ConditionType::DoubleBracket;
    use rshellcheck_core::script::tree::InnerToken;
    let script = lines.script;
    let starts_with = |word: &Token, text: &str| {
        let start = span(word).and_then(|(start, _)| lines.byte_at(start.0, start.1));
        start.is_some_and(|start| script[start..].starts_with(text))
    };
    let (typ, first, last, words) = match &*token.inner {
        InnerToken::TC_Binary { typ, op, lhs, rhs } => {
            // Upstream reads any text as a regular expression.
            let operand = (op != "=~").then_some(rhs);
            (typ, lhs, rhs, std::iter::once(lhs).chain(operand).collect())
        }
        // After `!` stands another test.
        InnerToken::TC_Unary {
            typ,
            op,
            token: operand,
        } if op != "!" => (typ, operand, operand, vec![operand]),
        InnerToken::TC_Nullary {
            typ,
            token: operand,
        } => (typ, operand, operand, vec![operand]),
        _ => return Vec::new(),
    };
    let spelling = |word: &Token| {
        // Upstream reads `]#b ]]; then a; fi` as the end of the test and a comment. It misses the
        // `then`, a `}` or another end somewhere below.
        let hides_a_line = starts_with(word, "]#") || starts_with(word, "]]#");
        let end = if hides_a_line {
            (i64::MAX, 0)
        } else {
            span(last)?.1
        };
        let start = span(word)?.0;
        // Upstream refuses `[ $a = \] ]` too.
        let (probe, edit) = if *typ == DoubleBracket {
            ("[[ a != ]]b && ! ]c == ]d ]]\n", Edit::before(start, "\\"))
        } else {
            (
                "[ a != ] ] && [ a != ]b ]\n",
                Edit::new(start, "]", "\"]\""),
            )
        };
        Some(Spelling {
            probe: probe.to_string(),
            edits: vec![edit],
            advice: if hides_a_line {
                &[
                    1019, 1027, 1033, 1046, 1047, 1050, 1056, 1058, 1061, 1062, 1140,
                ]
            } else {
                // What upstream misses at an operator, and behind the `]` where the test ends for it.
                &[1019, 1027, 1033, 1050, 1140]
            },
            place: (span(first)?.0, end),
            loses: Vec::new(),
            follow: &[],
        })
    };
    let words = words.into_iter().filter(|word| starts_with(word, "]"));
    words.map(spelling).collect()
}

/// `$(a)` for `` `a` `` in a regular expression, which upstream does not read. A backslash means
/// something else in the two, so that has no such spelling.
pub fn backticks_in_a_regex(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::script::tree::InnerToken;
    let InnerToken::TC_Binary { op, rhs, .. } = &*token.inner else {
        return Vec::new();
    };
    if op != "=~" {
        return Vec::new();
    }
    let spelling = |token: &Token| {
        let (start, end) = span(token)?;
        let text = lines
            .script
            .get(lines.byte_at(start.0, start.1)?..lines.byte_at(end.0, end.1)?)?;
        let last = (end.0, end.1 - 1);
        (!text.contains('\\')).then(|| Spelling {
            // Dash has no such command. Reading it is enough.
            probe: "[[ a =~ `echo a` ]]\n:\n".to_string(),
            edits: vec![
                Edit::new(start, "`", "$("),
                Edit::new(last, "`", ")").closing(start, 0),
            ],
            advice: &[],
            place: (start, end),
            loses: vec![(2006, start)],
            follow: &[],
        })
    };
    let mut found = Vec::new();
    let mut pending = vec![rhs];
    while let Some(part) = pending.pop() {
        match &*part.inner {
            // A group is a word in the word.
            InnerToken::T_NormalWord(parts) => pending.extend(parts),
            InnerToken::T_Backticked(_) => found.push(spelling(part)),
            _ => {}
        }
    }
    found
}

/// A test that the port reads as a command: `command [ $a $op $b ]`. Upstream reads `[` as a command
/// only where something else stands before it.
pub fn test_as_a_command(
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::script::tree::InnerToken;
    let InnerToken::T_SimpleCommand { assignments, words } = &*token.inner else {
        return Vec::new();
    };
    let is_bare = |token: &Token, text: &str| {
        rshellcheck_core::script::literals::get_literal_string(token).as_deref() == Some(text)
            && span(token).is_some_and(|(start, end)| (start.0, start.1 + 1) == end)
    };
    let [bracket, .., end] = words.as_slice() else {
        return Vec::new();
    };
    let ends = rshellcheck_core::script::literals::get_literal_string(end);
    if !assignments.is_empty() || !is_bare(bracket, "[") || ends.as_deref() != Some("]") {
        return Vec::new();
    }
    let place = span(bracket).zip(span(end));
    let spelling = place.map(|((start, _), (_, end))| Spelling {
        probe: "o=-eq; [ 1 $o 1 ]\n".to_string(),
        edits: vec![Edit::before(start, "command ")],
        // SC1076 takes the `/` of `[ $op /bin ]` for arithmetic.
        advice: &[1076],
        place: (start, end),
        loses: Vec::new(),
        follow: &[],
    });
    vec![spelling]
}

/// `[ $a -gt 0 ] 2>/dev/null` for `[ $a -gt 0 2>/dev/null ]`, with blanks where the redirection
/// stood.
pub fn redirection_in_a_test(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::script::tree::InnerToken;
    let InnerToken::T_Redirecting { redirs, cmd } = &*token.inner else {
        return Vec::new();
    };
    if !matches!(&*cmd.inner, InnerToken::T_Condition { .. }) {
        return Vec::new();
    }
    let Some(test) = span(cmd) else {
        return vec![None];
    };
    let is_inside = |place: &Option<Span>| place.is_none_or(|(start, _)| start < test.1);
    let places = redirs.iter().map(span).filter(is_inside);
    let spelling = |place: Option<Span>| {
        let (start, end) = place?;
        let moved = lines
            .text_of((start, end))
            .filter(|_| start.0 == test.1.0)?;
        let blanks = " ".repeat(moved.chars().count());
        let mut behind = Edit::new(test.1, "", format!(" {moved}"));
        behind.carries = Some(start);
        Some(Spelling {
            probe: "[ 1 -gt 0 2>/dev/null ]\n".to_string(),
            edits: vec![Edit::new(start, moved, blanks), behind],
            // Upstream takes the redirection for an operator or an operand, or blames the word that
            // a test inside it stands in.
            advice: &[1019, 1027, 1035],
            place: test,
            loses: Vec::new(),
            follow: &[],
        })
    };
    places.map(spelling).collect()
}

/// `[ -n "$a"   ]` for `[ -n "$a" "]"`.
pub fn quoted_end_of_a_test(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::script::tree::InnerToken;
    if !matches!(&*token.inner, InnerToken::T_Condition { .. }) {
        return Vec::new();
    }
    let Some((start, end)) = span(token) else {
        return vec![None];
    };
    let spellings = [("\\]", " ]"), ("\"]\"", "  ]"), ("']'", "  ]")];
    let spelling = spellings.iter().find_map(|&(quoted, plain)| {
        let at = (end.0, end.1 - width(quoted));
        let is_written = lines.text_of((at, end)).is_some_and(|text| text == quoted);
        is_written.then(|| Spelling {
            probe: "[ 1 -eq 1 \"]\" && [ 1 -eq 1 ']' && [ 1 -eq 1 \\]\n".to_string(),
            edits: vec![Edit::new(at, quoted, plain)],
            advice: &[],
            place: (start, end),
            loses: Vec::new(),
            follow: &[],
        })
    });
    spelling.map(Some).into_iter().collect()
}

/// `[ x ]` for `[ ! ]`: a test of one word.
pub fn lone_exclamation_mark(
    lines: &Lines,
    token: &Token,
    span: &impl Fn(&Token) -> Option<Span>,
) -> Vec<Option<Spelling>> {
    use rshellcheck_core::script::tree::InnerToken;
    let InnerToken::TC_Nullary { token: word, .. } = &*token.inner else {
        return Vec::new();
    };
    if rshellcheck_core::script::literals::get_literal_string(word).as_deref() != Some("!") {
        return Vec::new();
    }
    let spelling = span(word).and_then(|place| {
        let text = lines.text_of(place)?;
        let other = text.replace("\\!", "xx").replace('!', "x");
        Some(Spelling {
            probe: "[ ! ]\n".to_string(),
            edits: vec![Edit::new(place.0, text, other)],
            advice: &[],
            place,
            loses: Vec::new(),
            follow: &[],
        })
    });
    vec![spelling]
}

#[cfg(test)]
mod tests {
    use crate::CommentKey;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::assert_a_later_stop;
    use crate::deviations::testing::assert_only_the_exact_findings_are_sanctioned;
    use crate::deviations::testing::both;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;

    /// The oracle refuses most of these, and reads `[ 1>2 ]` as a comparison. It answers for
    /// `[ $a -gt 0 ] 2>/dev/null` and `[ x ]`.
    #[test]
    fn a_redirection_in_a_test_needs_the_oracles_answer_for_one_behind_it() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "if [ $1 -gt 0 2>/dev/null ]; then echo $x; fi\n",
            "[ \"$1\" -gt 0 2>é$f ]; echo $x\n",
            "[ 2>/dev/null \"$1\" -gt 0 ]; echo $x\n",
            "[ \"$1\" >>$f -gt 0 2>&1 ]; echo $x\n",
            "\t[ $1 -gt 0 2>$f ] && [ $1 -le 9 2>$g ] >$h; echo $x\n",
            "[ -n \"$( [ $1 -gt 0 2>$f ]; echo $x )\" 2>$g ]; echo $x\n",
            "[ 1>2 ]; echo $x\n",
            "[ ! ]; echo $x\n",
            "[ '!' ]; echo $x\n",
            "[ \\! ]; echo $x\n",
            "[ ! 2>/dev/null ]; echo $x\n",
            "[ ! >/dev/null 2>&1 ]; echo $x\n",
        ] {
            for shell in ["bash", "dash", "sh"] {
                assert_only_the_exact_findings_are_sanctioned(&runner, shell, script);
            }
        }
        // `]` is no file that a redirection of a test names. Both tools blame the same place.
        for script in ["[-x f<]", "[ -x f <]", "[ -x f 2>]", "[ $1 -gt 0 2> ]"] {
            let shell = Some("busybox");
            let mut port = crate::port_keys(script, "-", shell).expect("port");
            // The port also has SC2086 for the words of the test.
            port.retain(|key| key.code < 2000);
            let (comments, _) = runner.check_one(script, shell).expect("oracle runs");
            assert_eq!(port, crate::oracle_keys(&comments), "{script}");
        }
    }

    /// The oracle answers for `[ "$1" = b   ]`.
    #[test]
    fn a_quoted_end_of_a_test_needs_the_oracles_answer_for_a_plain_one() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "if [ $1 = b \"]\"; then echo $x; fi\n",
            "[ -n $1 ']' && echo $x\n",
            "[ \"$1\" -gt 0 \\]; echo $x\n",
            "[ $1 = b \"]\" >$f; echo $x\n",
            "[ $1 $o 0 \"]\"; echo $x\n",
        ] {
            for shell in ["bash", "dash", "sh"] {
                assert_only_the_exact_findings_are_sanctioned(&runner, shell, script);
            }
        }
    }

    /// The oracle answers for `[[ $a =~ $(echo b) ]]` and `select a; do echo; done`.
    #[test]
    fn backticks_in_a_regex_and_a_select_loop_need_the_oracles_answer_for_another_spelling() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "a=$1; [[ $a =~ `echo $a` ]]; echo $x\n",
            "a=$1; [[ $a =~ b`echo $a`c && $x ]]; echo $x\n",
            "a=$1; [[ $a =~ (`echo $a` b)c`echo $x` ]]; echo $x\n",
            "select a do echo $a; done; echo $x\n",
            "\tselect  a  do echo $a; done; echo $x\n",
            // Bash misses the end of the here document, as the port says.
            "select a do echo $a; done\nf() { cat <<E\n$x\nE \n}\nE\nf\n",
            "select a do\n\techo $a\ndone\necho $x\n",
            "select a do(echo $a); done; echo $x\n",
            "select a; { echo $a; }; echo $x\n",
            "select a in $x b; { echo $a; { echo $a; }; }; echo $x\n",
            "select a in b\n# comment\n{\n\techo $a # }\n}; echo $x\n",
            "f() { select a in; { echo $a; }; }; f; echo $x\n",
        ] {
            assert_only_the_exact_findings_are_sanctioned(&runner, "bash", script);
        }
        // Neither tool names what bash refuses in the first two. `{select` is a command for bash, and
        // the shell of the last one is unknown.
        for (shell, script) in [
            (Some("bash"), "select a do { echo $a; }done\n"),
            (Some("bash"), "echo !(a)\nselect a do echo $a; done\n"),
            (Some("bash"), "(coproc {select a do echo $a; done } )\n"),
            (Some("bash"), "(coproc { select a do echo $a; done } )\n"),
            (Some("sh"), "[ $a =~ `echo b` ]\n"),
            (None, "!/h\nselect a do echo $a; done\n"),
        ] {
            let (port, oracle) = both(script, shell, &runner);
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
            assert_eq!(
                sanctions(&[port.as_slice(), &[key(9999)]].concat()),
                [""; 0],
                "{script}"
            );
        }
        let without_a_separator = "select a { echo $a; }; echo $x\n";
        assert_only_the_exact_findings_are_sanctioned(&runner, "ksh", without_a_separator);
    }

    /// The oracle answers for `[[ $a == \]]b ]]` and `[[ ""-foo == $a ]]`.
    #[test]
    fn a_word_of_a_test_that_the_oracle_misreads_needs_its_answer_for_another_spelling() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "a=$1; [[ $a == ]]b ]]; echo $x\n",
            "a=$1; [[ $a != ]b && ! ]]\"$a\" == $(echo $x) ]]; echo $x\n",
            "a=$1; if [[ -n ]]b || ]]$a ]]; then echo $x; fi\n",
            "a=$1; if [[ ]]b && $a ]]; then echo $x; fi\n",
            "a=$1; if [[ ]b == ]c ]]; then echo $x; fi\n",
            "a=$1; [[ -foo == \"$a\" ]]; echo $x\n",
            "a=$1; [[ $a == ]]#b ]]; echo $x\n",
            "a=$1; if [[ ]#b == $a ]]; then echo $x; fi\n",
            "if [[ -y == ]]#b ]]; then echo $x; fi\n",
            "while [[ -y == ]#b ]]; do echo $x; done\n",
            "f() { [[ ]]#b -ef $1 ]]; }; f $x\n",
            "a=$1; [[ ( -y == ]]b || $a ) ]]; echo $x\n",
            "a=$1; [[ $a ]] && [[ foo] ]]; echo $x\n",
            "a=$1; [[ foo = \"$a\"] ]]; echo $x\n",
            "a=$1; [ $a = foo] ]; echo $x\n",
            "a=$1; [ $a = ] ]; echo $x\n",
            "a=$1; [ $a = ] ] || [ ]b != \"$a\" ]; echo $x\n",
            // The oracle reads the pattern, and trips over `i$1`.
            "a=$1; ((i$1 >= 0)); [[ $a == [\"$x\"] ]]\n",
        ] {
            assert_only_the_exact_findings_are_sanctioned(&runner, "bash", script);
        }
        // Bash looks for a `]]` up to the end here.
        assert_a_later_stop(&runner, "bash", "[[ $1 == ]]b\n", (2, 1));
        // Bash refuses these, and the port reads them as the oracle does.
        for script in ["[[ $1 ]]b ]]\n", "[[ -e == $1 ]]\n"] {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            let (comments, _) = runner.check_one(script, Some("bash")).expect("oracle runs");
            assert_eq!(port, crate::oracle_keys(&comments), "{script}");
        }
    }

    /// The oracle answers for `[ ""– = $a ]`.
    #[test]
    fn a_text_with_a_dash_in_a_test_needs_the_oracles_answer_for_another_spelling() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        for script in [
            "[ -é = \"$1\" ]; echo $x\n",
            "[ -é ]; echo $x\n",
            "[[ -é ]] && echo $x\n",
            "[ – = \"$1\" ]; echo $x\n",
            "[ — ]; echo $x\n",
            "[ –f ]; echo $x\n",
            "[ \\( –f \\) ]; echo $x\n",
            "[ –f 2>/dev/null ]; echo $x\n",
            "[ -f = \"$1\" ]; echo $x\n",
            "[ -f -a \"$1\" ]; echo $x\n",
            "[ ! -f = \"$1\" ]; echo $x\n",
            "[ -foo == \"$1\" ]; echo $x\n",
            "[ \"$1\" = \\) ]; echo $x\n",
            "[ \"$1\" –a \"$2\" ]; echo $x\n",
            "[ \"$1\" —o \"$2\" ]; echo $x\n",
        ] {
            assert_only_the_exact_findings_are_sanctioned(&runner, "bash", script);
        }
        // Bash runs this one up to 5.2.
        let script = "[ \\( \"$1\" = \\) \\) ]; echo $x\n";
        assert_only_the_exact_findings_are_sanctioned(&runner, "dash", script);
        // Both refuse the script, and the oracle stops at the word.
        for shell in ["bash", "busybox"] {
            let script = "until [[ -e f && -bc = \"\" ]]; case {} in #\n|\n";
            let port = crate::port_keys(script, "-", Some(shell)).expect("port");
            let (comments, _) = runner.check_one(script, Some(shell)).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let classes = |port: &[CommentKey]| {
                ids(&sanctioned(
                    script,
                    "-",
                    Some(shell),
                    port,
                    &oracle,
                    Some(&runner),
                ))
            };
            assert_eq!(classes(&port), ["upstream-false-parse-error"], "{shell}");
            assert_eq!(
                classes(&[&port[..], &[key(9999)]].concat()),
                [""; 0],
                "{shell}"
            );
        }
        // dash refuses the script for its `select`.
        let script = "[ -f = \"$1\" ]\nselect x in 1; do echo $x; done\n";
        assert_only_the_exact_findings_are_sanctioned(&runner, "dash", script);
        // An operator for the shell and for the oracle.
        for script in [
            "[ \"$1\" –eq 1 ]; echo $x\n",
            "[ –f \"$1\" ]; echo $x\n",
            "[ \"$1\" -éq 1 ]; echo $x\n",
        ] {
            let port = crate::port_keys(script, "-", Some("bash")).expect("port");
            let (comments, _) = runner.check_one(script, Some("bash")).expect("oracle runs");
            assert_eq!(port, crate::oracle_keys(&comments), "{script}");
        }
    }
}
