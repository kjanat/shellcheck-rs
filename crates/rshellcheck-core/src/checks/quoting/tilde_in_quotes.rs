//! `"~"`, which does not become the home directory.
//!
//! SC2088

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_tilde_in_quotes(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_NormalWord(list) = &*t.inner {
        match list.first().map(|x| &*x.inner) {
            Some(InnerToken::T_SingleQuoted(str)) => {
                tiq_verify(list[0].id(), str, out);
            }
            Some(InnerToken::T_DoubleQuoted(inner)) => {
                if let Some(f) = inner.first()
                    && let InnerToken::T_Literal(str) = &*f.inner
                {
                    tiq_verify(f.id(), str, out);
                }
            }
            _ => {}
        }
    }
}

fn tiq_verify(id: Id, str: &str, out: &mut Out) {
    if str.starts_with("~/") {
        warn(out, id, 2088, "Tilde does not expand in quotes. Use $HOME.");
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_tilde_in_quotes;
    use crate::test_support::emits;

    #[test]
    fn prop_checkTildeInQuotes1() {
        assert!(emits(check_tilde_in_quotes, "var=\"~/out.txt\""));
    }

    #[test]
    fn prop_checkTildeInQuotes2() {
        assert!(emits(check_tilde_in_quotes, "foo > '~/dir'"));
    }

    #[test]
    fn prop_checkTildeInQuotes4() {
        assert!(!emits(check_tilde_in_quotes, "~/file"));
    }

    #[test]
    fn prop_checkTildeInQuotes5() {
        assert!(!emits(check_tilde_in_quotes, "echo '/~foo/cow'"));
    }

    #[test]
    fn prop_checkTildeInQuotes6() {
        assert!(!emits(check_tilde_in_quotes, "awk '$0 ~ /foo/'"));
    }
}
