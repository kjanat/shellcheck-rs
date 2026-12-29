//! `a && b || c`, where `c` can also run after `a`.
//!
//! SC2015

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::facts::places::in_condition;
use crate::facts::words::is_assignment;
use crate::script::commands::get_command_basename;
use crate::script::commands::is_test_command;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_shorthand_if(params: &Parameters, x: &Token, out: &mut Out) {
    // x@(T_OrIf _ (T_AndIf id _ b) (T_Pipeline _ _ t))
    let InnerToken::T_OrIf {
        lhs: or_lhs,
        rhs: or_rhs,
    } = &*x.inner
    else {
        return;
    };
    let (and_id, b) = match &*or_lhs.inner {
        InnerToken::T_AndIf { rhs, .. } => (or_lhs.id(), rhs),
        _ => return,
    };
    let InnerToken::T_Pipeline { commands, .. } = &*or_rhs.inner else {
        return;
    };

    // isOk [t] = isAssignment t || basename in [echo, exit, return, printf, true, :]
    let is_ok = if commands.len() == 1 {
        let cmd = &commands[0];
        is_assignment(cmd)
            || get_command_basename(cmd).is_some_and(|name| {
                name == "true"
                    || crate::shells::known_commands::STATUS_COMMANDS.contains(&name.as_str())
            })
    } else {
        false
    };

    if !is_ok && !in_condition(params, x) && !is_test_command(b) {
        info(
            out,
            and_id,
            2015,
            "Note that A && B || C is not if-then-else. C may run when A is true.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_shorthand_if;
    use crate::test_support::emits;

    #[test]
    fn prop_checkShorthandIf() {
        assert!(emits(
            check_shorthand_if,
            "[[ ! -z file ]] && scp file host || rm file"
        ));
    }

    #[test]
    fn prop_checkShorthandIf2() {
        assert!(!emits(
            check_shorthand_if,
            "[[ ! -z file ]] && { scp file host || echo 'Eek'; }"
        ));
    }

    #[test]
    fn prop_checkShorthandIf3() {
        assert!(!emits(check_shorthand_if, "foo && bar || echo baz"));
    }

    #[test]
    fn prop_checkShorthandIf4() {
        assert!(!emits(check_shorthand_if, "foo && a=b || a=c"));
    }

    #[test]
    fn prop_checkShorthandIf5() {
        assert!(!emits(check_shorthand_if, "foo && rm || printf b"));
    }

    #[test]
    fn prop_checkShorthandIf6() {
        assert!(!emits(
            check_shorthand_if,
            "if foo && bar || baz; then true; fi"
        ));
    }

    #[test]
    fn prop_checkShorthandIf7() {
        assert!(!emits(
            check_shorthand_if,
            "while foo && bar || baz; do true; done"
        ));
    }

    #[test]
    fn prop_checkShorthandIf8() {
        assert!(emits(
            check_shorthand_if,
            "if true; then foo && bar || baz; fi"
        ));
    }

    #[test]
    fn prop_checkShorthandIf9() {
        assert!(!emits(check_shorthand_if, "foo && [ -x /file ] || bar"));
    }

    #[test]
    fn prop_checkShorthandIf10() {
        assert!(!emits(check_shorthand_if, "foo && bar || true"));
    }

    #[test]
    fn prop_checkShorthandIf11() {
        assert!(emits(check_shorthand_if, "foo && bar || false"));
    }
}
