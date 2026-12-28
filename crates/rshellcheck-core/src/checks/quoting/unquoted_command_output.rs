//! `$(..)` without quotes.
//!
//! SC2046

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::commands::get_command_name;
use crate::facts::commands::used_as_command_name;
use crate::facts::context::Parameters;
use crate::facts::words::is_quote_free;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_unquoted_expansions(p: &Parameters, t: &Token, out: &mut Out) {
    use InnerToken::T_Backticked;
    use InnerToken::T_DollarBraceCommandExpansion;
    use InnerToken::T_DollarExpansion;
    let contents: &[Token] = match &*t.inner {
        T_DollarExpansion(c) | T_Backticked(c) | T_DollarBraceCommandExpansion { list: c, .. } => c,
        _ => return,
    };
    if contents.is_empty() {
        return;
    }
    if should_be_split(t) || is_quote_free(p, t) || used_as_command_name(p, t) {
        return;
    }
    warn(out, t.id(), 2046, "Quote this to prevent word splitting.");
}

/// `getCommandNameFromExpansion`: if a substitution is a single command, its name.
fn get_command_name_from_expansion(t: &Token) -> Option<String> {
    use InnerToken::T_Backticked;
    use InnerToken::T_DollarBraceCommandExpansion;
    use InnerToken::T_DollarExpansion;
    use InnerToken::T_Pipeline;
    let list: &[Token] = match &*t.inner {
        T_DollarExpansion(l) | T_Backticked(l) | T_DollarBraceCommandExpansion { list: l, .. }
            if l.len() == 1 =>
        {
            l
        }
        _ => return None,
    };
    match &*list[0].inner {
        T_Pipeline { commands, .. } if commands.len() == 1 => get_command_name(&commands[0]),
        _ => None,
    }
}

fn should_be_split(t: &Token) -> bool {
    matches!(
        get_command_name_from_expansion(t).as_deref(),
        Some("seq" | "pgrep")
    )
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unquoted_expansions;
    use crate::test_support::emits;

    #[test]
    fn prop_checkUnquotedExpansions1() {
        assert!(emits(check_unquoted_expansions, "rm $(ls)"));
    }

    #[test]
    fn prop_checkUnquotedExpansions1a() {
        assert!(emits(check_unquoted_expansions, "rm `ls`"));
    }

    #[test]
    fn prop_checkUnquotedExpansions2() {
        assert!(emits(check_unquoted_expansions, "rm foo$(date)"));
    }

    #[test]
    fn prop_checkUnquotedExpansions3() {
        assert!(emits(check_unquoted_expansions, "[ $(foo) == cow ]"));
    }

    #[test]
    fn prop_checkUnquotedExpansions3a() {
        assert!(emits(check_unquoted_expansions, "[ ! $(foo) ]"));
    }

    #[test]
    fn prop_checkUnquotedExpansions4() {
        assert!(!emits(check_unquoted_expansions, "[[ $(foo) == cow ]]"));
    }

    #[test]
    fn prop_checkUnquotedExpansions5() {
        assert!(!emits(
            check_unquoted_expansions,
            "for f in $(cmd); do echo $f; done"
        ));
    }

    #[test]
    fn prop_checkUnquotedExpansions6() {
        assert!(!emits(check_unquoted_expansions, "$(cmd)"));
    }

    #[test]
    fn prop_checkUnquotedExpansions7() {
        assert!(!emits(check_unquoted_expansions, "cat << foo\n$(ls)\nfoo"));
    }

    #[test]
    fn prop_checkUnquotedExpansions8() {
        assert!(!emits(check_unquoted_expansions, "set -- $(seq 1 4)"));
    }

    #[test]
    fn prop_checkUnquotedExpansions9() {
        assert!(!emits(
            check_unquoted_expansions,
            "echo foo `# inline comment`"
        ));
    }

    #[test]
    fn prop_checkUnquotedExpansions10() {
        assert!(emits(
            check_unquoted_expansions,
            "#!/bin/sh\nexport var=$(val)"
        ));
    }

    #[test]
    fn prop_checkUnquotedExpansions11() {
        assert!(!emits(check_unquoted_expansions, "ps -p $(pgrep foo)"));
    }
}
