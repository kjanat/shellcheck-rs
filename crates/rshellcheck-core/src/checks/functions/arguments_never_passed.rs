//! A function that reads `$1` while nobody gives it arguments.
//!
//! SC2119, SC2120

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::should_ignore_code;
use crate::facts::positional_parameters::functions_of;
use crate::script::literals::e4m;
use crate::script::literals::get_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use std::collections::HashMap;

pub fn check_unpassed_in_functions(params: &Parameters, root: &Token, out: &mut Out) {
    // functionMap: name -> function token, for functions that reference a
    // positional parameter directly and never assign one.
    let mut function_map: HashMap<String, Token> = HashMap::new();
    for function in functions_of(params, root) {
        if function.reads_one && !function.sets_one {
            // Map.fromList keeps the last entry for a key in preorder.
            function_map.insert(function.name, function.token);
        }
    }

    // referenceList: (name, argumentless, callsite) for every call of a
    // tracked function.
    let mut reference_list: Vec<(String, bool, Token)> = Vec::new();
    root.visit_preorder(&mut |t| {
        if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
            && let Some((cmd, args)) = words.split_first()
            && let Some(str) = get_literal_string(cmd)
            && function_map.contains_key(&str)
        {
            reference_list.push((str, args.is_empty(), t.clone()));
        }
    });

    // Group by name (order within/among groups is irrelevant: output is sorted).
    let mut groups: HashMap<String, Vec<(String, bool, Token)>> = HashMap::new();
    for entry in reference_list {
        groups.entry(entry.0.clone()).or_default().push(entry);
    }

    for (name, group) in &groups {
        let all_argumentless = group.iter().all(|(_, b, _)| *b);
        if !all_argumentless {
            continue;
        }
        let func = &function_map[name];
        let ignoring = should_ignore_code(params, 2120, func);
        if ignoring {
            continue;
        }
        for (_, _, thing) in group {
            info(
                out,
                thing.id(),
                2119,
                &format!(
                    "Use {} \"$@\" if function's $1 should mean script's $1.",
                    e4m(name)
                ),
            );
        }
        warn(
            out,
            func.id(),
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
