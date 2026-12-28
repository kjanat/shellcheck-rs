//! Parentheses in an expression that change nothing.
//!
//! SC2322, SC2323

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_end;
use crate::checks::finding::replace_start;
use crate::checks::finding::style_with_fix;
use crate::facts::context::Parameters;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_unnecessary_parens(params: &Parameters, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::T_DollarArithmetic(inner) => {
            check_leading(params, "$(( (x) )) is the same as $(( x ))", inner, out);
        }
        InnerToken::T_ForArithmetic {
            init, cond, step, ..
        } => {
            let msg = "for (((x); (y); (z))) is the same as for ((x; y; z))";
            check_leading(params, msg, init, out);
            check_leading(params, msg, cond, out);
            check_leading(params, msg, step, out);
        }
        InnerToken::T_Assignment { indices, .. } if indices.len() == 1 => {
            check_leading(params, "a[(x)] is the same as a[x]", &indices[0], out);
        }
        InnerToken::T_Arithmetic(inner) => {
            check_leading(params, "(( (x) )) is the same as (( x ))", inner, out);
        }
        InnerToken::TA_Parenthesis(seq) => {
            if let InnerToken::TA_Sequence(list) = &*seq.inner
                && list.len() == 1
                && let InnerToken::TA_Parenthesis(_) = &*list[0].inner
            {
                let id = list[0].id();
                style_with_fix(
                    out,
                    id,
                    2322,
                    "In arithmetic contexts, ((x)) is the same as (x). Prefer only one layer of parentheses.",
                    paren_fix(params, id),
                );
            }
        }
        _ => {}
    }
}

fn check_leading(params: &Parameters, str: &str, t: &Token, out: &mut Out) {
    if let InnerToken::TA_Sequence(list) = &*t.inner
        && list.len() == 1
        && let InnerToken::TA_Parenthesis(_) = &*list[0].inner
    {
        let id = list[0].id();
        style_with_fix(
            out,
            id,
            2323,
            &format!("{str}. Prefer not wrapping in additional parentheses."),
            paren_fix(params, id),
        );
    }
}

fn paren_fix(params: &Parameters, id: Id) -> crate::interface::Fix {
    fix_with(vec![
        replace_start(params, id, 1, ""), // Remove "("
        replace_end(params, id, 1, ""),   // Remove ")"
    ])
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unnecessary_parens;
    use crate::test_support::emits;

    #[test]
    fn prop_checkUnnecessaryParens1() {
        assert!(emits(check_unnecessary_parens, "echo $(( ((1+1)) ))"));
    }

    #[test]
    fn prop_checkUnnecessaryParens2() {
        assert!(emits(check_unnecessary_parens, "x[((1+1))+1]=1"));
    }

    #[test]
    fn prop_checkUnnecessaryParens3() {
        assert!(emits(check_unnecessary_parens, "x[(1+1)]=1"));
    }

    #[test]
    fn prop_checkUnnecessaryParens4() {
        assert!(emits(check_unnecessary_parens, "$(( (x) ))"));
    }

    #[test]
    fn prop_checkUnnecessaryParens5() {
        assert!(emits(check_unnecessary_parens, "(( (x) ))"));
    }

    #[test]
    fn prop_checkUnnecessaryParens6() {
        assert!(!(emits(check_unnecessary_parens, "x[(1+1)+1]=1")));
    }

    #[test]
    fn prop_checkUnnecessaryParens7() {
        assert!(!(emits(check_unnecessary_parens, "(( (1*1)+1 ))")));
    }

    #[test]
    fn prop_checkUnnecessaryParens8() {
        assert!(!(emits(check_unnecessary_parens, "(( (1)+1 ))")));
    }
}
