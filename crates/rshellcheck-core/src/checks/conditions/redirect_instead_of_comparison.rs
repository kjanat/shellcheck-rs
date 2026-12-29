//! `>` or `<` in `test`, which redirects.
//!
//! SC2065

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_test_redirects(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Redirecting { redirs, cmd } = &*t.inner else {
        return;
    };
    if !crate::script::commands::is_command(cmd, "test") {
        return;
    }
    for r in redirs {
        if redirect_is_suspicious(r) {
            warn(
                out,
                r.id(),
                2065,
                "This is interpreted as a shell file redirection, not a comparison.",
            );
        }
    }
}

fn redirect_is_comparison(op: &Token) -> bool {
    matches!(&*op.inner, InnerToken::T_Greater | InnerToken::T_Less)
}

fn redirect_is_suspicious(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_FdRedirect { fd, target } => match &*target.inner {
            InnerToken::T_IoFile { op, .. } => fd != "2" && redirect_is_comparison(op),
            _ => false,
        },
        _ => false,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_test_redirects;
    use crate::test_support::emits;

    #[test]
    fn prop_checkTestRedirects1() {
        assert!(emits(check_test_redirects, "test 3 > 1"));
    }

    #[test]
    fn prop_checkTestRedirects2() {
        assert!(!emits(check_test_redirects, "test 3 \\> 1"));
    }

    #[test]
    fn prop_checkTestRedirects3() {
        assert!(emits(check_test_redirects, "/usr/bin/test $var > $foo"));
    }

    #[test]
    fn prop_checkTestRedirects4() {
        assert!(!emits(check_test_redirects, "test 1 -eq 2 2> file"));
    }
}
