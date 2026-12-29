//! `which`, where `command -v` works everywhere.
//!
//! SC2230

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::info;
use crate::script::commands::get_command_token_or_this;

/// `checkWhich` (optional: `deprecate-which`).
pub fn check_which() -> CommandCheck {
    CommandCheck::new(Basename("which"), |_p, t, out| {
        info(
            out,
            get_command_token_or_this(t).id(),
            2230,
            "'which' is non-standard. Use builtin 'command -v' instead.",
        );
    })
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_which;
    use crate::test_support::emits;

    #[test]
    fn prop_checkWhich() {
        assert!(emits(check_which(), "which '.+'"));
    }

    #[test]
    fn prop_verifyOptionalExamples() {
        assert!(emits(check_which(), "which javac"));
        assert!(!emits(check_which(), "command -v javac"));
    }
}
