//! `~` in `PATH`, which other programs do not read.
//!
//! SC2147

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::literals::only_literal_string;
use crate::script::tree::AssignmentMode;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

// Match T_Assignment directly so PATH=… args of export/declare/typeset/local
// are covered, not only prefix assignments on a simple command.
pub fn check_tilde_in_path(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Assignment {
        mode,
        var: name,
        indices,
        value,
    } = &*t.inner
    else {
        return;
    };
    if *mode != AssignmentMode::Assign || name != "PATH" || !indices.is_empty() {
        return;
    }
    let InnerToken::T_NormalWord(parts) = &*value.inner else {
        return;
    };
    let is_quoted = |x: &Token| {
        matches!(
            &*x.inner,
            InnerToken::T_DoubleQuoted(_) | InnerToken::T_SingleQuoted(_)
        )
    };
    let has_tilde = |x: &Token| only_literal_string(x).contains('~');
    if parts.iter().any(|x| is_quoted(x) && has_tilde(x)) {
        warn(
            out,
            t.id(),
            2147,
            "Literal tilde in PATH works poorly across programs.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_tilde_in_path;
    use crate::test_support::emits;

    #[test]
    fn prop_checkTildeInPath1() {
        assert!(emits(check_tilde_in_path, "PATH=\"$PATH:~/bin\""));
    }

    #[test]
    fn prop_checkTildeInPath2() {
        assert!(emits(check_tilde_in_path, "PATH='~foo/bin'"));
    }

    #[test]
    fn prop_checkTildeInPath3() {
        assert!(!emits(check_tilde_in_path, "PATH=~/bin"));
    }

    #[test]
    fn prop_checkTildeInPath4() {
        assert!(emits(check_tilde_in_path, "export PATH=\"$PATH:~/b\""));
    }

    #[test]
    fn prop_checkTildeInPath5() {
        assert!(emits(check_tilde_in_path, "export PATH=$PATH:\"~/c\""));
    }

    #[test]
    fn prop_checkTildeInPath6() {
        assert!(emits(check_tilde_in_path, "declare -x PATH=\"$PATH:~/d\""));
    }

    #[test]
    fn prop_checkTildeInPath7() {
        assert!(emits(check_tilde_in_path, "typeset -x PATH=\"$PATH:~/e\""));
    }

    #[test]
    fn prop_checkTildeInPath8() {
        assert!(emits(
            check_tilde_in_path,
            "f() { local PATH=\"$PATH:~/f\"; }"
        ));
    }
}
