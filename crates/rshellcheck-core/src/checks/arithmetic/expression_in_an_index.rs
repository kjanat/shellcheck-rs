//! `$((..))` in the index of an array, which is an expression already.
//!
//! SC2321

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_end;
use crate::checks::finding::replace_start;
use crate::checks::finding::style_with_fix;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_unnecessary_arithmetic_expansion_index(params: &Parameters, t: &Token, out: &mut Out) {
    // T_Assignment _ mode var [TA_Sequence _ [ TA_Expansion _ [T_DollarArithmetic id _]]] val
    if let InnerToken::T_Assignment { indices, .. } = &*t.inner
        && indices.len() == 1
        && let InnerToken::TA_Sequence(seq) = &*indices[0].inner
        && seq.len() == 1
        && let InnerToken::TA_Expansion(exp) = &*seq[0].inner
        && exp.len() == 1
        && let InnerToken::T_DollarArithmetic(_) = &*exp[0].inner
    {
        let id = exp[0].id();
        let fix = fix_with(vec![
            replace_start(params, id, 3, ""), // Remove "$(("
            replace_end(params, id, 2, ""),   // Remove "))"
        ]);
        style_with_fix(
            out,
            id,
            2321,
            "Array indices are already arithmetic contexts. Prefer removing the $(( and )).",
            fix,
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unnecessary_arithmetic_expansion_index;
    use crate::test_support::emits;

    #[test]
    fn prop_checkUnnecessaryArithmeticExpansionIndex1() {
        assert!(emits(
            check_unnecessary_arithmetic_expansion_index,
            "a[$((1+1))]=n"
        ));
    }

    #[test]
    fn prop_checkUnnecessaryArithmeticExpansionIndex2() {
        assert!(!(emits(check_unnecessary_arithmetic_expansion_index, "a[1+1]=n")));
    }

    #[test]
    fn prop_checkUnnecessaryArithmeticExpansionIndex3() {
        assert!(
            !(emits(
                check_unnecessary_arithmetic_expansion_index,
                "a[$(echo $((1+1)))]=n"
            ))
        );
    }

    #[test]
    fn prop_checkUnnecessaryArithmeticExpansionIndex4() {
        assert!(
            !(emits(
                check_unnecessary_arithmetic_expansion_index,
                "declare -A a; a[$((1+1))]=val"
            ))
        );
    }
}
