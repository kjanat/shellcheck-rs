//! Commands whose status nobody reads.

use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::places::is_function_body;
use crate::script::commands::get_all_flags;
use crate::script::commands::get_command;
use crate::script::commands::get_command_basename;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// The commands whose status the shell throws away for that of another one, as `false` in
/// `echo "$(false)"`. Each is a copy with the same id, without a `time` in front of it.
pub fn commands_with_a_hidden_status(params: &Parameters, root: &Token) -> Vec<Token> {
    // `removeTransparentCommands`: `time cmd` reports `cmd`'s status, so drop
    // the `time` and judge what it wraps.
    let transparent = remove_transparent_commands(root);

    let mut masked: Vec<Token> = Vec::new();
    transparent.visit_preorder(&mut |t| {
        let lists: Vec<&Token> = match &*t.inner {
            InnerToken::T_Arithmetic(list)
            | InnerToken::T_Condition { token: list, .. }
            | InnerToken::T_HereString(list) => vec![list],
            InnerToken::T_Array(list)
            | InnerToken::T_DoubleQuoted(list)
            | InnerToken::T_NormalWord(list) => all_but_last_simple_commands(list),
            InnerToken::T_HereDoc { body, .. } => body.iter().collect(),
            InnerToken::T_Pipeline { commands, .. } if !params.has_pipefail() => {
                all_but_last_simple_commands(commands)
            }
            InnerToken::T_ProcSub { list, .. } => list.iter().collect(),
            InnerToken::T_SimpleCommand { assignments, words } if !words.is_empty() => {
                assignments.iter().chain(words.iter().skip(1)).collect()
            }
            InnerToken::T_SimpleCommand { assignments, .. } => {
                all_but_last_simple_commands(assignments)
            }
            _ => Vec::new(),
        };
        for list in lists {
            list.visit_preorder(&mut |n| match &*n.inner {
                InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => {
                    masked.push(n.clone());
                }
                InnerToken::T_Condition { .. } => masked.push(n.clone()),
                _ => {}
            });
        }
    });
    masked
}

/// `containsSimpleCommand`: does this subtree run a command at all?
fn contains_simple_command(t: &Token) -> bool {
    let mut found = false;
    t.visit_preorder(&mut |n| {
        if matches!(&*n.inner, InnerToken::T_SimpleCommand { .. }) {
            found = true;
        }
    });
    found
}

/// `allButLastSimpleCommands`: of the parts that run a command, every one but
/// the last — the last one's exit status is the one that survives.
fn all_but_last_simple_commands(cmds: &[Token]) -> Vec<&Token> {
    let mut with_commands: Vec<&Token> =
        cmds.iter().filter(|c| contains_simple_command(c)).collect();
    with_commands.pop();
    with_commands
}

/// `isTransparentCommand`: `time` passes its child's exit status through.
fn remove_transparent_commands(t: &Token) -> Token {
    // `doTransform go` rewrites every node and preserves ids. Upstream
    // rewrites the children first. A `time` word is a plain literal, and
    // nothing nested in a command changes whether its first word is `time`.
    // Rewriting each node before its remaining children therefore gives the
    // same tree.
    let mut copy = t.clone();
    let mut pending: Vec<&mut Token> = vec![&mut copy];
    while let Some(n) = pending.pop() {
        let is_time = matches!(&*n.inner, InnerToken::T_SimpleCommand { words, .. } if !words.is_empty())
            && get_command_basename(n).as_deref() == Some("time");
        if is_time && let InnerToken::T_SimpleCommand { words, .. } = n.inner_mut() {
            words.remove(0);
        }
        n.inner_mut().for_each_child_mut(|c| pending.push(c));
    }
    copy
}

/// `getNonReturningCommands`: the commands in `t` whose status is not the one of `t`, nor of a
/// condition in it.
pub fn non_returning_commands<'a>(params: &Parameters, mut t: &'a Token) -> Vec<&'a Token> {
    while let InnerToken::T_Annotation { token, .. } = &*t.inner {
        t = token;
    }
    match &*t.inner {
        InnerToken::T_Script { commands, .. } => drop_last(commands).iter().collect(),
        InnerToken::T_BraceGroup(list) => {
            if is_function_body(params, t) {
                drop_last(list).iter().collect()
            } else {
                list.iter().collect()
            }
        }
        InnerToken::T_Subshell(list) => drop_last(list).iter().collect(),
        InnerToken::T_WhileExpression { condition, body }
        | InnerToken::T_UntilExpression { condition, body } => {
            let mut v: Vec<&Token> = drop_last(condition).iter().collect();
            v.extend(body.iter());
            v
        }
        InnerToken::T_ForIn { body, .. } | InnerToken::T_ForArithmetic { body, .. } => {
            body.iter().collect()
        }
        InnerToken::T_IfExpression { clauses, elses } => {
            let mut v: Vec<&Token> = Vec::new();
            for (cond, then) in clauses {
                v.extend(drop_last(cond).iter());
                v.extend(then.iter());
            }
            v.extend(elses.iter());
            v
        }
        _ => vec![],
    }
}

fn drop_last<T>(v: &[T]) -> &[T] {
    if v.is_empty() { v } else { &v[..v.len() - 1] }
}

/// Whether `t` is in a command such as `declare x=$(false)`. A `local -r` does not count.
pub fn is_part_of_a_declaration(params: &Parameters, t: &Token) -> bool {
    let path = get_path(params, t);
    path.iter().skip(1).any(|anc| {
        let Some(cmd) = get_command(anc) else {
            return false;
        };
        let Some(basename) = get_command_basename(cmd) else {
            return false;
        };
        if basename == "local" && get_all_flags(cmd).iter().any(|(_, f)| f == "r") {
            return false;
        }
        crate::shells::known_commands::declaring_commands().any(|command| command == basename)
    })
}

/// Whether a `|| true`, `|| :` or `|| echo` follows `t`, or what `t` is in.
pub fn has_a_fallback(params: &Parameters, t: &Token) -> bool {
    let mut path = get_path(params, t);
    path.pop(); // `NE.init`: the root is not one of its own ancestors here.
    path.iter().any(|anc| {
        let InnerToken::T_OrIf { rhs, .. } = &*anc.inner else {
            return false;
        };
        let InnerToken::T_Pipeline { commands, .. } = &*rhs.inner else {
            return false;
        };
        let [only] = commands.as_slice() else {
            return false;
        };
        let InnerToken::T_Redirecting { cmd, .. } = &*only.inner else {
            return false;
        };
        matches!(
            get_command_basename(cmd).as_deref(),
            Some("true" | ":" | "echo")
        )
    })
}
