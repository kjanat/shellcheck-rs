//! Numbers with a fraction in a shell without them.
//!
//! SC2079

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::registry::ForShell;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

/// ksh93, zsh and yash calculate with decimals.
pub fn check_for_decimals() -> ForShell {
    ForShell::new(|shell| !shell.has(Feature::Fractions), for_decimals)
}

fn for_decimals(_p: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TA_Expansion(_) = &*t.inner
        && let Some(s) = crate::script::literals::get_literal_string(t)
    {
        let mut chars = s.chars();
        if let Some(first) = chars.next() {
            let rest: String = chars.collect();
            if first.is_ascii_digit() && rest.contains('.') {
                err(
                    out,
                    t.id(),
                    2079,
                    "(( )) doesn't support decimals. Use bc or awk.",
                );
            }
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::for_decimals;
    use crate::test_support::emits_for_sh;

    #[test]
    fn prop_checkForDecimals1() {
        assert!(emits_for_sh(for_decimals, "((3.14*c))"));
    }

    #[test]
    fn prop_checkForDecimals2() {
        assert!(emits_for_sh(for_decimals, "foo[1.2]=bar"));
    }

    #[test]
    fn prop_checkForDecimals3() {
        assert!(!emits_for_sh(for_decimals, "declare -A foo; foo[1.2]=bar"));
    }
}
