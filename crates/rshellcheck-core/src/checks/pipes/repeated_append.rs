//! Many `>> file` in a row.
//!
//! SC2129

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::facts::context::Parameters;
use crate::facts::redirections::appends_in_a_row;
use crate::script::commands::get_command_sequences;
use crate::script::tree::Token;

pub fn check_multiple_appends(_params: &Parameters, t: &Token, out: &mut Out) {
    for commands in get_command_sequences(t) {
        for (first, count) in appends_in_a_row(commands) {
            if count >= 3 {
                style(
                    out,
                    first,
                    2129,
                    "Consider using { cmd1; cmd2; } >> file instead of individual redirects.",
                );
            }
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_multiple_appends;
    use crate::test_support::emits;

    #[test]
    fn prop_checkMultipleAppends1() {
        assert!(emits(
            check_multiple_appends,
            "foo >> file; bar >> file; baz >> file;"
        ));
    }

    #[test]
    fn prop_checkMultipleAppends2() {
        assert!(emits(
            check_multiple_appends,
            "foo >> file; bar | grep f >> file; baz >> file;"
        ));
    }

    #[test]
    fn prop_checkMultipleAppends3() {
        assert!(!emits(
            check_multiple_appends,
            "foo < file; bar < file; baz < file;"
        ));
    }
}
