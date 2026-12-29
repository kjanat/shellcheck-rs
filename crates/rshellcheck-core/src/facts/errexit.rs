//! Where `set -e` does nothing.

use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::set_and_shopt::contains_set_e;
use crate::script::literals::get_unquoted_literal;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// Why `set -e` does nothing in a call.
pub enum WithoutErrexit {
    /// The call is in a condition, such as "an 'if' condition".
    Condition(&'static str),
    /// It is in a `$(..)` that doesn't get the option.
    Substitution,
}

/// The calls of the script's own functions where `set -e` does nothing, with each reason.
pub fn calls_without_errexit(params: &Parameters, root: &Token) -> Vec<(Id, WithoutErrexit)> {
    let mut found = Vec::new();
    // `functions t`: every function this script defines, by name.
    let functions = params.functions();

    root.visit_preorder(&mut |t| {
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            return;
        };
        let Some(cmd) = words.first() else {
            return;
        };
        // `isFunction`: the command word names a function defined here.
        let is_function =
            get_unquoted_literal(cmd).is_some_and(|literal| functions.contains_key(&literal));
        if !is_function {
            return;
        }

        // `errExitEnabled`: a substitution that re-enables it is fine.
        let err_exit_enabled =
            |t: &Token| params.has_inherit_errexit() || contains_set_e(params.dialect, t);

        // Walk child-then-parent up the path, as `go (child:parent:rest)` does.
        let path = get_path(params, cmd);
        let is_in = |child: &Token, cmds: &[Token]| cmds.iter().any(|c| c.id() == child.id());
        for pair in path.windows(2) {
            let (child, parent) = (&pair[0], &pair[1]);
            match &*parent.inner {
                InnerToken::T_Banged(condition) if child.id() == condition.id() => {
                    found.push((cmd.id(), WithoutErrexit::Condition("a ! condition")));
                }
                InnerToken::T_AndIf { lhs, .. } if child.id() == lhs.id() => {
                    found.push((cmd.id(), WithoutErrexit::Condition("an && condition")));
                }
                InnerToken::T_OrIf { lhs, .. } if child.id() == lhs.id() => {
                    found.push((cmd.id(), WithoutErrexit::Condition("an || condition")));
                }
                InnerToken::T_IfExpression { clauses, .. }
                    if clauses.iter().any(|(conds, _)| is_in(child, conds)) =>
                {
                    found.push((cmd.id(), WithoutErrexit::Condition("an 'if' condition")));
                }
                InnerToken::T_UntilExpression { condition, .. } if is_in(child, condition) => {
                    found.push((cmd.id(), WithoutErrexit::Condition("an 'until' condition")));
                }
                InnerToken::T_WhileExpression { condition, .. } if is_in(child, condition) => {
                    found.push((cmd.id(), WithoutErrexit::Condition("a 'while' condition")));
                }
                InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_)
                    if !err_exit_enabled(parent) =>
                {
                    found.push((cmd.id(), WithoutErrexit::Substitution));
                }
                _ => {}
            }
        }
    });
    found
}
