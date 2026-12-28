//! A loop in a loop with the same variable.
//!
//! SC2165, SC2167

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_loop_variable_reassignment(params: &Parameters, token: &Token, out: &mut Out) {
    if !matches!(
        &*token.inner,
        InnerToken::T_ForIn { .. } | InnerToken::T_ForArithmetic { .. }
    ) {
        return;
    }
    let Some(str) = loop_variable(token) else {
        return;
    };
    if str == "_" {
        return;
    }
    let full = get_path(params, token);
    // NE.tail: ancestors
    let path = &full[1..];
    if let Some(next) = path
        .iter()
        .find(|x| loop_variable(x).as_deref() == Some(str.as_str()))
    {
        warn(
            out,
            token.id(),
            2165,
            "This nested loop overrides the index variable of its parent.",
        );
        warn(
            out,
            next.id(),
            2167,
            "This parent loop has its index variable overridden.",
        );
    }
}

fn loop_variable(t: &Token) -> Option<String> {
    match &*t.inner {
        InnerToken::T_ForIn { var, .. } => Some(var.clone()),
        InnerToken::T_ForArithmetic { init, .. } => {
            // TA_Sequence [TA_Assignment "=" (TA_Variable var _) _]
            if let InnerToken::TA_Sequence(seq) = &*init.inner
                && seq.len() == 1
                && let InnerToken::TA_Assignment { op, lhs, .. } = &*seq[0].inner
                && op == "="
                && let InnerToken::TA_Variable { name, .. } = &*lhs.inner
            {
                return Some(name.clone());
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_loop_variable_reassignment;
    use crate::test_support::emits;

    #[test]
    fn prop_checkLoopVariableReassignment1() {
        assert!(emits(
            check_loop_variable_reassignment,
            "for i in *; do for i in *.bar; do true; done; done"
        ));
    }

    #[test]
    fn prop_checkLoopVariableReassignment2() {
        assert!(emits(
            check_loop_variable_reassignment,
            "for i in *; do for((i=0; i<3; i++)); do true; done; done"
        ));
    }

    #[test]
    fn prop_checkLoopVariableReassignment3() {
        assert!(!emits(
            check_loop_variable_reassignment,
            "for i in *; do for j in *.bar; do true; done; done"
        ));
    }

    #[test]
    fn prop_checkLoopVariableReassignment4() {
        assert!(!emits(
            check_loop_variable_reassignment,
            "for _ in *; do for _ in *.bar; do true; done; done"
        ));
    }
}
