//! `su` in a script, which waits for a user.
//!
//! SC2117

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::info;
use crate::facts::context::path_iter;
use crate::script::commands::simple_command_words;
use crate::script::commands::word_args;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_interactive_su() -> CommandCheck {
    CommandCheck::new(Basename("su"), |params, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        if word_args(words).len() <= 1 && path_iter(params, t).all(su_undirected) {
            info(
                out,
                t.id(),
                2117,
                "To run commands as another user, use su -c or sudo.",
            );
        }
    })
}

fn su_undirected(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_Pipeline { commands, .. } if commands.len() >= 2 => false,
        InnerToken::T_Redirecting { redirs, .. } if !redirs.is_empty() => false,
        _ => true,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_interactive_su;
    use crate::test_support::emits;

    #[test]
    fn prop_checkInteractiveSu1() {
        assert!(emits(check_interactive_su(), "su; rm file; su $USER"));
    }

    #[test]
    fn prop_checkInteractiveSu2() {
        assert!(emits(check_interactive_su(), "su foo; something; exit"));
    }

    #[test]
    fn prop_checkInteractiveSu3() {
        assert!(!emits(check_interactive_su(), "echo rm | su foo"));
    }

    #[test]
    fn prop_checkInteractiveSu4() {
        assert!(!emits(check_interactive_su(), "su root < script"));
    }
}
