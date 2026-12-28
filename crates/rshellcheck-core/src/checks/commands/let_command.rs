//! `let`, where `((..))` does the same.
//!
//! SC2219

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::style;
use crate::shells::feature::Feature;

pub fn check_let_usage() -> CommandCheck {
    CommandCheck::new(Exactly("let"), |params, t, out| {
        if params.dialect.has(Feature::ArithmeticCommands) && params.dialect.has_command("let") {
            style(
                out,
                t.id(),
                2219,
                "Instead of 'let expr', prefer (( expr )) .",
            );
        }
    })
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_let_usage;
    use crate::interface::Shell;
    use crate::test_support::emits_code_shell;

    #[test]
    fn prop_checkLetUsage1() {
        assert!(emits_code_shell(
            check_let_usage(),
            "let a=1",
            2219i64,
            Shell::Bash
        ));
    }

    #[test]
    fn prop_checkLetUsage2() {
        assert!(!emits_code_shell(
            check_let_usage(),
            "(( a=1 ))",
            2219i64,
            Shell::Bash
        ));
    }
}
