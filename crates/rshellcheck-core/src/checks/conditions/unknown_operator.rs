//! An operator that no test has.
//!
//! SC2057, SC2058

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::keywords::UNARY_TEST_OPS;
use crate::script::keywords::is_binary_test_op;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2057 / SC2058 — `checkValidCondOps`.
pub fn check_valid_cond_ops(_params: &Parameters, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::TC_Binary { op, .. } if !is_binary_test_op(op) => {
            warn(out, t.id(), 2057, "Unknown binary operator.");
        }
        InnerToken::TC_Unary { op, .. } if !UNARY_TEST_OPS.contains(&op.as_str()) => {
            warn(out, t.id(), 2058, "Unknown unary operator.");
        }
        _ => {}
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_valid_cond_ops;
    use crate::test_support::emits;

    #[test]
    fn prop_checkValidCondOps1() {
        assert!(emits(check_valid_cond_ops, "[[ a -xz b ]]"));
    }

    #[test]
    fn prop_checkValidCondOps2() {
        assert!(emits(check_valid_cond_ops, "[ -M a ]"));
    }

    #[test]
    fn prop_checkValidCondOps2a() {
        assert!(!emits(check_valid_cond_ops, "[ 3 \\> 2 ]"));
    }

    #[test]
    fn prop_checkValidCondOps3() {
        assert!(!emits(check_valid_cond_ops, "[ 1 = 2 -a 3 -ge 4 ]"));
    }

    #[test]
    fn prop_checkValidCondOps4() {
        assert!(!emits(check_valid_cond_ops, "[[ ! -v foo ]]"));
    }

    #[test]
    fn prop_checkValidCondOps5() {
        assert!(!emits(check_valid_cond_ops, "[ \\! -e foo ]"));
    }

    #[test]
    fn prop_checkValidCondOps6() {
        assert!(!emits(check_valid_cond_ops, "[ '!' -e foo ]"));
    }
}
