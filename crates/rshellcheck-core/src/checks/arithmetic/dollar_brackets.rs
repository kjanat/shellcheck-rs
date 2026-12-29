//! The old notation `$[..]` for `$((..))`.
//!
//! SC2007

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_dollar_brackets(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_DollarBracket(_) = &*t.inner {
        style(out, t.id(), 2007, "Use $((..)) instead of deprecated $[..]");
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_dollar_brackets;
    use crate::test_support::emits;

    #[test]
    fn prop_checkDollarBrackets1() {
        assert!(emits(check_dollar_brackets, "echo $[1+2]"));
    }

    #[test]
    fn prop_checkDollarBrackets2() {
        assert!(!emits(check_dollar_brackets, "echo $((1+2))"));
    }
}
