//! `xargs -i`, the old spelling of `-I{}`.
//!
//! SC2267

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::info;
use crate::script::commands::get_bsd_opts;
use crate::script::commands::simple_command_words;
use crate::script::commands::word_args;

pub fn check_xargs_dashi() -> CommandCheck {
    CommandCheck::new(Basename("xargs"), |_p, t, out| {
        let Some(words) = simple_command_words(t) else {
            return;
        };
        if let Some(opts) = get_bsd_opts("0oprtxadR:S:J:L:l:n:P:s:e:E:i:I:", word_args(words))
            && let Some((_, (option, _))) = opts.iter().find(|(name, _)| name == "i")
        {
            info(
                out,
                option.id(),
                2267,
                "GNU xargs -i is deprecated in favor of -I{}",
            );
        }
    })
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_xargs_dashi;
    use crate::test_support::emits;

    #[test]
    fn prop_checkXargsDashi1() {
        assert!(emits(check_xargs_dashi(), "xargs -i{} echo {}"));
    }

    #[test]
    fn prop_checkXargsDashi2() {
        assert!(!emits(check_xargs_dashi(), "xargs -I{} echo {}"));
    }

    #[test]
    fn prop_checkXargsDashi3() {
        assert!(!emits(check_xargs_dashi(), "xargs sed -i -e foo"));
    }

    #[test]
    fn prop_checkXargsDashi4() {
        assert!(emits(check_xargs_dashi(), "xargs -e sed -i foo"));
    }

    #[test]
    fn prop_checkXargsDashi5() {
        assert!(!emits(check_xargs_dashi(), "xargs -x sed -i foo"));
    }
}
