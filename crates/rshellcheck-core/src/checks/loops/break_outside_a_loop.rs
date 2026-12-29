//! `break` and `continue` outside a loop.
//!
//! SC2104, SC2105, SC2106

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::places::Left;
use crate::facts::places::what_a_break_leaves;
use crate::script::commands::get_command_name;
use crate::script::tree::Token;

pub fn check_loop_keyword_scope(params: &Parameters, t: &Token, out: &mut Out) {
    let Some(name) = get_command_name(t) else {
        return;
    };
    if name != "continue" && name != "break" {
        return;
    }
    match what_a_break_leaves(params, t) {
        Left::Loop => {}
        Left::Subshell(kind) => warn(
            out,
            t.id(),
            2106,
            &format!("This only exits the subshell caused by the {kind}."),
        ),
        Left::Function => err(
            out,
            t.id(),
            2104,
            &format!("In functions, use return instead of {name}."),
        ),
        Left::Nothing => err(
            out,
            t.id(),
            2105,
            &format!("{name} is only valid in loops."),
        ),
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_loop_keyword_scope;
    use crate::test_support::emits;
    use crate::test_support::emits_code;

    #[test]
    fn prop_checkLoopKeywordScope1() {
        assert!(emits(check_loop_keyword_scope, "continue 2"));
    }

    #[test]
    fn prop_checkLoopKeywordScope2() {
        assert!(emits(
            check_loop_keyword_scope,
            "for f; do ( break; ); done"
        ));
    }

    #[test]
    fn prop_checkLoopKeywordScope3() {
        assert!(emits(
            check_loop_keyword_scope,
            "if true; then continue; fi"
        ));
    }

    #[test]
    fn prop_checkLoopKeywordScope4() {
        assert!(!emits(
            check_loop_keyword_scope,
            "while true; do break; done"
        ));
    }

    #[test]
    fn prop_checkLoopKeywordScope5() {
        assert!(emits(check_loop_keyword_scope, "if true; then break; fi"));
    }

    #[test]
    fn prop_checkLoopKeywordScope6() {
        assert!(emits(
            check_loop_keyword_scope,
            "while true; do true | { break; }; done"
        ));
    }

    #[test]
    fn prop_checkLoopKeywordScope7() {
        assert!(!emits(
            check_loop_keyword_scope,
            "#!/bin/ksh\nwhile true; do true | { break; }; done"
        ));
    }

    #[test]
    fn prop_lks_break_toplevel() {
        assert!(emits_code(check_loop_keyword_scope, "break", 2105));
    }

    #[test]
    fn prop_lks_continue_toplevel() {
        assert!(emits_code(check_loop_keyword_scope, "continue", 2105));
    }

    #[test]
    fn prop_lks_in_function() {
        assert!(emits_code(
            check_loop_keyword_scope,
            "foo() { break; }",
            2104
        ));
    }

    #[test]
    fn prop_lks_subshell_in_loop() {
        assert!(emits_code(
            check_loop_keyword_scope,
            "while true; do ( break ); done",
            2106
        ));
    }
}
