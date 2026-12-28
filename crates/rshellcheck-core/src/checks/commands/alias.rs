//! `alias`: a text that expands too early, and `$1` in an alias.
//!
//! SC2139, SC2142

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::script::commands::arguments;
use crate::script::literals::get_literal_string_def;
use crate::script::literals::get_word_parts;
use crate::script::literals::is_literal;
use crate::script::literals::oversimplify_concat;

pub fn check_aliases_uses_args() -> CommandCheck {
    CommandCheck::new(Exactly("alias"), |_params, te, out| {
        for arg in arguments(te) {
            let string = get_literal_string_def("_", arg);
            if string.contains('=') && matches_positional_ref(&string) {
                err(
                    out,
                    arg.id(),
                    2142,
                    "Aliases can't use positional parameters. Use a function.",
                );
            }
        }
    })
}

pub fn check_aliases_expand_early() -> CommandCheck {
    CommandCheck::new(Exactly("alias"), |_params, te, out| {
        for arg in arguments(te) {
            if oversimplify_concat(arg).contains('=')
                && let Some(x) = get_word_parts(arg).into_iter().find(|p| !is_literal(p))
            {
                warn(
                    out,
                    x.id(),
                    2139,
                    "This expands when defined, not when used. Consider escaping.",
                );
            }
        }
    })
}

/// The regex `\$\{?[0-9*@]`.
fn matches_positional_ref(s: &str) -> bool {
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '$' {
            let mut j = i + 1;
            if j < b.len() && b[j] == '{' {
                j += 1;
            }
            if j < b.len() && (b[j].is_ascii_digit() || b[j] == '*' || b[j] == '@') {
                return true;
            }
        }
        i += 1;
    }
    false
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_aliases_expand_early;
    use super::check_aliases_uses_args;
    use crate::test_support::emits;

    #[test]
    fn prop_checkAliasesUsesArgs1() {
        assert!(emits(check_aliases_uses_args(), "alias a='cp $1 /a'"));
    }

    #[test]
    fn prop_checkAliasesUsesArgs2() {
        assert!(!emits(check_aliases_uses_args(), "alias $1='foo'"));
    }

    #[test]
    fn prop_checkAliasesUsesArgs3() {
        assert!(emits(check_aliases_uses_args(), "alias a=\"echo \\${@}\""));
    }

    #[test]
    fn prop_checkAliasesExpandEarly1() {
        assert!(emits(
            check_aliases_expand_early(),
            "alias foo=\"echo $PWD\""
        ));
    }

    #[test]
    fn prop_checkAliasesExpandEarly2() {
        assert!(!emits(check_aliases_expand_early(), "alias -p"));
    }

    #[test]
    fn prop_checkAliasesExpandEarly3() {
        assert!(!emits(
            check_aliases_expand_early(),
            "alias foo='echo {1..10}'"
        ));
    }
}
