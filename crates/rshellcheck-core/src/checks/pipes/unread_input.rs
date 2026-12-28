//! A pipe or redirection whose text nobody reads.
//!
//! SC2216, SC2217, SC2259, SC2260, SC2261

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::commands::get_all_flags;
use crate::script::commands::get_command;
use crate::script::commands::get_command_basename;
use crate::script::commands::has_flag;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// Full checkPipeToNowhere (with warnAboutDupes / SC2261) — used by prop tests.
pub fn check_pipe_to_nowhere(params: &Parameters, t: &Token, out: &mut Out) {
    ptn_impl(params, t, true, out);
}

#[allow(clippy::enum_variant_names)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum PipeType {
    StdoutPipe,
    StdoutStderrPipe,
    NoPipe,
}

/// `ShellCheck.Data.nonReadingCommands`.
const NON_READING_COMMANDS: &[&str] = &[
    "alias", "basename", "bg", "cal", "cd", "chgrp", "chmod", "chown", "cp", "du", "echo",
    "export", "fg", "fuser", "getconf", "getopt", "getopts", "ipcrm", "ipcs", "jobs", "kill", "ln",
    "ls", "locale", "mv", "printf", "ps", "pwd", "readlink", "realpath", "renice", "rm", "rmdir",
    "set", "sleep", "touch", "trap", "ulimit", "unalias", "uname",
];

const INTERACTIVE_FLAG_CMDS: &[&str] = &["cp", "mv", "rm"];

fn ptn_has_interactive_flag(cmd: &Token) -> bool {
    has_flag(cmd, "i") || has_flag(cmd, "interactive")
}

fn ptn_command_specific_exception(name: &str, cmd: &Token) -> bool {
    match name {
        "du" => get_all_flags(cmd)
            .iter()
            .any(|(_, s)| s == "exclude-from" || s == "files0-from"),
        _ if INTERACTIVE_FLAG_CMDS.contains(&name) => ptn_has_interactive_flag(cmd),
        _ => false,
    }
}

fn ptn_tree_contains(pred: fn(&Token) -> bool, t: &Token) -> bool {
    t.try_visit_preorder(&mut |n| {
        if pred(n) {
            std::ops::ControlFlow::Break(())
        } else {
            std::ops::ControlFlow::Continue(())
        }
    })
    .is_break()
}

fn ptn_may_consume(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_ProcSub { op, .. } if op == "<" => true,
        InnerToken::T_Backticked(_) | InnerToken::T_DollarExpansion(_) => true,
        _ => false,
    }
}

fn ptn_may_produce(t: &Token) -> bool {
    matches!(&*t.inner, InnerToken::T_ProcSub { op, .. } if op == ">")
}

fn ptn_get_op_id(mut t: &Token) -> Id {
    while let InnerToken::T_FdRedirect { target, .. } = &*t.inner {
        t = target;
    }
    match &*t.inner {
        InnerToken::T_IoFile { op, .. } => op.id(),
        _ => t.id(),
    }
}

fn ptn_get_default_fds(mut redir: &Token) -> Option<Vec<i64>> {
    loop {
        redir = match &*redir.inner {
            InnerToken::T_HereDoc { .. } | InnerToken::T_HereString(_) => return Some(vec![0]),
            InnerToken::T_IoFile { op, .. } => match &*op.inner {
                InnerToken::T_Less => return Some(vec![0]),
                InnerToken::T_Greater | InnerToken::T_DGREAT | InnerToken::T_CLOBBER => {
                    return Some(vec![1]);
                }
                InnerToken::T_GREATAND => return Some(vec![1, 2]),
                InnerToken::T_IoDuplicate { op: inner, num } if num == "-" => inner,
                _ => return None,
            },
            _ => return None,
        };
    }
}

fn ptn_get_redirection_fds(t: &Token) -> Option<Vec<i64>> {
    if let InnerToken::T_FdRedirect { fd, target } = &*t.inner {
        if fd.is_empty() {
            ptn_get_default_fds(target)
        } else if fd == "&" {
            Some(vec![1, 2])
        } else if fd.chars().all(|c| c.is_ascii_digit()) {
            ptn_get_default_fds(target)?;
            fd.parse::<i64>().ok().map(|n| vec![n])
        } else {
            None
        }
    } else {
        None
    }
}

fn ptn_redirects_stdin(t: &Token) -> bool {
    ptn_get_redirection_fds(t).is_some_and(|fds| fds.contains(&0))
}

fn ptn_pipe_type(t: &Token) -> PipeType {
    match &*t.inner {
        InnerToken::T_Pipe(s) if s == "|" => PipeType::StdoutPipe,
        InnerToken::T_Pipe(s) if s == "|&" => PipeType::StdoutStderrPipe,
        _ => PipeType::NoPipe,
    }
}

fn ptn_fd_str(n: i64) -> String {
    match n {
        0 => "stdin".to_string(),
        1 => "stdout".to_string(),
        2 => "stderr".to_string(),
        _ => format!("FD {n}"),
    }
}

fn ptn_impl(params: &Parameters, t: &Token, emit_dupes: bool, out: &mut Out) {
    match &*t.inner {
        InnerToken::T_Pipeline {
            separators,
            commands,
        } => {
            let pipe_types: Vec<PipeType> = separators.iter().map(ptn_pipe_type).collect();
            for (i, stage) in commands.iter().enumerate() {
                let input = if i == 0 {
                    PipeType::NoPipe
                } else {
                    pipe_types.get(i - 1).copied().unwrap_or(PipeType::NoPipe)
                };
                let output = pipe_types.get(i).copied().unwrap_or(PipeType::NoPipe);
                ptn_check_pipe(params, input, stage, output, emit_dupes, out);
            }
        }
        InnerToken::T_Redirecting { redirs, cmd } if redirs.iter().any(ptn_redirects_stdin) => {
            ptn_check_redir(params, cmd, out);
        }
        _ => {}
    }
}

fn ptn_check_pipe(
    _params: &Parameters,
    input: PipeType,
    stage: &Token,
    output: PipeType,
    emit_dupes: bool,
    out: &mut Out,
) {
    // Subtree scans are needed only for actual pipe warnings. Cache a scan
    // shared by SC2216 and SC2259, and leave unpiped compound commands alone.
    let has_consumers = std::cell::LazyCell::new(|| ptn_tree_contains(ptn_may_consume, stage));
    let has_producers = std::cell::LazyCell::new(|| ptn_tree_contains(ptn_may_produce, stage));

    // SC2216
    if let Some(cmd) = get_command(stage)
        && let Some(name) = get_command_basename(cmd)
        && NON_READING_COMMANDS.contains(&name.as_str())
        && input != PipeType::NoPipe
        && !*has_consumers
        && !ptn_command_specific_exception(&name, cmd)
    {
        let suggestion = if name == "echo" {
            "Did you want 'cat' instead?"
        } else {
            "Wrong command or missing xargs?"
        };
        warn(
            out,
            cmd.id(),
            2216,
            &format!("Piping to '{name}', a command that doesn't read stdin. {suggestion}"),
        );
    }

    if let InnerToken::T_Redirecting { redirs, .. } = &*stage.inner {
        let mut all_fds: Vec<Vec<i64>> = Vec::with_capacity(redirs.len());
        for r in redirs {
            match ptn_get_redirection_fds(r) {
                Some(fds) => all_fds.push(fds),
                None => return,
            }
        }
        let mut fd_map: Vec<(i64, Vec<&Token>)> = Vec::new();
        for (fds, redir) in all_fds.iter().zip(redirs.iter()) {
            for &n in fds {
                if let Some(entry) = fd_map.iter_mut().find(|(k, _)| *k == n) {
                    entry.1.insert(0, redir);
                } else {
                    fd_map.push((n, vec![redir]));
                }
            }
        }

        // inputWarning (SC2259)
        if input != PipeType::NoPipe
            && let Some((_, list)) = fd_map.iter().find(|(k, _)| *k == 0)
            && let Some(override_) = list.first()
            && !*has_consumers
        {
            err(
                out,
                ptn_get_op_id(override_),
                2259,
                "This redirection overrides piped input. To use both, merge or pass filenames.",
            );
        }
        // outputWarning (SC2260)
        if output == PipeType::StdoutPipe
            && let Some((_, list)) = fd_map.iter().find(|(k, _)| *k == 1)
            && let Some(override_) = list.first()
            && !*has_producers
        {
            err(
                out,
                ptn_get_op_id(override_),
                2260,
                "This redirection overrides the output pipe. Use 'tee' to output to both.",
            );
        }
        // warnAboutDupes (SC2261)
        if emit_dupes {
            for (n, list) in &fd_map {
                if list.len() >= 2 {
                    for c in list {
                        err(
                            out,
                            ptn_get_op_id(c),
                            2261,
                            &format!(
                                "Multiple redirections compete for {}. Use cat, tee, or pass filenames instead.",
                                ptn_fd_str(*n)
                            ),
                        );
                    }
                }
            }
        }
    }
}

fn ptn_check_redir(_params: &Parameters, cmd: &Token, out: &mut Out) {
    if let Some(name) = get_command_basename(cmd)
        && NON_READING_COMMANDS.contains(&name.as_str())
        && !ptn_tree_contains(ptn_may_consume, cmd)
        && !(INTERACTIVE_FLAG_CMDS.contains(&name.as_str()) && ptn_has_interactive_flag(cmd))
    {
        let suggestion = if name == "echo" {
            "Did you want 'cat' instead?"
        } else {
            "Bad quoting, wrong command or missing xargs?"
        };
        warn(
            out,
            cmd.id(),
            2217,
            &format!("Redirecting to '{name}', a command that doesn't read stdin. {suggestion}"),
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_pipe_to_nowhere;
    use crate::test_support::emits;

    #[test]
    fn prop_checkPipeToNowhere1() {
        assert!(emits(check_pipe_to_nowhere, "foo | echo bar"));
    }

    #[test]
    fn prop_checkPipeToNowhere2() {
        assert!(emits(check_pipe_to_nowhere, "basename < file.txt"));
    }

    #[test]
    fn prop_checkPipeToNowhere3() {
        assert!(emits(check_pipe_to_nowhere, "printf 'Lol' <<< str"));
    }

    #[test]
    fn prop_checkPipeToNowhere4() {
        assert!(emits(
            check_pipe_to_nowhere,
            "printf 'Lol' << eof\nlol\neof\n"
        ));
    }

    #[test]
    fn prop_checkPipeToNowhere5() {
        assert!(!emits(check_pipe_to_nowhere, "echo foo | xargs du"));
    }

    #[test]
    fn prop_checkPipeToNowhere6() {
        assert!(!emits(check_pipe_to_nowhere, "ls | echo $(cat)"));
    }

    #[test]
    fn prop_checkPipeToNowhere7() {
        assert!(!emits(check_pipe_to_nowhere, "echo foo | var=$(cat) ls"));
    }

    #[test]
    fn prop_checkPipeToNowhere9() {
        assert!(!emits(check_pipe_to_nowhere, "mv -i f . < /dev/stdin"));
    }

    #[test]
    fn prop_checkPipeToNowhere10() {
        assert!(emits(check_pipe_to_nowhere, "ls > file | grep foo"));
    }

    #[test]
    fn prop_checkPipeToNowhere11() {
        assert!(emits(check_pipe_to_nowhere, "ls | grep foo < file"));
    }

    #[test]
    fn prop_checkPipeToNowhere12() {
        assert!(emits(check_pipe_to_nowhere, "ls > foo > bar"));
    }

    #[test]
    fn prop_checkPipeToNowhere13() {
        assert!(emits(check_pipe_to_nowhere, "ls > foo 2> bar > baz"));
    }

    #[test]
    fn prop_checkPipeToNowhere14() {
        assert!(emits(check_pipe_to_nowhere, "ls > foo &> bar"));
    }

    #[test]
    fn prop_checkPipeToNowhere15() {
        assert!(!emits(
            check_pipe_to_nowhere,
            "ls > foo 2> bar |& grep 'No space left'"
        ));
    }

    #[test]
    fn prop_checkPipeToNowhere16() {
        assert!(!emits(
            check_pipe_to_nowhere,
            "echo World | cat << EOF\nhello $(cat)\nEOF\n"
        ));
    }

    #[test]
    fn prop_checkPipeToNowhere17() {
        assert!(emits(
            check_pipe_to_nowhere,
            "echo World | cat << 'EOF'\nhello $(cat)\nEOF\n"
        ));
    }

    #[test]
    fn prop_checkPipeToNowhere18() {
        assert!(!emits(check_pipe_to_nowhere, "ls 1>&3 3>&1 3>&- | wc -l"));
    }

    #[test]
    fn prop_checkPipeToNowhere19() {
        assert!(!emits(
            check_pipe_to_nowhere,
            "find . -print0 | du --files0-from=/dev/stdin"
        ));
    }

    #[test]
    fn prop_checkPipeToNowhere20() {
        assert!(!emits(
            check_pipe_to_nowhere,
            "find . | du --exclude-from=/dev/fd/0"
        ));
    }

    #[test]
    fn prop_checkPipeToNowhere21() {
        assert!(!emits(check_pipe_to_nowhere, "yes | cp -ri foo/* bar"));
    }

    #[test]
    fn prop_checkPipeToNowhere22() {
        assert!(!emits(check_pipe_to_nowhere, "yes | rm --interactive *"));
    }
}
