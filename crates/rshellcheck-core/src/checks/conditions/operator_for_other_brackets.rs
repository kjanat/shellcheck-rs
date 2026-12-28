//! An operator of `[[ ]]` in `[ ]`, or the other way around.
//!
//! SC2074, SC2075, SC2107, SC2108, SC2109, SC2110, SC2166

use crate::Dialect;
use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2074 — `checkSingleBracketOperators`.
pub fn check_single_bracket_operators(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TC_Binary {
        typ: ConditionType::SingleBracket,
        op,
        ..
    } = &*t.inner
        && op == "=~"
        // ksh93 and yash have it there. SC3015 is about the shells without `[[ .. ]]`.
        && params.dialect.matches_patterns_in_double_brackets()
        && !matches!(params.dialect, Dialect::Ksh | Dialect::Yash)
    {
        err(
            out,
            t.id(),
            2074,
            "Can't use =~ in [ ]. Use [[..]] instead.",
        );
    }
}

/// SC2075 — `checkDoubleBracketOperators`.
pub fn check_double_bracket_operators(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TC_Binary {
        typ: ConditionType::DoubleBracket,
        op,
        ..
    } = &*t.inner
        && (op == "\\<" || op == "\\>")
    {
        err(
            out,
            t.id(),
            2075,
            &format!("Escaping {op} is required in [..], but invalid in [[..]]"),
        );
    }
}

/// SC2107/2108/2109/2110/2166 — `checkConditionalAndOrs`.
pub fn check_conditional_and_ors(_params: &Parameters, t: &Token, out: &mut Out) {
    use ConditionType::DoubleBracket;
    use ConditionType::SingleBracket;
    use InnerToken::TC_And;
    use InnerToken::TC_Or;
    match &*t.inner {
        TC_And {
            typ: SingleBracket,
            op,
            ..
        } if op == "&&" => {
            err(
                out,
                t.id(),
                2107,
                "Instead of [ a && b ], use [ a ] && [ b ].",
            );
        }
        TC_And {
            typ: DoubleBracket,
            op,
            ..
        } if op == "-a" => {
            err(out, t.id(), 2108, "In [[..]], use && instead of -a.");
        }
        TC_Or {
            typ: SingleBracket,
            op,
            ..
        } if op == "||" => {
            err(
                out,
                t.id(),
                2109,
                "Instead of [ a || b ], use [ a ] || [ b ].",
            );
        }
        TC_Or {
            typ: DoubleBracket,
            op,
            ..
        } if op == "-o" => {
            err(out, t.id(), 2110, "In [[..]], use || instead of -o.");
        }
        TC_And {
            typ: SingleBracket,
            op,
            ..
        } if op == "-a" => {
            warn(
                out,
                t.id(),
                2166,
                "Prefer [ p ] && [ q ] as [ p -a q ] is not well defined.",
            );
        }
        TC_Or {
            typ: SingleBracket,
            op,
            ..
        } if op == "-o" => {
            warn(
                out,
                t.id(),
                2166,
                "Prefer [ p ] || [ q ] as [ p -o q ] is not well defined.",
            );
        }
        _ => {}
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_conditional_and_ors;
    use super::check_double_bracket_operators;
    use super::check_single_bracket_operators;
    use crate::test_support::emits;

    #[test]
    fn prop_checkSingleBracketOperators1() {
        assert!(emits(check_single_bracket_operators, "[ test =~ foo ]"));
    }

    #[test]
    fn prop_checkDoubleBracketOperators1() {
        assert!(emits(check_double_bracket_operators, "[[ 3 \\< 4 ]]"));
    }

    #[test]
    fn prop_checkDoubleBracketOperators3() {
        assert!(!emits(check_double_bracket_operators, "[[ foo < bar ]]"));
    }

    #[test]
    fn prop_checkConditionalAndOrs1() {
        assert!(emits(check_conditional_and_ors, "[ foo && bar ]"));
    }

    #[test]
    fn prop_checkConditionalAndOrs2() {
        assert!(emits(check_conditional_and_ors, "[[ foo -o bar ]]"));
    }

    #[test]
    fn prop_checkConditionalAndOrs3() {
        assert!(!emits(check_conditional_and_ors, "[[ foo || bar ]]"));
    }

    #[test]
    fn prop_checkConditionalAndOrs4() {
        assert!(emits(check_conditional_and_ors, "[ foo -a bar ]"));
    }

    #[test]
    fn prop_checkConditionalAndOrs5() {
        assert!(emits(check_conditional_and_ors, "[ -z 3 -o a = b ]"));
    }
}
