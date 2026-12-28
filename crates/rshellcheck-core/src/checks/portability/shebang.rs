//! The first line of the script.
//!
//! SC2096, SC2148, SC2187, SC2239, SC2246

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::regex_lib::mk_regex;
use crate::script::tree::Annotation;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::script::which_shell::executable_from_shebang;

pub fn check_shebang_parameters(_params: &Parameters, t: &Token, out: &mut Out) {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let mut t = t;
    while let InnerToken::T_Annotation { token, .. } = &*t.inner {
        t = token;
    }
    if let InnerToken::T_Script { shebang, .. } = &*t.inner
        && let InnerToken::T_Literal(sb) = &*shebang.inner
    {
        let re = RE.get_or_init(|| mk_regex(r"env +(-S|--split-string)"));
        let is_multi_word = sb.split_whitespace().count() > 2 && !re.is_match(sb);
        if is_multi_word {
            err(
                out,
                shebang.id(),
                2096,
                "On most OS, shebangs can only specify a single parameter.",
            );
        }
    }
}

/// `checkShebang` (SC2148 / SC2239 / SC2246 / SC2187).
pub fn check_shebang(params: &Parameters, t: &Token, out: &mut Out) {
    // Unwrap the T_Annotation root; skip entirely if a ShellOverride is present.
    let script = match &*t.inner {
        InnerToken::T_Annotation { annotations, token } => {
            if annotations
                .iter()
                .any(|a| matches!(a, Annotation::ShellOverride(_)))
            {
                return;
            }
            token
        }
        _ => t,
    };
    if let InnerToken::T_Script { shebang, .. } = &*script.inner
        && let InnerToken::T_Literal(sb) = &*shebang.inner
    {
        let id = shebang.id();
        if !params.shell_type_specified {
            if sb.is_empty() {
                err(
                    out,
                    id,
                    2148,
                    "Tips depend on target shell and yours is unknown. Add a shebang or a 'shell' directive.",
                );
            }
            if executable_from_shebang(sb) == "ash" {
                warn(
                    out,
                    id,
                    2187,
                    "Ash scripts will be checked as Dash. Add '# shellcheck shell=dash' to silence.",
                );
            }
        }
        if !sb.is_empty() {
            if !sb.starts_with('/') {
                err(
                    out,
                    id,
                    2239,
                    "Ensure the shebang uses an absolute path to the interpreter.",
                );
            }
            if let Some(first) = sb.split_whitespace().next()
                && first.ends_with('/')
            {
                err(
                    out,
                    id,
                    2246,
                    "This shebang specifies a directory. Ensure the interpreter is a file.",
                );
            }
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_shebang;
    use super::check_shebang_parameters;
    use crate::test_support::tree_emits;

    #[test]
    fn prop_checkShebangParameters1() {
        assert!(tree_emits(
            check_shebang_parameters,
            "#!/usr/bin/env bash -x\necho cow"
        ));
    }

    #[test]
    fn prop_checkShebangParameters2() {
        assert!(!tree_emits(check_shebang_parameters, "#! /bin/sh  -l "));
    }

    #[test]
    fn prop_checkShebangParameters3() {
        assert!(!tree_emits(
            check_shebang_parameters,
            "#!/usr/bin/env -S bash -x\necho cow"
        ));
    }

    #[test]
    fn prop_checkShebangParameters4() {
        assert!(!tree_emits(
            check_shebang_parameters,
            "#!/usr/bin/env --split-string bash -x\necho cow"
        ));
    }

    #[test]
    fn prop_checkShebang1() {
        assert!(!tree_emits(
            check_shebang,
            "#!/usr/bin/env bash -x\necho cow"
        ));
    }

    #[test]
    fn prop_checkShebang2() {
        assert!(!tree_emits(check_shebang, "#! /bin/sh  -l "));
    }

    #[test]
    fn prop_checkShebang3() {
        assert!(tree_emits(check_shebang, "ls -l"));
    }

    #[test]
    fn prop_checkShebang4() {
        assert!(!tree_emits(check_shebang, "#shellcheck shell=sh\nfoo"));
    }

    #[test]
    fn prop_checkShebang5() {
        assert!(tree_emits(check_shebang, "#!/usr/bin/env ash"));
    }

    #[test]
    fn prop_checkShebang6() {
        assert!(!tree_emits(
            check_shebang,
            "#!/usr/bin/env ash\n# shellcheck shell=dash\n"
        ));
    }

    #[test]
    fn prop_checkShebang7() {
        assert!(!tree_emits(
            check_shebang,
            "#!/usr/bin/env ash\n# shellcheck shell=sh\n"
        ));
    }

    #[test]
    fn prop_checkShebang8() {
        assert!(tree_emits(check_shebang, "#!bin/sh\ntrue"));
    }

    #[test]
    fn prop_checkShebang9() {
        assert!(!tree_emits(check_shebang, "# shellcheck shell=sh\ntrue"));
    }

    #[test]
    fn prop_checkShebang10() {
        assert!(!tree_emits(
            check_shebang,
            "#!foo\n# shellcheck shell=sh ignore=SC2239\ntrue"
        ));
    }

    #[test]
    fn prop_checkShebang11() {
        assert!(tree_emits(check_shebang, "#!/bin/sh/\ntrue"));
    }

    #[test]
    fn prop_checkShebang12() {
        assert!(tree_emits(check_shebang, "#!/bin/sh/ -xe\ntrue"));
    }

    #[test]
    fn prop_checkShebang13() {
        assert!(!tree_emits(check_shebang, "#!/bin/busybox sh"));
    }

    #[test]
    fn prop_checkShebang14() {
        assert!(!tree_emits(
            check_shebang,
            "#!/bin/busybox sh\n# shellcheck shell=sh\n"
        ));
    }

    #[test]
    fn prop_checkShebang15() {
        assert!(!tree_emits(
            check_shebang,
            "#!/bin/busybox sh\n# shellcheck shell=dash\n"
        ));
    }

    #[test]
    fn prop_checkShebang16() {
        assert!(!tree_emits(check_shebang, "#!/bin/busybox ash"));
    }

    #[test]
    fn prop_checkShebang17() {
        assert!(!tree_emits(
            check_shebang,
            "#!/bin/busybox ash\n# shellcheck shell=dash\n"
        ));
    }

    #[test]
    fn prop_checkShebang18() {
        assert!(!tree_emits(
            check_shebang,
            "#!/bin/busybox ash\n# shellcheck shell=sh\n"
        ));
    }
}
