//! A function that always calls itself.
//!
//! SC2264

use crate::checks::finding::Out;
use crate::checks::finding::err_with_fix;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_start;
use crate::facts::context::Parameters;
use crate::facts::functions_and_aliases::certain_calls_of_itself;
use crate::script::tree::Token;

pub fn check_blatant_recursion(params: &Parameters, t: &Token, out: &mut Out) {
    for name in certain_calls_of_itself(t) {
        err_with_fix(
            out,
            name.id(),
            2264,
            "This function unconditionally re-invokes itself. Missing 'command'?",
            fix_with(vec![replace_start(params, name.id(), 0, "command ")]),
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_blatant_recursion;
    use crate::test_support::emits;

    #[test]
    fn prop_checkBlatantRecursion1() {
        assert!(emits(check_blatant_recursion, ":(){ :|:& };:"));
    }

    #[test]
    fn prop_checkBlatantRecursion2() {
        assert!(emits(check_blatant_recursion, "f() { f; }"));
    }

    #[test]
    fn prop_checkBlatantRecursion3() {
        assert!(!emits(check_blatant_recursion, "f() { command f; }"));
    }

    #[test]
    fn prop_checkBlatantRecursion4() {
        assert!(emits(
            check_blatant_recursion,
            "cd() { cd \"$lol/$1\" || exit; }"
        ));
    }

    #[test]
    fn prop_checkBlatantRecursion5() {
        assert!(!emits(
            check_blatant_recursion,
            "cd() { [ -z \"$1\" ] || cd \"$1\"; }"
        ));
    }

    #[test]
    fn prop_checkBlatantRecursion6() {
        assert!(!emits(
            check_blatant_recursion,
            "cd() { something; cd $1; }"
        ));
    }

    #[test]
    fn prop_checkBlatantRecursion7() {
        assert!(!emits(check_blatant_recursion, "cd() { builtin cd $1; }"));
    }
}
