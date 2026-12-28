//! `set var=value`, which assigns nothing.
//!
//! SC2121

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::warn;
use crate::script::commands::arguments;
use crate::script::names::is_variable_name;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_set_assignment() -> CommandCheck {
    CommandCheck::new(Exactly("set"), |params, te, out| {
        let args = arguments(te);
        if let Some((var, rest)) = args.split_first() {
            let str = set_literal(var);
            if (!rest.is_empty() && is_variable_name(params.dialect, &str)) || str.contains('=') {
                warn(
                    out,
                    var.id(),
                    2121,
                    "To assign a variable, use just 'var=value', no 'set ..'.",
                );
            }
        }
    })
}

fn set_literal(t: &Token) -> String {
    let mut out = String::new();
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            InnerToken::T_NormalWord(l) => pending.extend(l.iter().rev()),
            InnerToken::T_Literal(s) => out.push_str(s),
            _ => out.push('*'),
        }
    }
    out
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_set_assignment;
    use crate::test_support::emits;

    #[test]
    fn prop_checkSetAssignment1() {
        assert!(emits(check_set_assignment(), "set foo 42"));
    }

    #[test]
    fn prop_checkSetAssignment2() {
        assert!(emits(check_set_assignment(), "set foo = 42"));
    }

    #[test]
    fn prop_checkSetAssignment3() {
        assert!(emits(check_set_assignment(), "set foo=42"));
    }

    #[test]
    fn prop_checkSetAssignment4() {
        assert!(!emits(check_set_assignment(), "set -- if=/dev/null"));
    }

    #[test]
    fn prop_checkSetAssignment5() {
        assert!(!emits(check_set_assignment(), "set 'a=5'"));
    }

    #[test]
    fn prop_checkSetAssignment6() {
        assert!(!emits(check_set_assignment(), "set"));
    }
}
