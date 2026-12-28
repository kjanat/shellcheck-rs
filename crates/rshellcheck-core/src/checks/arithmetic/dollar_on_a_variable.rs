//! A `$` before a variable that needs none in an expression.
//!
//! SC2004

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::facts::context::Parameters;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_arithmetic_deref(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::TA_Expansion(list) = &*t.inner else {
        return;
    };
    if list.len() != 1 {
        return;
    }
    let (id, op) = match &*list[0].inner {
        InnerToken::T_DollarBraced { op, .. } => (list[0].id(), op),
        _ => return,
    };
    if arith_deref_is_exception(&oversimplify_concat(op)) {
        return;
    }
    // fromMaybe noWarning . msum . map warningFor $ parents params t
    // parents = the token itself followed by its ancestors up to the root.
    let mut cur = t.clone();
    loop {
        match &*cur.inner {
            InnerToken::T_Arithmetic(_)
            | InnerToken::T_DollarArithmetic(_)
            | InnerToken::T_ForArithmetic { .. }
            | InnerToken::T_Assignment { .. } => {
                style(
                    out,
                    id,
                    2004,
                    "$/${} is unnecessary on arithmetic variables.",
                );
                return;
            }
            InnerToken::T_SimpleCommand { .. } => return,
            _ => {}
        }
        match params.parent(&cur) {
            Some(p) => cur = p.clone(),
            None => return,
        }
    }
}

fn arith_deref_is_exception(s: &str) -> bool {
    const SPECIAL: &str = "/.:#%?*@$-!+=^,";
    s.chars()
        .next()
        .is_none_or(|h| s.chars().any(|c| SPECIAL.contains(c)) || h.is_ascii_digit())
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_arithmetic_deref;
    use crate::test_support::emits;

    #[test]
    fn prop_checkArithmeticDeref() {
        assert!(emits(check_arithmetic_deref, "echo $((3+$foo))"));
    }

    #[test]
    fn prop_checkArithmeticDeref2() {
        assert!(emits(check_arithmetic_deref, "cow=14; (( s+= $cow ))"));
    }

    #[test]
    fn prop_checkArithmeticDeref3() {
        assert!(!emits(
            check_arithmetic_deref,
            "cow=1/40; (( s+= ${cow%%/*} ))"
        ));
    }

    #[test]
    fn prop_checkArithmeticDeref4() {
        assert!(!emits(check_arithmetic_deref, "(( ! $? ))"));
    }

    #[test]
    fn prop_checkArithmeticDeref5() {
        assert!(!emits(check_arithmetic_deref, "(($1))"));
    }

    #[test]
    fn prop_checkArithmeticDeref6() {
        assert!(emits(check_arithmetic_deref, "(( a[$i] ))"));
    }

    #[test]
    fn prop_checkArithmeticDeref7() {
        assert!(!emits(check_arithmetic_deref, "(( 10#$n ))"));
    }

    #[test]
    fn prop_checkArithmeticDeref8() {
        assert!(!emits(check_arithmetic_deref, "let i=$i+1"));
    }

    #[test]
    fn prop_checkArithmeticDeref9() {
        assert!(!emits(check_arithmetic_deref, "(( a[foo] ))"));
    }

    #[test]
    fn prop_checkArithmeticDeref10() {
        assert!(!emits(check_arithmetic_deref, "(( a[\\$foo] ))"));
    }

    #[test]
    fn prop_checkArithmeticDeref11() {
        assert!(emits(check_arithmetic_deref, "a[$foo]=wee"));
    }

    #[test]
    fn prop_checkArithmeticDeref11b() {
        assert!(!emits(check_arithmetic_deref, "declare -A a; a[$foo]=wee"));
    }

    #[test]
    fn prop_checkArithmeticDeref12() {
        assert!(emits(
            check_arithmetic_deref,
            "for ((i=0; $i < 3; i)); do true; done"
        ));
    }

    #[test]
    fn prop_checkArithmeticDeref13() {
        assert!(!emits(check_arithmetic_deref, "(( $$ ))"));
    }

    #[test]
    fn prop_checkArithmeticDeref14() {
        assert!(!emits(check_arithmetic_deref, "(( $! ))"));
    }

    #[test]
    fn prop_checkArithmeticDeref15() {
        assert!(!emits(check_arithmetic_deref, "(( ${!var} ))"));
    }

    #[test]
    fn prop_checkArithmeticDeref16() {
        assert!(!emits(check_arithmetic_deref, "(( ${x+1} + ${x=42} ))"));
    }
}
