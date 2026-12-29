//! Subshells that hold only tests, as `( [ .. ] )`.

use crate::facts::context::Parameters;
use crate::facts::places::is_function;
use crate::script::commands::is_command;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

/// What the script uses such a subshell for.
pub enum Use {
    /// It is a condition, as in `if ( test )`.
    Condition,
    /// It holds one test, and is no body of a function.
    OneTest,
    /// It groups tests, or is the body of a function.
    Group,
}

/// The subshells that hold only tests and set nothing, in the order of the script.
///
/// This is one walk over the whole tree. For each subshell, upstream asks whether its list holds only
/// tests, whether anything in it assigns, and what its path to the root holds. Asked per subshell, each
/// answer costs the nesting depth. The walk computes the first two answers from the bottom up and holds
/// the ancestors on a stack.
pub fn subshells_with_only_tests(params: &Parameters, root: &Token) -> Vec<(Id, Use)> {
    /// An open token.
    struct Frame<'a> {
        token: &'a Token,
        /// Whether anything in the subtree read so far assigns.
        assigns: bool,
        /// The position in the stack of the nearest strict ancestor that
        /// `isCompoundCondition` does not skip.
        decider: Option<usize>,
        /// How many tokens the walk entered before this one.
        order: usize,
    }
    // Id of a brace group or subshell -> whether its list holds only tests.
    let mut groups: crate::idhash::IdMap<Id, bool> = crate::idhash::IdMap::default();
    let frames: std::cell::RefCell<Vec<Frame>> = std::cell::RefCell::default();
    let mut found: Vec<(usize, Id, Use)> = Vec::new();
    let mut entered = 0;
    root.visit_stack(
        &mut |t| {
            let mut frames = frames.borrow_mut();
            let decider = frames.len().checked_sub(1).and_then(|p| {
                if adds_nothing(frames[p].token) {
                    frames[p].decider
                } else {
                    Some(p)
                }
            });
            frames.push(Frame {
                token: t,
                assigns: sets_something(params.dialect, t),
                decider,
                order: entered,
            });
            entered += 1;
        },
        &mut |t| {
            let mut frames = frames.borrow_mut();
            let Some(frame) = frames.pop() else {
                return;
            };
            if let Some(parent) = frames.last_mut() {
                parent.assigns |= frame.assigns;
            }
            let (InnerToken::T_BraceGroup(list) | InnerToken::T_Subshell(list)) = &*t.inner else {
                return;
            };
            let all_tests = list.iter().all(|c| holds_only_tests(c, &groups));
            groups.insert(t.id(), all_tests);
            if !matches!(&*t.inner, InnerToken::T_Subshell(_)) || !all_tests || frame.assigns {
                return;
            }
            // Check if a T_Subshell is used as a condition, e.g. if ( test )
            // This technically also triggers for `if true; then ( test ); fi`
            // but it's still a valid suggestion.
            let compound_condition = frame.decider.is_some_and(|d| {
                matches!(
                    &*frames[d].token.inner,
                    InnerToken::T_IfExpression { .. }
                        | InnerToken::T_WhileExpression { .. }
                        | InnerToken::T_UntilExpression { .. }
                )
            });
            let function_body = frames.last().is_some_and(|p| is_function(p.token));
            let use_of_it = if compound_condition {
                Use::Condition
            } else if holds_one_test(list) && !function_body {
                Use::OneTest
            } else {
                Use::Group
            };
            found.push((frame.order, t.id(), use_of_it));
        },
    );
    // Upstream reports in preorder, one subshell at a time.
    found.sort_by_key(|f| f.0);
    found
        .into_iter()
        .map(|(_, id, use_of_it)| (id, use_of_it))
        .collect()
}

/// Whether `t` is `[ .. ]`, `[[ .. ]]` or `test ..`, and nothing else.
pub fn is_one_test(t: &Token) -> bool {
    if let InnerToken::T_Pipeline {
        separators,
        commands,
    } = &*t.inner
        && separators.is_empty()
        && commands.len() == 1
        && let InnerToken::T_Redirecting { cmd, .. } = &*commands[0].inner
    {
        return matches!(&*cmd.inner, InnerToken::T_Condition { .. }) || is_command(cmd, "test");
    }
    false
}

/// `isTestStructure`. `groups` holds the answer for every brace group and
/// subshell below `t`, and the walk stops at them.
fn holds_only_tests(t: &Token, groups: &crate::idhash::IdMap<Id, bool>) -> bool {
    // Every structure the walk reaches must be a test. The order of the checks
    // does not change the result.
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        let is_test = match &*t.inner {
            InnerToken::T_Banged(w) => {
                pending.push(w);
                continue;
            }
            InnerToken::T_AndIf { lhs, rhs } | InnerToken::T_OrIf { lhs, rhs } => {
                pending.push(rhs);
                pending.push(lhs);
                continue;
            }
            InnerToken::T_Pipeline {
                separators,
                commands,
            } if separators.is_empty() && commands.len() == 1 => {
                if let InnerToken::T_Redirecting { cmd, .. } = &*commands[0].inner {
                    match &*cmd.inner {
                        InnerToken::T_BraceGroup(_) | InnerToken::T_Subshell(_) => {
                            groups.get(&cmd.id()).copied().unwrap_or(false)
                        }
                        _ => is_one_test(t),
                    }
                } else {
                    is_one_test(t)
                }
            }
            _ => is_one_test(t),
        };
        if !is_test {
            return false;
        }
    }
    true
}

/// Whether the commands are one test.
pub fn holds_one_test(cmds: &[Token]) -> bool {
    cmds.len() == 1 && is_one_test(&cmds[0])
}

/// Whether `t` only wraps one command, without a redirection or a pipe.
pub fn adds_nothing(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_Redirecting { redirs, .. } => redirs.is_empty(),
        InnerToken::T_Pipeline { separators, .. } => separators.is_empty(),
        InnerToken::T_Annotation { .. } => true,
        _ => false,
    }
}

/// Whether `t` itself can set a variable.
pub fn sets_something(dialect: Dialect, t: &Token) -> bool {
    match &*t.inner {
        InnerToken::TA_Assignment { .. } | InnerToken::T_DollarBraceCommandExpansion { .. } => true,
        InnerToken::TA_Unary { op, .. } => op.contains("++") || op.contains("--"),
        InnerToken::T_DollarBraced { op, .. } => {
            let str = crate::script::literals::oversimplify(op).concat();
            let modifier = crate::facts::expansions::get_braced_modifier(dialect, &str);
            modifier.starts_with('=') || modifier.starts_with(":=")
        }
        _ => false,
    }
}
