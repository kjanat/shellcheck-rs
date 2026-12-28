//! `>` before a number or the name of a command.
//!
//! SC2210, SC2238

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::literals::get_unquoted_literal;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::known_commands::COMMON_COMMANDS;

pub fn check_redirection_to_number(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_IoFile { file, .. } = &*t.inner
        && let Some(f) = get_unquoted_literal(file)
        && !f.is_empty()
        && f.chars().all(|c| c.is_ascii_digit())
    {
        warn(
            out,
            t.id(),
            2210,
            "This is a file redirection. Was it supposed to be a comparison or fd operation?",
        );
    }
}

pub fn check_redirection_to_command(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_IoFile { file, .. } = &*t.inner
        && let InnerToken::T_NormalWord(parts) = &*file.inner
        && parts.len() == 1
        && let InnerToken::T_Literal(str) = &*parts[0].inner
        && COMMON_COMMANDS.contains(&str.as_str())
        && str != "file"
    {
        warn(
            out,
            file.id(),
            2238,
            "Redirecting to/from command name instead of file. Did you want pipes/xargs (or quote to ignore)?",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_redirection_to_command;
    use super::check_redirection_to_number;
    use crate::test_support::emits;

    #[test]
    fn prop_checkRedirectionToNumber1() {
        assert!(emits(check_redirection_to_number, "( 1 > 2 )"));
    }

    #[test]
    fn prop_checkRedirectionToNumber2() {
        assert!(emits(check_redirection_to_number, "foo 1>2"));
    }

    #[test]
    fn prop_checkRedirectionToNumber3() {
        assert!(!emits(check_redirection_to_number, "echo foo > '2'"));
    }

    #[test]
    fn prop_checkRedirectionToNumber4() {
        assert!(!emits(check_redirection_to_number, "foo 1>&2"));
    }

    #[test]
    fn prop_checkRedirectionToCommand1() {
        assert!(emits(check_redirection_to_command, "ls > rm"));
    }

    #[test]
    fn prop_checkRedirectionToCommand2() {
        assert!(!emits(check_redirection_to_command, "ls > 'rm'"));
    }

    #[test]
    fn prop_checkRedirectionToCommand3() {
        assert!(!emits(check_redirection_to_command, "ls > myfile"));
    }
}
