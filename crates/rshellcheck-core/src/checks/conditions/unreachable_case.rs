//! A pattern of a `case` that can never match.
//!
//! SC2194, SC2195, SC2221, SC2222

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::pseudo_glob::PseudoGlob;
use crate::facts::pseudo_glob::pseudo_glob_is_superset_of;
use crate::facts::pseudo_glob::pseudo_globs_can_overlap;
use crate::facts::pseudo_glob::word_to_exact_pseudo_glob;
use crate::facts::pseudo_glob::word_to_pseudo_glob;
use crate::facts::words::is_constant;
use crate::script::tree::CaseType;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2194 / SC2195 / SC2221 / SC2222 — `checkUnmatchableCases`.
pub fn check_unmatchable_cases(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_CaseExpression { word, cases } = &*t.inner {
        // all patterns
        let all_patterns: Vec<&Token> = cases.iter().flat_map(|(_, ps, _)| ps.iter()).collect();
        // only CaseBreak branches for shadowing
        let break_patterns: Vec<&Token> = cases
            .iter()
            .filter(|(ct, _, _)| *ct == CaseType::CaseBreak)
            .flat_map(|(_, ps, _)| ps.iter())
            .collect();

        if is_constant(word) {
            warn(
                out,
                word.id(),
                2194,
                "This word is constant. Did you forget the $ on a variable?",
            );
        } else {
            let target = word_to_pseudo_glob(word);
            for candidate in &all_patterns {
                if !pseudo_globs_can_overlap(&target, &word_to_pseudo_glob(candidate)) {
                    warn(
                        out,
                        candidate.id(),
                        2195,
                        "This pattern will never match the case statement's word. Double check them.",
                    );
                }
            }
        }

        // dominators = zip exactGlobs (tails (drop 1 fuzzyGlobs))
        let exact_globs: Vec<(&Token, Option<Vec<PseudoGlob>>)> = break_patterns
            .iter()
            .map(|p| (*p, word_to_exact_pseudo_glob(p)))
            .collect();
        let fuzzy_globs: Vec<(&Token, Vec<PseudoGlob>)> = break_patterns
            .iter()
            .map(|p| (*p, word_to_pseudo_glob(p)))
            .collect();

        for (i, (glob_tok, exact)) in exact_globs.iter().enumerate() {
            if let Some(x) = exact {
                // rest = fuzzy_globs[i+1 ..]
                let rest = &fuzzy_globs[(i + 1).min(fuzzy_globs.len())..];
                if let Some((first_tok, _)) =
                    rest.iter().find(|(_, p)| pseudo_glob_is_superset_of(x, p))
                {
                    warn(
                        out,
                        glob_tok.id(),
                        2221,
                        &format!(
                            "This pattern always overrides a later one{}",
                            pattern_context(params, first_tok.id())
                        ),
                    );
                    warn(
                        out,
                        first_tok.id(),
                        2222,
                        &format!(
                            "This pattern never matches because of a previous pattern{}",
                            pattern_context(params, glob_tok.id())
                        ),
                    );
                }
            }
        }
    }
}

fn pattern_context(params: &Parameters, id: Id) -> String {
    match params.token_positions.get(&id) {
        Some((start, _)) => format!(" on line {}.", start.line),
        None => ".".to_string(),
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
