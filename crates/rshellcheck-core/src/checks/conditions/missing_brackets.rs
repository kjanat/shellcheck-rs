//! A comparison without its brackets, or with only one of them.
//!
//! SC2171, SC2204, SC2205, SC2283, SC2284, SC2285

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::commands::head_id;
use crate::script::keywords::UNARY_TEST_OPS;
use crate::script::keywords::is_binary_test_op;
use crate::script::literals::get_leading_unquoted_string;
use crate::script::literals::get_literal_string;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2171 — `checkTrailingBracket`.
pub fn check_trailing_bracket(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
        && let Some(last) = words.last()
    {
        trailing_check(last, t, out);
    }
}

/// SC2204 / SC2205 — `checkSubshellAsTest`.
pub fn check_subshell_as_test(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Subshell(list) = &*t.inner
        && list.len() == 1
    {
        subshell_check(t.id(), &list[0], out);
    }
}

/// Whether a command is `[ = b ]`, where the parser has said what is wrong with the test.
fn is_failed_test(params: &Parameters, command: &Token) -> bool {
    let InnerToken::T_SimpleCommand { assignments, words } = &*command.inner else {
        return false;
    };
    let start = |t: &Token| {
        let (start, _) = params.token_positions.get(&t.id())?;
        Some((start.line, start.column))
    };
    // The parser reads no test behind `x=1` or `>file`.
    let is_after_a_redirection = || {
        params.parent(command).is_some_and(|parent| {
            matches!(&*parent.inner, InnerToken::T_Redirecting { redirs, .. }
                if redirs.first().is_some_and(|first| start(first) < start(&words[0])))
        })
    };
    // The parser reads no test at `"["` or `\[` either.
    let is_plain = |t: &Token| {
        params
            .token_positions
            .get(&t.id())
            .is_some_and(|(start, end)| (start.line, start.column + 1) == (end.line, end.column))
    };
    words
        .first()
        .is_some_and(|name| get_literal_string(name).as_deref() == Some("[") && is_plain(name))
        && assignments.is_empty()
        && !is_after_a_redirection()
}

/// SC2283 / SC2284 / SC2285 — `checkSecondArgIsComparison`.
pub fn check_second_arg_is_comparison(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
        && words.len() >= 2
        && !is_failed_test(params, t)
    {
        let arg = &words[1];
        if let Some(arg_string) = get_leading_unquoted_string(arg) {
            let b: Vec<char> = arg_string.chars().collect();
            // '=' repeated 4+ -> ignore (echo ======)
            if b.len() >= 4 && b[0] == '=' && b[1] == '=' && b[2] == '=' && b[3] == '=' {
                // Nothing
            } else if b.len() >= 2 && b[0] == '+' && b[1] == '=' {
                err(
                    out,
                    head_id(t),
                    2285,
                    "Remove spaces around += to assign (or quote '+=' if literal).",
                );
            } else if b.len() >= 2 && b[0] == '=' && b[1] == '=' {
                err(
                    out,
                    t.id(),
                    2284,
                    "Use [ x = y ] to compare values (or quote '==' if literal).",
                );
            } else if !b.is_empty() && b[0] == '=' {
                err(
                    out,
                    head_id(arg),
                    2283,
                    "Remove spaces around = to assign (or use [ ] to compare, or quote '=' if literal).",
                );
            }
        }
    }
}

fn subshell_check(id: Id, mut t: &Token, out: &mut Out) {
    use InnerToken::T_AndIf;
    use InnerToken::T_Banged;
    use InnerToken::T_OrIf;
    use InnerToken::T_Pipeline;
    use InnerToken::T_Redirecting;
    use InnerToken::T_SimpleCommand;
    loop {
        t = match &*t.inner {
            T_Banged(w) => w,
            T_AndIf { lhs, .. } | T_OrIf { lhs, .. } => lhs,
            _ => break,
        };
    }
    match &*t.inner {
        T_Pipeline { commands, .. } if commands.len() == 1 => {
            if let T_Redirecting { cmd, .. } = &*commands[0].inner
                && let T_SimpleCommand { assignments, words } = &*cmd.inner
                && assignments.is_empty()
                && words.len() >= 2
            {
                subshell_check_params(id, &words[0], &words[1], out);
            }
        }
        _ => {}
    }
}

fn subshell_check_params(id: Id, first: &Token, second: &Token, out: &mut Out) {
    if get_literal_string(first).is_some_and(|s| UNARY_TEST_OPS.contains(&s.as_str())) {
        err(
            out,
            id,
            2204,
            "(..) is a subshell. Did you mean [ .. ], a test expression?",
        );
    }
    if get_literal_string(second).is_some_and(|s| is_binary_test_op(&s)) {
        warn(
            out,
            id,
            2205,
            "(..) is a subshell. Did you mean [ .. ], a test expression?",
        );
    }
}

fn trailing_check(word: &Token, command: &Token, out: &mut Out) {
    if let InnerToken::T_NormalWord(list) = &*word.inner
        && list.len() == 1
        && let InnerToken::T_Literal(str) = &*list[0].inner
        && (str == "]]" || str == "]")
    {
        let opposite = invert_bracket(str);
        let parameters = oversimplify(command);
        if !parameters.iter().any(|p| p == opposite) {
            warn(
                out,
                list[0].id(),
                2171,
                &format!(
                    "Found trailing {str} outside test. Add missing {opposite} or quote if intentional."
                ),
            );
        }
    }
}

fn invert_bracket(s: &str) -> &'static str {
    match s {
        "]]" => "[[",
        "]" => "[",
        _ => "",
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_second_arg_is_comparison;
    use super::check_subshell_as_test;
    use super::check_trailing_bracket;
    use crate::test_support::emits;

    #[test]
    fn prop_checkSubshellAsTest1() {
        assert!(emits(check_subshell_as_test, "( -e file )"));
    }

    #[test]
    fn prop_checkSubshellAsTest2() {
        assert!(emits(check_subshell_as_test, "( 1 -gt 2 )"));
    }

    #[test]
    fn prop_checkSubshellAsTest3() {
        assert!(!emits(check_subshell_as_test, "( grep -c foo bar )"));
    }

    #[test]
    fn prop_checkSubshellAsTest4() {
        assert!(!emits(check_subshell_as_test, "[ 1 -gt 2 ]"));
    }

    #[test]
    fn prop_checkSubshellAsTest5() {
        assert!(emits(check_subshell_as_test, "( -e file && -x file )"));
    }

    #[test]
    fn prop_checkSubshellAsTest6() {
        assert!(emits(
            check_subshell_as_test,
            "( -e file || -x file && -t 1 )"
        ));
    }

    #[test]
    fn prop_checkSubshellAsTest7() {
        assert!(emits(check_subshell_as_test, "( ! -d file )"));
    }

    #[test]
    fn prop_checkSecondArgIsComparison1() {
        assert!(emits(check_second_arg_is_comparison, "foo = $bar"));
    }

    #[test]
    fn prop_checkSecondArgIsComparison2() {
        assert!(emits(check_second_arg_is_comparison, "$foo = $bar"));
    }

    #[test]
    fn prop_checkSecondArgIsComparison3() {
        assert!(emits(check_second_arg_is_comparison, "2f == $bar"));
    }

    #[test]
    fn prop_checkSecondArgIsComparison4() {
        assert!(emits(check_second_arg_is_comparison, "'var' =$bar"));
    }

    #[test]
    fn prop_checkSecondArgIsComparison5() {
        assert!(emits(check_second_arg_is_comparison, "foo ='$bar'"));
    }

    #[test]
    fn prop_checkSecondArgIsComparison6() {
        assert!(emits(check_second_arg_is_comparison, "$foo =$bar"));
    }

    #[test]
    fn prop_checkSecondArgIsComparison7() {
        assert!(emits(check_second_arg_is_comparison, "2f ==$bar"));
    }

    #[test]
    fn prop_checkSecondArgIsComparison8() {
        assert!(emits(check_second_arg_is_comparison, "'var' =$bar"));
    }

    #[test]
    fn prop_checkSecondArgIsComparison9() {
        assert!(emits(check_second_arg_is_comparison, "var += $(foo)"));
    }

    #[test]
    fn prop_checkSecondArgIsComparison10() {
        assert!(emits(check_second_arg_is_comparison, "var +=$(foo)"));
    }

    #[test]
    fn prop_checkTrailingBracket1() {
        assert!(emits(check_trailing_bracket, "if -z n ]]; then true; fi "));
    }

    #[test]
    fn prop_checkTrailingBracket2() {
        assert!(!emits(
            check_trailing_bracket,
            "if [[ -z n ]]; then true; fi "
        ));
    }

    #[test]
    fn prop_checkTrailingBracket3() {
        assert!(emits(check_trailing_bracket, "a || b ] && thing"));
    }

    #[test]
    fn prop_checkTrailingBracket4() {
        assert!(!emits(check_trailing_bracket, "run [ foo ]"));
    }

    #[test]
    fn prop_checkTrailingBracket5() {
        assert!(!emits(check_trailing_bracket, "run bar ']'"));
    }
}
