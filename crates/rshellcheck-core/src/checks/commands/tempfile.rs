//! `tempfile`, which few systems have.
//!
//! SC2186

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::warn;
use crate::script::commands::simple_command_words;

pub fn check_deprecated_tempfile() -> CommandCheck {
    CommandCheck::new(Basename("tempfile"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        warn(
            out,
            words[0].id(),
            2186,
            "tempfile is deprecated. Use mktemp instead.",
        );
    })
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_deprecated_tempfile;
    use crate::test_support::emits;

    // SC2186/2196/2197 deprecated

    #[test]
    fn prop_checkDeprecatedTempfile1() {
        assert!(emits(check_deprecated_tempfile(), "var=$(tempfile)"));
    }

    #[test]
    fn prop_checkDeprecatedTempfile2() {
        assert!(!emits(check_deprecated_tempfile(), "tempfile=$(mktemp)"));
    }
}
