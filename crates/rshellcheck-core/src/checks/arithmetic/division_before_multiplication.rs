//! A division before a multiplication, which loses the fraction.
//!
//! SC2017

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::facts::numbers::is_a_whole_number;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

pub fn check_div_before_mult(params: &Parameters, t: &Token, out: &mut Out) {
    // TA_Binary _ "*" (TA_Binary id "/" _ x) y
    if let InnerToken::TA_Binary { op, lhs, rhs } = &*t.inner
        && op == "*"
        && let InnerToken::TA_Binary {
            op: inner_op,
            lhs: divided,
            rhs: x,
        } = &*lhs.inner
        && inner_op == "/"
    {
        let y = rhs;
        let is_whole = |t| is_a_whole_number(params, t);
        let loses_the_rest =
            !params.dialect.has(Feature::Fractions) || is_whole(divided) && is_whole(x);
        if loses_the_rest && x != y {
            info(
                out,
                lhs.id(),
                2017,
                "Increase precision by replacing a/b*c with a*c/b.",
            );
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_div_before_mult;
    use crate::test_support::emits;

    #[test]
    fn prop_checkDivBeforeMult() {
        assert!(emits(check_div_before_mult, "echo $((c/n*100))"));
    }

    #[test]
    fn prop_checkDivBeforeMult2() {
        assert!(!(emits(check_div_before_mult, "echo $((c*100/n))")));
    }

    #[test]
    fn prop_checkDivBeforeMult3() {
        assert!(!(emits(check_div_before_mult, "echo $((c/10*10))")));
    }
}
