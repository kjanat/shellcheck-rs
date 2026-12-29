//! An assignment in an expression to something that is no variable.
//!
//! SC9004

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::facts::assignment_targets::can_be_assigned_to;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC9004: `$((n % 2 = 0))`, where the shell stops the command.
pub fn check_assigned_operand(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TA_Assignment { lhs, .. } = &*t.inner
        && !can_be_assigned_to(params.dialect, lhs)
    {
        err(
            out,
            t.id(),
            9004,
            "Only a variable can be assigned to. Use == to compare, or ( ) around the assignment.",
        );
    }
}
