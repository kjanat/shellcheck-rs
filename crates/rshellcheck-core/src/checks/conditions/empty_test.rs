//! `[ ]` without a condition.
//!
//! SC2212

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2212 — `checkEmptyCondition`.
pub fn check_empty_condition(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TC_Empty { .. } = &*t.inner {
        style(
            out,
            t.id(),
            2212,
            "Use 'false' instead of empty [/[[ conditionals.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_empty_condition;
    use crate::test_support::emits;

    #[test]
    fn prop_checkEmptyCondition1() {
        assert!(emits(check_empty_condition, "if [ ]; then ..; fi"));
    }

    #[test]
    fn prop_checkEmptyCondition2() {
        assert!(!emits(check_empty_condition, "[ foo -o bar ]"));
    }
}
