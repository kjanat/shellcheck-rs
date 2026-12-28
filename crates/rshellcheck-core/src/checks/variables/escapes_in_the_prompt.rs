//! Colors in a prompt without `\[..\]`.
//!
//! SC2025

use crate::checks::finding::Out;
use crate::checks::finding::info;
use crate::facts::context::Parameters;
use crate::regex_lib::mk_regex;
use crate::script::literals::oversimplify;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use std::sync::OnceLock;

pub fn check_ps1_assignments(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Assignment { var, value, .. } = &*t.inner
        && var == "PS1"
    {
        let contents = oversimplify(value).concat();
        if contains_unescaped(&contents) {
            info(
                out,
                value.id(),
                2025,
                "Make sure all escape sequences are enclosed in \\[..\\] to prevent line wrapping issues",
            );
        }
    }
}

fn enclosed_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| mk_regex(r"\\\[.*\\\]"))
}

fn escape_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| mk_regex("\\\\x1[Bb]|\\\\e|\x1b|\\\\033"))
}

fn contains_unescaped(s: &str) -> bool {
    let unenclosed = enclosed_regex().replace_all(s, "");
    escape_regex().is_match(&unenclosed)
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_ps1_assignments;
    use crate::test_support::emits;

    #[test]
    fn prop_checkPS11() {
        assert!(emits(check_ps1_assignments, "PS1='\\033[1;35m\\$ '"));
    }

    #[test]
    fn prop_checkPS11a() {
        assert!(emits(check_ps1_assignments, "export PS1='\\033[1;35m\\$ '"));
    }

    #[test]
    fn prop_checkPSf2() {
        assert!(emits(check_ps1_assignments, "PS1='\\h \\e[0m\\$ '"));
    }

    #[test]
    fn prop_checkPS13() {
        assert!(emits(check_ps1_assignments, "PS1=$'\\x1b[c '"));
    }

    #[test]
    fn prop_checkPS14() {
        assert!(emits(check_ps1_assignments, "PS1=$'\\e[3m; '"));
    }

    #[test]
    fn prop_checkPS14a() {
        assert!(emits(check_ps1_assignments, "export PS1=$'\\e[3m; '"));
    }

    #[test]
    fn prop_checkPS15() {
        assert!(!emits(check_ps1_assignments, "PS1='\\[\\033[1;35m\\]\\$ '"));
    }

    #[test]
    fn prop_checkPS16() {
        assert!(!emits(check_ps1_assignments, "PS1='\\[\\e1m\\e[1m\\]\\$ '"));
    }

    #[test]
    fn prop_checkPS17() {
        assert!(!emits(check_ps1_assignments, "PS1='e033x1B'"));
    }

    #[test]
    fn prop_checkPS18() {
        assert!(!emits(check_ps1_assignments, "PS1='\\[\\e\\]'"));
    }
}
