//! A pipeline that reads the file that it writes.
//!
//! SC2094

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::facts::places::get_closest_command;
use crate::facts::redirections::files_named_twice;
use crate::facts::words::is_assignment;
use crate::script::commands::get_command_basename;
use crate::script::literals::oversimplify;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_redirect_to_same(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Pipeline { commands, .. } = &*t.inner else {
        return;
    };
    for (redirected, other) in files_named_twice(params, commands) {
        if special(redirected)
            || can_have_the_file_twice(params, redirected)
            || can_have_the_file_twice(params, &other)
            || contains_assignment(params, &other)
        {
            continue;
        }
        for file in [&other, redirected] {
            info(
                out,
                file.id(),
                2094,
                "Make sure not to read and write the same file in the same pipeline.",
            );
        }
    }
}

fn special(t: &Token) -> bool {
    oversimplify(t).concat().starts_with("/dev/")
}

fn can_have_the_file_twice(params: &Parameters, arg: &Token) -> bool {
    get_closest_command(params, arg)
        .and_then(get_command_basename)
        .is_some_and(|name| matches!(name.as_str(), "echo" | "mapfile" | "printf" | "sponge"))
}

fn contains_assignment(params: &Parameters, arg: &Token) -> bool {
    get_closest_command(params, arg).is_some_and(is_assignment)
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_redirect_to_same;
    use crate::test_support::emits;

    #[test]
    fn prop_checkRedirectToSame() {
        assert!(emits(check_redirect_to_same, "cat foo > foo"));
    }

    #[test]
    fn prop_checkRedirectToSame2() {
        assert!(emits(
            check_redirect_to_same,
            "cat lol | sed -e 's/a/b/g' > lol"
        ));
    }

    #[test]
    fn prop_checkRedirectToSame3() {
        assert!(!emits(
            check_redirect_to_same,
            "cat lol | sed -e 's/a/b/g' > foo.bar && mv foo.bar lol"
        ));
    }

    #[test]
    fn prop_checkRedirectToSame4() {
        assert!(!emits(check_redirect_to_same, "foo /dev/null > /dev/null"));
    }

    #[test]
    fn prop_checkRedirectToSame5() {
        assert!(!emits(check_redirect_to_same, "foo > bar 2> bar"));
    }

    #[test]
    fn prop_checkRedirectToSame6() {
        assert!(!emits(check_redirect_to_same, "echo foo > foo"));
    }

    #[test]
    fn prop_checkRedirectToSame7() {
        assert!(!emits(
            check_redirect_to_same,
            "sed 's/foo/bar/g' file | sponge file"
        ));
    }

    #[test]
    fn prop_checkRedirectToSame8() {
        assert!(!emits(
            check_redirect_to_same,
            "while read -r line; do _=\"$fname\"; done <\"$fname\""
        ));
    }

    #[test]
    fn prop_checkRedirectToSame9() {
        assert!(!emits(
            check_redirect_to_same,
            "while read -r line; do cat < \"$fname\"; done <\"$fname\""
        ));
    }

    #[test]
    fn prop_checkRedirectToSame10() {
        assert!(!emits(check_redirect_to_same, "mapfile -t foo <foo"));
    }
}
