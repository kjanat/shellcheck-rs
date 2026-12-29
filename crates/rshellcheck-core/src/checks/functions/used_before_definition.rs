//! A function or an alias that is used too early.
//!
//! SC2218, SC2262, SC2263

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::info;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::is_sourced;
use crate::facts::context::should_ignore_code;
use crate::facts::functions_and_aliases::aliases_used_too_early;
use crate::facts::functions_and_aliases::calls_before_the_definition;
use crate::script::tree::Token;

pub fn check_use_before_definition(params: &Parameters, root: &Token, out: &mut Out) {
    for call in calls_before_the_definition(params, root) {
        err(
            out,
            call,
            2218,
            "This function is only defined later. Move the definition up.",
        );
    }
}

pub fn check_alias_used_in_same_parsing_unit(params: &Parameters, root: &Token, out: &mut Out) {
    for (alias, command) in aliases_used_too_early(params, root) {
        if is_sourced(params, &command) || should_ignore_code(params, 2262, &alias) {
            continue;
        }
        warn(
            out,
            alias.id(),
            2262,
            "This alias can't be defined and used in the same parsing unit. Use a function instead.",
        );
        info(
            out,
            command.id(),
            2263,
            "Since they're in the same parsing unit, this command will not refer to the previously mentioned alias.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_alias_used_in_same_parsing_unit;
    use super::check_use_before_definition;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit1() {
        assert!(tree_emits(
            check_alias_used_in_same_parsing_unit,
            "alias x=y; x"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit2() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            "alias x=y\nx"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit3() {
        assert!(tree_emits(
            check_alias_used_in_same_parsing_unit,
            "{ alias x=y\nx\n}"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit4() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            "alias x=y; 'x';"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit5() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            ":\n{\n#shellcheck disable=SC2262\nalias x=y\nx\n}"
        ));
    }

    #[test]
    fn prop_checkAliasUsedInSameParsingUnit6() {
        assert!(!tree_emits(
            check_alias_used_in_same_parsing_unit,
            ":\n{\n#shellcheck disable=SC2262\nalias x=y\nalias x=z\nx\n}"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition8() {
        assert!(!tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\n@test 'foo' { f; }\nf() { true; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition9() {
        assert!(!tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\n@test 'foo' { f; }\nsetup() { f() { true; }; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition10() {
        assert!(tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\n@test 'foo' {\n f\n f() { true; }\n}"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition11() {
        assert!(tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\nf\n@test 'foo' { true; }\nf() { true; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition12() {
        assert!(!tree_emits(
            check_use_before_definition,
            "setup() { f() { true; }; }; f; f() { true; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition13() {
        assert!(!tree_emits(
            check_use_before_definition,
            "#!/usr/bin/env bats\nsetup() { f() { true; }; }\n@test \"a\" {\n  f\n}\n@test \"b\" {\n  f() { true; }\n}"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition1() {
        assert!(tree_emits(check_use_before_definition, "f; f() { true; }"));
    }

    #[test]
    fn prop_checkUseBeforeDefinition2() {
        assert!(!(tree_emits(check_use_before_definition, "f() { true; }; f")));
    }

    #[test]
    fn prop_checkUseBeforeDefinition3() {
        assert!(
            !(tree_emits(
                check_use_before_definition,
                "if ! mycmd --version; then mycmd() { true; }; fi"
            ))
        );
    }

    #[test]
    fn prop_checkUseBeforeDefinition4() {
        assert!(!(tree_emits(check_use_before_definition, "mycmd || mycmd() { f; }")));
    }

    #[test]
    fn prop_checkUseBeforeDefinition5() {
        assert!(tree_emits(
            check_use_before_definition,
            "false || mycmd; mycmd() { f; }"
        ));
    }

    #[test]
    fn prop_checkUseBeforeDefinition6() {
        assert!(
            !(tree_emits(
                check_use_before_definition,
                "f() { one; }; f; f() { two; }; f"
            ))
        );
    }

    #[test]
    fn prop_checkUseBeforeDefinition7() {
        assert!(!tree_emits(
            check_use_before_definition,
            "f() { true; }\nreturn\necho \"$(f)\"\necho \"$(f)\""
        ));
    }
}
