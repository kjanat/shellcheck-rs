//! `chmod -r`, which takes away a permission and is not `-R`.
//!
//! SC2253

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::warn;
use crate::script::commands::simple_command_words;
use crate::script::commands::word_args;
use crate::script::literals::get_literal_string;

pub fn check_chmod_dashr() -> CommandCheck {
    CommandCheck::new(Basename("chmod"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        for a in word_args(words) {
            if get_literal_string(a).as_deref() == Some("-r") {
                warn(
                    out,
                    a.id(),
                    2253,
                    "Use -R to recurse, or explicitly a-r to remove read permissions.",
                );
            }
        }
    })
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_chmod_dashr;
    use crate::test_support::emits;

    #[test]
    fn prop_checkChmodDashr1() {
        assert!(emits(check_chmod_dashr(), "chmod -r 0755 dir"));
    }

    #[test]
    fn prop_checkChmodDashr2() {
        assert!(!emits(check_chmod_dashr(), "chmod -R 0755 dir"));
    }

    #[test]
    fn prop_checkChmodDashr3() {
        assert!(!emits(check_chmod_dashr(), "chmod a-r dir"));
    }
}
