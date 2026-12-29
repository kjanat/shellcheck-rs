//! `a=b | c`, which does not store what `c` prints.
//!
//! SC2036

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_piped_assignment(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Pipeline { commands, .. } = &*t.inner else {
        return;
    };
    if commands.len() < 2 {
        return;
    }
    let InnerToken::T_Redirecting { cmd, .. } = &*commands[0].inner else {
        return;
    };
    if let InnerToken::T_SimpleCommand { assignments, words } = &*cmd.inner
        && !assignments.is_empty()
        && words.is_empty()
    {
        warn(
            out,
            cmd.id(),
            2036,
            "If you wanted to assign the output of the pipeline, use a=$(b | c) .",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_piped_assignment;
    use crate::test_support::emits;

    #[test]
    fn prop_checkPipedAssignment1() {
        assert!(emits(check_piped_assignment, "A=ls | grep foo"));
    }

    #[test]
    fn prop_checkPipedAssignment2() {
        assert!(!emits(check_piped_assignment, "A=foo cmd | grep foo"));
    }

    #[test]
    fn prop_checkPipedAssignment3() {
        assert!(!emits(check_piped_assignment, "A=foo"));
    }
}
