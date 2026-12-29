//! `x=1 command $x`, where `$x` still has the old value.
//!
//! SC2097, SC2098

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::prefix_assignments::assignments_that_come_too_late;
use crate::script::tree::Token;

/// `checkPrefixAssignmentReference`.
pub fn check_prefix_assignment_reference(params: &Parameters, root: &Token, out: &mut Out) {
    for (assignment, expansion) in assignments_that_come_too_late(params, root) {
        warn(
            out,
            assignment,
            2097,
            "This assignment is only seen by the forked process.",
        );
        warn(
            out,
            expansion,
            2098,
            "This expansion will not see the mentioned assignment.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_prefix_assignment_reference;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkPrefixAssign1() {
        assert!(tree_emits(
            check_prefix_assignment_reference,
            "var=foo echo $var"
        ));
    }

    #[test]
    fn prop_checkPrefixAssign2() {
        assert!(!tree_emits(
            check_prefix_assignment_reference,
            "var=$(echo $var) cmd"
        ));
    }
}
