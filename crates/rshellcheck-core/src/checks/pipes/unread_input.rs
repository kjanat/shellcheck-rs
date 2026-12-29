//! A pipe or redirection whose text nobody reads.
//!
//! SC2216, SC2217, SC2259, SC2260, SC2261

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::redirections::Stage;
use crate::facts::redirections::holds_another_reader;
use crate::facts::redirections::holds_another_writer;
use crate::facts::redirections::read_a_file_or_text;
use crate::facts::redirections::redirections_per_stream;
use crate::facts::redirections::stages;
use crate::script::commands::get_all_flags;
use crate::script::commands::get_command;
use crate::script::commands::get_command_basename;
use crate::script::commands::has_flag;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// `ShellCheck.Data.nonReadingCommands`.
const NON_READING_COMMANDS: &[&str] = &[
    "alias", "basename", "bg", "cal", "cd", "chgrp", "chmod", "chown", "cp", "du", "echo",
    "export", "fg", "fuser", "getconf", "getopt", "getopts", "ipcrm", "ipcs", "jobs", "kill", "ln",
    "ls", "locale", "mv", "printf", "ps", "pwd", "readlink", "realpath", "renice", "rm", "rmdir",
    "set", "sleep", "touch", "trap", "ulimit", "unalias", "uname",
];

const INTERACTIVE_FLAG_CMDS: &[&str] = &["cp", "mv", "rm"];

fn asks_before_it_does(cmd: &Token) -> bool {
    has_flag(cmd, "i") || has_flag(cmd, "interactive")
}

fn reads_with_these_options(name: &str, cmd: &Token) -> bool {
    match name {
        "du" => get_all_flags(cmd)
            .iter()
            .any(|(_, s)| s == "exclude-from" || s == "files0-from"),
        _ if INTERACTIVE_FLAG_CMDS.contains(&name) => asks_before_it_does(cmd),
        _ => false,
    }
}

fn operator(mut t: &Token) -> Id {
    while let InnerToken::T_FdRedirect { target, .. } = &*t.inner {
        t = target;
    }
    match &*t.inner {
        InnerToken::T_IoFile { op, .. } => op.id(),
        _ => t.id(),
    }
}

fn name_of_stream(n: i64) -> String {
    match n {
        0 => "stdin".to_string(),
        1 => "stdout".to_string(),
        2 => "stderr".to_string(),
        _ => format!("FD {n}"),
    }
}

pub fn check_pipe_to_nowhere(_params: &Parameters, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::T_Pipeline { .. } => {
            for stage in stages(t) {
                check_stage(&stage, out);
            }
        }
        InnerToken::T_Redirecting { redirs, cmd } if read_a_file_or_text(redirs) => {
            check_redirected(cmd, out);
        }
        _ => {}
    }
}

fn check_stage(stage: &Stage, out: &mut Out) {
    let command = stage.command;
    // Subtree scans are needed only for actual pipe warnings. Cache a scan
    // shared by SC2216 and SC2259, and leave unpiped compound commands alone.
    let has_another_reader = std::cell::LazyCell::new(|| holds_another_reader(command));
    let has_another_writer = std::cell::LazyCell::new(|| holds_another_writer(command));

    // SC2216
    if let Some(cmd) = get_command(command)
        && let Some(name) = get_command_basename(cmd)
        && NON_READING_COMMANDS.contains(&name.as_str())
        && stage.reads_a_pipe
        && !*has_another_reader
        && !reads_with_these_options(&name, cmd)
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

    if let InnerToken::T_Redirecting { redirs, .. } = &*command.inner {
        let Some(per_stream) = redirections_per_stream(redirs) else {
            return;
        };

        // inputWarning (SC2259)
        if stage.reads_a_pipe
            && let Some((_, list)) = per_stream.iter().find(|(k, _)| *k == 0)
            && let Some(override_) = list.first()
            && !*has_another_reader
        {
            err(
                out,
                operator(override_),
                2259,
                "This redirection overrides piped input. To use both, merge or pass filenames.",
            );
        }
        // outputWarning (SC2260)
        if stage.writes_to_a_pipe
            && let Some((_, list)) = per_stream.iter().find(|(k, _)| *k == 1)
            && let Some(override_) = list.first()
            && !*has_another_writer
        {
            err(
                out,
                operator(override_),
                2260,
                "This redirection overrides the output pipe. Use 'tee' to output to both.",
            );
        }
        // warnAboutDupes (SC2261)
        for (n, list) in &per_stream {
            if list.len() >= 2 {
                for c in list {
                    err(
                        out,
                        operator(c),
                        2261,
                        &format!(
                            "Multiple redirections compete for {}. Use cat, tee, or pass filenames instead.",
                            name_of_stream(*n)
                        ),
                    );
                }
            }
        }
    }
}

fn check_redirected(cmd: &Token, out: &mut Out) {
    if let Some(name) = get_command_basename(cmd)
        && NON_READING_COMMANDS.contains(&name.as_str())
        && !holds_another_reader(cmd)
        && !(INTERACTIVE_FLAG_CMDS.contains(&name.as_str()) && asks_before_it_does(cmd))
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
