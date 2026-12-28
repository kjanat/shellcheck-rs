//! `${a#$b}`, where `$b` works as a pattern.
//!
//! SC2295

use crate::checks::finding::Out;
use crate::checks::finding::info_with_fix;
use crate::checks::finding::surround_with;
use crate::facts::context::Parameters;
use crate::facts::expansions::get_braced_modifier;
use crate::script::literals::oversimplify_concat;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_unquoted_parameter_expansion_pattern(params: &Parameters, x: &Token, out: &mut Out) {
    if let InnerToken::T_DollarBraced { braced: true, op } = &*x.inner
        && let InnerToken::T_NormalWord(word_parts) = &*op.inner
    {
        // T_NormalWord _ (T_Literal _ s : rest@(_:_))
        if word_parts.len() >= 2 && matches!(&*word_parts[0].inner, InnerToken::T_Literal(_)) {
            let modifier = get_braced_modifier(params.dialect, &oversimplify_concat(op));
            if modifier.starts_with('%') || modifier.starts_with('#') {
                for r in &word_parts[1..] {
                    upep_check(params, r, out);
                }
            }
        }
    }
}

fn upep_check(params: &Parameters, t: &Token, out: &mut Out) {
    if matches!(
        &*t.inner,
        InnerToken::T_DollarBraced { .. }
            | InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_)
    ) {
        let fix = surround_with(params, t.id(), "\"");
        info_with_fix(
            out,
            t.id(),
            2295,
            "Expansions inside ${..} need to be quoted separately, otherwise they match as patterns.",
            fix,
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unquoted_parameter_expansion_pattern;
    use crate::test_support::emits;

    #[test]
    fn prop_checkUnquotedParameterExpansionPattern1() {
        assert!(emits(
            check_unquoted_parameter_expansion_pattern,
            "echo \"${var#$x}\""
        ));
    }

    #[test]
    fn prop_checkUnquotedParameterExpansionPattern2() {
        assert!(emits(
            check_unquoted_parameter_expansion_pattern,
            "echo \"${var%%$(x)}\""
        ));
    }

    #[test]
    fn prop_checkUnquotedParameterExpansionPattern3() {
        assert!(!emits(
            check_unquoted_parameter_expansion_pattern,
            "echo \"${var[#$x]}\""
        ));
    }

    #[test]
    fn prop_checkUnquotedParameterExpansionPattern4() {
        assert!(!emits(
            check_unquoted_parameter_expansion_pattern,
            "echo \"${var%\"$x\"}\""
        ));
    }
}
