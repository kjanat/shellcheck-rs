//! A condition without anything that can change, such as `[ false ]`.
//!
//! SC2050, SC2077, SC2078, SC2157, SC2158, SC2159, SC2160, SC2161, SC2193

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::style;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::pseudo_glob::pseudo_globs_can_overlap;
use crate::facts::pseudo_glob::word_to_pseudo_glob;
use crate::facts::words::is_constant;
use crate::script::keywords::ARITHMETIC_BINARY_TEST_OPS;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_word_parts;
use crate::script::literals::only_literal_string;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2077 / SC2157 — `checkLiteralBreakingTest`.
pub fn check_literal_breaking_test(_params: &Parameters, t: &Token, out: &mut Out) {
    let has_equals = |x: &Token| get_literal_string(x).is_some_and(|s| s.contains('='));
    let is_nonempty = |x: &Token| get_literal_string(x).is_some_and(|s| !s.is_empty());

    match &*t.inner {
        InnerToken::TC_Nullary { token: w, .. } => {
            if let InnerToken::T_NormalWord(l) = &*w.inner {
                // Constant nullaries are covered by SC2078.
                if is_constant(w) {
                    return;
                }
                // comparisonWarning `mplus` tautologyWarning: first that fires.
                if let Some(tok) = l.iter().find(|x| has_equals(x)) {
                    err(
                        out,
                        tok.id(),
                        2077,
                        "You need spaces around the comparison operator.",
                    );
                } else if let Some(tok) = get_word_parts(w).into_iter().find(|x| is_nonempty(x)) {
                    err(
                        out,
                        tok.id(),
                        2157,
                        "Argument to implicit -n is always true due to literal strings.",
                    );
                }
            }
        }
        InnerToken::TC_Unary { op, token: w, .. } => {
            if matches!(&*w.inner, InnerToken::T_NormalWord(_)) {
                let msg = match op.as_str() {
                    "-n" => Some("Argument to -n is always true due to literal strings."),
                    "-z" => Some("Argument to -z is always false due to literal strings."),
                    _ => None,
                };
                if let Some(msg) = msg
                    && let Some(tok) = get_word_parts(w).into_iter().find(|x| is_nonempty(x))
                {
                    err(out, tok.id(), 2157, msg);
                }
            }
        }
        _ => {}
    }
}

/// SC2158/2159/2160/2161/2078 — `checkConstantNullary`.
pub fn check_constant_nullary(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TC_Nullary { token, .. } = &*t.inner
        && is_constant(token)
    {
        match only_literal_string(token).as_str() {
            "false" => err(
                out,
                token.id(),
                2158,
                "[ false ] is true. Remove the brackets.",
            ),
            "0" => err(out, token.id(), 2159, "[ 0 ] is true. Use 'false' instead."),
            "true" => style(
                out,
                token.id(),
                2160,
                "Instead of '[ true ]', just use 'true'.",
            ),
            "1" => style(out, token.id(), 2161, "Instead of '[ 1 ]', use 'true'."),
            _ => err(
                out,
                token.id(),
                2078,
                "This expression is constant. Did you forget a $ somewhere?",
            ),
        }
    }
}

/// SC2050 / SC2193 — `checkConstantIfs`.
pub fn check_constant_ifs(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TC_Binary { typ, op, lhs, rhs } = &*t.inner {
        let is_dynamic = (ARITHMETIC_BINARY_TEST_OPS.contains(&op.as_str())
            && *typ == ConditionType::DoubleBracket)
            || matches!(op.as_str(), "-nt" | "-ot" | "-ef");
        if is_dynamic {
            return;
        }
        if is_constant(lhs) && is_constant(rhs) {
            warn(
                out,
                t.id(),
                2050,
                "This expression is constant. Did you forget the $ on a variable?",
            );
        } else if matches!(op.as_str(), "=" | "==" | "!=") && !words_can_be_equal(lhs, rhs) {
            warn(
                out,
                t.id(),
                2193,
                "The arguments to this comparison can never be equal. Make sure your syntax is correct.",
            );
        }
    }
}

/// `wordsCanBeEqual`.
fn words_can_be_equal(x: &Token, y: &Token) -> bool {
    pseudo_globs_can_overlap(&word_to_pseudo_glob(x), &word_to_pseudo_glob(y))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_constant_ifs;
    use super::check_constant_nullary;
    use super::check_literal_breaking_test;
    use crate::test_support::emits;
    use crate::test_support::emits_code;

    #[test]
    fn prop_checkLiteralBreakingTest() {
        assert!(emits(check_literal_breaking_test, "[[ a==$foo ]]"));
    }

    #[test]
    fn prop_checkLiteralBreakingTest2() {
        assert!(emits(check_literal_breaking_test, "[ $foo=3 ]"));
    }

    #[test]
    fn prop_checkLiteralBreakingTest3() {
        assert!(emits(check_literal_breaking_test, "[ $foo!=3 ]"));
    }

    #[test]
    fn prop_checkLiteralBreakingTest4() {
        assert!(emits(check_literal_breaking_test, "[ \"$(ls) \" ]"));
    }

    #[test]
    fn prop_checkLiteralBreakingTest5() {
        assert!(emits(check_literal_breaking_test, "[ -n \"$(true) \" ]"));
    }

    #[test]
    fn prop_checkLiteralBreakingTest6() {
        assert!(emits(check_literal_breaking_test, "[ -z $(true)z ]"));
    }

    #[test]
    fn prop_checkLiteralBreakingTest7() {
        assert!(!emits(check_literal_breaking_test, "[ -z $(true) ]"));
    }

    #[test]
    fn prop_checkLiteralBreakingTest8() {
        assert!(!emits(check_literal_breaking_test, "[ $(true)$(true) ]"));
    }

    #[test]
    fn prop_checkLiteralBreakingTest10() {
        assert!(emits(check_literal_breaking_test, "[ -z foo ]"));
    }

    #[test]
    fn prop_checkConstantIfs1() {
        assert!(emits(check_constant_ifs, "[[ foo != bar ]]"));
    }

    #[test]
    fn prop_checkConstantIfs2a() {
        assert!(emits(check_constant_ifs, "[ n -le 4 ]"));
    }

    #[test]
    fn prop_checkConstantIfs2b() {
        assert!(!emits(check_constant_ifs, "[[ n -le 4 ]]"));
    }

    #[test]
    fn prop_checkConstantIfs3() {
        assert!(emits(check_constant_ifs, "[[ $n -le 4 && n != 2 ]]"));
    }

    #[test]
    fn prop_checkConstantIfs4() {
        assert!(!emits(check_constant_ifs, "[[ $n -le 3 ]]"));
    }

    #[test]
    fn prop_checkConstantIfs5() {
        assert!(!emits(check_constant_ifs, "[[ $n -le $n ]]"));
    }

    #[test]
    fn prop_checkConstantIfs6() {
        assert!(!emits(check_constant_ifs, "[[ a -ot b ]]"));
    }

    #[test]
    fn prop_checkConstantIfs7() {
        assert!(!emits(check_constant_ifs, "[ a -nt b ]"));
    }

    #[test]
    fn prop_checkConstantIfs8() {
        assert!(!emits(check_constant_ifs, "[[ ~foo == '~foo' ]]"));
    }

    #[test]
    fn prop_checkConstantIfs9() {
        assert!(emits(check_constant_ifs, "[[ *.png == [a-z] ]]"));
    }

    #[test]
    fn prop_checkConstantIfs10() {
        assert!(!emits(check_constant_ifs, "[[ ~me == ~+ ]]"));
    }

    #[test]
    fn prop_checkConstantIfs11() {
        assert!(!emits(check_constant_ifs, "[[ ~ == ~+ ]]"));
    }

    #[test]
    fn prop_checkConstantIfs12() {
        assert!(emits(check_constant_ifs, "[[ '~' == x ]]"));
    }

    #[test]
    fn prop_checkConstantNullary() {
        assert!(emits(check_constant_nullary, "[[ '$(foo)' ]]"));
    }

    #[test]
    fn prop_checkConstantNullary2() {
        assert!(emits(check_constant_nullary, "[ \"-f lol\" ]"));
    }

    #[test]
    fn prop_checkConstantNullary3() {
        assert!(emits(check_constant_nullary, "[[ cmd ]]"));
    }

    #[test]
    fn prop_checkConstantNullary4() {
        assert!(emits(check_constant_nullary, "[[ ! cmd ]]"));
    }

    #[test]
    fn prop_checkConstantNullary5() {
        assert!(emits_code(check_constant_nullary, "[[ true ]]", 2160));
    }

    #[test]
    fn prop_checkConstantNullary6() {
        assert!(emits_code(check_constant_nullary, "[ 1 ]", 2161));
    }

    #[test]
    fn prop_checkConstantNullary7() {
        assert!(emits_code(check_constant_nullary, "[ false ]", 2158));
    }
}
