//! `( [ .. ] )`, a subshell that a test does not need.
//!
//! SC2233, SC2234, SC2235

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::facts::context::Parameters;
use crate::facts::subshells_with_tests::Use;
use crate::facts::subshells_with_tests::subshells_with_only_tests;
use crate::script::tree::Token;

/// `checkSubshelledTests`.
pub fn check_subshelled_tests(params: &Parameters, root: &Token, out: &mut Out) {
    for (subshell, use_of_it) in subshells_with_only_tests(params, root) {
        let (code, message) = match use_of_it {
            Use::Condition => (
                2233,
                "Remove superfluous (..) around condition to avoid subshell overhead.",
            ),
            Use::OneTest => (
                2234,
                "Remove superfluous (..) around test command to avoid subshell overhead.",
            ),
            Use::Group => (
                2235,
                "Use { ..; } instead of (..) to avoid subshell overhead.",
            ),
        };
        style(out, subshell, code, message);
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_subshelled_tests;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkSubshelledTests1() {
        assert!(tree_emits(
            check_subshelled_tests,
            "a && ( [ b ] || ! [ c ] )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests2() {
        assert!(tree_emits(check_subshelled_tests, "( [ a ] )"));
    }

    #[test]
    fn prop_checkSubshelledTests3() {
        assert!(tree_emits(
            check_subshelled_tests,
            "( [ a ] && [ b ] || test c )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests4() {
        assert!(tree_emits(
            check_subshelled_tests,
            "( [ a ] && { [ b ] && [ c ]; } )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests5() {
        assert!(!tree_emits(
            check_subshelled_tests,
            "( [[ ${var:=x} = y ]] )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests6() {
        assert!(!tree_emits(
            check_subshelled_tests,
            "( [[ $((i++)) = 10 ]] )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests7() {
        assert!(!tree_emits(
            check_subshelled_tests,
            "( [[ $((i+=1)) = 10 ]] )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests8() {
        assert!(tree_emits(
            check_subshelled_tests,
            "# shellcheck disable=SC2234\nf() ( [[ x ]] )"
        ));
    }
}
