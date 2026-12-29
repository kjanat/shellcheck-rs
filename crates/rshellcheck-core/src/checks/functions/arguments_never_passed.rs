//! A function that reads `$1` while nobody gives it arguments.
//!
//! SC2119, SC2120

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::should_ignore_code;
use crate::facts::positional_parameters::WithoutArguments;
use crate::facts::positional_parameters::functions_without_arguments;
use crate::script::literals::e4m;
use crate::script::tree::Token;

pub fn check_unpassed_in_functions(params: &Parameters, root: &Token, out: &mut Out) {
    for WithoutArguments { function, calls } in functions_without_arguments(params, root) {
        if should_ignore_code(params, 2120, &function.token) {
            continue;
        }
        let name = &function.name;
        for call in calls {
            info(
                out,
                call.id(),
                2119,
                &format!(
                    "Use {} \"$@\" if function's $1 should mean script's $1.",
                    e4m(name)
                ),
            );
        }
        warn(
            out,
            function.token.id(),
            2120,
            &format!("{name} references arguments, but none are ever passed."),
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unpassed_in_functions;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkUnpassedInFunctions1() {
        assert!(tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $1; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions2() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $1; };"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions3() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $lol; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions4() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $0; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions5() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $1; }; foo 'lol'; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions6() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { set -- *; echo $1; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions7() {
        assert!(tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $1; }; foo; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions8() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $((1)); }; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions9() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $(($b)); }; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions10() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $!; }; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions11() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { bar() { echo $1; }; bar baz; }; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions12() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo ${!var*}; }; foo;"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions13() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "# shellcheck disable=SC2120\nfoo() { echo $1; }\nfoo\n"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions14() {
        assert!(tree_emits(
            check_unpassed_in_functions,
            "foo() { echo $#; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions15() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo ${1-x}; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions16() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { echo ${1:-x}; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions17() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { mycommand ${1+--verbose}; }; foo"
        ));
    }

    #[test]
    fn prop_checkUnpassedInFunctions18() {
        assert!(!tree_emits(
            check_unpassed_in_functions,
            "foo() { if mycheck; then foo ${1?Missing}; fi; }; foo"
        ));
    }
}
