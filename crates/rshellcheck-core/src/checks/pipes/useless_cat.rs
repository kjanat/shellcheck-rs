//! `cat file | command`.
//!
//! SC2002

use crate::checks::finding::Out;
use crate::checks::finding::style;
use crate::facts::context::Parameters;
use crate::script::commands::get_command_basename;
use crate::script::commands::simple_command_words;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// `checkUuoc` (optional: `useless-use-of-cat`): `cat file | cmd`, where the
/// `cat` buys nothing over a redirection.
pub fn check_uuoc(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Pipeline { commands, .. } = &*t.inner else {
        return;
    };
    // The first stage of a pipeline with at least two of them.
    let [first, _, ..] = commands.as_slice() else {
        return;
    };
    let InnerToken::T_Redirecting { cmd, .. } = &*first.inner else {
        return;
    };
    if get_command_basename(cmd).as_deref() != Some("cat") {
        return;
    }
    let Some(words) = simple_command_words(cmd) else {
        return;
    };
    // `f [word]`: exactly one argument, and not a flag or something that can
    // expand to several words.
    let [_, word] = words.as_slice() else {
        return;
    };
    let is_option = crate::script::literals::only_literal_string(word).starts_with('-');
    if !crate::facts::words::may_become_multiple_args(word) && !is_option {
        style(
            out,
            word.id(),
            2002,
            "Useless cat. Consider 'cmd < file | ..' or 'cmd file | ..' instead.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_uuoc;
    use crate::test_support::emits;

    #[test]
    fn prop_checkUuoc1() {
        assert!(emits(check_uuoc, "cat foo | grep bar"));
    }

    #[test]
    fn prop_checkUuoc2() {
        assert!(!emits(check_uuoc, "cat * | grep bar"));
    }

    #[test]
    fn prop_checkUuoc3() {
        assert!(emits(check_uuoc, "cat \"$var\" | grep bar"));
    }

    #[test]
    fn prop_checkUuoc3b() {
        assert!(!emits(check_uuoc, "cat $var | grep bar"));
    }

    #[test]
    fn prop_checkUuoc3c() {
        assert!(!emits(check_uuoc, "cat \"${!var}\" | grep bar"));
    }

    #[test]
    fn prop_checkUuoc4() {
        assert!(!emits(check_uuoc, "cat $var"));
    }

    #[test]
    fn prop_checkUuoc5() {
        assert!(!emits(check_uuoc, "cat \"$@\""));
    }

    #[test]
    fn prop_checkUuoc6() {
        assert!(!emits(check_uuoc, "cat -n | grep bar"));
    }
}
