//! `unset` with an index that can expand as a wildcard.
//!
//! SC2184

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::warn;
use crate::facts::words::is_glob;
use crate::script::commands::arguments;

pub fn check_unset_globs() -> CommandCheck {
    CommandCheck::new(Exactly("unset"), |_params, te, out| {
        for arg in arguments(te) {
            if is_glob(arg) {
                warn(
                    out,
                    arg.id(),
                    2184,
                    "Quote arguments to unset so they're not glob expanded.",
                );
            }
        }
    })
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_unset_globs;
    use crate::test_support::emits;

    #[test]
    fn prop_checkUnsetGlobs1() {
        assert!(emits(check_unset_globs(), "unset foo[1]"));
    }

    #[test]
    fn prop_checkUnsetGlobs2() {
        assert!(!emits(check_unset_globs(), "unset foo"));
    }

    #[test]
    fn prop_checkUnsetGlobs3() {
        assert!(emits(check_unset_globs(), "unset foo[$i]"));
    }

    #[test]
    fn prop_checkUnsetGlobs4() {
        assert!(emits(check_unset_globs(), "unset foo[x${i}y]"));
    }

    #[test]
    fn prop_checkUnsetGlobs5() {
        assert!(!emits(check_unset_globs(), "unset foo]["));
    }
}
