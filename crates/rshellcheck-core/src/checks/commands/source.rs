//! Arguments for `.`, which some shells ignore.
//!
//! SC2240

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::warn;
use crate::facts::commands::arguments;
use crate::shells::dialect::Dialect;

pub fn check_source_args() -> CommandCheck {
    CommandCheck::new(Exactly("."), |params, te, out| {
        if params.dialect.passes_arguments_to_a_sourced_file() {
            return;
        }
        let args = arguments(te);
        if args.len() >= 2 {
            // (file:arg1:_)
            let shell = match params.dialect {
                Dialect::Bosh => "bosh",
                _ => "sh/dash",
            };
            warn(
                out,
                args[1].id(),
                2240,
                &format!(
                    "The dot command does not support arguments in {shell}. Set them as variables."
                ),
            );
        }
    })
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_source_args;
    use crate::test_support::emits;

    #[test]
    fn prop_checkSourceArgs1() {
        assert!(emits(check_source_args(), "#!/bin/sh\n. script arg"));
    }

    #[test]
    fn prop_checkSourceArgs2() {
        assert!(!emits(check_source_args(), "#!/bin/sh\n. script"));
    }

    #[test]
    fn prop_checkSourceArgs3() {
        assert!(!emits(check_source_args(), "#!/bin/bash\n. script arg"));
    }
}
