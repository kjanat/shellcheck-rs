//! A command whose failure stays unnoticed, also with `set -e`.
//!
//! SC2310, SC2311, SC2312

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::script::commands::get_all_flags;
use crate::script::commands::get_command;
use crate::script::commands::get_command_basename;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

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

/// `checkExtraMaskedReturns` (optional: `check-extra-masked-returns`): a
/// command whose exit status is thrown away because something else's status is
/// what the shell keeps.
pub fn check_extra_masked_returns(params: &Parameters, root: &Token, out: &mut Out) {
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

    for t in masked {
        // The ids survive `removeTransparentCommands`, so the original token is
        // what the path helpers need.
        let Some(original) = params.id_map.get(&t.id()) else {
            continue;
        };
        if is_harmless_command(&t)
            || is_checked_elsewhere(params, original)
            || is_mask_deliberate(params, original)
        {
            continue;
        }
        info(
            out,
            t.id(),
            2312,
            "Consider invoking this command separately to avoid masking its return value (or use '|| true' to ignore).",
        );
    }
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

fn is_harmless_command(t: &Token) -> bool {
    const HARMLESS: [&str; 6] = ["echo", "basename", "dirname", "printf", "set", "shopt"];
    get_command_basename(t).is_some_and(|b| HARMLESS.contains(&b.as_str()))
}

/// `isCheckedElsewhere`: `local x=$(false)` &co are SC2155's business.
fn is_checked_elsewhere(params: &Parameters, t: &Token) -> bool {
    let path = get_path(params, t);
    path.iter().skip(1).any(|anc| {
        let Some(cmd) = get_command(anc) else {
            return false;
        };
        let Some(basename) = get_command_basename(cmd) else {
            return false;
        };
        if basename == "local" && get_all_flags(cmd).iter().any(|(_, f)| f == "r") {
            // `local -r x=$(false)` is deliberately left to SC2155.
            return false;
        }
        crate::shells::known_commands::declaring_commands().any(|command| command == basename)
    })
}

/// `isMaskDeliberate`: a trailing `|| true`, `|| :`, or `|| echo` deliberately
/// handles the return value.
fn is_mask_deliberate(params: &Parameters, t: &Token) -> bool {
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

/// `checkSetESuppressed` (optional: `check-set-e-suppressed`): calling a
/// function where `set -e` does not apply — in a condition, or inside a command
/// substitution that does not inherit errexit.
pub fn check_set_e_suppressed(params: &Parameters, root: &Token, out: &mut Out) {
    if !params.has_set_e() {
        return;
    }
    // `functions t`: every function this script defines, by name.
    let functions = params.function_names();

    root.visit_preorder(&mut |t| {
        let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
            return;
        };
        let Some(cmd) = words.first() else {
            return;
        };
        // `isFunction`: the command word names a function defined here.
        let is_function = crate::script::literals::get_unquoted_literal(cmd)
            .is_some_and(|literal| functions.contains(&literal));
        if !is_function {
            return;
        }

        let inform_conditional = |cond_type: &str, out: &mut Out| {
            info(
                out,
                cmd.id(),
                2310,
                &format!(
                    "This function is invoked in {cond_type} so set -e will be disabled. \
                     Invoke separately if failures should cause the script to exit."
                ),
            );
        };
        let inform_uninherited = |out: &mut Out| {
            info(
                out,
                cmd.id(),
                2311,
                "Bash implicitly disabled set -e for this function invocation because it's \
                 inside a command substitution. Add set -e; before it or enable inherit_errexit.",
            );
        };
        // `errExitEnabled`: a substitution that re-enables it is fine.
        let err_exit_enabled = |t: &Token| {
            params.has_inherit_errexit()
                || crate::facts::set_and_shopt::contains_set_e(params.dialect, t)
        };

        // Walk child-then-parent up the path, as `go (child:parent:rest)` does.
        let path = get_path(params, cmd);
        let is_in = |child: &Token, cmds: &[Token]| cmds.iter().any(|c| c.id() == child.id());
        for pair in path.windows(2) {
            let (child, parent) = (&pair[0], &pair[1]);
            match &*parent.inner {
                InnerToken::T_Banged(condition) if child.id() == condition.id() => {
                    inform_conditional("a ! condition", out);
                }
                InnerToken::T_AndIf { lhs, .. } if child.id() == lhs.id() => {
                    inform_conditional("an && condition", out);
                }
                InnerToken::T_OrIf { lhs, .. } if child.id() == lhs.id() => {
                    inform_conditional("an || condition", out);
                }
                InnerToken::T_IfExpression { clauses, .. }
                    if clauses.iter().any(|(conds, _)| is_in(child, conds)) =>
                {
                    inform_conditional("an 'if' condition", out);
                }
                InnerToken::T_UntilExpression { condition, .. } if is_in(child, condition) => {
                    inform_conditional("an 'until' condition", out);
                }
                InnerToken::T_WhileExpression { condition, .. } if is_in(child, condition) => {
                    inform_conditional("a 'while' condition", out);
                }
                InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_)
                    if !err_exit_enabled(parent) =>
                {
                    inform_uninherited(out);
                }
                _ => {}
            }
        }
    });
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_extra_masked_returns;
    use super::check_set_e_suppressed;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkSetESuppressed1() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed2() {
        assert!(!tree_emits(check_set_e_suppressed, "f(){ :; }; x=$(f)"));
    }

    #[test]
    fn prop_checkSetESuppressed3() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; x=$(set -e; f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed4() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; baz=$(set -e; f) || :"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed5() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; baz=$(echo \"\") || :"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed6() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; f && echo"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed7() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; f || echo"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed8() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; echo && f"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed9() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; echo || f"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed10() {
        assert!(tree_emits(check_set_e_suppressed, "set -e; f(){ :; }; ! f"));
    }

    #[test]
    fn prop_checkSetESuppressed11() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; if f; then :; fi"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed12() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; if set -e; f; then :; fi"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed13() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; while f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed14() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; while set -e; f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed15() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; until f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed16() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; until set -e; f; do :; done"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed17() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; f(){ :; }; g(){ :; }; g f"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed18() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; shopt -s inherit_errexit; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed19() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; set -o posix; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed20() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed21() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set +o inherit_errexit; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed22() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -o vi; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed23() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -o noglob; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed24() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "set -e; shopt -s inherit_errexit; set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed24B() {
        assert!(!tree_emits(
            check_set_e_suppressed,
            "builtin set -e; builtin shopt -s inherit_errexit; builtin set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed25() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; shopt -u inherit_errexit; set -o pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed26() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "set -e; set -euo pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn prop_checkSetESuppressed27() {
        assert!(tree_emits(
            check_set_e_suppressed,
            "builtin set -e; builtin set -euo pipefail; f(){ :; }; x=$(f)"
        ));
    }

    #[test]
    fn extra_masked_returns_harmless_wrapper_and_deliberate_masks() {
        // `isHarmlessCommand` is about the *masked* command, so `echo $(false)`
        // still reports: it is `false`'s status that is lost.
        assert!(tree_emits(check_extra_masked_returns, "echo \"$(false)\""));
        for s in [
            // `local` is SC2155's business, `|| true` is a deliberate mask.
            "local x=\"$(false)\"",
            "x=\"$(false || true)\"",
        ] {
            assert!(!tree_emits(check_extra_masked_returns, s), "{s}");
        }
    }

    #[test]
    fn prop_checkExtraMaskedReturns1() {
        assert!(tree_emits(check_extra_masked_returns, "cat < <(ls)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns2() {
        assert!(tree_emits(check_extra_masked_returns, "read -ra arr <(ls)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns3() {
        assert!(tree_emits(check_extra_masked_returns, "ls >(cat)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns4() {
        assert!(tree_emits(check_extra_masked_returns, "false | true"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns5() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "set -o pipefail; false | true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns6() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false | true || true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns7() {
        assert!(tree_emits(check_extra_masked_returns, "true $(false)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns8() {
        assert!(tree_emits(check_extra_masked_returns, "x=$(false)$(true)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns9() {
        assert!(!tree_emits(check_extra_masked_returns, "x=$(false)true"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns10() {
        assert!(tree_emits(check_extra_masked_returns, "x=`false``false`"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns11() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=\"$(false)$(true)\""
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns12() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=\"$(false)\"\"$(true)\""
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns13() {
        assert!(tree_emits(check_extra_masked_returns, "true <<<$(false)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns14() {
        assert!(!tree_emits(check_extra_masked_returns, "echo asdf | false"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns15() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "readonly x=$(false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns16() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "readarray -t files < <(ls)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns17() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "x=( $(false) false )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns18() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=( $(false) $(false) )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns19() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "x=( $(false) [4]=false )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns20() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=( $(false) [4]=$(false) )"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns21() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "cat << foo\n $(false)\nfoo"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns22() {
        assert!(tree_emits(check_extra_masked_returns, "[[ $(false) ]]"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns23() {
        assert!(!tree_emits(check_extra_masked_returns, "x=$(false) y=z"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns24() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "x=$(( $(date +%s) ))"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns25() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "echo $(( $(date +%s) ))"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns26() {
        assert!(!tree_emits(check_extra_masked_returns, "x=( $(false) )"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns27() {
        assert!(tree_emits(check_extra_masked_returns, "x=$(false) false"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns28() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=$(false) y=$(false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns29() {
        assert!(!tree_emits(check_extra_masked_returns, "false < <(set -e)"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns30() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false < <(shopt -s cdspell)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns31() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false < <(dirname \"${BASH_SOURCE[0]}\")"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns32() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "false < <(basename \"${BASH_SOURCE[0]}\")"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns33() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "{ false || true; } | true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns34() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "{ false || :; } | true"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns35() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "f() { local -r x=$(false); }"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns36() {
        assert!(!tree_emits(check_extra_masked_returns, "time false"));
    }

    #[test]
    fn prop_checkExtraMaskedReturns37() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            "time $(time false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns38() {
        assert!(tree_emits(
            check_extra_masked_returns,
            "x=$(time time time false) time $(time false)"
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns39() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            r#"eval "$(false || echo exit 42)""#
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns40() {
        assert!(!tree_emits(
            check_extra_masked_returns,
            r#"eval "$(git rev-parse --parseopt -- "$@" || echo exit $?)""#
        ));
    }

    #[test]
    fn prop_checkExtraMaskedReturns41() {
        assert!(tree_emits(
            check_extra_masked_returns,
            r#"true "$(false || cat)""#
        ));
    }
}
