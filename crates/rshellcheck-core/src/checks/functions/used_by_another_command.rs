//! A function given to `sudo`, `xargs` or another program that can't run it.
//!
//! SC2032, SC2033

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::on_which_line;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::functions_and_aliases::given_to_a_program;
use crate::script::tree::Token;

pub fn check_functions_used_externally(params: &Parameters, root: &Token, out: &mut Out) {
    for given in given_to_a_program(params, root) {
        let place = on_which_line(params, given.command);
        warn(
            out,
            given.argument,
            2033,
            "Shell functions can't be passed to external commands. Use separate script or sh -c.",
        );
        info(
            out,
            given.definition,
            2032,
            &format!(
                "This function can't be invoked via {}{place}",
                given.program
            ),
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_functions_used_externally;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkFunctionsUsedExternally1() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; sudo foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally2() {
        assert!(tree_emits(
            check_functions_used_externally,
            "alias f='a'; xargs -0 f"
        ));
    }

    /// The alias is `foob` in bash 5.2 and 5.3.
    #[test]
    fn an_alias_with_a_variable_in_its_name_has_another_name() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "x=b; alias foo$x='a'; sudo foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally2b() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "alias f='a'; find . -type f"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally2c() {
        assert!(tree_emits(
            check_functions_used_externally,
            "alias f='a'; find . -type f -exec f {} +"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally3() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "f() { :; }; echo f"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally4() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "foo() { :; }; run0 \"foo\""
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally5() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; ssh host foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally6() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "foo() { :; }; ssh host echo foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally7() {
        assert!(!tree_emits(
            check_functions_used_externally,
            "install() { :; }; sudo apt-get install foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally8() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; command sudo foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally9() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; exec -c doas foo"
        ));
    }

    #[test]
    fn prop_checkFunctionsUsedExternally10() {
        assert!(tree_emits(
            check_functions_used_externally,
            "foo() { :; }; timeout -p 10 foo"
        ));
    }
}
