//! One `&` or `|` between two tests.
//!
//! SC2265, SC2266

use crate::checks::finding::Out;
use crate::checks::finding::err_with_fix;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_end;
use crate::checks::finding::warn_with_fix;
use crate::facts::context::Parameters;
use crate::script::commands::is_test_command;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2265 / SC2266 — `checkBadTestAndOr`.
pub fn check_bad_test_and_or(params: &Parameters, t: &Token, out: &mut Out) {
    use InnerToken::T_Backgrounded;
    use InnerToken::T_Pipeline;
    match &*t.inner {
        T_Pipeline {
            separators,
            commands,
        } if commands.len() >= 2 => {
            // zip3 (Nothing:seps) cmds (seps ++ [Nothing])
            let _n = commands.len();
            for (i, cmd) in commands.iter().enumerate() {
                if is_test_command(cmd) {
                    // before = seps[i-1] (i>0), after = seps[i] (i < seps.len())
                    if i > 0
                        && let Some(sep) = separators.get(i - 1)
                    {
                        check_pipe(params, sep, out);
                    }
                    if let Some(sep) = separators.get(i) {
                        check_pipe(params, sep, out);
                    }
                }
            }
        }
        T_Backgrounded(cmd) => check_ands(params, t.id(), cmd, out),
        _ => {}
    }
}

fn check_pipe(params: &Parameters, sep: &Token, out: &mut Out) {
    if let InnerToken::T_Pipe(s) = &*sep.inner
        && s == "|"
    {
        warn_with_fix(
            out,
            sep.id(),
            2266,
            "Use || for logical OR. Single | will pipe.",
            fix_with(vec![replace_end(params, sep.id(), 0, "|")]),
        );
    }
}

fn check_ands(params: &Parameters, id: Id, mut t: &Token, out: &mut Out) {
    use InnerToken::T_AndIf;
    use InnerToken::T_OrIf;
    use InnerToken::T_Pipeline;
    // Follow the right-hand sides and last pipeline elements down to a command.
    while let Some(next) = match &*t.inner {
        T_AndIf { rhs, .. } | T_OrIf { rhs, .. } => Some(rhs),
        T_Pipeline { commands, .. } => commands.last(),
        _ => None,
    } {
        t = next;
    }
    if is_test_command(t) {
        err_with_fix(
            out,
            id,
            2265,
            "Use && for logical AND. Single & will background and return true.",
            fix_with(vec![replace_end(params, id, 0, "&")]),
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_bad_test_and_or;
    use crate::test_support::emits;

    #[test]
    fn prop_checkBadTestAndOr1() {
        assert!(emits(check_bad_test_and_or, "[ x ] & [ y ]"));
    }

    #[test]
    fn prop_checkBadTestAndOr2() {
        assert!(emits(check_bad_test_and_or, "test -e foo & [ y ]"));
    }

    #[test]
    fn prop_checkBadTestAndOr3() {
        assert!(emits(check_bad_test_and_or, "[ x ] | [ y ]"));
    }
}
