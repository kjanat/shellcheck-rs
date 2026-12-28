//! A path with spaces before the wildcard of a `for`.
//!
//! SC2231

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::facts::words::is_glob;
use crate::facts::words::is_quoteable_expansion;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_for_loop_glob_variables(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_ForIn { items, .. } = &*t.inner else {
        return;
    };
    for word in items {
        if let InnerToken::T_NormalWord(parts) = &*word.inner
            && parts.iter().any(is_glob)
        {
            for p in parts.iter().filter(|x| is_quoteable_expansion(x)) {
                info(
                    out,
                    p.id(),
                    2231,
                    "Quote expansions in this for loop glob to prevent wordsplitting, e.g. \"$dir\"/*.txt .",
                );
            }
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_for_loop_glob_variables;
    use crate::test_support::emits;

    #[test]
    fn prop_checkForLoopGlobVariables1() {
        assert!(emits(
            check_for_loop_glob_variables,
            "for i in $var/*.txt; do true; done"
        ));
    }

    #[test]
    fn prop_checkForLoopGlobVariables2() {
        assert!(!emits(
            check_for_loop_glob_variables,
            "for i in \"$var\"/*.txt; do true; done"
        ));
    }

    #[test]
    fn prop_checkForLoopGlobVariables3() {
        assert!(!emits(
            check_for_loop_glob_variables,
            "for i in $var; do true; done"
        ));
    }
}
