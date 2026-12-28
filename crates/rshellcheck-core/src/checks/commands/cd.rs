//! `cd`, `pushd` and `popd`: a failure that nobody notices, and the way back.
//!
//! SC2103, SC2164

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::info;
use crate::checks::finding::replace_end;
use crate::checks::finding::warn_with_fix;
use crate::facts::context::Parameters;
use crate::facts::places::in_condition;
use crate::facts::returned_status::is_returned_by_a_function;
use crate::script::commands::get_all_flags;
use crate::script::commands::get_command_name;
use crate::script::commands::get_command_sequences;
use crate::script::commands::is_command;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// SC2164, unless a function returns the status.
pub fn check_unchecked_cd_pushd_popd(params: &Parameters, t: &Token, out: &mut Out) {
    directory_changes_unless(is_returned_by_a_function, params, t, out);
}

/// SC2164 for a `cd`, `pushd` or `popd`, unless `is_returned` says that a function returns its status.
pub fn directory_changes_unless(
    is_returned: fn(&Parameters, &Token) -> bool,
    params: &Parameters,
    t: &Token,
    out: &mut Out,
) {
    if params.has_set_e() {
        return;
    }
    if !matches!(&*t.inner, InnerToken::T_SimpleCommand { .. }) {
        return;
    }
    let Some(name) = get_command_name(t) else {
        return;
    };
    if !matches!(name.as_str(), "cd" | "pushd" | "popd") {
        return;
    }
    if is_safe_dir(t) {
        return;
    }
    if matches!(name.as_str(), "pushd" | "popd") && get_all_flags(t).iter().any(|(_, f)| f == "n") {
        return;
    }
    if is_returned(params, t) {
        return;
    }
    if in_condition(params, t) {
        return;
    }
    warn_with_fix(
        out,
        t.id(),
        2164,
        &format!("Use '{name} ... || exit' or '{name} ... || return' in case {name} fails."),
        fix_with(vec![replace_end(params, t.id(), 0, " || exit")]),
    );
}

pub fn check_cd_and_back(params: &Parameters, t: &Token, out: &mut Out) {
    if params.has_set_e() {
        return;
    }
    for seq in get_command_sequences(t) {
        let candidates: Vec<&Token> = seq.iter().filter_map(|x| cd_candidate(x)).collect();
        if let Some(id) = find_cd_pair(&candidates) {
            info(
                out,
                id,
                2103,
                "Use a ( subshell ) to avoid having to cd back.",
            );
        }
    }
}

fn is_cd_revert(t: &Token) -> bool {
    let o = oversimplify(t);
    o.len() == 2 && (o[1] == ".." || o[1] == "-")
}

fn cd_candidate(mut t: &Token) -> Option<&Token> {
    while let InnerToken::T_Annotation { token, .. } = &*t.inner {
        t = token;
    }
    match &*t.inner {
        InnerToken::T_Pipeline { commands, .. } if commands.len() == 1 => {
            if is_command(&commands[0], "cd") {
                Some(&commands[0])
            } else {
                None
            }
        }
        _ => None,
    }
}

fn find_cd_pair(list: &[&Token]) -> Option<Id> {
    let mut i = 0;
    while i + 1 < list.len() {
        let a = list[i];
        let b = list[i + 1];
        if is_cd_revert(b) && !is_cd_revert(a) {
            return Some(b.id());
        }
        i += 1;
    }
    None
}

/// `^/*((\.|\.\.)/+)*(\.|\.\.)?$`
const fn matches_safe_dir(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i] == b'/' {
        i += 1;
    }
    loop {
        let start = i;
        if i < b.len() && b[i] == b'.' {
            i += 1;
            if i < b.len() && b[i] == b'.' {
                i += 1;
            }
        } else {
            break;
        }
        if i < b.len() && b[i] == b'/' {
            while i < b.len() && b[i] == b'/' {
                i += 1;
            }
        } else {
            i = start;
            break;
        }
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        if i < b.len() && b[i] == b'.' {
            i += 1;
        }
    }
    i == b.len()
}

fn is_safe_dir(t: &Token) -> bool {
    let o = oversimplify(t);
    o.len() == 2 && matches_safe_dir(&o[1])
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_cd_and_back;
    use super::check_unchecked_cd_pushd_popd;
    use crate::test_support::emits;

    #[test]
    fn prop_checkCdAndBack1() {
        assert!(emits(
            check_cd_and_back,
            "for f in *; do cd $f; git pull; cd ..; done"
        ));
    }

    #[test]
    fn prop_checkCdAndBack2() {
        assert!(!emits(
            check_cd_and_back,
            "for f in *; do cd $f || continue; git pull; cd ..; done"
        ));
    }

    #[test]
    fn prop_checkCdAndBack3() {
        assert!(!emits(
            check_cd_and_back,
            "while [[ $PWD != / ]]; do cd ..; done"
        ));
    }

    #[test]
    fn prop_checkCdAndBack4() {
        assert!(emits(check_cd_and_back, "cd $tmp; foo; cd -"));
    }

    #[test]
    fn prop_checkCdAndBack5() {
        assert!(!emits(check_cd_and_back, "cd ..; foo; cd .."));
    }

    #[test]
    fn prop_checkCdAndBack6() {
        assert!(emits(
            check_cd_and_back,
            "for dir in */; do cd \"$dir\"; some_cmd; cd ..; done"
        ));
    }

    #[test]
    fn prop_checkCdAndBack7() {
        assert!(!emits(
            check_cd_and_back,
            "set -e; for dir in */; do cd \"$dir\"; some_cmd; cd ..; done"
        ));
    }

    #[test]
    fn prop_checkCdAndBack8() {
        assert!(!emits(
            check_cd_and_back,
            "cd tmp\nfoo\n# shellcheck disable=SC2103\ncd ..\n"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd1() {
        assert!(emits(check_unchecked_cd_pushd_popd, "cd ~/src; rm -r foo"));
    }

    #[test]
    fn prop_checkUncheckedCd2() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "cd ~/src || exit; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd3() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -e; cd ~/src; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd4() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "if cd foo; then rm foo; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd5() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "if true; then cd foo; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd6() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "cd .."));
    }

    #[test]
    fn prop_checkUncheckedCd7() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "#!/bin/bash -e\ncd foo\nrm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd8() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -o errexit; cd foo; rm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedCd9() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "builtin cd ~/src; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd1() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "pushd ~/src; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd2() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "pushd ~/src || exit; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd3() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -e; pushd ~/src; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd4() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "if pushd foo; then rm foo; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd5() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "if true; then pushd foo; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd6() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "pushd .."));
    }

    #[test]
    fn prop_checkUncheckedPushd7() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "#!/bin/bash -e\npushd foo\nrm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd8() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -o errexit; pushd foo; rm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedPushd9() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "pushd -n foo"));
    }

    #[test]
    fn prop_checkUncheckedPopd1() {
        assert!(emits(check_unchecked_cd_pushd_popd, "popd; rm -r foo"));
    }

    #[test]
    fn prop_checkUncheckedPopd2() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "popd || exit; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd3() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -e; popd; rm -r foo"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd4() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "if popd; then rm foo; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd5() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "if true; then popd; fi"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd6() {
        assert!(emits(check_unchecked_cd_pushd_popd, "popd"));
    }

    #[test]
    fn prop_checkUncheckedPopd7() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "#!/bin/bash -e\npopd\nrm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd8() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "set -o errexit; popd; rm bar"
        ));
    }

    #[test]
    fn prop_checkUncheckedPopd9() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "popd -n foo"));
    }

    #[test]
    fn prop_checkUncheckedPopd10() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "cd ../.."));
    }

    #[test]
    fn prop_checkUncheckedPopd11() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "cd ../.././.."));
    }

    #[test]
    fn prop_checkUncheckedPopd12() {
        assert!(!emits(check_unchecked_cd_pushd_popd, "cd /"));
    }

    #[test]
    fn prop_checkUncheckedPopd13() {
        assert!(emits(check_unchecked_cd_pushd_popd, "cd ../../.../.."));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction1() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "#!/bin/bash\nfoo() {\n  cd /abc\n}"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction2() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; return; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction3() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; exit; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction4() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; return 0; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction5() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; return > output; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction6() {
        assert!(emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; return | cat; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction7() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; return $?; }"
        ));
    }

    #[test]
    fn prop_checkUncheckedCdInFunction8() {
        assert!(!emits(
            check_unchecked_cd_pushd_popd,
            "foo() { cd /abc; exit $?; }"
        ));
    }
}
