//! `cd`, `pushd` and `popd`: a failure that nobody notices, and the way back.
//!
//! SC2103, SC2164

use crate::checks::finding::Out;
use crate::checks::finding::fix_with;
use crate::checks::finding::info;
use crate::checks::finding::replace_end;
use crate::checks::finding::warn_with_fix;
use crate::facts::commands::get_all_flags;
use crate::facts::commands::get_command_name;
use crate::facts::commands::get_command_sequences;
use crate::facts::commands::is_command;
use crate::facts::context::Parameters;
use crate::facts::places::in_condition;
use crate::facts::words::oversimplify;
use crate::script::literals::get_literal_string;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

pub fn check_unchecked_cd_pushd_popd(params: &Parameters, t: &Token, out: &mut Out) {
    directory_changes_unless(is_last_command_in_function, params, t, out);
}

/// The check as ShellCheck has it.
pub fn directory_changes_by_place(params: &Parameters, t: &Token, out: &mut Out) {
    directory_changes_unless(is_last_command_by_place, params, t, out);
}

fn directory_changes_unless(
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

/// `isLastCommandInFunction`: whether the last command of a function in braces holds `t`, whatever
/// becomes of its status.
fn is_last_command_by_place(params: &Parameters, t: &Token) -> bool {
    let mut child = t;
    while let Some(parent) = params.parent(child) {
        if let InnerToken::T_BraceGroup(commands) = &*parent.inner
            && is_body_of_a_function(params, parent)
        {
            return ends_with(commands, child)
                || is_followed_by_status_passthrough(commands, child);
        }
        child = parent;
    }
    false
}

fn is_body_of_a_function(params: &Parameters, t: &Token) -> bool {
    params
        .parent(t)
        .is_some_and(|f| matches!(&*f.inner, InnerToken::T_Function { .. }))
}

fn ends_with(commands: &[Token], child: &Token) -> bool {
    commands.last().is_some_and(|last| last.id() == child.id())
}

fn is_last_command_in_function(params: &Parameters, t: &Token) -> bool {
    let mut cur = t;
    // Whether the status goes through a command where no run of the shell showed that it stays.
    let mut unsettled = false;
    while let Some(parent) = params.parent(cur) {
        if let InnerToken::T_DollarExpansion(commands) | InnerToken::T_Backticked(commands) =
            &*parent.inner
        {
            // `x=$(cd dir)` returns the status of the `cd`.
            match assignment_with_the_status_of(params, parent) {
                Some(assignment) if ends_with(commands, cur) => {
                    unsettled |= a_redirection_takes_the_status(params, assignment).is_none();
                    cur = assignment;
                }
                _ => return false,
            }
            continue;
        }
        // Each ancestor must preserve this command's return status. Being
        // somewhere inside the final compound statement is insufficient.
        let propagates = match &*parent.inner {
            InnerToken::T_Function { body, .. } => {
                // ShellCheck warns for a body that is a subshell. An unsettled status is no
                // reason to differ.
                let group = match &*body.inner {
                    InnerToken::T_Redirecting { cmd, .. } => cmd,
                    _ => body,
                };
                return body.id() == cur.id()
                    && !(unsettled && matches!(&*group.inner, InnerToken::T_Subshell(_)));
            }
            InnerToken::T_Redirecting { cmd, .. } => cmd.id() == cur.id(),
            InnerToken::T_Annotation { token, .. } => token.id() == cur.id(),
            InnerToken::T_SimpleCommand { words, .. } => {
                get_command_name(parent).as_deref() == Some("time") && ends_with(words, cur)
            }
            InnerToken::T_Pipeline { commands, .. } => {
                // A failed last command makes the pipeline fail, with or without pipefail.
                ends_with(commands, cur)
            }
            InnerToken::T_BraceGroup(commands) => {
                ends_with(commands, cur)
                    || (is_body_of_a_function(params, parent)
                        && is_followed_by_status_passthrough(commands, cur))
            }
            InnerToken::T_Subshell(commands) => ends_with(commands, cur),
            InnerToken::T_IfExpression { clauses, elses } => {
                clauses.iter().any(|(_, body)| ends_with(body, cur)) || ends_with(elses, cur)
            }
            InnerToken::T_CaseExpression { cases, .. } => cases.iter().any(|(kind, _, body)| {
                *kind == crate::script::tree::CaseType::CaseBreak && ends_with(body, cur)
            }),
            InnerToken::T_AndIf { rhs, .. } | InnerToken::T_OrIf { rhs, .. } => {
                rhs.id() == cur.id()
            }
            // Another iteration can overwrite even the last body command's
            // failure. Conditions, substitutions, !, and background jobs
            // likewise do not return this command's status unchanged.
            _ => false,
        };
        if !propagates {
            return false;
        }
        cur = parent;
    }
    false
}

/// The command that returns the status of `substitution`. It has assignments and no command
/// name, and `substitution` is the last command substitution it runs, anywhere in a value or an
/// index. The shells agree on this. `None` for any other place, and where
/// [`last_substitution_of_the_assignments`] gives none.
fn assignment_with_the_status_of<'a>(
    params: &'a Parameters,
    substitution: &Token,
) -> Option<&'a Token> {
    let mut command = params.parent(substitution)?;
    let (assignments, words) = loop {
        match &*command.inner {
            InnerToken::T_SimpleCommand { assignments, words } => break (assignments, words),
            // It is in a redirection, or in a command that is no assignment.
            InnerToken::T_Redirecting { .. } => return None,
            _ => command = params.parent(command)?,
        }
    };
    if !words.is_empty() {
        return None;
    }
    // Each substitution of the command asks, so the answer is kept.
    let last = *params
        .status_substitutions
        .borrow_mut()
        .entry(command.id())
        .or_insert_with(|| last_substitution_of_the_assignments(params, command, assignments));
    (last == Some(substitution.id())).then_some(command)
}

/// The last command substitution in the `assignments` of `command`. `None` where the command does
/// not return its status.
///
/// Bash runs the substitutions of the command's redirections after the ones of the values, so
/// `x=$(cd dir) >$(cmd)` returns the status of `cmd` there. Dash returns the one of the `cd`.
/// Where [`a_redirection_takes_the_status`] has no answer, this gives the command too, as
/// ShellCheck reads it.
fn last_substitution_of_the_assignments(
    params: &Parameters,
    command: &Token,
    assignments: &[Token],
) -> Option<Id> {
    if a_redirection_takes_the_status(params, command) == Some(true) {
        return None;
    }
    // The substitutions the command itself runs, in the order of the shell.
    let mut last = None;
    let mut pending: Vec<&Token> = assignments.iter().rev().collect();
    while let Some(t) = pending.pop() {
        match &*t.inner {
            InnerToken::T_Assignment { indices, value, .. } => {
                // Ksh93 runs `a[$(first)]=$(second)`, and the others start with the value.
                if params.dialect == Dialect::Ksh {
                    pending.push(value);
                    pending.extend(indices.iter().rev());
                } else {
                    pending.extend(indices.iter().rev());
                    pending.push(value);
                }
            }
            // `a=($(cd dir))` returns 0 there.
            InnerToken::T_Array(_)
                if matches!(
                    params.dialect,
                    Dialect::Mksh | Dialect::Oksh | Dialect::Loksh
                ) =>
            {
                return None;
            }
            InnerToken::T_DollarBraceCommandExpansion { .. } => return None,
            InnerToken::T_ProcSub { .. } => {}
            InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_) => last = Some(t.id()),
            _ => {
                let first = pending.len();
                t.inner.for_each_child(|c| pending.push(c));
                pending[first..].reverse();
            }
        }
    }
    last
}

/// Whether `command`, which has no command name, returns the status that one of its redirections
/// leaves and not the one of its assignments. `None` when no run of the shell settles it.
fn a_redirection_takes_the_status(params: &Parameters, command: &Token) -> Option<bool> {
    let Some(InnerToken::T_Redirecting { redirs, .. }) = params
        .parent(command)
        .map(|redirecting| &*redirecting.inner)
    else {
        return Some(false);
    };
    let mut taken = Some(false);
    let mut pending: Vec<&Token> = redirs.iter().collect();
    while let Some(t) = pending.pop() {
        let answer = match &*t.inner {
            InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_)
            | InnerToken::T_DollarBraceCommandExpansion { .. } => {
                params.dialect.redirection_takes_the_status()
            }
            InnerToken::T_ProcSub { op, .. } => {
                params.dialect.process_substitution_takes_the_status(op)
            }
            _ => {
                t.inner.for_each_child(|c| pending.push(c));
                continue;
            }
        };
        match answer {
            Some(true) => return answer,
            Some(false) => {}
            None => taken = None,
        }
    }
    taken
}

/// Upstream's second `checkUncheckedCdPushdPopd` function-body case: `child`
/// is followed by exactly one more command, a bare `return` or `exit`, or one
/// passing `$?`. Either hands the status of `child` to the caller.
fn is_followed_by_status_passthrough(commands: &[Token], child: &Token) -> bool {
    let Some(at) = commands.iter().position(|c| c.id() == child.id()) else {
        return false;
    };
    let [next] = &commands[at + 1..] else {
        return false;
    };
    let InnerToken::T_Pipeline {
        separators,
        commands: stages,
    } = &*next.inner
    else {
        return false;
    };
    let [stage] = stages.as_slice() else {
        return false;
    };
    let InnerToken::T_Redirecting { redirs, cmd } = &*stage.inner else {
        return false;
    };
    let InnerToken::T_SimpleCommand { assignments, words } = &*cmd.inner else {
        return false;
    };
    if !separators.is_empty() || !redirs.is_empty() || !assignments.is_empty() {
        return false;
    }
    let Some((name, args)) = words.split_first() else {
        return false;
    };
    if !matches!(get_literal_string(name).as_deref(), Some("return" | "exit")) {
        return false;
    }
    match args {
        [] => true,
        [arg] => {
            if let InnerToken::T_NormalWord(parts) = &*arg.inner
                && let [part] = parts.as_slice()
                && let InnerToken::T_DollarBraced { braced: false, op } = &*part.inner
            {
                get_literal_string(op).as_deref() == Some("?")
            } else {
                false
            }
        }
        _ => false,
    }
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
