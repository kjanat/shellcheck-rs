//! `!` before an operator that has an opposite.
//!
//! SC2236, SC2237, SC2335

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::facts::context::Parameters;
use crate::script::commands::is_command;
use crate::script::literals::get_literal_string;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// `inversionMap`: the comparison each operator becomes when the `!` is folded
/// into it.
fn inverted_operator(op: &str) -> Option<&'static str> {
    Some(match op {
        "=" | "==" => "!=",
        "!=" => "=",
        "-eq" => "-ne",
        "-ne" => "-eq",
        "-le" => "-gt",
        "-gt" => "-le",
        "-ge" => "-lt",
        "-lt" => "-ge",
        _ => return None,
    })
}

/// `checkUnnecessarilyInvertedTest` (optional: `avoid-negated-conditions`).
pub fn check_unnecessarily_inverted_test(_params: &Parameters, t: &Token, out: &mut Out) {
    // A negated single-command pipeline, which is the T_Banged shape.
    fn banged_command(t: &Token) -> Option<&Token> {
        let InnerToken::T_Banged(inner) = &*t.inner else {
            return None;
        };
        let InnerToken::T_Pipeline { commands, .. } = &*inner.inner else {
            return None;
        };
        let [only] = commands.as_slice() else {
            return None;
        };
        let InnerToken::T_Redirecting { cmd, .. } = &*only.inner else {
            return None;
        };
        Some(cmd)
    }

    let suggest_rewrite = |bang_inside: bool, typ: &ConditionType, op: &str, out: &mut Out| {
        let Some(new_op) = inverted_operator(op) else {
            return;
        };
        let bracket = |s: &str| match typ {
            ConditionType::SingleBracket => format!("[ {s} ]"),
            ConditionType::DoubleBracket => format!("[[ {s} ]]"),
        };
        let old_expr = format!("a {op} b");
        let new_expr = format!("a {new_op} b");
        let msg = if bang_inside {
            format!("Use {new_expr} instead of ! {old_expr}.")
        } else {
            format!(
                "Use {} instead of ! {}.",
                bracket(&new_expr),
                bracket(&old_expr)
            )
        };
        style(out, t.id(), 2335, &msg);
    };

    if let InnerToken::TC_Unary { op, token, .. } = &*t.inner {
        if op == "!" {
            match &*token.inner {
                InnerToken::TC_Unary { op: inner_op, .. } => match inner_op.as_str() {
                    "-n" => style(out, t.id(), 2236, "Use -z instead of ! -n."),
                    "-z" => style(out, t.id(), 2236, "Use -n instead of ! -z."),
                    _ => {}
                },
                InnerToken::TC_Binary {
                    typ, op: inner_op, ..
                } => suggest_rewrite(true, typ, inner_op, out),
                _ => {}
            }
        }
        return;
    }
    if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
        && let [_, bang, op, _] = words.as_slice()
        && is_command(t, "test")
        && get_literal_string(bang).as_deref() == Some("!")
    {
        match get_literal_string(op).as_deref() {
            Some("-n") => style(out, t.id(), 2236, "Use -z instead of ! -n."),
            Some("-z") => style(out, t.id(), 2236, "Use -n instead of ! -z."),
            _ => {}
        }
    }
    let Some(cmd) = banged_command(t) else {
        return;
    };
    if let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner
        && let [_, op, _] = words.as_slice()
        && is_command(cmd, "test")
    {
        match get_literal_string(op).as_deref() {
            Some("-n") => style(out, t.id(), 2237, "Use test -z .. instead of ! test -n .."),
            Some("-z") => style(out, t.id(), 2237, "Use test -n .. instead of ! test -z .."),
            _ => {}
        }
    }
    if let InnerToken::T_Condition { token: cond, .. } = &*cmd.inner {
        match &*cond.inner {
            InnerToken::TC_Unary { op, .. } => match op.as_str() {
                "-n" => style(out, t.id(), 2237, "Use [ -z .. ] instead of ! [ -n .. ]."),
                "-z" => style(out, t.id(), 2237, "Use [ -n .. ] instead of ! [ -z .. ]."),
                _ => {}
            },
            InnerToken::TC_Binary { typ, op, .. } => suggest_rewrite(false, typ, op, out),
            _ => {}
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unnecessarily_inverted_test;
    use crate::test_support::emits;
    use crate::test_support::message_of;

    #[test]
    fn prop_checkUnnecessarilyInvertedTest1() {
        assert!(emits(check_unnecessarily_inverted_test, "[ ! -z $var ]"));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest2() {
        assert!(emits(check_unnecessarily_inverted_test, "! [[ -n $var ]]"));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest3() {
        assert!(!emits(check_unnecessarily_inverted_test, "! [ -x $var ]"));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest4() {
        assert!(!emits(check_unnecessarily_inverted_test, "[[ ! -w $var ]]"));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest5() {
        assert!(!emits(check_unnecessarily_inverted_test, "[ -z $var ]"));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest6() {
        assert!(emits(
            check_unnecessarily_inverted_test,
            "! [ $var != foo ]"
        ));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest7() {
        assert!(emits(
            check_unnecessarily_inverted_test,
            "[[ ! $var == foo ]]"
        ));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest8() {
        assert!(!emits(
            check_unnecessarily_inverted_test,
            "! [[ $var =~ .* ]]"
        ));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest9() {
        assert!(emits(check_unnecessarily_inverted_test, "[ ! $var -eq 0 ]"));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest10() {
        assert!(emits(
            check_unnecessarily_inverted_test,
            "! [[ $var -gt 3 ]]"
        ));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest11() {
        assert!(emits(
            check_unnecessarily_inverted_test,
            r#"test ! -n "$1""#
        ));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest12() {
        assert!(emits(
            check_unnecessarily_inverted_test,
            r#"! test -z "$1""#
        ));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest13() {
        assert!(!emits(
            check_unnecessarily_inverted_test,
            r#"test ! -x "$1""#
        ));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest14() {
        assert!(!emits(check_unnecessarily_inverted_test, r#"test -n "$1""#));
    }

    #[test]
    fn prop_checkUnnecessarilyInvertedTest15() {
        assert!(!emits(
            check_unnecessarily_inverted_test,
            r#"! test -x "$1""#
        ));
    }

    #[test]
    fn inverted_test_command_diagnostics() {
        for (script, code, message) in [
            (r#"test ! -n "$1""#, 2236, "Use -z instead of ! -n."),
            (r#"test ! -z "$1""#, 2236, "Use -n instead of ! -z."),
            (
                r#"! test -n "$1""#,
                2237,
                "Use test -z .. instead of ! test -n ..",
            ),
            (
                r#"! test -z "$1""#,
                2237,
                "Use test -n .. instead of ! test -z ..",
            ),
        ] {
            let script =
                format!("#!/bin/sh\n# shellcheck enable=avoid-negated-conditions\n{script}");
            assert_eq!(message_of(&script, code), message);
        }
        for script in [
            r#"test ! -n "$1" extra"#,
            r#"! test -n "$1" extra"#,
            r#"other ! -n "$1""#,
            r#"! other -n "$1""#,
            r#"test ! "$op" "$1""#,
            r#"! test "$op" "$1""#,
            r#"! test -n "$1" | cat"#,
        ] {
            assert!(
                !emits(check_unnecessarily_inverted_test, script),
                "{script}"
            );
        }
    }
}
