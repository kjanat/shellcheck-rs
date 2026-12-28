//! `!` in a place where the shell does not take it.
//!
//! SC2325, SC2326, SC2332

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::registry::ForShell;
use crate::facts::context::Parameters;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

pub fn check_multiple_bangs() -> ForShell {
    ForShell::new(
        |shell| {
            !matches!(
                shell,
                Dialect::Bash
                    | Dialect::Ksh
                    | Dialect::Mksh
                    | Dialect::Oksh
                    | Dialect::Loksh
                    | Dialect::Posh
                    | Dialect::Bosh
                    | Dialect::Osh
                    | Dialect::Brush
            )
        },
        multiple_bangs,
    )
}

pub fn check_bang_after_pipe() -> ForShell {
    ForShell::new(
        |shell| {
            !matches!(
                shell,
                Dialect::Ksh
                    | Dialect::Mksh
                    | Dialect::Oksh
                    | Dialect::Loksh
                    | Dialect::Posh
                    | Dialect::Bosh
            )
        },
        bang_after_pipe,
    )
}

/// ksh93, oksh and loksh read `[ ! -o x ]` as it looks. dash, busybox and posh have no `-o`.
pub fn check_negated_unary_ops() -> ForShell {
    ForShell::new(
        |shell| {
            matches!(
                shell,
                Dialect::Bash
                    | Dialect::Zsh
                    | Dialect::Osh
                    | Dialect::Brush
                    | Dialect::Mksh
                    | Dialect::Yash
                    | Dialect::Bosh
            )
        },
        negated_unary_ops,
    )
}

fn multiple_bangs(_p: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Banged(inner) = &*t.inner
        && let InnerToken::T_Banged(_) = &*inner.inner
    {
        err(
            out,
            t.id(),
            2325,
            "Multiple ! in front of pipelines are a bash/ksh extension. Use only 0 or 1.",
        );
    }
}

fn bang_after_pipe(_p: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Pipeline { commands, .. } = &*t.inner {
        for cmd in commands {
            if let InnerToken::T_Banged(_) = &*cmd.inner {
                err(
                    out,
                    cmd.id(),
                    2326,
                    "! is not allowed in the middle of pipelines. Use command group as in cmd | { ! cmd; } if necessary.",
                );
            }
        }
    }
}

fn negated_unary_ops(_p: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TC_Unary {
        typ: ConditionType::SingleBracket,
        op,
        token,
    } = &*t.inner
        && op == "!"
        && let InnerToken::TC_Unary { op: inner_op, .. } = &*token.inner
    {
        if inner_op == "-o" {
            err(
                out,
                t.id(),
                2332,
                "[ ! -o opt ] is always true because -o becomes logical OR. Use [[ ]] or ! [ -o opt ].",
            );
        } else if inner_op == "-a" {
            err(
                out,
                t.id(),
                2332,
                "[ ! -a file ] is always true because -a becomes logical AND. Use -e instead.",
            );
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::bang_after_pipe;
    use super::multiple_bangs;
    use super::negated_unary_ops;
    use crate::test_support::emits_for_sh;

    #[test]
    fn prop_checkMultipleBangs1() {
        assert!(emits_for_sh(multiple_bangs, "! ! true"));
    }

    #[test]
    fn prop_checkMultipleBangs2() {
        assert!(!emits_for_sh(multiple_bangs, "! true"));
    }

    #[test]
    fn prop_checkBangAfterPipe1() {
        assert!(emits_for_sh(bang_after_pipe, "true | ! true"));
    }

    #[test]
    fn prop_checkBangAfterPipe2() {
        assert!(!emits_for_sh(bang_after_pipe, "true | ( ! true )"));
    }

    #[test]
    fn prop_checkBangAfterPipe3() {
        assert!(!emits_for_sh(bang_after_pipe, "! ! true | true"));
    }

    #[test]
    fn prop_checkNegatedUnaryOps1() {
        assert!(emits_for_sh(negated_unary_ops, "[ ! -o braceexpand ]"));
    }

    #[test]
    fn prop_checkNegatedUnaryOps2() {
        assert!(!emits_for_sh(negated_unary_ops, "[ -o braceexpand ]"));
    }

    #[test]
    fn prop_checkNegatedUnaryOps3() {
        assert!(!emits_for_sh(negated_unary_ops, "[[ ! -o braceexpand ]]"));
    }

    #[test]
    fn prop_checkNegatedUnaryOps4() {
        assert!(!emits_for_sh(negated_unary_ops, "! [ -o braceexpand ]"));
    }

    #[test]
    fn prop_checkNegatedUnaryOps5() {
        assert!(emits_for_sh(negated_unary_ops, "[ ! -a file ]"));
    }
}
