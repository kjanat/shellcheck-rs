//! `+=` with a number, which appends the digits to the text.
//!
//! SC2324

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::numbers::is_number;
use crate::script::tree::AssignmentMode;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2324 for an assignment such as `x+=1`.
pub fn check_plus_equals_number(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Assignment {
        mode: AssignmentMode::Append,
        var,
        value,
        ..
    } = &*t.inner
    {
        let id = t.id();
        (|| {
            let cfga = params.cfg_analysis.as_ref()?;
            let state = cfga.get_incoming_state(id)?;
            if !is_number(params.dialect, &state, value) {
                return None;
            }
            if state.variable_may_be_declared_integer(var).unwrap_or(false) {
                return None;
            }
            warn(
                out,
                id,
                2324,
                "var+=1 will append, not increment. Use (( var += 1 )), typeset -i var, or quote number to silence.",
            );
            Some(())
        })();
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_plus_equals_number;
    use crate::test_support::emits;

    #[test]
    fn prop_checkPlusEqualsNumber1() {
        assert!(emits(check_plus_equals_number, "x+=1"));
    }

    #[test]
    fn prop_checkPlusEqualsNumber2() {
        assert!(emits(check_plus_equals_number, "x+=42"));
    }

    #[test]
    fn prop_checkPlusEqualsNumber3() {
        assert!(!(emits(check_plus_equals_number, "(( x += 1 ))")));
    }

    #[test]
    fn prop_checkPlusEqualsNumber4() {
        assert!(!(emits(check_plus_equals_number, "declare -i x=0; x+=1")));
    }

    #[test]
    fn prop_checkPlusEqualsNumber5() {
        assert!(!(emits(check_plus_equals_number, "x+='1'")));
    }

    #[test]
    fn prop_checkPlusEqualsNumber6() {
        assert!(!(emits(check_plus_equals_number, "n=foo; x+=n")));
    }

    #[test]
    fn prop_checkPlusEqualsNumber7() {
        assert!(emits(check_plus_equals_number, "n=4; x+=n"));
    }

    #[test]
    fn prop_checkPlusEqualsNumber8() {
        assert!(emits(check_plus_equals_number, "n=4; x+=$n"));
    }

    #[test]
    fn prop_checkPlusEqualsNumber9() {
        assert!(!(emits(check_plus_equals_number, "declare -ia var; var[x]+=1")));
    }
}
