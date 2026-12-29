//! `[ x$a = x ]`, which no shell needs anymore.
//!
//! SC2268

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_start;
use crate::checks::finding::style_with_fix;
use crate::facts::context::Parameters;
use crate::facts::words::word_parts;
use crate::interface::Replacement;
use crate::script::literals::get_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_comparison_with_leading_x(params: &Parameters, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::TC_Binary { op, lhs, rhs, .. } if matches!(op.as_str(), "=" | "==" | "!=") => {
            leading_x_check(params, lhs, rhs, out);
        }
        InnerToken::T_SimpleCommand { words, .. } if words.len() == 4 => {
            let cmd = &words[0];
            let op = &words[2];
            if get_literal_string(cmd).as_deref() == Some("test")
                && matches!(get_literal_string(op).as_deref(), Some("=" | "==" | "!="))
            {
                leading_x_check(params, &words[1], &words[3], out);
            }
        }
        _ => {}
    }
}

fn leading_x_check(params: &Parameters, lhs: &Token, rhs: &Token, out: &mut Out) {
    if let (Some(l), Some(r)) = (fix_leading_x(params, lhs), fix_leading_x(params, rhs)) {
        let fix = fix_with(vec![l, r]);
        style_with_fix(
            out,
            lhs.id(),
            2268,
            "Avoid x-prefix in comparisons as it no longer serves a purpose.",
            fix,
        );
    }
}

fn fix_leading_x(params: &Parameters, token: &Token) -> Option<Replacement> {
    let parts = word_parts(token);
    let first = parts.first()?;
    match &*first.inner {
        InnerToken::T_Literal(s) => {
            let c = s.chars().next()?;
            if !c.eq_ignore_ascii_case(&'x') {
                return None;
            }
            // The side is a single, unquoted x or X, so we have to quote.
            if let InnerToken::T_NormalWord(v) = &*token.inner
                && v.len() == 1
                && let InnerToken::T_Literal(single) = &*v[0].inner
                && single.chars().count() == 1
            {
                return Some(replace_start(params, v[0].id(), 1, "\"\""));
            }
            // Otherwise we can just delete it.
            Some(replace_start(params, first.id(), 1, ""))
        }
        InnerToken::T_SingleQuoted(s) => {
            let c = s.chars().next()?;
            if !c.eq_ignore_ascii_case(&'x') {
                return None;
            }
            // Replace the single quote and the character x or X.
            Some(replace_start(params, first.id(), 2, "'"))
        }
        _ => None,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_comparison_with_leading_x;
    use crate::test_support::emits;

    #[test]
    fn prop_checkComparisonWithLeadingX1() {
        assert!(emits(check_comparison_with_leading_x, "[ x$foo = xlol ]"));
    }

    #[test]
    fn prop_checkComparisonWithLeadingX2() {
        assert!(emits(check_comparison_with_leading_x, "test x$foo = xlol"));
    }

    #[test]
    fn prop_checkComparisonWithLeadingX3() {
        assert!(!emits(check_comparison_with_leading_x, "[ $foo = xbar ]"));
    }

    #[test]
    fn prop_checkComparisonWithLeadingX4() {
        assert!(!emits(check_comparison_with_leading_x, "test $foo = xbar"));
    }

    #[test]
    fn prop_checkComparisonWithLeadingX5() {
        assert!(emits(
            check_comparison_with_leading_x,
            "[ \"x$foo\" = 'xlol' ]"
        ));
    }

    #[test]
    fn prop_checkComparisonWithLeadingX6() {
        assert!(emits(
            check_comparison_with_leading_x,
            "[ x\"$foo\" = x'lol' ]"
        ));
    }

    #[test]
    fn prop_checkComparisonWithLeadingX7() {
        assert!(emits(check_comparison_with_leading_x, "[ X$foo != Xbar ]"));
    }
}
