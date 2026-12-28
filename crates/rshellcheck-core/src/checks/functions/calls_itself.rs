//! A function that always calls itself.
//!
//! SC2264

use crate::checks::finding::Out;
use crate::checks::finding::err_with_fix;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_start;
use crate::facts::context::Parameters;
use crate::script::commands::get_command;
use crate::script::literals::get_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_blatant_recursion(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Function { name, body, .. } = &*t.inner else {
        return;
    };
    // The commands of a loop, a body that upstream refuses, need not run.
    let (InnerToken::T_BraceGroup(commands) | InnerToken::T_Subshell(commands)) = &*body.inner
    else {
        return;
    };
    let Some(first) = commands.first() else {
        return;
    };
    recursion_check_list(params, name, first, out);
}

/// `getCommandNameAndToken True` (direct): the first word literal.
fn direct_command_name_and_token(cmd: &Token) -> (Option<String>, &Token) {
    if let Some(c) = get_command(cmd)
        && let InnerToken::T_SimpleCommand { words, .. } = &*c.inner
        && let Some(w) = words.first()
        && let Some(s) = get_literal_string(w)
    {
        return (Some(s), w);
    }
    (None, cmd)
}

fn recursion_check_list(params: &Parameters, name: &str, mut t: &Token, out: &mut Out) {
    loop {
        t = match &*t.inner {
            InnerToken::T_Backgrounded(inner) | InnerToken::T_KshCoprocess(inner) => inner,
            InnerToken::T_AndIf { lhs, .. } | InnerToken::T_OrIf { lhs, .. } => lhs,
            _ => break,
        };
    }
    if let InnerToken::T_Pipeline { commands, .. } = &*t.inner {
        for cmd in commands {
            recursion_check_command(params, name, cmd, out);
        }
    }
}

fn recursion_check_command(params: &Parameters, name: &str, cmd: &Token, out: &mut Out) {
    let (invoked, tok) = direct_command_name_and_token(cmd);
    if let Some(invoked) = invoked
        && name == invoked
    {
        err_with_fix(
            out,
            tok.id(),
            2264,
            "This function unconditionally re-invokes itself. Missing 'command'?",
            fix_with(vec![replace_start(params, tok.id(), 0, "command ")]),
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_blatant_recursion;
    use crate::test_support::emits;

    #[test]
    fn prop_checkBlatantRecursion1() {
        assert!(emits(check_blatant_recursion, ":(){ :|:& };:"));
    }

    #[test]
    fn prop_checkBlatantRecursion2() {
        assert!(emits(check_blatant_recursion, "f() { f; }"));
    }

    #[test]
    fn prop_checkBlatantRecursion3() {
        assert!(!emits(check_blatant_recursion, "f() { command f; }"));
    }

    #[test]
    fn prop_checkBlatantRecursion4() {
        assert!(emits(
            check_blatant_recursion,
            "cd() { cd \"$lol/$1\" || exit; }"
        ));
    }

    #[test]
    fn prop_checkBlatantRecursion5() {
        assert!(!emits(
            check_blatant_recursion,
            "cd() { [ -z \"$1\" ] || cd \"$1\"; }"
        ));
    }

    #[test]
    fn prop_checkBlatantRecursion6() {
        assert!(!emits(
            check_blatant_recursion,
            "cd() { something; cd $1; }"
        ));
    }

    #[test]
    fn prop_checkBlatantRecursion7() {
        assert!(!emits(check_blatant_recursion, "cd() { builtin cd $1; }"));
    }
}
