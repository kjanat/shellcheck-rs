//! `$(..)` as the command itself, which runs what it prints.
//!
//! SC2084, SC2091, SC2092

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_spurious_expansion(_params: &Parameters, t: &Token, out: &mut Out) {
    // `T_SimpleCommand _ _ [T_NormalWord _ [word]]`: the assignments are not
    // looked at, so `r= $()` is still a command that is nothing but its output.
    if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
        && words.len() == 1
        && let InnerToken::T_NormalWord(parts) = &*words[0].inner
        && parts.len() == 1
    {
        se_check(&parts[0], out);
    }
}

fn se_check(word: &Token, out: &mut Out) {
    match &*word.inner {
        InnerToken::T_DollarExpansion(_) => warn(
            out,
            word.id(),
            2091,
            "Remove surrounding $() to avoid executing output (or use eval if intentional).",
        ),
        InnerToken::T_Backticked(_) => warn(
            out,
            word.id(),
            2092,
            "Remove backticks to avoid executing output (or use eval if intentional).",
        ),
        InnerToken::T_DollarArithmetic(_) => err(
            out,
            word.id(),
            2084,
            "Remove '$' or use '_=$((expr))' to avoid executing output.",
        ),
        _ => {}
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_spurious_expansion;
    use crate::test_support::emits;

    #[test]
    fn prop_checkSpuriousExpansion1() {
        assert!(emits(check_spurious_expansion, "if $(true); then true; fi"));
    }

    #[test]
    fn prop_checkSpuriousExpansion3() {
        assert!(!emits(check_spurious_expansion, "$(cmd) --flag1 --flag2"));
    }

    #[test]
    fn prop_checkSpuriousExpansion4() {
        assert!(emits(check_spurious_expansion, "$((i++))"));
    }

    #[test]
    fn an_expansion_run_as_the_command_after_an_assignment_is_still_spurious() {
        // The pattern `T_SimpleCommand _ _ [T_NormalWord _ [word]]` ignores
        // the assignments, so `r= $()` fires like `$()` on its own.
        assert!(emits(check_spurious_expansion, "r= $()"));
        assert!(emits(check_spurious_expansion, "r[]=x $()"));
    }
}
