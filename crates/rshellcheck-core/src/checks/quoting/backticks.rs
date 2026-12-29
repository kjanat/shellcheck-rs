//! Backticks, where `$(..)` is easier to nest.
//!
//! SC2006

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_end;
use crate::checks::finding::replace_start;
use crate::checks::finding::style_with_fix;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// `checkBackticks` (SC2006): legacy backticks -> `$(...)`, with a fix.
pub fn check_backticks(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Backticked(list) = &*t.inner
        && !list.is_empty()
    {
        let fix = fix_with(vec![
            replace_start(params, t.id(), 1, "$("),
            replace_end(params, t.id(), 1, ")"),
        ]);
        style_with_fix(
            out,
            t.id(),
            2006,
            "Use $(...) notation instead of legacy backticks `...`.",
            fix,
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_backticks;
    use crate::test_support::emits;

    #[test]
    fn prop_checkBackticks1() {
        assert!(emits(check_backticks, "echo `foo`"));
    }

    #[test]
    fn prop_checkBackticks2() {
        assert!(!emits(check_backticks, "echo $(foo)"));
    }

    #[test]
    fn prop_checkBackticks3() {
        assert!(!emits(check_backticks, "echo `#inlined comment` foo"));
    }

    #[test]
    fn backticks_in_a_regular_expression_count() {
        assert!(emits(check_backticks, "[[ $1 =~ `a` ]]"));
        assert!(emits(check_backticks, "[[ $1 =~ (`a`)b ]]"));
        assert!(!emits(check_backticks, "[[ $1 =~ $(a) ]]"));
    }
}
