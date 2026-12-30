//! A `return` outside a function, which fails and does not end the script.

use super::agree_or_explain;
use super::classes::Deviation;
use super::classes::RETURN_OUTSIDE_A_FUNCTION;
use super::dialects::interpreter;
use super::dialects::shell_hint;
use super::empty_negations::moved_to;
use super::except;
use super::lines::Lines;
use super::oracle_on_a_twin;
use super::spellings::Place;
use super::spellings::Span;
use crate::CommentKey;
use crate::oracle::Oracle;
use rshellcheck_core::script::tree::Token;

/// The classes of what else differs, where the script has a `return` that fails in bash. The oracle
/// answers for a twin with `false` in its place. That also fails, and the oracle knows no more of
/// `false`, so the twin has a `;` for the `||` behind it. Each finding keeps its place. On the script
/// itself the oracle may only have more findings, of commands that nothing reaches.
///
/// Three other findings are about the `return`, and both tools have to agree about them: the ones of
/// its number, that nothing reaches the `echo` of `return 0 && echo`, and that no script which sources
/// this one can use a function.
pub fn return_outside_a_function(
    classes: &[&'static Deviation],
    script: &str,
    filename: &str,
    shell: Option<&str>,
    port: &[CommentKey],
    oracle: &[CommentKey],
    runner: Option<&Oracle>,
) -> Option<Vec<&'static Deviation>> {
    // The twin still has what else the oracle finds alone, for another class.
    let (lost, others): (Vec<_>, Vec<_>) = oracle
        .iter()
        .filter(|key| !port.contains(key))
        .partition(|key| key.code == 2317);
    if lost.is_empty() {
        return None;
    }
    let (twin, lists) = with_false_for_return(script, filename, shell)?;
    // What stood in the list of the `||` is now one level up.
    let depth = |start: Place, end: Place| {
        let holds = |list: &&Span| list.0 <= start && end <= list.1;
        lists.iter().filter(holds).map(|_| -1).sum()
    };
    let moved = |key: &CommentKey| moved_to(key, |start, end| (start.1, end.1), depth);
    let keys: Vec<_> = port.iter().map(moved).collect();
    let of_both: Vec<_> = oracle.iter().map(moved).collect();
    let on_the_twin = crate::port_keys(&twin, filename, shell).ok()?;
    let is_of_the_return =
        |key: &&CommentKey| matches!(key.code, 2151 | 2152 | 2317 | 2341) && of_both.contains(key);
    let is_of_the_end = |key: &&CommentKey| key.code == 2329 && !of_both.contains(key);
    let only_in =
        |these: &[CommentKey], those: &[CommentKey], is_expected: &dyn Fn(&&CommentKey) -> bool| {
            let mut only = these.iter().filter(|key| !those.contains(key));
            only.all(|key| is_expected(&key))
        };
    let probe = "return 1 2>/dev/null || exit 0\nexit 1\n";
    if interpreter(script, filename, shell)? != "bash"
        || !only_in(&keys, &on_the_twin, &is_of_the_return)
        || !only_in(&on_the_twin, &keys, &is_of_the_end)
        || crate::shells::shell_parses("bash", &[], probe) != Some(true)
    {
        return None;
    }
    let answer = oracle_on_a_twin(runner?, &twin, filename, shell)?;
    if lost.iter().any(|key| answer.contains(key))
        || !others.iter().all(|key| answer.contains(&moved(key)))
    {
        return None;
    }
    let others = except(classes, &RETURN_OUTSIDE_A_FUNCTION);
    agree_or_explain(
        &others,
        &twin,
        filename,
        shell,
        &on_the_twin,
        &answer,
        runner,
    )
}

/// `false  1 2>/dev/null  ; exit 1` for `return 1 2>/dev/null || exit 1`, outside a function and a
/// Bats test, and where each list with such a `||` starts and ends. `None` where there is none.
pub fn with_false_for_return(
    script: &str,
    filename: &str,
    shell: Option<&str>,
) -> Option<(String, Vec<Span>)> {
    use rshellcheck_core::script::literals::get_literal_string;
    use rshellcheck_core::script::tree::InnerToken;
    let lines = Lines::of(script);
    let parsed = rshellcheck_core::script::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let places = |token: &Token| {
        let (start, end) = parsed.positions.get(&token.id())?;
        Some((lines.reported_place(start)?, lines.reported_place(end)?))
    };
    let span = |token: &Token| {
        let (start, end) = places(token)?;
        let byte = |place: Place| lines.byte_at(place.0, place.1);
        Some((byte(start)?, byte(end)?))
    };
    let has_return = |token: &Token| {
        matches!(
            &*token.inner,
            InnerToken::T_Function { .. } | InnerToken::T_BatsTest { .. }
        )
    };
    let around = std::cell::Cell::new(0);
    let mut edits: Vec<Option<(usize, &str, &str)>> = Vec::new();
    let mut lists = Vec::new();
    parsed.root.as_ref()?.visit_stack(
        &mut |token: &Token| {
            around.set(around.get() + usize::from(has_return(token)));
            if around.get() > 0 {
                return;
            }
            if let Some(word) = failing_return(token)
                && matches!(&*token.inner, InnerToken::T_SimpleCommand { .. })
            {
                let start = span(word).map(|(start, _)| (start, "return", "false "));
                edits.push(start.filter(|_| get_literal_string(word).is_some()));
            }
            if let InnerToken::T_OrIf { lhs, rhs } = &*token.inner
                && failing_return(lhs).is_some()
            {
                let between = span(lhs).zip(span(rhs)).and_then(|(lhs, rhs)| {
                    let at = script.get(lhs.1..rhs.0)?.find("||")?;
                    Some((lhs.1 + at, "||", " ;"))
                });
                edits.push(between);
                let list = places(lhs).zip(places(rhs));
                lists.extend(list.map(|(lhs, rhs)| (lhs.0, rhs.1)));
            }
        },
        &mut |token: &Token| around.set(around.get() - usize::from(has_return(token))),
    );
    let mut twin = script.to_string();
    let edits: Vec<_> = edits.into_iter().collect::<Option<_>>()?;
    for (at, from, to) in &edits {
        twin.get(*at..)?.starts_with(from).then_some(())?;
        twin.replace_range(*at..at + from.len(), to);
    }
    (!edits.is_empty()).then_some((twin, lists))
}

/// The word `return` of a command that is, or ends with, a `return`.
fn failing_return(token: &Token) -> Option<&Token> {
    use rshellcheck_core::script::literals::get_literal_string;
    use rshellcheck_core::script::tree::InnerToken;
    let mut token = token;
    loop {
        token = match &*token.inner {
            InnerToken::T_Annotation { token, .. } => token,
            InnerToken::T_Redirecting { cmd, .. } => cmd,
            InnerToken::T_Pipeline { commands, .. } => match commands.as_slice() {
                [only] => only,
                _ => return None,
            },
            InnerToken::T_BraceGroup(commands) => commands.last()?,
            InnerToken::T_SimpleCommand { words, .. } => {
                let is = |word: &&Token, text| get_literal_string(word).as_deref() == Some(text);
                let name = words.iter().find(|word| !is(word, "builtin"))?;
                return is(&name, "return").then_some(name);
            }
            _ => return None,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deviations::sanctioned;
    use crate::deviations::testing::both;
    use crate::deviations::testing::ids;
    use crate::deviations::testing::key;

    /// The oracle answers for `false  1 2>/dev/null  ; exit 1`.
    #[test]
    fn a_return_that_fails_needs_the_oracles_answer_for_false() {
        let Some(runner) = crate::oracle::test_oracle() else {
            return;
        };
        let ids_of = |script: &str, port: &[CommentKey], oracle: &[CommentKey]| {
            ids(&sanctioned(script, "-", None, port, oracle, Some(&runner)))
        };
        for script in [
            "#!/bin/bash\nif [ $1 ]; then\n\treturn 1 2>/dev/null || exit 1\nfi\necho $x\n",
            "#!/bin/bash\n{ return 1 2>/dev/null; } || builtin exit 1\necho $x\n",
            "#!/bin/bash\nif [ $1 ]; then return; echo $x; fi\n",
            "# shellcheck shell=bash\nbuiltin return 1 2>/dev/null || echo $x\n",
            "#!/bin/bash\nreturn 0 && echo never\necho $x\n",
            "#!/bin/bash\nreturn 256\necho $x\n",
            "#!/bin/bash\nreturn ?()\necho $x\n",
            "#!/bin/bash\nf() { echo; }\nif [ $1 ]; then return 1 || exit 1; fi\nexit\n",
        ] {
            let port = crate::port_keys(script, "-", None).expect("port");
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            assert_eq!(
                ids_of(script, &port, &oracle),
                ["return-outside-a-function"],
                "{script}"
            );
            for index in 0..port.len() {
                let mut shifted = port.clone();
                shifted[index].column += 1;
                assert_eq!(ids_of(script, &shifted, &oracle), [""; 0], "{script}");
            }
            let unrelated = |keys: &[CommentKey]| [keys, &[key(9999)]].concat();
            assert_eq!(ids_of(script, &unrelated(&port), &oracle), [""; 0]);
            assert_eq!(ids_of(script, &port, &unrelated(&oracle)), [""; 0]);
        }
        // Another class explains the rest.
        let script = "#!/bin/bash\nreturn 1 2>/dev/null || exit 1\na= b=$1; echo \"$a$b\"\n";
        let (port, oracle) = both(script, None, &runner);
        let expected = [
            "return-outside-a-function",
            "empty-assignment-before-another",
        ];
        assert_eq!(ids_of(script, &port, &oracle), expected);
        // In a function, in another shell and after `exit`, the oracle is right.
        for script in [
            "#!/bin/bash\nf() { return 1 || exit 1; }; f\n",
            "#!/bin/dash\nreturn 1 2>/dev/null || exit 1\n",
            "#!/bin/bash\nexit 1; echo $x\n",
        ] {
            let (comments, _) = runner.check_one(script, None).expect("oracle runs");
            let oracle = crate::oracle_keys(&comments);
            let port: Vec<_> = oracle.iter().filter(|k| k.code != 2317).cloned().collect();
            assert_ne!(port, oracle, "{script}");
            assert_eq!(ids_of(script, &port, &oracle), [""; 0], "{script}");
        }
    }
}
