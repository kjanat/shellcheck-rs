//! `exec` with commands behind it that never run.
//!
//! SC2093

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::words::is_assignment;
use crate::script::commands::get_command_name;
use crate::script::literals::get_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_spurious_exec(params: &Parameters, t: &Token, out: &mut Out) {
    if params.has_execfail() {
        return;
    }
    match &*t.inner {
        InnerToken::T_Script { commands: cmds, .. } | InnerToken::T_BraceGroup(cmds) => {
            do_list(cmds, false, out);
        }
        InnerToken::T_WhileExpression { body, .. }
        | InnerToken::T_UntilExpression { body, .. }
        | InnerToken::T_ForIn { body, .. }
        | InnerToken::T_ForArithmetic { body, .. } => do_list(body, true, out),
        InnerToken::T_IfExpression { clauses, elses } => {
            for (_, l) in clauses {
                do_list(l, false, out);
            }
            do_list(elses, false, out);
        }
        _ => {}
    }
}

fn spurious_cleanup(t: &Token) -> bool {
    if let InnerToken::T_Pipeline { commands, .. } = &*t.inner
        && commands.len() == 1
    {
        let cmd = &commands[0];
        let is_match = get_command_name(cmd).is_some_and(|name| {
            crate::shells::known_commands::STATUS_COMMANDS.contains(&name.as_str())
        });
        return is_match || is_assignment(cmd);
    }
    false
}

fn strip_cleanup(cmds: &[Token]) -> &[Token] {
    let mut end = cmds.len();
    while end > 0 && spurious_cleanup(&cmds[end - 1]) {
        end -= 1;
    }
    &cmds[..end]
}

/// `doList`. Upstream strips the trailing cleanup and recurses on the tail
/// after each command. Every tail ends in the stripped list's last command,
/// and stripping a tail again removes nothing. This loop strips once and
/// then walks the commands.
fn do_list(cmds: &[Token], in_loop: bool, out: &mut Out) {
    let cmds = strip_cleanup(cmds);
    // In a loop, every command gets a comment, the last one included. Outside
    // a loop, every command except the last one gets a comment.
    let commented = if in_loop {
        cmds
    } else {
        &cmds[..cmds.len().saturating_sub(1)]
    };
    for current in commented {
        comment_if_exec(current, out);
    }
}

fn comment_if_exec(mut t: &Token, out: &mut Out) {
    while let InnerToken::T_Pipeline { commands, .. } = &*t.inner
        && commands.len() == 1
    {
        t = &commands[0];
    }
    if let InnerToken::T_Redirecting { cmd, .. } = &*t.inner
        && let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner
        && words.len() >= 2
        && get_literal_string(&words[0]).as_deref() == Some("exec")
    {
        warn(
            out,
            cmd.id(),
            2093,
            "Remove \"exec \" if script should continue after this command.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_spurious_exec;
    use crate::test_support::emits;

    // SC2283 — spaces around =

    // SC2288 — trailing symbol

    #[test]
    fn prop_checkSpuriousExec1() {
        assert!(emits(check_spurious_exec, "exec foo; true"));
    }

    #[test]
    fn prop_checkSpuriousExec2() {
        assert!(emits(check_spurious_exec, "if a; then exec b; exec c; fi"));
    }

    #[test]
    fn prop_checkSpuriousExec3() {
        assert!(!emits(check_spurious_exec, "echo cow; exec foo"));
    }

    #[test]
    fn prop_checkSpuriousExec4() {
        assert!(!emits(check_spurious_exec, "if a; then exec b; fi"));
    }

    #[test]
    fn prop_checkSpuriousExec5() {
        assert!(!emits(check_spurious_exec, "exec > file; cmd"));
    }

    #[test]
    fn prop_checkSpuriousExec6() {
        assert!(emits(check_spurious_exec, "exec foo > file; cmd"));
    }

    #[test]
    fn prop_checkSpuriousExec7() {
        assert!(!emits(
            check_spurious_exec,
            "exec file; echo failed; exit 3"
        ));
    }

    #[test]
    fn prop_checkSpuriousExec8() {
        assert!(!emits(
            check_spurious_exec,
            "exec {origout}>&1- >tmp.log 2>&1; bar"
        ));
    }

    #[test]
    fn prop_checkSpuriousExec9() {
        assert!(emits(
            check_spurious_exec,
            "for file in rc.d/*; do exec \"$file\"; done"
        ));
    }

    #[test]
    fn prop_checkSpuriousExec10() {
        assert!(!emits(
            check_spurious_exec,
            "exec file; r=$?; printf >&2 'failed\n'; return $r"
        ));
    }

    #[test]
    fn prop_checkSpuriousExec11() {
        assert!(!emits(check_spurious_exec, "exec file; :"));
    }

    #[test]
    fn prop_checkSpuriousExec12() {
        assert!(!emits(
            check_spurious_exec,
            "#!/bin/bash\nshopt -s execfail; exec foo; exec bar; echo 'Error'; exit 1;"
        ));
    }

    #[test]
    fn prop_checkSpuriousExec13() {
        assert!(emits(
            check_spurious_exec,
            "#!/bin/dash\nshopt -s execfail; exec foo; exec bar; echo 'Error'; exit 1;"
        ));
    }
}
