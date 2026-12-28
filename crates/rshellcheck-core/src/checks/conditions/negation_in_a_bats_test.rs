//! `!` in a test of Bats, which can't fail there.
//!
//! SC2314, SC2315

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::err_with_fix;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_start;
use crate::checks::finding::style;
use crate::checks::finding::style_with_fix;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_bats_test_does_not_use_negation(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_BatsTest { body, .. } = &*t.inner else {
        return;
    };
    let InnerToken::T_BraceGroup(commands) = &*body.inner else {
        return;
    };
    let is_last = |x: &Token| commands.last().is_some_and(|c| c == x);
    for cmd in commands {
        if let InnerToken::T_Banged(inner) = &*cmd.inner {
            // T_Banged (T_Pipeline _ _ [T_Redirecting _ _ (T_Condition ..)])
            let is_condition = matches!(&*inner.inner, InnerToken::T_Pipeline { commands, .. }
                if commands.len() == 1
                    && matches!(&*commands[0].inner, InnerToken::T_Redirecting { cmd, .. }
                        if matches!(&*cmd.inner, InnerToken::T_Condition { .. })));
            if is_condition {
                if is_last(cmd) {
                    style(
                        out,
                        cmd.id(),
                        2315,
                        "In Bats, ! will not fail the test if it is not the last command anymore. Fold the `!` into the conditional!",
                    );
                } else {
                    err(
                        out,
                        cmd.id(),
                        2315,
                        "In Bats, ! does not cause a test failure. Fold the `!` into the conditional!",
                    );
                }
            } else {
                if is_last(cmd) {
                    style_with_fix(
                        out,
                        cmd.id(),
                        2314,
                        "In Bats, ! will not fail the test if it is not the last command anymore. Use `run ! ` (on Bats >= 1.5.0) instead.",
                        fix_with(vec![replace_start(params, cmd.id(), 0, "run ")]),
                    );
                } else {
                    err_with_fix(
                        out,
                        cmd.id(),
                        2314,
                        "In Bats, ! does not cause a test failure. Use 'run ! ' (on Bats >= 1.5.0) instead.",
                        fix_with(vec![replace_start(params, cmd.id(), 0, "run ")]),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_bats_test_does_not_use_negation;
    use crate::test_support::codes;
    use crate::test_support::emits;

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation1() {
        assert!(emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { ! true;  false; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation2() {
        assert!(emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { ! [[ -e test ]]; false; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation3() {
        assert!(emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { ! [ -e test ]; false; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation4() {
        assert!(!emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { run ! true; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation5() {
        assert!(!emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { ! [[ -e test ]] || false; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation6() {
        assert!(!emits(
            check_bats_test_does_not_use_negation,
            "#!/usr/bin/env/bats\n@test \"name\" { ! [ -e test ] || false; }"
        ));
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation7() {
        assert_eq!(
            codes(
                check_bats_test_does_not_use_negation,
                "#!/usr/bin/env/bats\n@test \"name\" { ! true; }"
            ),
            vec![2314]
        );
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation8() {
        assert_eq!(
            codes(
                check_bats_test_does_not_use_negation,
                "#!/usr/bin/env/bats\n@test \"name\" { ! [[ -e test ]]; }"
            ),
            vec![2315]
        );
    }

    #[test]
    fn prop_checkBatsTestDoesNotUseNegation9() {
        assert_eq!(
            codes(
                check_bats_test_does_not_use_negation,
                "#!/usr/bin/env/bats\n@test \"name\" { ! [ -e test ]; }"
            ),
            vec![2315]
        );
    }
}
