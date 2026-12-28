//! `x=$x`.
//!
//! SC2269

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::command_effects::values_of_variables;
use crate::facts::context::Parameters;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_word_parts;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_assign_to_self(_params: &Parameters, t: &Token, out: &mut Out) {
    for (var, name, value) in values_of_variables(t) {
        let parts = get_word_parts(value);
        if parts.len() == 1
            && let InnerToken::T_DollarBraced { op, .. } = &*parts[0].inner
            && get_literal_string(op).as_deref() == Some(name)
        {
            info(
                out,
                var.id(),
                2269,
                "This variable is assigned to itself, so the assignment does nothing.",
            );
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_assign_to_self;
    use crate::test_support::emits;

    #[test]
    fn prop_checkAssignToSelf1() {
        assert!(emits(check_assign_to_self, "x=$x"));
    }

    #[test]
    fn prop_checkAssignToSelf2() {
        assert!(emits(check_assign_to_self, "x=${x}"));
    }

    #[test]
    fn prop_checkAssignToSelf3() {
        assert!(emits(check_assign_to_self, "x=\"$x\""));
    }

    #[test]
    fn prop_checkAssignToSelf4() {
        assert!(!emits(check_assign_to_self, "x=$x mycmd"));
    }
}
