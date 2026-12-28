//! A `for` that runs once, because its list is one word.
//!
//! SC2041, SC2042, SC2043, SC2066, SC2258

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::fix_with;
use crate::checks::finding::replace_end;
use crate::checks::finding::warn;
use crate::checks::finding::warn_with_fix;
use crate::facts::context::Parameters;
use crate::facts::words::may_become_multiple_args;
use crate::facts::words::will_split;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_unquoted_literal;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_for_in_quoted(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_ForIn { items, .. } = &*t.inner else {
        return;
    };

    // Equation 1: [T_NormalWord [word@(T_DoubleQuoted id list)]]
    if items.len() == 1
        && let InnerToken::T_NormalWord(nw) = &*items[0].inner
        && nw.len() == 1
        && let InnerToken::T_DoubleQuoted(list) = &*nw[0].inner
    {
        let word = &nw[0];
        let guard1 = (list.iter().any(will_split) && !may_become_multiple_args(word))
            || get_literal_string(word).is_some_and(|s| would_have_been_glob(&s));
        if guard1 {
            err(
                out,
                word.id(),
                2066,
                "Since you double quoted this, it will not word split, and the loop will only run once.",
            );
            return;
        }
    }

    // Equation 2: [T_NormalWord [T_SingleQuoted id _]]
    if items.len() == 1
        && let InnerToken::T_NormalWord(nw) = &*items[0].inner
        && nw.len() == 1
        && let InnerToken::T_SingleQuoted(_) = &*nw[0].inner
    {
        warn(
            out,
            nw[0].id(),
            2041,
            "This is a literal string. To run as a command, use $(..) instead of '..' . ",
        );
        return;
    }

    // Equation 3: [single]
    if items.len() == 1 {
        let single = &items[0];
        if get_unquoted_literal(single).is_some_and(|s| s.contains(',')) {
            warn(
                out,
                single.id(),
                2042,
                "Use spaces, not commas, to separate loop elements.",
            );
            return;
        }
        if !(will_split(single) || may_become_multiple_args(single)) {
            warn(
                out,
                single.id(),
                2043,
                "This loop will only ever run once. Bad quoting or missing glob/expansion?",
            );
            return;
        }
        // Guards failed: fall through to Equation 4 over [single].
    }

    // Equation 4: multiple (or a single item that fell through) -> SC2258
    for arg in items {
        if let Some(suffix) = crate::script::literals::get_trailing_unquoted_literal(arg)
            && let Some(string) = get_literal_string(suffix)
            && string.ends_with(',')
        {
            warn_with_fix(
                out,
                arg.id(),
                2258,
                "The trailing comma is part of the value, not a separator. Delete or quote it.",
                fix_with(vec![replace_end(params, suffix.id(), 1, "")]),
            );
        }
    }
}

/// `wouldHaveBeenGlob s = '*' `elem` s`.
fn would_have_been_glob(s: &str) -> bool {
    s.contains('*')
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_for_in_quoted;
    use crate::test_support::emits;

    #[test]
    fn prop_checkForInQuoted() {
        assert!(emits(
            check_for_in_quoted,
            "for f in \"$(ls)\"; do echo foo; done"
        ));
    }

    #[test]
    fn prop_checkForInQuoted2() {
        assert!(!emits(
            check_for_in_quoted,
            "for f in \"$@\"; do echo foo; done"
        ));
    }

    #[test]
    fn prop_checkForInQuoted2a() {
        assert!(!emits(
            check_for_in_quoted,
            "for f in *.mp3; do echo foo; done"
        ));
    }

    #[test]
    fn prop_checkForInQuoted2b() {
        assert!(emits(
            check_for_in_quoted,
            "for f in \"*.mp3\"; do echo foo; done"
        ));
    }

    #[test]
    fn prop_checkForInQuoted3() {
        assert!(emits(
            check_for_in_quoted,
            "for f in 'find /'; do true; done"
        ));
    }

    #[test]
    fn prop_checkForInQuoted4() {
        assert!(emits(check_for_in_quoted, "for f in 1,2,3; do true; done"));
    }

    #[test]
    fn prop_checkForInQuoted4a() {
        assert!(!emits(
            check_for_in_quoted,
            "for f in foo{1,2,3}; do true; done"
        ));
    }

    #[test]
    fn prop_checkForInQuoted5() {
        assert!(emits(check_for_in_quoted, "for f in ls; do true; done"));
    }

    #[test]
    fn prop_checkForInQuoted6() {
        assert!(!emits(
            check_for_in_quoted,
            "for f in \"${!arr}\"; do true; done"
        ));
    }

    #[test]
    fn prop_checkForInQuoted7() {
        assert!(emits(
            check_for_in_quoted,
            "for f in ls, grep, mv; do true; done"
        ));
    }

    #[test]
    fn prop_checkForInQuoted8() {
        assert!(emits(
            check_for_in_quoted,
            "for f in 'ls', 'grep', 'mv'; do true; done"
        ));
    }

    #[test]
    fn prop_checkForInQuoted9() {
        assert!(!emits(
            check_for_in_quoted,
            "for f in 'ls,' 'grep,' 'mv'; do true; done"
        ));
    }
}
