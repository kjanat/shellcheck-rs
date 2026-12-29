//! A pattern of a `case` that can never match.
//!
//! SC2194, SC2195, SC2221, SC2222

use crate::checks::finding::Out;
use crate::checks::finding::on_which_line;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::pseudo_glob::patterns_behind_a_wider_one;
use crate::facts::pseudo_glob::patterns_that_never_match;
use crate::facts::words::is_constant;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2194 / SC2195 / SC2221 / SC2222 — `checkUnmatchableCases`.
pub fn check_unmatchable_cases(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_CaseExpression { word, cases } = &*t.inner {
        if is_constant(word) {
            warn(
                out,
                word.id(),
                2194,
                "This word is constant. Did you forget the $ on a variable?",
            );
        } else {
            for pattern in patterns_that_never_match(word, cases) {
                warn(
                    out,
                    pattern.id(),
                    2195,
                    "This pattern will never match the case statement's word. Double check them.",
                );
            }
        }

        for (earlier, later) in patterns_behind_a_wider_one(cases) {
            warn(
                out,
                earlier.id(),
                2221,
                &format!(
                    "This pattern always overrides a later one{}",
                    on_which_line(params, later.id())
                ),
            );
            warn(
                out,
                later.id(),
                2222,
                &format!(
                    "This pattern never matches because of a previous pattern{}",
                    on_which_line(params, earlier.id())
                ),
            );
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unmatchable_cases;
    use crate::test_support::emits;
    use crate::test_support::emits_code;

    #[test]
    fn prop_checkUnmatchableCases1() {
        assert!(emits(
            check_unmatchable_cases,
            "case foo in bar) true; esac"
        ));
    }

    #[test]
    fn prop_checkUnmatchableCases2() {
        assert!(emits(
            check_unmatchable_cases,
            "case foo-$bar in ??|*) true; esac"
        ));
    }

    #[test]
    fn prop_checkUnmatchableCases3() {
        assert!(emits(
            check_unmatchable_cases,
            "case foo in foo) true; esac"
        ));
    }

    #[test]
    fn prop_checkUnmatchableCases4() {
        assert!(!emits(
            check_unmatchable_cases,
            "case foo-$bar in foo*|*bar|*baz*) true; esac"
        ));
    }

    #[test]
    fn prop_checkUnmatchableCases5() {
        assert!(emits(
            check_unmatchable_cases,
            "case $f in *.txt) true;; f??.txt) false;; esac"
        ));
    }

    #[test]
    fn prop_checkUnmatchableCases6() {
        assert!(!emits(
            check_unmatchable_cases,
            "case $f in ?*) true;; *) false;; esac"
        ));
    }

    #[test]
    fn prop_checkUnmatchableCases7() {
        assert!(!emits(
            check_unmatchable_cases,
            "case $f in $(x)) true;; asdf) false;; esac"
        ));
    }

    #[test]
    fn prop_checkUnmatchableCases8() {
        assert!(emits(
            check_unmatchable_cases,
            "case $f in cow) true;; bar|cow) false;; esac"
        ));
    }

    #[test]
    fn prop_checkUnmatchableCases9() {
        assert!(!emits(
            check_unmatchable_cases,
            "case $f in x) true;;& x) false;; esac"
        ));
    }

    #[test]
    fn a_question_mark_is_a_superset_of_a_question_mark() {
        assert!(emits_code(
            check_unmatchable_cases,
            "case \"$x\" in a?) : ;; a?) : ;; esac",
            2221
        ));
    }
}
