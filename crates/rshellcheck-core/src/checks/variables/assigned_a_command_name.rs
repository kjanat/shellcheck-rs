//! `x=command -option`, which does not store the output.
//!
//! SC2037, SC2209

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::words::is_glob;
use crate::script::commands::is_unquoted_flag;
use crate::script::literals::get_unquoted_literal;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::known_commands::COMMON_COMMANDS;

pub fn check_assign_ate_command(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_SimpleCommand { assignments, words } = &*t.inner else {
        return;
    };
    if assignments.len() != 1 {
        return;
    }
    let InnerToken::T_Assignment {
        value: assignment_term,
        ..
    } = &*assignments[0].inner
    else {
        return;
    };
    if first_word_is_arg(words) {
        err(
            out,
            t.id(),
            2037,
            "To assign the output of a command, use var=$(cmd) .",
        );
    } else if is_common_command(get_unquoted_literal(assignment_term).as_deref()) {
        warn(
            out,
            t.id(),
            2209,
            "Use var=$(command) to assign output (or quote to assign string).",
        );
    }
}

fn is_common_command(s: Option<&str>) -> bool {
    s.is_some_and(|x| COMMON_COMMANDS.contains(&x))
}

fn first_word_is_arg(list: &[Token]) -> bool {
    list.first()
        .is_some_and(|head| is_glob(head) || is_unquoted_flag(head))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_assign_ate_command;
    use crate::test_support::emits;

    #[test]
    fn prop_checkAssignAteCommand1() {
        assert!(emits(check_assign_ate_command, "A=ls -l"));
    }

    #[test]
    fn prop_checkAssignAteCommand2() {
        assert!(emits(check_assign_ate_command, "A=ls --sort=$foo"));
    }

    #[test]
    fn prop_checkAssignAteCommand3() {
        assert!(emits(check_assign_ate_command, "A=cat foo | grep bar"));
    }

    #[test]
    fn prop_checkAssignAteCommand4() {
        assert!(!emits(check_assign_ate_command, "A=foo ls -l"));
    }

    #[test]
    fn prop_checkAssignAteCommand5() {
        assert!(emits(check_assign_ate_command, "PAGER=cat grep bar"));
    }

    #[test]
    fn prop_checkAssignAteCommand6() {
        assert!(!emits(check_assign_ate_command, "PAGER=\"cat\" grep bar"));
    }

    #[test]
    fn prop_checkAssignAteCommand7() {
        assert!(emits(check_assign_ate_command, "here=pwd"));
    }
}
