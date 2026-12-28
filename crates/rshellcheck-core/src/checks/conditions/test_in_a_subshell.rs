//! `( [ .. ] )`, a subshell that a test does not need.
//!
//! SC2233, SC2234, SC2235

use crate::Dialect;
use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::facts::context::Parameters;
use crate::script::commands::is_command;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// `checkSubshelledTests`, as one walk over the whole tree. For each
/// subshell, upstream asks whether its list holds only tests, whether
/// anything in it assigns, and what its path to the root holds. Asked per
/// subshell, each answer costs the nesting depth. The walk computes the
/// first two answers from the bottom up and holds the ancestors on a stack.
pub fn check_subshelled_tests(params: &Parameters, root: &Token, out: &mut Out) {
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
    let mut found: Vec<(usize, Id, i64, &str)> = Vec::new();
    let mut entered = 0;
    root.visit_stack(
        &mut |t| {
            let mut frames = frames.borrow_mut();
            let decider = frames.len().checked_sub(1).and_then(|p| {
                if sst_skippable(frames[p].token) {
                    frames[p].decider
                } else {
                    Some(p)
                }
            });
            frames.push(Frame {
                token: t,
                assigns: sst_is_assignment_node(params.dialect, t),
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
            let all_tests = list.iter().all(|c| sst_is_test_structure(c, &groups));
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
            let function_body = frames.last().is_some_and(|p| is_function_tok(p.token));
            let at = frame.order;
            if compound_condition {
                // Special case for if (test) and while (test)
                found.push((
                    at,
                    t.id(),
                    2233,
                    "Remove superfluous (..) around condition to avoid subshell overhead.",
                ));
            } else if sst_is_single_test(list) && !function_body {
                // Special case for ([ x ]), except for func() ( [ x ] )
                found.push((
                    at,
                    t.id(),
                    2234,
                    "Remove superfluous (..) around test command to avoid subshell overhead.",
                ));
            } else {
                // General case for ([ x ] || [ y ] && etc)
                found.push((
                    at,
                    t.id(),
                    2235,
                    "Use { ..; } instead of (..) to avoid subshell overhead.",
                ));
            }
        },
    );
    // Upstream reports in preorder, one subshell at a time.
    found.sort_by_key(|f| f.0);
    for (_, id, code, message) in found {
        style(out, id, code, message);
    }
}

fn sst_is_command_test(t: &Token) -> bool {
    is_command(t, "test")
}

pub fn sst_is_test_command(t: &Token) -> bool {
    if let InnerToken::T_Pipeline {
        separators,
        commands,
    } = &*t.inner
        && separators.is_empty()
        && commands.len() == 1
        && let InnerToken::T_Redirecting { cmd, .. } = &*commands[0].inner
    {
        return matches!(&*cmd.inner, InnerToken::T_Condition { .. }) || sst_is_command_test(cmd);
    }
    false
}

/// `isTestStructure`. `groups` holds the answer for every brace group and
/// subshell below `t`, and the walk stops at them.
fn sst_is_test_structure(t: &Token, groups: &crate::idhash::IdMap<Id, bool>) -> bool {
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
                        _ => sst_is_test_command(t),
                    }
                } else {
                    sst_is_test_command(t)
                }
            }
            _ => sst_is_test_command(t),
        };
        if !is_test {
            return false;
        }
    }
    true
}

pub fn sst_is_single_test(cmds: &[Token]) -> bool {
    cmds.len() == 1 && sst_is_test_command(&cmds[0])
}

pub fn is_function_tok(t: &Token) -> bool {
    matches!(&*t.inner, InnerToken::T_Function { .. })
}

pub fn sst_skippable(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_Redirecting { redirs, .. } => redirs.is_empty(),
        InnerToken::T_Pipeline { separators, .. } => separators.is_empty(),
        InnerToken::T_Annotation { .. } => true,
        _ => false,
    }
}

pub fn sst_is_assignment_node(dialect: Dialect, t: &Token) -> bool {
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

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_subshelled_tests;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkSubshelledTests1() {
        assert!(tree_emits(
            check_subshelled_tests,
            "a && ( [ b ] || ! [ c ] )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests2() {
        assert!(tree_emits(check_subshelled_tests, "( [ a ] )"));
    }

    #[test]
    fn prop_checkSubshelledTests3() {
        assert!(tree_emits(
            check_subshelled_tests,
            "( [ a ] && [ b ] || test c )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests4() {
        assert!(tree_emits(
            check_subshelled_tests,
            "( [ a ] && { [ b ] && [ c ]; } )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests5() {
        assert!(!tree_emits(
            check_subshelled_tests,
            "( [[ ${var:=x} = y ]] )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests6() {
        assert!(!tree_emits(
            check_subshelled_tests,
            "( [[ $((i++)) = 10 ]] )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests7() {
        assert!(!tree_emits(
            check_subshelled_tests,
            "( [[ $((i+=1)) = 10 ]] )"
        ));
    }

    #[test]
    fn prop_checkSubshelledTests8() {
        assert!(tree_emits(
            check_subshelled_tests,
            "# shellcheck disable=SC2234\nf() ( [[ x ]] )"
        ));
    }
}
