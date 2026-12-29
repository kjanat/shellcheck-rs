//! An array from words that split.
//!
//! SC2206, SC2207

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::expansions::is_counting_reference;
use crate::facts::expansions::is_quoted_alternative_reference;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;
use crate::shells::known_variables::variables_without_spaces;

pub fn check_splitting_in_arrays(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Array(elements) = &*t.inner {
        for word in elements {
            if let InnerToken::T_NormalWord(parts) = &*word.inner {
                for part in parts {
                    check_splitting_part(params, part, out);
                }
            }
        }
    }
}

fn check_splitting_part(params: &Parameters, part: &Token, out: &mut Out) {
    match &*part.inner {
        InnerToken::T_DollarExpansion(_)
        | InnerToken::T_DollarBraceCommandExpansion { .. }
        | InnerToken::T_Backticked(_) => {
            let msg = if params.dialect.has(Feature::ReadWithACapitalA) {
                "Prefer read -A or while read to split command output (or quote to avoid splitting)."
            } else {
                "Prefer mapfile or read -a to split command output (or quote to avoid splitting)."
            };
            warn(out, part.id(), 2207, msg);
        }
        InnerToken::T_DollarBraced { op, .. } => {
            let reference = crate::facts::expansions::get_braced_reference(
                params.dialect,
                &crate::script::literals::oversimplify(op).concat(),
            );
            if !is_counting_reference(part)
                && !is_quoted_alternative_reference(params.dialect, part)
                && !variables_without_spaces().any(|name| name == reference)
            {
                let msg = if params.dialect.has(Feature::ReadWithACapitalA) {
                    "Quote to prevent word splitting/globbing, or split robustly with read -A or while read."
                } else {
                    "Quote to prevent word splitting/globbing, or split robustly with mapfile or read -a."
                };
                warn(out, part.id(), 2206, msg);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_splitting_in_arrays;
    use crate::test_support::emits;

    #[test]
    fn prop_checkSplittingInArrays1() {
        assert!(emits(check_splitting_in_arrays, "a=( $var )"));
    }

    #[test]
    fn prop_checkSplittingInArrays2() {
        assert!(emits(check_splitting_in_arrays, "a=( $(cmd) )"));
    }

    #[test]
    fn prop_checkSplittingInArrays3() {
        assert!(!emits(check_splitting_in_arrays, "a=( \"$var\" )"));
    }

    #[test]
    fn prop_checkSplittingInArrays4() {
        assert!(!emits(check_splitting_in_arrays, "a=( \"$(cmd)\" )"));
    }

    #[test]
    fn prop_checkSplittingInArrays5() {
        assert!(!emits(check_splitting_in_arrays, "a=( $! $$ $# )"));
    }

    #[test]
    fn prop_checkSplittingInArrays6() {
        assert!(!emits(check_splitting_in_arrays, "a=( ${#arr[@]} )"));
    }

    #[test]
    fn prop_checkSplittingInArrays7() {
        assert!(!emits(check_splitting_in_arrays, "a=( foo{1,2} )"));
    }

    #[test]
    fn prop_checkSplittingInArrays8() {
        assert!(!emits(check_splitting_in_arrays, "a=( * )"));
    }
}
