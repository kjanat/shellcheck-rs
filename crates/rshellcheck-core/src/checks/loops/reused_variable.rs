//! A loop in a loop with the same variable.
//!
//! SC2165, SC2167

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::places::outer_loop_with_the_same_variable;
use crate::script::tree::Token;

pub fn check_loop_variable_reassignment(params: &Parameters, token: &Token, out: &mut Out) {
    if let Some(next) = outer_loop_with_the_same_variable(params, token) {
        warn(
            out,
            token.id(),
            2165,
            "This nested loop overrides the index variable of its parent.",
        );
        warn(
            out,
            next.id(),
            2167,
            "This parent loop has its index variable overridden.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_loop_variable_reassignment;
    use crate::test_support::emits;

    #[test]
    fn prop_checkLoopVariableReassignment1() {
        assert!(emits(
            check_loop_variable_reassignment,
            "for i in *; do for i in *.bar; do true; done; done"
        ));
    }

    #[test]
    fn prop_checkLoopVariableReassignment2() {
        assert!(emits(
            check_loop_variable_reassignment,
            "for i in *; do for((i=0; i<3; i++)); do true; done; done"
        ));
    }

    #[test]
    fn prop_checkLoopVariableReassignment3() {
        assert!(!emits(
            check_loop_variable_reassignment,
            "for i in *; do for j in *.bar; do true; done; done"
        ));
    }

    #[test]
    fn prop_checkLoopVariableReassignment4() {
        assert!(!emits(
            check_loop_variable_reassignment,
            "for _ in *; do for _ in *.bar; do true; done; done"
        ));
    }
}
