//! A division before a multiplication, which loses the fraction.
//!
//! SC2017

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::facts::expansions::get_unmodified_parameter_expansion;
use crate::facts::expansions::is_counting_reference;
use crate::script::literals::get_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

/// Whether the value cannot be a fraction, also where the shell has them. `n` can be `1.5`.
fn is_a_whole_number(params: &Parameters, t: &Token) -> bool {
    let is_declared_integer = |name: &str| {
        params
            .cfg_analysis
            .as_ref()
            .and_then(|cfga| cfga.get_incoming_state(t.id()))
            .and_then(|state| state.variable_may_be_declared_integer(name))
            .unwrap_or(false)
    };
    match &*t.inner {
        InnerToken::TA_Parenthesis(inner) => is_a_whole_number(params, inner),
        InnerToken::TA_Sequence(parts) => {
            parts.last().is_some_and(|t| is_a_whole_number(params, t))
        }
        InnerToken::TA_Unary { operand, .. } => is_a_whole_number(params, operand),
        InnerToken::TA_Binary { lhs, rhs, .. } => {
            is_a_whole_number(params, lhs) && is_a_whole_number(params, rhs)
        }
        InnerToken::TA_Variable { name, indices } => {
            indices.is_empty() && is_declared_integer(name)
        }
        InnerToken::TA_Expansion(parts) => match &parts[..] {
            [part] if is_counting_reference(part) => true,
            [part] => {
                let is_number = |literal: String| literal.chars().all(|c| c.is_ascii_digit());
                get_literal_string(part).is_some_and(is_number)
                    || get_unmodified_parameter_expansion(params.dialect, part)
                        .is_some_and(|name| is_declared_integer(&name))
            }
            _ => false,
        },
        _ => false,
    }
}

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
