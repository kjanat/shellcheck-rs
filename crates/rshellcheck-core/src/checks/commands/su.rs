//! `su` in a script, which waits for a user.
//!
//! SC2117

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::info;
use crate::facts::places::has_the_streams_of_the_script;
use crate::script::commands::simple_command_words;
use crate::script::commands::word_args;

pub fn check_interactive_su() -> CommandCheck {
    CommandCheck::new(Basename("su"), |params, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        if word_args(words).len() <= 1 && has_the_streams_of_the_script(params, t) {
            info(
                out,
                t.id(),
                2117,
                "To run commands as another user, use su -c or sudo.",
            );
        }
    })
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
