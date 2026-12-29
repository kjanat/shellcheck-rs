//! Whether the status of a command is what the function around it returns.

use crate::facts::context::Parameters;
use crate::facts::places::is_function_body;
use crate::script::commands::get_command_name;
use crate::script::literals::get_literal_string;
use crate::script::tree::CaseType;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

/// Whether `child` is the last one of `commands`.
#[must_use]
pub fn ends_with(commands: &[Token], child: &Token) -> bool {
    commands.last().is_some_and(|last| last.id() == child.id())
}

/// Whether a function returns the status of `t`.
pub fn is_returned_by_a_function(params: &Parameters, t: &Token) -> bool {
    let mut cur = t;
    // Whether the status goes through a command where no run of the shell showed that it stays.
    let mut unsettled = false;
    while let Some(parent) = params.parent(cur) {
        if let InnerToken::T_DollarExpansion(commands) | InnerToken::T_Backticked(commands) =
            &*parent.inner
        {
            // `x=$(cd dir)` returns the status of the `cd`.
            match assignment_with_the_status_of(params, parent) {
                Some(assignment) if ends_with(commands, cur) => {
                    unsettled |= a_redirection_takes_the_status(params, assignment).is_none();
                    cur = assignment;
                }
                _ => return false,
            }
            continue;
        }
        // Each ancestor must preserve this command's return status. Being
        // somewhere inside the final compound statement is insufficient.
        let propagates = match &*parent.inner {
            InnerToken::T_Function { body, .. } => {
                // ShellCheck warns for a body that is a subshell. An unsettled status is no
                // reason to differ.
                let group = match &*body.inner {
                    InnerToken::T_Redirecting { cmd, .. } => cmd,
                    _ => body,
                };
                return body.id() == cur.id()
                    && !(unsettled && matches!(&*group.inner, InnerToken::T_Subshell(_)));
            }
            InnerToken::T_Redirecting { cmd, .. } => cmd.id() == cur.id(),
            InnerToken::T_Annotation { token, .. } => token.id() == cur.id(),
            InnerToken::T_SimpleCommand { words, .. } => {
                get_command_name(parent).as_deref() == Some("time") && ends_with(words, cur)
            }
            InnerToken::T_Pipeline { commands, .. } => {
                // A failed last command makes the pipeline fail, with or without pipefail.
                ends_with(commands, cur)
            }
            InnerToken::T_BraceGroup(commands) => {
                ends_with(commands, cur)
                    || (is_function_body(params, parent)
                        && is_followed_by_status_passthrough(commands, cur))
            }
            InnerToken::T_Subshell(commands) => ends_with(commands, cur),
            InnerToken::T_IfExpression { clauses, elses } => {
                clauses.iter().any(|(_, body)| ends_with(body, cur)) || ends_with(elses, cur)
            }
            InnerToken::T_CaseExpression { cases, .. } => cases
                .iter()
                .any(|(kind, _, body)| *kind == CaseType::CaseBreak && ends_with(body, cur)),
            InnerToken::T_AndIf { rhs, .. } | InnerToken::T_OrIf { rhs, .. } => {
                rhs.id() == cur.id()
            }
            // Another iteration can overwrite even the last body command's
            // failure. Conditions, substitutions, !, and background jobs
            // likewise do not return this command's status unchanged.
            _ => false,
        };
        if !propagates {
            return false;
        }
        cur = parent;
    }
    false
}

/// The command that returns the status of `substitution`. It has assignments and no command
/// name, and `substitution` is the last command substitution it runs, anywhere in a value or an
/// index. The shells agree on this. `None` for any other place, and where
/// [`last_substitution_of_the_assignments`] gives none.
fn assignment_with_the_status_of<'a>(
    params: &'a Parameters,
    substitution: &Token,
) -> Option<&'a Token> {
    let mut command = params.parent(substitution)?;
    let (assignments, words) = loop {
        match &*command.inner {
            InnerToken::T_SimpleCommand { assignments, words } => break (assignments, words),
            // It is in a redirection, or in a command that is no assignment.
            InnerToken::T_Redirecting { .. } => return None,
            _ => command = params.parent(command)?,
        }
    };
    if !words.is_empty() {
        return None;
    }
    // Each substitution of the command asks, so the answer is kept.
    let last = *params
        .status_substitutions
        .borrow_mut()
        .entry(command.id())
        .or_insert_with(|| last_substitution_of_the_assignments(params, command, assignments));
    (last == Some(substitution.id())).then_some(command)
}

/// The last command substitution in the `assignments` of `command`. `None` where the command does
/// not return its status.
///
/// Bash runs the substitutions of the command's redirections after the ones of the values, so
/// `x=$(cd dir) >$(cmd)` returns the status of `cmd` there. Dash returns the one of the `cd`.
/// Where [`a_redirection_takes_the_status`] has no answer, this gives the command too, as
/// ShellCheck reads it.
fn last_substitution_of_the_assignments(
    params: &Parameters,
    command: &Token,
    assignments: &[Token],
) -> Option<Id> {
    if a_redirection_takes_the_status(params, command) == Some(true) {
        return None;
    }
    // The substitutions the command itself runs, in the order of the shell.
    let mut last = None;
    let mut pending: Vec<&Token> = assignments.iter().rev().collect();
    while let Some(t) = pending.pop() {
        match &*t.inner {
            InnerToken::T_Assignment { indices, value, .. } => {
                if params.dialect.has(Feature::IndexExpandsBeforeTheValue) {
                    pending.push(value);
                    pending.extend(indices.iter().rev());
                } else {
                    pending.extend(indices.iter().rev());
                    pending.push(value);
                }
            }
            InnerToken::T_Array(_) if params.dialect.has(Feature::ArrayAssignmentReturnsZero) => {
                return None;
            }
            InnerToken::T_DollarBraceCommandExpansion { .. } => return None,
            InnerToken::T_ProcSub { .. } => {}
            InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_) => last = Some(t.id()),
            _ => {
                let first = pending.len();
                t.inner.for_each_child(|c| pending.push(c));
                pending[first..].reverse();
            }
        }
    }
    last
}

/// Whether `command`, which has no command name, returns the status that one of its redirections
/// leaves and not the one of its assignments. `None` when no run of the shell settles it.
fn a_redirection_takes_the_status(params: &Parameters, command: &Token) -> Option<bool> {
    let Some(InnerToken::T_Redirecting { redirs, .. }) = params
        .parent(command)
        .map(|redirecting| &*redirecting.inner)
    else {
        return Some(false);
    };
    let mut taken = Some(false);
    let mut pending: Vec<&Token> = redirs.iter().collect();
    while let Some(t) = pending.pop() {
        let feature = match &*t.inner {
            InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_)
            | InnerToken::T_DollarBraceCommandExpansion { .. } => {
                Feature::RedirectionTakesTheStatus
            }
            InnerToken::T_ProcSub { op, .. } if op == ">" => {
                Feature::WriteSubstitutionTakesTheStatus
            }
            InnerToken::T_ProcSub { .. } => Feature::ReadSubstitutionTakesTheStatus,
            _ => {
                t.inner.for_each_child(|c| pending.push(c));
                continue;
            }
        };
        let answer = params.dialect.support(feature).in_every_version();
        match answer {
            Some(true) => return answer,
            Some(false) => {}
            None => taken = None,
        }
    }
    taken
}

/// Upstream's second `checkUncheckedCdPushdPopd` function-body case: `child`
/// is followed by exactly one more command, a bare `return` or `exit`, or one
/// passing `$?`. Either hands the status of `child` to the caller.
#[must_use]
pub fn is_followed_by_status_passthrough(commands: &[Token], child: &Token) -> bool {
    let Some(at) = commands.iter().position(|c| c.id() == child.id()) else {
        return false;
    };
    let [next] = &commands[at + 1..] else {
        return false;
    };
    let InnerToken::T_Pipeline {
        separators,
        commands: stages,
    } = &*next.inner
    else {
        return false;
    };
    let [stage] = stages.as_slice() else {
        return false;
    };
    let InnerToken::T_Redirecting { redirs, cmd } = &*stage.inner else {
        return false;
    };
    let InnerToken::T_SimpleCommand { assignments, words } = &*cmd.inner else {
        return false;
    };
    if !separators.is_empty() || !redirs.is_empty() || !assignments.is_empty() {
        return false;
    }
    let Some((name, args)) = words.split_first() else {
        return false;
    };
    if !matches!(get_literal_string(name).as_deref(), Some("return" | "exit")) {
        return false;
    }
    match args {
        [] => true,
        [arg] => {
            if let InnerToken::T_NormalWord(parts) = &*arg.inner
                && let [part] = parts.as_slice()
                && let InnerToken::T_DollarBraced { braced: false, op } = &*part.inner
            {
                get_literal_string(op).as_deref() == Some("?")
            } else {
                false
            }
        }
        _ => false,
    }
}
