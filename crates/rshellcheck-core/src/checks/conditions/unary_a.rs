//! `[ -a file ]`, the old spelling of `-e`.
//!
//! SC2331

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_start;
use crate::checks::finding::style_with_fix;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2331 — `checkUnaryTestA`.
pub fn check_unary_test_a(params: &Parameters, t: &Token, out: &mut Out) {
    // See Haskell definition below (~5265).
    check_unary_test_a_impl(params, t, out);
}

fn check_unary_test_a_impl(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TC_Unary { op, .. } = &*t.inner
        && op == "-a"
    {
        style_with_fix(
            out,
            t.id(),
            2331,
            "For file existence, prefer standard -e over legacy -a.",
            fix_with(vec![replace_start(params, t.id(), 2, "-e")]),
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unary_test_a;
    use crate::test_support::emits;

    #[test]
    fn prop_checkUnaryTestA1() {
        assert!(emits(check_unary_test_a, "[ -a foo ]"));
    }

    #[test]
    fn prop_checkUnaryTestA2() {
        assert!(emits(check_unary_test_a, "[ ! -a foo ]"));
    }

    #[test]
    fn prop_checkUnaryTestA3() {
        assert!(!emits(check_unary_test_a, "[ foo -a bar ]"));
    }
}
