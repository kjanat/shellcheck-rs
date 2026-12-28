//! A wildcard, an array or a brace expansion where a test takes one word.
//!
//! SC2144, SC2198, SC2199, SC2200, SC2201, SC2202, SC2203, SC2208, SC2245, SC2255

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::words::is_glob;
use crate::facts::words::word_parts;
use crate::script::keywords::ARITHMETIC_BINARY_TEST_OPS;
use crate::script::literals::is_array_expansion;
use crate::script::tree::ConditionType;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

pub fn check_test_argument_splitting(params: &Parameters, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::TC_Unary { typ, op, token } if is_glob(token) => {
            if op == "-v" {
                if *typ == ConditionType::SingleBracket {
                    err(
                        out,
                        token.id(),
                        2208,
                        "Use [[ ]] or quote arguments to -v to avoid glob expansion.",
                    );
                }
            } else if *typ == ConditionType::SingleBracket
                && params.dialect.has(Feature::TestOfOnlyTheFirstWord)
            {
                // Ksh appears to stop processing after unrecognized tokens.
                let ksh_ops: Vec<String> = "bcdfgkprsuwxLhNOGRS"
                    .chars()
                    .map(|c| format!("-{c}"))
                    .collect();
                if ksh_ops.iter().any(|o| o == op) {
                    warn(
                        out,
                        token.id(),
                        2245,
                        &format!(
                            "{op} only applies to the first expansion of this glob. Use a loop to check any/all."
                        ),
                    );
                }
            } else {
                err(
                    out,
                    token.id(),
                    2144,
                    &format!("{op} doesn't work with globs. Use a for loop."),
                );
            }
        }
        InnerToken::TC_Nullary { typ, token } => {
            tas_check_braces(params, *typ, token, out);
            tas_check_globs(params, *typ, token, out);
            if *typ == ConditionType::DoubleBracket {
                tas_check_arrays(params, *typ, token, out);
            }
        }
        InnerToken::TC_Unary { typ, token, .. } => {
            tas_check_all(params, *typ, token, out);
        }
        InnerToken::TC_Binary { typ, op, lhs, rhs }
            if ARITHMETIC_BINARY_TEST_OPS.contains(&op.as_str()) =>
        {
            if *typ == ConditionType::DoubleBracket {
                for c in [lhs, rhs] {
                    tas_check_arrays(params, *typ, c, out);
                    tas_check_braces(params, *typ, c, out);
                }
            } else {
                for c in [lhs, rhs] {
                    tas_check_numerical_glob(params, c, out);
                    tas_check_arrays(params, *typ, c, out);
                    tas_check_braces(params, *typ, c, out);
                }
            }
        }
        InnerToken::TC_Binary { typ, op, lhs, rhs } => {
            tas_check_all(params, *typ, lhs, out);
            if matches!(op.as_str(), "=" | "==" | "!=" | "=~") {
                tas_check_arrays(params, *typ, rhs, out);
                tas_check_braces(params, *typ, rhs, out);
            } else {
                tas_check_all(params, *typ, rhs, out);
            }
        }
        _ => {}
    }
}

fn is_brace_expansion(t: &Token) -> bool {
    matches!(&*t.inner, InnerToken::T_BraceExpansion(_))
}

fn tas_check_arrays(_params: &Parameters, typ: ConditionType, token: &Token, out: &mut Out) {
    if word_parts(token).iter().any(|p| is_array_expansion(p)) {
        if typ == ConditionType::SingleBracket {
            warn(
                out,
                token.id(),
                2198,
                "Arrays don't work as operands in [ ]. Use a loop (or concatenate with * instead of @).",
            );
        } else {
            err(
                out,
                token.id(),
                2199,
                "Arrays implicitly concatenate in [[ ]]. Use a loop (or explicit * instead of @).",
            );
        }
    }
}

fn tas_check_braces(_params: &Parameters, typ: ConditionType, token: &Token, out: &mut Out) {
    if word_parts(token).iter().any(|p| is_brace_expansion(p)) {
        if typ == ConditionType::SingleBracket {
            warn(
                out,
                token.id(),
                2200,
                "Brace expansions don't work as operands in [ ]. Use a loop.",
            );
        } else {
            err(
                out,
                token.id(),
                2201,
                "Brace expansion doesn't happen in [[ ]]. Use a loop.",
            );
        }
    }
}

fn tas_check_globs(_params: &Parameters, typ: ConditionType, token: &Token, out: &mut Out) {
    if is_glob(token) {
        if typ == ConditionType::SingleBracket {
            warn(
                out,
                token.id(),
                2202,
                "Globs don't work as operands in [ ]. Use a loop.",
            );
        } else {
            err(
                out,
                token.id(),
                2203,
                "Globs are ignored in [[ ]] except right of =/!=. Use a loop.",
            );
        }
    }
}

fn tas_check_all(params: &Parameters, typ: ConditionType, token: &Token, out: &mut Out) {
    tas_check_arrays(params, typ, token, out);
    tas_check_braces(params, typ, token, out);
    tas_check_globs(params, typ, token, out);
}

fn tas_check_numerical_glob(params: &Parameters, token: &Token, out: &mut Out) {
    // Only the SingleBracket clause exists in Haskell; callers only pass SingleBracket.
    if !params.dialect.has(Feature::ArithmeticInSingleBrackets) && is_glob(token) {
        err(
            out,
            token.id(),
            2255,
            "[ ] does not apply arithmetic evaluation. Evaluate with $((..)) for numbers, or use string comparator for strings.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_test_argument_splitting;
    use crate::test_support::emits;

    #[test]
    fn prop_checkTestArgumentSplitting1() {
        assert!(emits(check_test_argument_splitting, "[ -e *.mp3 ]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting2() {
        assert!(!emits(check_test_argument_splitting, "[[ $a == *b* ]]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting3() {
        assert!(emits(check_test_argument_splitting, "[[ *.png == '' ]]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting4() {
        assert!(emits(
            check_test_argument_splitting,
            "[[ foo == f{o,oo,ooo} ]]"
        ));
    }

    #[test]
    fn prop_checkTestArgumentSplitting5() {
        assert!(emits(check_test_argument_splitting, "[[ $@ ]]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting6() {
        assert!(emits(check_test_argument_splitting, "[ -e $@ ]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting7() {
        assert!(emits(check_test_argument_splitting, "[ $@ == $@ ]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting8() {
        assert!(emits(check_test_argument_splitting, "[[ $@ = $@ ]]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting9() {
        assert!(!emits(
            check_test_argument_splitting,
            "[[ foo =~ bar{1,2} ]]"
        ));
    }

    #[test]
    fn prop_checkTestArgumentSplitting10() {
        assert!(!emits(check_test_argument_splitting, "[ \"$@\" ]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting11() {
        assert!(emits(check_test_argument_splitting, "[[ \"$@\" ]]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting12() {
        assert!(emits(check_test_argument_splitting, "[ *.png ]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting13() {
        assert!(emits(check_test_argument_splitting, "[ \"$@\" == \"\" ]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting14() {
        assert!(emits(check_test_argument_splitting, "[[ \"$@\" == \"\" ]]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting15() {
        assert!(!emits(
            check_test_argument_splitting,
            "[[ \"$*\" == \"\" ]]"
        ));
    }

    #[test]
    fn prop_checkTestArgumentSplitting16() {
        assert!(!emits(check_test_argument_splitting, "[[ -v foo[123] ]]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting17() {
        assert!(!emits(
            check_test_argument_splitting,
            "#!/bin/ksh\n[ -e foo* ]"
        ));
    }

    #[test]
    fn prop_checkTestArgumentSplitting18() {
        assert!(emits(
            check_test_argument_splitting,
            "#!/bin/ksh\n[ -d foo* ]"
        ));
    }

    #[test]
    fn prop_checkTestArgumentSplitting19() {
        assert!(!emits(
            check_test_argument_splitting,
            "[[ var[x] -eq 2*3 ]]"
        ));
    }

    #[test]
    fn prop_checkTestArgumentSplitting20() {
        assert!(emits(check_test_argument_splitting, "[ var[x] -eq 2 ]"));
    }

    #[test]
    fn prop_checkTestArgumentSplitting21() {
        assert!(emits(check_test_argument_splitting, "[ 6 -eq 2*3 ]"));
    }
}
