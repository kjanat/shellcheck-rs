//! `!` before a command whose status nobody reads.
//!
//! SC2251

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::info_with_fix;
use crate::checks::finding::replace_end;
use crate::checks::finding::replace_start;
use crate::facts::context::Parameters;
use crate::facts::places::in_condition;
use crate::facts::unread_status::non_returning_commands;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_useless_bang(params: &Parameters, t: &Token, out: &mut Out) {
    if !params.has_set_e() {
        return;
    }
    for c in non_returning_commands(params, t) {
        check_bang(params, c, out);
    }
}

fn check_bang(params: &Parameters, mut t: &Token, out: &mut Out) {
    while let InnerToken::T_Annotation { token, .. } = &*t.inner {
        t = token;
    }
    if let InnerToken::T_Banged(cmd) = &*t.inner
        && !in_condition(params, t)
    {
        info_with_fix(
            out,
            t.id(),
            2251,
            "This ! is not on a condition and skips errexit. Use `&& exit 1` instead, or make sure $? is checked.",
            fix_with(vec![
                replace_start(params, t.id(), 1, ""),
                replace_end(params, cmd.id(), 0, " && exit 1"),
            ]),
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_useless_bang;
    use crate::test_support::emits;

    #[test]
    fn prop_checkUselessBang1() {
        assert!(emits(check_useless_bang, "set -e; ! true; rest"));
    }

    #[test]
    fn prop_checkUselessBang2() {
        assert!(!emits(check_useless_bang, "! true; rest"));
    }

    #[test]
    fn prop_checkUselessBang3() {
        assert!(emits(
            check_useless_bang,
            "set -e; while true; do ! true; done"
        ));
    }

    #[test]
    fn prop_checkUselessBang4() {
        assert!(!emits(
            check_useless_bang,
            "set -e; if ! true; then true; fi"
        ));
    }

    #[test]
    fn prop_checkUselessBang5() {
        assert!(!emits(check_useless_bang, "set -e; ( ! true )"));
    }

    #[test]
    fn prop_checkUselessBang6() {
        assert!(emits(check_useless_bang, "set -e; { ! true; }"));
    }

    #[test]
    fn prop_checkUselessBang7() {
        assert!(!emits(check_useless_bang, "set -e; x() { ! [ x ]; }"));
    }

    #[test]
    fn prop_checkUselessBang8() {
        assert!(!emits(
            check_useless_bang,
            "set -e; if { ! true; }; then true; fi"
        ));
    }

    #[test]
    fn prop_checkUselessBang9() {
        assert!(!emits(
            check_useless_bang,
            "set -e; while ! true; do true; done"
        ));
    }

    #[test]
    fn prop_checkUselessBang10() {
        assert!(emits(
            check_useless_bang,
            "set -e\nshellcheck disable=SC0000\n! true\nrest"
        ));
    }
}
